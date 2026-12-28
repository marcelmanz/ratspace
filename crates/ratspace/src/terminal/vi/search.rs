//! Build a searchable view only on demand. One byte offset per physical row
//! maps regex results back to VT cells, including wide and combining glyphs.
use super::{Pos, Selection};
use crate::terminal::{
    links::{is_web_link, web_urls},
    selection::append_row,
};
use crossterm::event::{KeyCode::*, KeyEvent, KeyModifiers};
use fux_vt::Screen;
use regex::{Regex, RegexBuilder};

#[derive(Default)]
pub(in crate::terminal) struct Search {
    origin: Option<(Pos, usize)>,
    query: String,
    previous: String,
    reverse: bool,
    previous_reverse: bool,
    invalid: bool,
    index: Option<Index>,
    pub(in crate::terminal) highlight: Option<Selection>,
}

struct Index {
    text: String,
    rows: Vec<usize>,
}

impl Index {
    fn new(screen: &Screen) -> Self {
        let mut text = String::new();
        let mut rows = Vec::with_capacity(screen.rows().len());
        for row in screen.rows() {
            rows.push(text.len());
            let cols = if row.continues() {
                row.len()
            } else {
                row.stored_len()
            };
            append_row(&mut text, row, cols, |_, _| true);
            if !row.continues() {
                let start = *rows.last().unwrap();
                text.truncate(start + text[start..].trim_end_matches(' ').len());
                text.push('\n');
            }
        }
        Self { text, rows }
    }

    fn pos(&self, screen: &Screen, byte: usize) -> Pos {
        let y = self
            .rows
            .partition_point(|&start| start <= byte)
            .saturating_sub(1);
        let mut offset = self.rows[y];
        let row = screen.rows().nth(y).unwrap();
        let mut col = 0;
        for (x, cell) in row.cells().enumerate() {
            if cell.is_wide_continuation() {
                continue;
            }
            col = x as u16;
            offset += if cell.attributes().hidden() {
                1
            } else {
                cell.shown().len()
            };
            if offset > byte {
                break;
            }
        }
        (y, col)
    }

    fn byte(&self, screen: &Screen, pos: Pos) -> usize {
        let (y, x) = pos;
        let mut byte = self.rows[y];
        for cell in screen.rows().nth(y).unwrap().cells().take(x as usize) {
            if !cell.is_wide_continuation() {
                byte += if cell.attributes().hidden() {
                    1
                } else {
                    cell.shown().len()
                };
            }
        }
        let end = self.rows.get(y + 1).copied().unwrap_or(self.text.len());
        byte.min(self.text[..end].strip_suffix('\n').map_or(end, str::len))
    }

    /// Start with the logical line under the cursor. In particular a backwards
    /// search near the prompt should not enumerate every match in history.
    fn find(&self, pattern: &Regex, at: usize, reverse: bool) -> Option<(usize, usize)> {
        let start = self.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let end = self.text[at..]
            .find('\n')
            .map_or(self.text.len(), |i| at + i + 1);
        let matches = |line| {
            let base = self.text.substr_range(line).unwrap().start;
            pattern
                .find_iter(line)
                .filter(|m| !m.is_empty())
                .map(move |m| (base + m.start(), base + m.end()))
        };
        let current = &self.text[start..end];
        let before = self.text[..start].split_inclusive('\n');
        let after = self.text[end..].split_inclusive('\n');
        if reverse {
            matches(current)
                .filter(|m| m.0 < at)
                .last()
                .or_else(|| {
                    before
                        .rev()
                        .chain(after.rev())
                        .find_map(|line| matches(line).last())
                })
                .or_else(|| matches(current).last())
        } else {
            matches(current)
                .find(|m| m.0 > at)
                .or_else(|| after.chain(before).find_map(|line| matches(line).next()))
                .or_else(|| matches(current).next())
        }
    }

    fn span(&self, screen: &Screen, start: usize, end: usize) -> Selection {
        Selection {
            start: self.pos(screen, start),
            end: self.pos(screen, end - 1),
            block: false,
        }
    }
}

impl Search {
    pub(super) fn invalidate(&mut self, lost: usize, screen: &Screen) {
        self.index = None;
        if lost > 0
            || self
                .highlight
                .is_some_and(|s| s.end.0 >= screen.history_len())
        {
            self.highlight = None;
        }
        if let Some((origin, _)) = &mut self.origin {
            origin.0 = origin.0.saturating_sub(lost).min(screen.rows().len() - 1);
        }
    }

    pub(super) fn clear_highlight(&mut self) {
        self.highlight = None;
        self.invalid = false;
    }

    pub(super) fn title(&self, title: &mut String) {
        if self.editing() {
            title.push_str(if self.reverse { "  ?" } else { "  /" });
            title.push_str(&self.query);
            title.push('▏');
            if self.invalid {
                title.push_str("  Invalid pattern");
            } else if !self.query.is_empty() && self.highlight.is_none() {
                title.push_str("  No match");
            }
        }
    }

