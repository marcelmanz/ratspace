use super::{
    explorer::project::git,
    monitor::{BLUE, GREEN, Row},
};
use ratspace_component::workspace;
use std::path::Path;

pub(super) fn rows(cwd: &Path) -> anyhow::Result<Vec<Row>> {
    let bytes = git(
        cwd,
        &["worktree", "list", "--porcelain", "-z"],
        None,
        1024 * 1024,
    )
    .ok_or_else(|| anyhow::anyhow!("No Git worktrees available"))?;
    Ok(parse(&bytes, cwd))
}

fn parse(bytes: &[u8], cwd: &Path) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut fields = bytes.split(|&b| b == 0);
    while let Some(header) = fields.next() {
        let Some(path) = header.strip_prefix(b"worktree ") else {
            continue;
        };
        let mut branch = None;
        let mut commit = "";
        let mut stale = false;
        for field in fields.by_ref().take_while(|s| !s.is_empty()) {
            let Ok(field) = std::str::from_utf8(field) else {
                continue;
            };
            if let Some(name) = field.strip_prefix("branch refs/heads/") {
                branch = Some(name);
            }
            if let Some(hash) = field.strip_prefix("HEAD ") {
                commit = hash.get(..8).unwrap_or(hash);
            }
            stale |= field.starts_with("prunable") || field == "bare";
        }
        let Ok(path) = std::str::from_utf8(path) else {
            continue;
        };
        if stale {
            continue;
        }
        let current = cwd.starts_with(path);
        rows.push(Row {
            review: None,
            key: path.into(),
            target: path.into(),
            label: branch
                .unwrap_or("Detached HEAD")
                .replace(char::is_control, ""),
            detail: path.replace(char::is_control, ""),
            value: if current { "Current" } else { commit }.to_owned(),
            color: if current { GREEN } else { BLUE },
        });
    }
    rows
}

pub(super) fn open(path: &str) -> anyhow::Result<()> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    workspace::call("pane.run", &serde_json::json!({"cwd":path,"argv":[shell]}))?;
    Ok(())
}

/// Watch only Git's small worktree registry. The normal tick still covers
/// branch updates, missed events and filesystems without notifications.
pub(super) struct Changes {
    events: ratspace_component::EventSender<()>,
    roots: Vec<std::path::PathBuf>,
    watcher: Option<notify::RecommendedWatcher>,
    registries: Vec<(std::path::PathBuf, bool)>,
}

impl Changes {
    pub(super) fn new(events: ratspace_component::EventSender<()>) -> Self {
        Self {
            events,
            roots: Vec::new(),
            registries: vec![],
            watcher: None,
        }
    }

    pub(super) fn follow(&mut self, dirs: &[std::path::PathBuf]) {
        use notify::{RecursiveMode, Watcher};
        if self.roots == dirs
            && self
                .registries
                .iter()
                .all(|(path, existed)| path.is_dir() == *existed)
        {
            return;
        }
        self.roots = dirs.to_vec();
        self.registries.clear();
        let events = self.events.clone();
        let Ok(mut watcher) =
            notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                if let Ok(event) = result
                    && (event.kind.is_create() || event.kind.is_remove() || event.kind.is_modify())
                    && event.paths.iter().any(|p| {
                        p.file_name().is_some_and(|s| s == "worktrees")
                            || p.parent()
                                .and_then(Path::file_name)
                                .is_some_and(|s| s == "worktrees")
                    })
                {
                    events.send(());
                }
            })
        else {
            return;
        };
        for dir in dirs {
            if let Some(path) = git(
                dir,
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                None,
                65536,
            ) && let Ok(path) = std::str::from_utf8(&path)
            {
                let common = Path::new(path.trim_end_matches('\n'));
                let _ = watcher.watch(common, RecursiveMode::NonRecursive);
                let path = common.join("worktrees");
                let exists = path.is_dir();
                if exists {
                    let _ = watcher.watch(&path, RecursiveMode::NonRecursive);
                }
                self.registries.push((path, exists));
            }
        }
        self.watcher = Some(watcher);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn nul_format_handles_spaces_and_detached_heads() {
        let list=super::parse(b"worktree /a b\0HEAD 123456789\0branch refs/heads/topic/api\0\0worktree /other\0HEAD abcdef012\0detached\0\0",std::path::Path::new("/a b/src"));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].value, "Current");
        assert_eq!(list[0].label, "topic/api");
        assert_eq!(list[1].value, "abcdef01");
    }
}
