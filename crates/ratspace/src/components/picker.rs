//! A temporary pane replaced in place by the selected component.
use super::monitor::{BLUE, MUTED, PANEL, SELECTED, TEXT};
use ratspace_component::prelude::*;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Entry {
    name: String,
    description: String,
}

#[derive(Default)]
struct Picker {
    entries: Vec<Entry>,
    query: Option<String>,
    selected: usize,
    offset: usize,
    visible: usize,
    stride: usize,
    error: Option<String>,
}

pub(super) fn run() -> anyhow::Result<()> {
    let mut entries: Vec<Entry> =
        serde_json::from_value(workspace::call("component.list", &json!({}))?)?;
    entries.retain(|entry| entry.name != "picker");
    ratspace_component::run(Picker {
        entries,
        ..Default::default()
    })?;
    Ok(())
}

impl Picker {
    fn choices(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| {
            self.query.as_ref().is_none_or(|query| {
                e.name.contains(query) || e.description.to_lowercase().contains(query)
            })
        })
    }

    fn cancel_search(&mut self) {
        // Keep the highlighted result selected in the unfiltered list.
        let selected = self
            .choices()
            .nth(self.selected)
            .and_then(|entry| self.entries.iter().position(|e| e.name == entry.name));
        self.query = None;
        self.selected = selected.unwrap_or(0);
    }

    fn choose(&mut self) {
        let Some(entry) = self.choices().nth(self.selected) else {
            return;
        };
        self.error = workspace::call(
            "component.open",
            &json!({"id":std::env::var("RATSPACE_PANE").ok(),"component":entry.name, "scope":Scope::current()}),
        )
        .err()
        .map(|e| e.to_string());
    }
}

impl Component for Picker {
    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        if area.is_empty() {
            return;
        }
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let mut lines = area.rows();
        let search = match &self.query {
            Some(query) => format!("/{query}▏").fg(BLUE),
            None => "/ Search".fg(MUTED),
        };
        Line::from(vec![" ".into(), search]).render(lines.next().unwrap(), buf);
        let count = self.choices().count();
        self.stride = if area.width < 56 && area.height >= 6 {
            2
        } else {
            1
        };
        self.visible = usize::from(area.height.saturating_sub(2)) / self.stride;
        if self.visible == 0 {
            return;
        }
        self.offset = self
            .offset
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(self.visible));
        for (i, e) in self
            .choices()
            .enumerate()
            .skip(self.offset)
            .take(self.visible)
        {
            let Some(line) = lines.next() else { break };
            if i == self.selected {
                buf.set_style(line, Style::default().bg(SELECTED));
            }
            Line::from(vec![
                format!(" {:<12}", e.name)
                    .fg(if i == self.selected { BLUE } else { TEXT })
                    .bold(),
                (if self.stride == 1 {
                    &e.description[..]
                } else {
                    ""
                })
                .fg(MUTED),
            ])
            .render(line, buf);
            if self.stride == 2
                && let Some(line) = lines.next()
            {
                if i == self.selected {
                    buf.set_style(line, Style::default().bg(SELECTED));
                }
                Line::from(format!(" {}", e.description))
                    .fg(MUTED)
                    .render(line, buf);
            }
        }
        if count == 0 {
            Line::from(" No matches")
                .fg(MUTED)
                .render(lines.next().unwrap(), buf);
        }
        let help = if self.query.is_some() {
            " Tab Next   ↵ Open   Esc Back"
        } else {
            " j/k Move   l Open   h Back"
        };
        Line::from(self.error.as_deref().unwrap_or(help))
            .fg(MUTED)
            .render(area.rows().next_back().unwrap(), buf);
    }
    fn event(&mut self, event: Event) -> bool {
        let last = self.choices().count().saturating_sub(1);
        self.error = None;
        match event {
            Event::Key(key) if key.kind != crossterm::event::KeyEventKind::Release => {
                match (key.code, &mut self.query) {
                    (KeyCode::Char('/'), None) => self.query = Some(String::new()),
                    (KeyCode::Esc, Some(_)) => self.cancel_search(),
                    (KeyCode::Esc | KeyCode::Char('h'), None) => std::process::exit(0),
                    (KeyCode::Char('k'), None) | (KeyCode::BackTab, _) => {
                        self.selected = self.selected.saturating_sub(1);
                    }
                    (KeyCode::Tab, Some(_)) if self.selected == last => self.selected = 0,
                    (KeyCode::Char('j'), None) | (KeyCode::Tab, _) => {
                        self.selected = (self.selected + 1).min(last);
                    }
                    (KeyCode::Char('l'), None) | (KeyCode::Enter, _) => self.choose(),
                    (KeyCode::Backspace, Some(query)) => {
                        query.pop();
                        self.selected = 0;
                    }
                    (KeyCode::Char(c), Some(query)) if query.len() < 96 => {
                        query.extend(c.to_lowercase());
                        self.selected = 0;
                    }
                    _ => return false,
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::Down(MouseButton::Left)
                    if (1..=self.visible * self.stride).contains(&usize::from(mouse.row)) =>
                {
                    self.selected = self.offset + (usize::from(mouse.row) - 1) / self.stride;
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

    fn picker() -> Picker {
        Picker {
            entries: ["explorer", "activity", "worktrees"]
                .map(|name| Entry {
                    name: name.into(),
                    description: String::new(),
                })
                .into(),
            ..Default::default()
        }
    }

    #[test]
    fn navigation_keys_only_type_after_slash() {
        let mut picker = picker();
        let key = |c| Event::Key(KeyCode::Char(c).into());
        assert!(!picker.event(key('a')));
        picker.event(key('j'));
        assert_eq!(picker.selected, 1);
        picker.event(key('k'));
        assert_eq!(picker.selected, 0);
        assert!(picker.query.is_none());
        for c in "/hjkl".chars() {
            picker.event(key(c));
        }
        assert_eq!(picker.query.as_deref(), Some("hjkl"));
        assert_eq!(picker.choices().count(), 0);
        picker.event(Event::Key(KeyCode::Esc.into()));
        assert!(picker.query.is_none());
        assert_eq!(picker.choices().count(), 3);
    }

    #[test]
    fn leaving_search_keeps_the_highlighted_component() {
        let mut picker = picker();
        for c in "/OR".chars() {
            picker.event(Event::Key(KeyCode::Char(c).into()));
        }
        assert_eq!(picker.choices().count(), 2);
        picker.event(Event::Key(KeyCode::Tab.into()));
        picker.event(Event::Key(KeyCode::Esc.into()));
        assert_eq!(picker.entries[picker.selected].name, "worktrees");
    }
}