    pub(super) fn start(&mut self, reverse: bool, cursor: Pos, offset: usize) {
        self.origin = Some((cursor, offset));
        self.previous_reverse = self.reverse;
        self.reverse = reverse;
        self.previous = std::mem::take(&mut self.query);
        self.clear_highlight();
    }

    pub(super) fn editing(&self) -> bool {
        self.origin.is_some()
    }

    pub(super) fn insert(&mut self, text: &str, screen: &Screen, cursor: &mut Pos) {
        let remaining = 512usize.saturating_sub(self.query.chars().count());
        self.query
            .extend(text.chars().filter(|c| !c.is_control()).take(remaining));
        self.refresh(screen, cursor);
    }

    pub(super) fn key(
        &mut self,
        event: KeyEvent,
        screen: &Screen,
        cursor: &mut Pos,
        offset: &mut usize,
    ) {
        let ctrl = event.modifiers.contains(KeyModifiers::CONTROL);
        match event.code {
            Esc | Char('c') if ctrl || event.code == Esc => {
                (*cursor, *offset) = self.origin.take().unwrap();
                self.query = std::mem::take(&mut self.previous);
                self.reverse = self.previous_reverse;
                self.clear_highlight();
                return;
            }
            Enter => {
                if self.query.is_empty() {
                    self.query.clone_from(&self.previous);
                    self.refresh(screen, cursor);
                }
                if !self.invalid {
                    self.origin = None;
                }
                return;
            }
            Backspace => {
                self.query.pop();
            }
            Char('u') if ctrl => self.query.clear(),
            Char('w') if ctrl => {
                let left = self
                    .query
                    .trim_end()
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map_or(0, |(i, c)| i + c.len_utf8());
                self.query.truncate(left);
            }
            Up => self.query.clone_from(&self.previous),
            Char(c) if !ctrl && !c.is_control() && self.query.chars().count() < 512 => {
                self.query.push(c)
            }
            _ => return,
        }
        self.refresh(screen, cursor);
    }

    fn refresh(&mut self, screen: &Screen, cursor: &mut Pos) {
        *cursor = self.origin.unwrap().0;
        self.next(screen, cursor, false);
    }

    pub(super) fn next(&mut self, screen: &Screen, cursor: &mut Pos, opposite: bool) {
        self.clear_highlight();
        if self.query.is_empty() {
            return;
        }
        let Ok(pattern) = RegexBuilder::new(&self.query)
            .multi_line(true)
            .case_insensitive(!self.query.chars().any(char::is_uppercase))
            .size_limit(1024 * 1024)
            .build()
        else {
            self.invalid = true;
            return;
        };
        let index = self.index.get_or_insert_with(|| Index::new(screen));
        let at = index.byte(screen, *cursor);
        if let Some((start, end)) = index.find(&pattern, at, self.reverse ^ opposite) {
            let span = index.span(screen, start, end);
            *cursor = span.start;
            self.highlight = Some(span);
        }
    }

    pub(super) fn link(&mut self, screen: &Screen, cursor: Pos) -> Option<String> {
        let row = screen.rows().nth(cursor.0)?;
        if let Some(link) = row.link(cursor.1 as usize) {
            return (is_web_link(link) && !row.cell(cursor.1 as usize)?.attributes().hidden())
                .then(|| link.uri().to_owned());
        }
        let index = self.index.get_or_insert_with(|| Index::new(screen));
        let at = index.byte(screen, cursor);
        web_urls(&index.text)
            .find(|(start, uri)| (*start..*start + uri.len()).contains(&at))
            .map(|(_, uri)| uri.to_owned())
    }

    pub(super) fn jump_link(&mut self, screen: &Screen, cursor: &mut Pos, reverse: bool) -> bool {
        let index = self.index.get_or_insert_with(|| Index::new(screen));
        let mut nearest = None;
        let mut consider = |span: Selection| {
            let rank = |p: Pos| {
                if reverse {
                    (p < *cursor, p)
                } else {
                    (p > *cursor, (usize::MAX - p.0, u16::MAX - p.1))
                }
            };
            if nearest.is_none_or(|old: Selection| rank(span.start) > rank(old.start)) {
                nearest = Some(span);
            }
        };
        for (start, uri) in web_urls(&index.text) {
            consider(index.span(screen, start, start + uri.len()));
        }
        let mut last = None;
        for (y, row) in screen.rows().enumerate() {
            if row.has_links() {
                for (x, cell) in row.cells().enumerate() {
                    let link = row
                        .link(x)
                        .filter(|l| !cell.attributes().hidden() && is_web_link(l));
                    let key = link.map(|link| link.key());
                    if key.is_some() && key != last {
                        let p = (y, x as u16);
                        consider(Selection {
                            start: p,
                            end: p,
                            block: false,
                        });
                    }
                    last = key;
                }
            }
            if !row.continues() {
                last = None;
            }
        }
        if let Some(span) = nearest {
            self.highlight = Some(span);
            *cursor = span.start;
        }
        nearest.is_some()
    }
}
