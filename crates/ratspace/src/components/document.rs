//! Live, read-only rendering. Never execute project code or shell out to a pager.
pub(super) mod markdown;

use super::{
    explorer::project::{PREVIEW_BYTES, display, source_text},
    monitor::{BLUE, GREEN, MUTED, PANEL, TEXT},
};
use crate::terminal::links::FilePosition;
use ratspace_component::prelude::*;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

impl Preview {
    pub(super) fn new(path: PathBuf) -> Self {
        Self::at(path, None)
    }

    pub(super) fn at(path: PathBuf, position: Option<FilePosition>) -> Self {
        let mut view = Self {
            position,
            jump: position.is_some(),
            fallback: path.clone(),
            path,
            ..Self::default()
        };
        view.read_file();
        view
    }

    pub(super) fn selected(&self) -> Option<&Path> {
        self.patch
            .is_none()
            .then_some(self.path.as_path())
            .filter(|p| p.is_absolute())
    }

    pub(super) fn empty(&self) -> bool {
        self.path.as_os_str().is_empty()
    }
}

#[derive(Clone, PartialEq)]
enum Content {
    Path(PathBuf),
    Patch(String),
}

#[derive(Default)]
pub(super) struct Preview {
    path: PathBuf,
    inline_name: Option<String>,
    fallback: PathBuf,
    position: Option<FilePosition>,
    jump: bool,
    column_offset: usize,
    inputs: Vec<(String, Option<Content>)>,
    patch: Option<String>,
    image: Option<super::images::Image>,
    pub(super) lines: Vec<Line<'static>>,
    offset: usize,
    horizontal: u16,
    height: usize,
    width: u16,
    // Only tables need another layout pass when the pane width changes.
    table_source: Option<String>,
    stamp: Option<(u64, u64, i64, i64)>,
}

