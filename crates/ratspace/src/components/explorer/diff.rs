//! A live review of the working tree, sharing Explorer's Git scan, file list and renderer.
use super::{Explorer, Project};
use crate::components::{FILE, REFRESH};
use ratspace_component::prelude::*;
use std::path::{Path, PathBuf};

pub(in crate::components) struct Diff {
    browser: Explorer,
    list: bool,
    stamp: Option<(std::time::SystemTime, u64)>,
    counts: (usize, usize),
}

impl Diff {
    pub(in crate::components) fn patch(&self) -> String {
        let mut patch = String::new();
        if let Some(view) = &self.browser.preview {
            for line in &view.lines {
                if !patch.is_empty() {
                    patch.push('\n');
                }
                patch.push_str(&line[..line.floor_char_boundary(4100 - patch.len())]);
                if patch.len() >= 4096 {
                    break;
                }
            }
        }
        patch
    }

    pub(in crate::components) fn clear_selection(&mut self) {
        self.browser.published = None;
    }

    pub(in crate::components) fn new(cwd: &Path) -> Self {
        let _ = workspace::set_title(&cwd.to_string_lossy());
        let mut project = Project::new(cwd);
        project.changed_only = true;
        let mut diff = Self {
            browser: Explorer::new(project),
            list: false,
            stamp: None,
            counts: (0, 0),
        };
        diff.review(0);
        diff
    }

    fn review(&mut self, index: usize) {
        let browser = &mut self.browser;
        browser.document = None;
        browser.preview = None;
        browser.open(index, true);
        self.list = browser.preview.is_none() && !browser.tree.entries.is_empty();
        browser.reveal();
        self.stamp = self.file_stamp();
        self.count_lines();
    }

    fn file_stamp(&self) -> Option<(std::time::SystemTime, u64)> {
        let b = &self.browser;
        let path = b
            .project
            .root
            .join(&b.tree.entries.get(b.tree.cursor)?.path);
        let meta = path.symlink_metadata().ok()?;
        Some((meta.modified().ok()?, meta.len()))
    }

    fn count_lines(&mut self) {
        self.counts = (0, 0);
        if let Some(view) = &self.browser.preview {
            for line in &view.lines {
                if line.starts_with('+') && !line.starts_with("+++ ") {
                    self.counts.0 += 1
                }
                if line.starts_with('-') && !line.starts_with("--- ") {
                    self.counts.1 += 1
                }
            }
        }
    }

    fn refresh(&mut self) -> bool {
        if let Ok(inputs) = workspace::inputs()
            && let Some(cwd) = inputs.into_iter().find_map(|i| i.cwd)
            && cwd != self.browser.project.cwd
            && cwd.is_dir()
        {
            *self = Self::new(&cwd);
            return true;
        }
        let browser = &mut self.browser;
        let changed = browser.refresh(false);
        if self.list {
            return changed;
        }
        if changed {
            let cursor = browser.tree.cursor;
            self.review(cursor);
            return true;
        }
        // Git status remains M across successive edits. Keep the viewport
        // anchored even as the agent writes new hunks to the same file.
        let stamp = self.file_stamp();
        if self.stamp == stamp {
            return false;
        }
        self.stamp = stamp;
        let browser = &mut self.browser;
        let Some(view) = &mut browser.preview else {
            return false;
        };
        let text = browser
            .project
            .preview(&browser.tree.entries[browser.tree.cursor], true);
        if text.lines().eq(view.lines.iter().map(String::as_str)) {
            return false;
        }
        view.lines = text.lines().map(str::to_owned).collect();
        self.count_lines();
        true
    }
}

impl Component for Diff {
    fn snapshot_config(&self) -> serde_json::Value {
        serde_json::json!({"list": self.list, "tree": self.browser.snapshot_config()})
    }

    fn restore_config(&mut self, config: &serde_json::Value) {
        self.browser.preview = None;
        self.browser.restore_config(&config["tree"]);
        self.list = config["list"] == true;
        if !self.list {
            self.review(self.browser.tree.cursor);
        }
    }

