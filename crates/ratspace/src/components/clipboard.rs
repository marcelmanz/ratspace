//! Clipboard history menu, loaded once when it opens.
use super::monitor::{BLUE, MUTED, PANEL, SELECTED, TEXT};
use crossterm::event::KeyEventKind;
use ratspace_component::prelude::*;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Entry {
    id: String,
    text: String,
    #[serde(skip)]
    searchable: String,
}

#[derive(Default)]
struct Clipboard {
    entries: Vec<Entry>,
    matches: Vec<usize>,
    query: String,
    selected: usize,
    offset: usize,
    visible: usize,
    error: Option<String>,
}

fn load_entries() -> anyhow::Result<Vec<Entry>> {
    let entries = workspace::call("clipboard.list", &json!({}))?;
    Ok(serde_json::from_value(entries)?)
}

fn missing_from_history(id: &str) -> bool {
    let Ok(entries) = load_entries() else {
        return false;
    };
    entries.iter().all(|entry| entry.id != id)
}

pub(super) fn run() -> anyhow::Result<()> {
    ratspace_component::run(Clipboard::new(load_entries()?))?;
    Ok(())
}

fn one_line(text: &str) -> String {
    let printable = text.replace(|c: char| c.is_control() && !c.is_whitespace(), "");
    printable.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Clipboard {
    fn new(mut entries: Vec<Entry>) -> Self {
        for entry in &mut entries {
            entry.text = one_line(&entry.text);
            entry.searchable = entry.text.to_lowercase();
        }
        Self {
            matches: (0..entries.len()).collect(),
            entries,
            ..Default::default()
        }
    }

    fn refilter(&mut self) {
        let words: Vec<_> = self.query.split_whitespace().collect();
        self.matches.clear();
        for (index, entry) in self.entries.iter().enumerate() {
            if words.iter().all(|word| entry.searchable.contains(*word)) {
                self.matches.push(index);
            }
        }
    }

    fn choices(&self) -> impl Iterator<Item = &Entry> {
        self.matches.iter().map(|&index| &self.entries[index])
    }

    fn choose(&mut self) {
        let Some(entry) = self.choices().nth(self.selected) else {
            return;
        };
        match workspace::call("clipboard.select", &json!({"id": entry.id})) {
            Ok(_) => std::process::exit(0),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn delete(&mut self) {
        let Some(entry) = self.choices().nth(self.selected) else {
            return;
        };
        let id = entry.id.clone();
        match workspace::call("clipboard.delete", &json!({"id": id})) {
            Ok(_) => self.remove(&id),
            Err(_) if missing_from_history(&id) => self.remove(&id),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn remove(&mut self, id: &str) {
        self.entries.retain(|entry| entry.id != id);
        self.refilter();
        let count = self.matches.len();
        self.selected = self.selected.min(count.saturating_sub(1));
        self.offset = self.offset.min(count.saturating_sub(self.visible));
    }

    fn render_entries(&mut self, area: Rect, buf: &mut Buffer) {
        self.visible = usize::from(area.height);
        self.offset = self
            .offset
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(self.visible));
        let entries = self.choices().enumerate().skip(self.offset);

        for (line, (index, entry)) in area.rows().zip(entries) {
            let (color, background) = if index == self.selected {
                (BLUE, SELECTED)
            } else {
                (TEXT, PANEL)
            };

            Line::from(format!(" {}", entry.text))
                .fg(color)
                .bg(background)
                .render(line, buf);
        }
    }
}

impl Component for Clipboard {
    fn render(&mut self, buf: &mut Buffer) {
        buf.set_style(buf.area, Style::default().bg(PANEL).fg(TEXT));
        let [search, list, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(buf.area);

        Line::from(format!(" {}▏", self.query))
            .fg(BLUE)
            .render(search, buf);

        self.render_entries(list, buf);

        if self.matches.is_empty() {
            let message = if self.entries.is_empty() {
                " Nothing copied yet"
            } else {
                " No matches"
            };

            Line::from(message).fg(MUTED).render(list, buf);
        }

        Line::from(
            self.error
                .as_deref()
                .unwrap_or(" Type to filter   ↵ Copy   Del Delete   Esc Cancel"),
        )
        .fg(MUTED)
        .render(footer, buf);
    }

    fn event(&mut self, event: Event) -> bool {
        if let Event::Key(key) = &event {
            match key.kind {
                KeyEventKind::Release => return false,
                KeyEventKind::Repeat if key.code == KeyCode::Delete => return false,
                _ => {}
            }
        }
        let last = self.matches.len().saturating_sub(1);
        self.error = None;
        match event {
            Event::Key(key) => match key.code {
                KeyCode::Esc => std::process::exit(0),
                KeyCode::Up => self.selected = self.selected.saturating_sub(1),
                KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1).min(last),
                KeyCode::Enter => self.choose(),
                KeyCode::Delete => self.delete(),
                KeyCode::Backspace => {
                    self.query.pop();
                    self.refilter();
                    self.selected = 0;
                }
                KeyCode::Char(c) if self.query.len() < 96 => {
                    self.query.extend(c.to_lowercase());
                    self.refilter();
                    self.selected = 0;
                }
                _ => return false,
            },
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::Down(MouseButton::Left)
                    if (1..=self.visible).contains(&usize::from(mouse.row)) =>
                {
                    self.selected = self.offset + usize::from(mouse.row) - 1;
                    self.choose();
                    self.selected = self.selected.min(last);
                }
                MouseEventKind::ScrollUp => self.selected = self.selected.saturating_sub(1),
                MouseEventKind::ScrollDown => self.selected = (self.selected + 1).min(last),
                _ => return false,
            },
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu<const N: usize>(texts: [&str; N]) -> Clipboard {
        Clipboard::new(
            texts
                .map(|text| Entry {
                    id: text.into(),
                    text: text.into(),
                    searchable: String::new(),
                })
                .into(),
        )
    }

    fn press(menu: &mut Clipboard, code: KeyCode) {
        assert!(menu.event(Event::Key(code.into())));
    }

    fn rendered(menu: &mut Clipboard, width: u16, height: u16) -> Vec<String> {
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
        menu.render(&mut buffer);
        buffer
            .content
            .chunks(usize::from(width).max(1))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .map(|row| row.trim_end().to_owned())
            .collect()
    }

    #[test]
    fn one_line_collapses_whitespace_and_removes_control_characters() {
        assert_eq!(
            one_line("  fn main() {\r\n\trun();\n}\n"),
            "fn main() { run(); }"
        );
        assert_eq!(one_line("a\0b \u{1b} c\u{7f}"), "ab c");
        assert_eq!(one_line("\u{1b}\0"), "");
    }

    #[test]
    fn selected_entry_stays_visible_between_the_query_and_footer() {
        let mut menu = menu(["one", "two", "three", "four"]);
        let footer = " Type to filter";
        assert_eq!(rendered(&mut menu, 16, 4), [" ▏", " one", " two", footer]);
        menu.selected = 3;
        assert_eq!(
            rendered(&mut menu, 16, 4),
            [" ▏", " three", " four", footer]
        );
        menu.selected = 2;
        assert_eq!(
            rendered(&mut menu, 16, 4),
            [" ▏", " three", " four", footer]
        );
        for (width, height) in [(0, 0), (1, 1), (16, 2), (1, 3)] {
            rendered(&mut menu, width, height);
        }
    }
    #[test]
    fn typing_filters_without_case_and_keeps_the_newest_first() {
        let mut menu = menu(["Cargo test", "git log", "cargo build"]);
        press(&mut menu, KeyCode::Down);
        for c in "CARGO".chars() {
            press(&mut menu, KeyCode::Char(c));
        }
        let found: Vec<_> = menu.choices().map(|entry| entry.text.as_str()).collect();
        assert_eq!(found, ["Cargo test", "cargo build"]);
        assert_eq!(menu.selected, 0);
        press(&mut menu, KeyCode::Char('x'));
        assert_eq!(menu.choices().count(), 0);
        press(&mut menu, KeyCode::Down);
        assert_eq!(menu.selected, 0);
        press(&mut menu, KeyCode::Backspace);
        assert_eq!(menu.choices().count(), 2);
    }

    #[test]
    fn filter_matches_every_word_in_any_order() {
        let mut menu = menu(["cargo build --release", "cargo test", "Build the cargo"]);
        for c in " build  cargo ".chars() {
            press(&mut menu, KeyCode::Char(c));
        }
        let found: Vec<_> = menu.choices().map(|entry| entry.text.as_str()).collect();
        assert_eq!(found, ["cargo build --release", "Build the cargo"]);
    }

    #[test]
    fn keys_wheel_and_clicks_stay_on_the_entries() {
        let mut menu = menu(["one", "two", "three"]);
        rendered(&mut menu, 16, 8);
        let mouse = |kind, row| {
            Event::Mouse(MouseEvent {
                kind,
                column: 0,
                row,
                modifiers: KeyModifiers::NONE,
            })
        };
        let click = MouseEventKind::Down(MouseButton::Left);
        press(&mut menu, KeyCode::Up);
        assert_eq!(menu.selected, 0);
        for _ in 0..4 {
            press(&mut menu, KeyCode::Down);
        }
        assert_eq!(menu.selected, 2);
        assert!(menu.event(mouse(MouseEventKind::ScrollUp, 1)));
        assert_eq!(menu.selected, 1);
        assert!(menu.event(mouse(click, 1)));
        assert_eq!(menu.selected, 0);
        assert!(menu.event(mouse(click, 5)));
        assert_eq!(menu.selected, 2);
        for row in [0, 7] {
            assert!(!menu.event(mouse(click, row)));
        }
    }

    #[test]
    fn removing_entries_keeps_the_filter_and_fills_the_list() {
        let mut menu = menu(["a1", "b", "a2", "a3", "a4"]);
        press(&mut menu, KeyCode::Char('a'));
        menu.selected = 3;
        let footer = " Type to filter";
        assert_eq!(rendered(&mut menu, 16, 4), [" a▏", " a3", " a4", footer]);
        menu.remove("a4");
        assert_eq!(menu.selected, 2);
        assert_eq!(rendered(&mut menu, 16, 4), [" a▏", " a2", " a3", footer]);
        menu.selected = 0;
        menu.remove("a1");
        assert_eq!(menu.selected, 0);
        assert_eq!(rendered(&mut menu, 16, 4), [" a▏", " a2", " a3", footer]);
        menu.remove("a2");
        menu.remove("a3");
        assert_eq!(
            rendered(&mut menu, 16, 4),
            [" a▏", " No matches", "", footer]
        );
        assert_eq!(menu.entries.len(), 1);
    }

    #[test]
    fn empty_list_explains_whether_the_history_or_the_filter_is_empty() {
        let mut menu = menu(["one"]);
        press(&mut menu, KeyCode::Char('x'));
        assert_eq!(rendered(&mut menu, 24, 4)[1..3], [" No matches", ""]);
        press(&mut menu, KeyCode::Backspace);
        assert_eq!(rendered(&mut menu, 24, 4)[1..3], [" one", ""]);
        menu.remove("one");
        assert_eq!(
            rendered(&mut menu, 24, 4)[1..3],
            [" Nothing copied yet", ""]
        );
        for (width, height) in [(0, 0), (1, 1), (24, 2), (1, 3)] {
            rendered(&mut menu, width, height);
        }
    }

    #[test]
    fn failed_delete_keeps_the_entry_and_shows_the_error() {
        let mut menu = menu(["one"]);
        press(&mut menu, KeyCode::Delete);
        assert!(menu.error.is_some());
        assert_eq!(menu.entries.len(), 1);
    }

    #[test]
    fn held_keys_move_the_selection_but_do_not_delete() {
        let mut menu = menu(["one", "two"]);
        let held = |code| {
            Event::Key(KeyEvent {
                kind: KeyEventKind::Repeat,
                ..KeyEvent::from(code)
            })
        };
        assert!(menu.event(held(KeyCode::Down)));
        assert_eq!(menu.selected, 1);
        press(&mut menu, KeyCode::Delete);
        let error = menu.error.clone();
        assert!(error.is_some());
        assert!(!menu.event(held(KeyCode::Delete)));
        assert_eq!(menu.error, error);
    }

    #[test]
    fn failed_copy_shows_its_error_until_the_next_key() {
        let mut menu = menu(["one"]);
        press(&mut menu, KeyCode::Enter);
        let error = menu.error.clone().unwrap();
        assert_eq!(rendered(&mut menu, 200, 3)[2], error);
        press(&mut menu, KeyCode::Up);
        assert!(rendered(&mut menu, 200, 3)[2].starts_with(" Type to filter"));
        press(&mut menu, KeyCode::Char('x'));
        press(&mut menu, KeyCode::Enter);
        assert!(menu.error.is_none());
    }
}
