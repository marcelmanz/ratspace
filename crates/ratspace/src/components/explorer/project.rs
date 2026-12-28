//! All filesystem and Git work runs in the component process.
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    fs,
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub(in crate::components) const PREVIEW_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::components) struct Entry {
    pub path: PathBuf,
    pub directory: bool,
    pub depth: usize,
    pub status: char,
    pub modified: Option<std::time::SystemTime>,
}

pub(in crate::components) struct Project {
    // Git paths are relative to the repository, even when the tree follows a subdirectory.
    pub root: PathBuf,
    pub cwd: PathBuf,
    pub git: bool,
    pub status_available: bool,
    changes: BTreeMap<PathBuf, char>,
    pub expanded: HashSet<PathBuf>,
    pub changed_only: bool,
    pub recent: bool,
}

impl Project {
    pub fn new(cwd: &Path) -> Self {
        let root = git(cwd, &["rev-parse", "--show-toplevel"], None, 65536).map(|bytes| {
            PathBuf::from(OsStr::from_bytes(
                bytes.strip_suffix(b"\n").unwrap_or(&bytes),
            ))
        });
        let mut project = Self {
            git: root.is_some(),
            status_available: false,
            root: root.unwrap_or_else(|| cwd.to_owned()),
            cwd: cwd.to_owned(),
            changes: BTreeMap::new(),
            expanded: HashSet::new(),
            changed_only: false,
            recent: false,
        };
        project.refresh();
        project
    }

    pub fn refresh(&mut self) {
        if self.git
            && let Some(bytes) = git(
                &self.root,
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--no-renames",
                    "--untracked-files=all",
                ],
                None,
                8 * 1024 * 1024,
            )
        {
            self.changes = parse_status(&bytes);
            self.status_available = true;
        } else {
            self.changes.clear();
            self.status_available = false;
        }
    }

    pub fn count(&self) -> usize {
        self.changes.len()
    }

    fn modified(&self, path: &Path) -> Option<std::time::SystemTime> {
        self.root
            .join(path)
            .symlink_metadata()
            .ok()?
            .modified()
            .ok()
    }

    pub fn entries(&self) -> Vec<Entry> {
        if self.changed_only {
            let mut entries: Vec<_> = self
                .changes
                .iter()
                .map(|(path, status)| Entry {
                    path: path.clone(),
                    status: *status,
                    modified: self.modified(path),
                    depth: 0,
                    directory: false,
                })
                .collect();
            if self.recent {
                entries.sort_by_key(|e| std::cmp::Reverse(e.modified));
            }
            return entries;
        }
        let mut entries = vec![];
        let parent = self.cwd.strip_prefix(&self.root).unwrap_or(Path::new(""));
        self.directory(parent, 0, &mut entries);
        entries
    }

    fn directory(&self, parent: &Path, depth: usize, out: &mut Vec<Entry>) {
        if depth > 64 {
            return;
        }
        let mut children = BTreeMap::new();
        if let Ok(files) = fs::read_dir(self.root.join(parent)) {
            for file in files.flatten() {
                if file.file_name() == ".git" {
                    continue;
                }
                let path = parent.join(file.file_name());
                let directory = file.file_type().is_ok_and(|t| t.is_dir());
                children.insert(path, (directory, ' '));
            }
        }
        // Keep deleted paths navigable, including a completely removed directory.
        for (path, status) in self.changes.range(parent.to_owned()..) {
            if !path.starts_with(parent) {
                break;
            }
            let Ok(relative) = path.strip_prefix(parent) else {
                continue;
            };
            let Some(name) = relative.components().next() else {
                continue;
            };
            let child = parent.join(name);
            let folder = child != *path;
            let entry = children.entry(child).or_insert((folder, ' '));
            entry.1 = if folder { '•' } else { *status };
        }
        let mut children: Vec<_> = children
            .into_iter()
            .map(|(p, item)| {
                let time = self.modified(&p);
                (p, item, time)
            })
            .collect();
        children.sort_by_key(|(_, (dir, _), time)| {
            (
                !*dir,
                std::cmp::Reverse(if self.recent { *time } else { None }),
            )
        });
        for (path, (directory, status), modified) in children {
            out.push(Entry {
                path: path.clone(),
                directory,
                depth,
                modified,
                status,
            });
            if directory && self.expanded.contains(&path) {
                self.directory(&path, depth + 1, out);
            }
        }
    }

    pub fn preview(&self, entry: &Entry, diff: bool) -> String {
        if diff
            && self.git
            && entry.status != '?'
            && git(&self.root, &["rev-parse", "--verify", "HEAD"], None, 128).is_some()
        {
            return match git(
                &self.root,
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "HEAD",
                    "--",
                ],
                Some(&entry.path),
                PREVIEW_BYTES,
            ) {
                Some(bytes) if bytes.is_empty() => "No changes against HEAD".into(),
                Some(bytes) => display(&bytes),
                None => "Could not read diff".into(),
            };
        }
        let path = self.root.join(&entry.path);
        let Ok(meta) = path.symlink_metadata() else {
            return "File unavailable · press d for diff".into();
        };
        if !meta.is_file() {
            return "Not a regular file".into();
        }
        let mut bytes = vec![];
        if fs::File::open(&path)
            .and_then(|file| file.take(PREVIEW_BYTES as u64 + 1).read_to_end(&mut bytes))
            .is_err()
        {
            return "Could not read file".into();
        }
        let text = display(&bytes);
        // Before the first commit, the entire working file is new.
        if diff && !bytes.contains(&0) {
            text.lines().map(|s| format!("+{s}\n")).collect()
        } else {
            text
        }
    }
}

pub(in crate::components) fn display(bytes: &[u8]) -> String {
    let text = source_text(bytes);
    if text.contains('\t') {
        text.replace('\t', "    ")
    } else {
        text
    }
}

/// Keep tabs until diagnostic columns have been resolved in the source.
pub(in crate::components) fn source_text(bytes: &[u8]) -> String {
    if bytes.contains(&0) {
        return "Binary file".into();
    }
    let mut text = String::from_utf8_lossy(&bytes[..bytes.len().min(PREVIEW_BYTES)]).into_owned();
    text.retain(|c| matches!(c, '\n' | '\t') || !c.is_control());
    if bytes.len() > PREVIEW_BYTES {
        text.push_str("\n… preview truncated");
    }
    text
}

fn parse_status(bytes: &[u8]) -> BTreeMap<PathBuf, char> {
    bytes
        .split(|&b| b == 0)
        .filter_map(|record| {
            if record.len() < 4 || record[2] != b' ' {
                return None;
            }
            let status = if record[1] == b' ' {
                record[0]
            } else {
                record[1]
            };
            let path = PathBuf::from(OsStr::from_bytes(&record[3..]));
            if path
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
            {
                return None;
            }
            Some((path, char::from(status)))
        })
        .collect()
}

pub(in crate::components) fn git(
    root: &Path,
    args: &[&str],
    path: Option<&Path>,
    limit: usize,
) -> Option<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .args(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut bytes = vec![];
    let result = child
        .stdout
        .take()?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    if bytes.len() > limit || result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    result.ok()?;
    if bytes.len() > limit {
        return (args[0] == "diff").then_some(bytes);
    }
    status.success().then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_delimited_git_paths_preserve_whitespace_and_reject_traversal() {
        let changes = parse_status(b"M  a b\0 D src/old\nfile\0?? new\0?? ../skip\0");
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[Path::new("src/old\nfile")], 'D');
        assert_eq!(changes[Path::new("a b")], 'M');
    }
}