    fn ports(&self) -> Ports {
        Ports::new().input(FILE).input(REFRESH).output(FILE)
    }

    fn message(&mut self, msg: &PortMessage) -> bool {
        if let Ok(Some(path)) = FILE.read(msg) {
            let path = PathBuf::from(path);
            if let Some(i) = self
                .browser
                .tree
                .entries
                .iter()
                .position(|entry| self.browser.project.root.join(&entry.path) == path)
            {
                self.review(i);
                return true;
            }
        }
        matches!(REFRESH.read(msg), Ok(Some(()))) && self.refresh()
    }

    fn tick(&mut self) -> bool {
        self.refresh()
    }

    fn event(&mut self, event: Event) -> bool {
        if let Event::Key(key) = &event {
            let n = self.browser.tree.entries.len();
            match key.code {
                KeyCode::Char('r') => {
                    self.stamp = None;
                    return self.refresh();
                }
                KeyCode::Char('c') => {
                    if self.list {
                        self.browser.filter();
                    }
                    self.browser.document = None;
                    self.browser.preview = None;
                    self.list = true;
                    self.browser.reveal();
                    return true;
                }
                KeyCode::Char('d') if n > 0 => {
                    self.review(self.browser.tree.cursor);
                    self.list = self.browser.preview.is_none();
                    return true;
                }
                KeyCode::Char(']' | '[') if n > 0 => {
                    let step = if key.code == KeyCode::Char(']') {
                        1
                    } else {
                        n - 1
                    };
                    self.review((self.browser.tree.cursor + step) % n);
                    return true;
                }
                _ => {}
            }
        }
        if matches!(event, Event::FocusGained) {
            return self.refresh();
        }
        let was_list = self.list;
        let changed = self.browser.event(event);
        if was_list && self.browser.preview.is_some() {
            self.count_lines();
            self.stamp = self.file_stamp();
        }
        self.list = self.browser.preview.is_none() && !self.browser.tree.entries.is_empty();
        changed
    }

    fn render(&mut self, buf: &mut Buffer) {
        self.browser.render(buf);
        let area = buf.area;
        if self.browser.preview.is_some() && area.height > 1 {
            let (plus, minus) = self.counts;
            let row = Rect::new(0, area.height - 1, area.width, 1);
            widgets::Clear.render(row, buf);
            buf.set_style(row, Style::default().bg(super::PANEL));
            Line::from(vec![
                format!(
                    " {}/{}  ",
                    self.browser.tree.cursor + 1,
                    self.browser.tree.entries.len()
                )
                .fg(super::BLUE),
                format!("+{plus} ").fg(super::GREEN),
                format!("-{minus}").fg(super::RED),
                "   [ ] files   c tree   d diff".fg(super::MUTED),
            ])
            .render(row, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_new_files_and_updates_when_status_stays_the_same() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            std::process::Command::new("git")
                .current_dir(dir.path())
                .args(["init", "-q"])
                .status()
                .unwrap()
                .success()
        );
        let path = dir.path().join("page.rs");
        std::fs::write(&path, "first").unwrap();
        let mut diff = Diff::new(dir.path());
        assert_eq!(diff.browser.preview.as_ref().unwrap().lines, ["+first"]);
        assert!(diff.event(Event::Key(KeyCode::Char('c').into())));
        assert!(diff.list && diff.browser.preview.is_none());
        assert!(diff.event(Event::Key(KeyCode::Char('d').into())));
        assert!(!diff.list && diff.browser.preview.is_some());
        std::fs::write(&path, "second").unwrap();
        assert!(diff.refresh());
        assert_eq!(diff.browser.preview.as_ref().unwrap().lines, ["+second"]);
        std::fs::remove_file(path).unwrap();
        assert!(diff.refresh());
        assert!(diff.browser.preview.is_none());
    }
}
