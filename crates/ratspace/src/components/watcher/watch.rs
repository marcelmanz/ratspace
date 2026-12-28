//! Watch each included directory once. Do not spend inotify handles on ignored trees.
use super::Wake;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher, event::ModifyKind};
use ratspace_component::EventSender;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(300);

pub(super) struct Handle(Arc<AtomicBool>);

impl Drop for Handle {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(super) struct Filter {
    include: GlobSet,
    exclude: GlobSet,
}

impl Filter {
    pub(super) fn new(pattern: &str) -> anyhow::Result<Self> {
        let mut yes = GlobSetBuilder::new();
        let mut no = GlobSetBuilder::new();
        for word in pattern.split_whitespace() {
            let (builder, glob) = match word.strip_prefix('!') {
                Some(g) => (&mut no, g),
                None => (&mut yes, word),
            };
            builder.add(GlobBuilder::new(glob).literal_separator(true).build()?);
        }
        Ok(Self {
            include: yes.build()?,
            exclude: no.build()?,
        })
    }

    pub(super) fn matches(&self, path: &Path) -> bool {
        (self.include.is_empty() || self.include.is_match(path)) && !self.exclude.is_match(path)
    }
}

struct Tree {
    watcher: RecommendedWatcher,
    root: PathBuf,
    rules: HashMap<PathBuf, Gitignore>,
    filter: Filter,
    pending: BTreeSet<PathBuf>,
    deadline: Instant,
    stopped: Arc<AtomicBool>,
}

impl Tree {
    fn ignored(&self, path: &Path, dir: bool) -> bool {
        if path.file_name().is_some_and(|n| n == ".git") {
            return true;
        }
        for parent in path.ancestors().skip(1) {
            if let Some(rules) = self.rules.get(parent) {
                let m = rules.matched(path, dir);
                if !m.is_none() {
                    return m.is_ignore();
                }
            }
            if parent == self.root {
                break;
            }
        }
        false
    }

    fn add(&mut self, dir: &Path, initial: bool) -> anyhow::Result<()> {
        if self.stopped.load(Ordering::Relaxed) || self.rules.contains_key(dir) {
            return Ok(());
        }
        self.watcher.watch(dir, RecursiveMode::NonRecursive)?;
        let mut rules = GitignoreBuilder::new(dir);
        for file in [".gitignore", ".ignore"] {
            let path = dir.join(file);
            if path
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() < 1024 * 1024)
            {
                rules.add(path);
            }
        }
        self.rules.insert(dir.to_owned(), rules.build()?);
        for entry in std::fs::read_dir(dir)?.flatten() {
            if self.stopped.load(Ordering::Relaxed) {
                break;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && !self.ignored(&path, true) {
                if let Err(e) = self.add(&path, initial)
                    && path.is_dir()
                {
                    return Err(e);
                }
            } else if !initial && kind.is_file() {
                self.record(&path);
            }
        }
        Ok(())
    }

    fn record(&mut self, path: &Path) {
        if let Ok(rel) = path.strip_prefix(&self.root)
            && self.filter.matches(rel)
            && !self.ignored(path, false)
            && self.pending.len() < 128
        {
            self.pending.insert(path.to_owned());
            self.deadline = Instant::now() + QUIET;
        }
    }

    fn remove(&mut self, dir: &Path) {
        self.rules.retain(|p, _| {
            if !p.starts_with(dir) {
                return true;
            }
            let _ = self.watcher.unwatch(p);
            false
        });
    }

    fn update(&mut self, path: PathBuf) -> anyhow::Result<()> {
        if path == self.root && !path.is_dir() {
            anyhow::bail!("Directory removed")
        }
        if !path.starts_with(&self.root) || path == self.root {
            return Ok(());
        }
        if path
            .file_name()
            .is_some_and(|n| n == ".gitignore" || n == ".ignore")
            && let Some(parent) = path.parent()
        {
            self.remove(parent);
            if parent.is_dir() {
                self.add(parent, true)?;
            }
        }
        if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            if !self.ignored(&path, true) {
                self.add(&path, false)?
            }
        } else if self.rules.contains_key(&path) {
            self.remove(&path);
        } else {
            self.record(&path)
        }
        Ok(())
    }
}

pub(super) fn start(
    root: PathBuf,
    pattern: &str,
    generation: u64,
    events: EventSender<(u64, Wake)>,
) -> anyhow::Result<Handle> {
    let filter = Filter::new(pattern)?;
    let handle = Handle(Arc::new(AtomicBool::new(false)));
    let stopped = handle.0.clone();
    std::thread::Builder::new()
        .name("file-events".into())
        .spawn(move || {
            let send = |w| events.send((generation, w));
            let result = (|| -> anyhow::Result<()> {
                let (tx, rx) = mpsc::sync_channel(1024);
                let overflow = Arc::new(AtomicBool::new(false));
                let full = overflow.clone();
                let watcher =
                    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                        if result.as_ref().is_ok_and(|ev| {
                            matches!(
                                ev.kind,
                                EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_))
                            )
                        }) {
                            return;
                        }
                        if tx.try_send(result).is_err() {
                            full.store(true, Ordering::Relaxed);
                        }
                    })?;
                let mut tree = Tree {
                    watcher,
                    root: root.clone(),
                    rules: HashMap::new(),
                    pending: BTreeSet::new(),
                    deadline: Instant::now(),
                    filter,
                    stopped,
                };
                tree.add(&root, true)?;
                send(Wake::Ready);
                // Hidden panes receive no normal UI ticks. Continue following the shell.
                let mut check = Instant::now() + ratspace_component::protocol::TICK_INTERVAL;
                while !tree.stopped.load(Ordering::Relaxed) {
                    if Instant::now() >= check {
                        if !send(Wake::CheckDirectory) {
                            break;
                        }
                        check = Instant::now() + ratspace_component::protocol::TICK_INTERVAL;
                    }
                    if overflow.swap(false, Ordering::Relaxed) {
                        anyhow::bail!("File queue full. Press Enter to restart")
                    }
                    let wait = if tree.pending.is_empty() {
                        Duration::from_secs(1)
                    } else {
                        tree.deadline.saturating_duration_since(Instant::now())
                    };
                    match if wait.is_zero() {
                        Err(mpsc::RecvTimeoutError::Timeout)
                    } else {
                        rx.recv_timeout(wait)
                    } {
                        Ok(result) => {
                            let event = result?;
                            if event.need_rescan() {
                                anyhow::bail!("Filesystem changed too fast. Press Enter to restart")
                            }
                            for path in event.paths {
                                tree.update(path)?;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(_) if !tree.pending.is_empty() => {
                            if !send(Wake::Saved(
                                std::mem::take(&mut tree.pending).into_iter().collect(),
                            )) {
                                break;
                            }
                        }
                        Err(_) => {}
                    }
                }
                Ok(())
            })();
            if let Err(err) = result {
                send(Wake::Failed(err.to_string()));
            }
        })?;
    Ok(handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn include_and_exclude() {
        let f = Filter::new("**/*.rs Cargo.toml !**/generated/**").unwrap();
        assert!(f.matches(Path::new("lib.rs")));
        assert!(f.matches(Path::new("src/main.rs")));
        assert!(!f.matches(Path::new("src/generated/ffi.rs")));
        assert!(!f.matches(Path::new("Cargo.lock")));
    }
}