fn read(path: &Path, source: bool) -> anyhow::Result<String> {
    let file = super::images::regular(path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "Not a regular file");
    let mut bytes = Vec::new();
    file.take(PREVIEW_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if source {
        return Ok(source_text(&bytes));
    }
    if bytes.len() <= PREVIEW_BYTES
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
    {
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    Ok(display(&bytes))
}

const MAX_LINES: usize = 10_000;

fn limited(lines: impl Iterator<Item = Line<'static>>) -> Vec<Line<'static>> {
    let mut lines: Vec<_> = lines.take(MAX_LINES + 1).collect();
    if let Some(last) = lines.get_mut(MAX_LINES) {
        *last = Line::from("… preview truncated").fg(MUTED);
    }
    lines
}

impl Preview {
    fn format(&mut self, text: String) -> Vec<Line<'static>> {
        // Diagnostic coordinates refer to the raw source, before Markdown
        // rendering or JSON pretty-printing can change line numbers.
        if let Some(position) = self.position {
            let expand = |text: &str| text.replace('\t', "    ");
            return limited(text.lines().enumerate().map(|(index, line)| {
                if index + 1 != position.line {
                    return Line::from(expand(line));
                }
                let Some((start, ch)) = position
                    .column
                    .and_then(|n| line.char_indices().nth(n.saturating_sub(1)))
                else {
                    return Line::from(expand(line)).yellow().bold();
                };
                let end = start + ch.len_utf8();
                let prefix = Span::raw(expand(&line[..start]));
                self.column_offset = prefix.width();
                Line::from(vec![
                    prefix,
                    expand(&line[start..end]).reversed(),
                    Span::raw(expand(&line[end..])),
                ])
                .yellow()
                .bold()
            }));
        }
        let ext = self
            .path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") {
            let has_table = text.contains('|');
            let lines = if has_table && self.width == 0 {
                // Wait for the first frame to supply the available table width.
                Vec::new()
            } else {
                markdown::render(&text, self.width)
            };
            self.table_source = has_table.then_some(text);
            lines
        } else {
            limited(text.lines().map(|line| Line::from(line.to_owned())))
        }
    }

    fn follow(&mut self, inputs: Vec<(String, Option<Content>)>) {
        if inputs == self.inputs {
            return;
        }
        let changed = inputs
            .iter()
            .rev()
            .find(|input| !self.inputs.contains(input) && input.1.is_some());
        let next = changed
            .or_else(|| {
                inputs.iter().find(|(_, p)| match p {
                    Some(Content::Path(path)) => self.patch.is_none() && path == &self.path,
                    Some(Content::Patch(patch)) => Some(patch) == self.patch.as_ref(),
                    None => false,
                })
            })
            .or_else(|| inputs.iter().rev().find(|(_, p)| p.is_some()));
        let (path, patch) = match next {
            Some((_, Some(Content::Path(path)))) => (path.clone(), None),
            Some((_, Some(Content::Patch(text)))) => {
                (PathBuf::from("Changes.diff"), Some(text.clone()))
            }
            _ if inputs.is_empty() => (self.fallback.clone(), None),
            _ => (PathBuf::new(), None),
        };
        self.inputs = inputs;
        if path != self.path || patch != self.patch {
            self.position = None;
            self.jump = false;
            self.path = path;
            self.patch = patch;
            self.image = None;
            self.stamp = None;
            self.lines.clear();
            self.offset = 0;
            self.horizontal = 0;
        }
    }

    fn refresh(&mut self) -> bool {
        if let Ok(inputs) = workspace::inputs() {
            let paths = inputs
                .into_iter()
                .filter_map(|input| {
                    let get = |key: &str| {
                        input
                            .state
                            .get(key)
                            .or_else(|| input.data.get(key))
                            .and_then(|v| v.as_str())
                    };
                    let path = |value: &str| {
                        (input.remote.is_none() && Path::new(value).is_absolute())
                            .then(|| Content::Path(value.into()))
                    };
                    let content = get("screenshot")
                        .and_then(path)
                        .or_else(|| {
                            get("diff")
                                .filter(|s| !s.is_empty())
                                .map(|s| Content::Patch(s.to_owned()))
                        })
                        .or_else(|| get("file").and_then(path));
                    if content.is_none()
                        && ["file", "diff", "screenshot"]
                            .iter()
                            .all(|key| get(key).is_none())
                    {
                        return None;
                    }
                    Some((input.id, content))
                })
                .collect();
            self.follow(paths);
        }
        self.read_file()
    }

    fn read_file(&mut self) -> bool {
        // The current selection can change even when two files have identical text.
        if self.stamp.is_none() && self.lines.is_empty() {
            let name = self
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .replace(char::is_control, "");
            let mut title = format!(" ‹ {name}");
            if let Some(position) = self.position {
                title.push_str(&format!(":{}", position.line));
                if let Some(column) = position.column {
                    title.push_str(&format!(":{column}"));
                }
            }
            self.inline_name = Some(title);
        }
        if let Some(patch) = &self.patch {
            if !self.lines.is_empty() {
                return false;
            }
            self.table_source = None;
            self.lines = super::images::patch_lines(patch);
            return true;
        }
        use std::os::unix::fs::MetadataExt;
        let stamp = fs::symlink_metadata(&self.path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| (m.ino(), m.len(), m.ctime(), m.ctime_nsec()));
        if self.stamp == stamp && (stamp.is_some() || !self.lines.is_empty()) {
            return false;
        }
        self.stamp = stamp;
        self.table_source = None;
        self.image = None;
        self.lines = if stamp.is_none() {
            vec![
                Line::from(if self.path.as_os_str().is_empty() {
                    "Select a file in Explorer"
                } else {
                    "Waiting for a regular file…"
                })
                .fg(MUTED),
            ]
        } else {
            if self.path.extension().is_some_and(|s| {
                matches!(
                    s.to_string_lossy().to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp"
                )
            }) {
                match super::images::decode(&self.path) {
                    Ok(image) => {
                        self.image = Some(super::images::prepare(&image, None));
                        vec![]
                    }
                    Err(e) => vec![Line::from(e.to_string()).fg(MUTED)],
                }
            } else {
                match read(&self.path, self.position.is_some()) {
                    Ok(text) if text.is_empty() => vec![Line::from("Empty file").fg(MUTED)],
                    Ok(text) => self.format(text),
                    Err(error) => vec![Line::from(error.to_string()).fg(MUTED)],
                }
            }
        };
        true
    }

    fn end(&self) -> usize {
        self.lines.len().saturating_sub(self.height.max(1))
    }
}

impl Component for Preview {
    fn ports(&self) -> Ports {
        Ports::new()
            .input(super::FILE)
            .input(super::SCREENSHOT)
            .input(super::DIFF)
            .input(super::REFRESH)
    }

    fn message(&mut self, message: &PortMessage) -> bool {
        if let Ok(Some(())) = super::REFRESH.read(message) {
            self.stamp = None;
            self.lines.clear();
        }
        self.refresh()
    }

    fn disconnected(&mut self, _: &str) -> bool {
        self.refresh()
    }

    fn tick(&mut self) -> bool {
        self.refresh()
    }

    fn event(&mut self, event: Event) -> bool {
        let key = match event {
            Event::Key(key) => key.code,
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => KeyCode::Up,
                MouseEventKind::ScrollDown => KeyCode::Down,
                _ => return false,
            },
            Event::FocusGained => return self.refresh(),
            _ => return false,
        };
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.offset = self.offset.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.offset = (self.offset + 1).min(self.end()),
            KeyCode::PageUp => self.offset = self.offset.saturating_sub(self.height),
            KeyCode::PageDown => self.offset = (self.offset + self.height).min(self.end()),
            KeyCode::Left | KeyCode::Char('h') => {
                self.horizontal = self.horizontal.saturating_sub(4)
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.horizontal = self.horizontal.saturating_add(4)
            }
            KeyCode::Home => {
                self.offset = 0;
                self.horizontal = 0;
            }
            KeyCode::End => self.offset = self.end(),
            KeyCode::Char('r') => {
                self.horizontal = 0;
                self.stamp = None;
                self.lines.clear();
                return self.refresh();
            }
            _ => return false,
        }
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        if area.is_empty() {
            return;
        }
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let mut body = area.inner(Margin {
            horizontal: 1,
            vertical: 0,
        });
        if let Some(name) = &self.inline_name {
            Line::from(name.as_str()).fg(BLUE).render(body, buf);
            body.y += 1;
            body.height = body.height.saturating_sub(1);
        }
        if let Some(image) = &self.image {
            super::images::draw(image, body);
            return;
        }
        if self.width != body.width && body.width != 0 {
            self.width = body.width;
            if let Some(source) = &self.table_source {
                self.lines = markdown::render(source, self.width);
            }
        }
        self.height = body.height as usize;
        if self.jump
            && !body.is_empty()
            && let Some(position) = self.position
        {
            self.jump = false;
            let index = position.line.saturating_sub(1);
            self.offset = index.saturating_sub(self.height / 2);
            if self.column_offset >= usize::from(body.width) {
                self.horizontal = self
                    .column_offset
                    .saturating_sub(usize::from(body.width / 2))
                    .min(u16::MAX as usize) as u16;
            }
        }
        self.offset = self.offset.min(self.end());
        super::scrollbar(
            buf,
            Rect {
                width: area.width,
                x: area.x,
                ..body
            },
            self.lines.len(),
            self.height,
            self.offset,
        );
        for (i, (line, row)) in self
            .lines
            .iter()
            .skip(self.offset)
            .zip(body.rows())
            .enumerate()
        {
            if self.position.is_some_and(|p| p.line == self.offset + i + 1) && row.x > 0 {
                buf[(row.x - 1, row.y)]
                    .set_symbol("›")
                    .set_fg(Color::Yellow);
            }
            if self.horizontal == 0 {
                line.render(row, buf);
            } else {
                Paragraph::new(line.clone())
                    .scroll((0, self.horizontal))
                    .render(row, buf);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_coordinates_use_raw_lines_and_source_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        fs::write(&path, "# Title\n\n\t界POINT\n").unwrap();
        let mut view = Preview::at(
            path,
            Some(FilePosition {
                line: 3,
                column: Some(3),
            }),
        );
        assert_eq!(view.lines[0].to_string(), "# Title");
        assert_eq!(view.lines[2].spans[1].content, "P");
        assert_eq!(view.column_offset, 6);
        view.render(&mut Buffer::empty(Rect::new(0, 0, 8, 2)));
        assert_eq!(view.offset, 2);
        assert!(view.horizontal > 0);
    }

    #[test]
    fn inline_styles_are_preserved_and_plain_text_is_literal() {
        let mut preview = Preview {
            path: "guide.MD".into(),
            ..Default::default()
        };
        let lines = preview.format("**Build** with `cargo`".into());
        assert_eq!(lines[0].to_string(), "Build with cargo");
        assert!(lines[0].spans.iter().any(
            |span| span.content == "Build" && span.style.add_modifier.contains(Modifier::BOLD)
        ));
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.content == "cargo" && span.style.fg == Some(GREEN))
        );
        preview.path = "guide.txt".into();
        assert_eq!(
            preview.format("**Build**".into())[0].to_string(),
            "**Build**"
        );
    }

    #[test]
    fn follows_the_last_changed_selection_and_resets_scroll() {
        let mut p = Preview {
            offset: 32,
            horizontal: 2,
            ..Default::default()
        };
        let a = ("pane-1".into(), Some(Content::Path("/a".into())));
        let b = ("pane-2".into(), Some(Content::Path("/b".into())));
        p.follow(vec![a.clone(), b.clone()]);
        assert_eq!(p.path, Path::new("/b"));
        assert_eq!((p.offset, p.horizontal), (0, 0));
        p.follow(vec![
            ("pane-1".into(), Some(Content::Path("/c".into()))),
            b.clone(),
        ]);
        assert_eq!(p.path, Path::new("/c"));
        p.follow(vec![b]);
        assert_eq!(p.path, Path::new("/b"));
    }

    #[test]
    fn code_blocks_preserve_literal_checklists() {
        let lines = markdown::render("~~~text\n- [x] Literal\n~~~", 40);
        assert!(lines.iter().any(|l| l.to_string() == "- [x] Literal"));
    }

    #[test]
    fn tables_reflow_on_resize_without_a_file_change() {
        let mut preview = Preview {
            path: "guide.markdown".into(),
            ..Default::default()
        };
        preview.lines = preview
            .format("| Job | Status |\n| --- | --- |\n| Build | Waiting for approval |".into());
        preview.render(&mut Buffer::empty(Rect::new(0, 0, 24, 20)));
        assert!(preview.lines.iter().all(|l| l.width() <= 22));
        let height = preview.lines.len();
        preview.render(&mut Buffer::empty(Rect::new(0, 0, 60, 20)));
        assert!(preview.lines.len() < height);
        assert!(
            preview
                .lines
                .iter()
                .any(|l| l.to_string().contains("Waiting for approval"))
        );
    }

    #[test]
    fn previews_changes_and_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.md");
        let mut p = Preview {
            path: path.clone(),
            ..Default::default()
        };
        assert!(p.refresh());
        fs::write(&path, "# Ready\n- [x] Tests").unwrap();
        assert!(p.refresh());
        assert_eq!(p.lines[0].to_string(), "Ready");
        assert_eq!(p.lines.last().unwrap().to_string(), "✓ Tests");
        assert!(!p.refresh());
        fs::remove_file(path).unwrap();
        assert!(p.refresh());
        assert!(p.stamp.is_none());
    }
}
