//! Saved workflows are shared by all sessions. Restoring one leaves the original intact.
use super::monitor::{BLUE, MUTED, PANEL, SELECTED, TEXT};
use crate::session::Name;
use ratspace_component::prelude::*;
use serde_json::json;

#[derive(Default)]
enum Mode {
    #[default]
    Browse,
    Duplicate(Name, String),
    Delete(Name),
}

#[derive(Default)]
struct Snapshots {
    names: Vec<Name>,
    selected: usize,
    offset: usize,
    rows: usize,
    mode: Mode,
    error: Option<String>,
}

pub(super) fn run() -> anyhow::Result<()> {
    let mut snapshots = Snapshots::default();
    snapshots.refresh()?;
    ratspace_component::run(snapshots)?;
    Ok(())
}

impl Snapshots {
    fn refresh(&mut self) -> anyhow::Result<bool> {
        let names: Vec<Name> =
            serde_json::from_value(workspace::call("snapshot.list", &json!({}))?)?;
        if self.names == names {
            return Ok(false);
        }
        self.selected = self
            .names
            .get(self.selected)
            .and_then(|current| names.iter().position(|n| n == current))
            .unwrap_or_else(|| self.selected.min(names.len().saturating_sub(1)));
        self.names = names;
        Ok(true)
    }

    fn key(&mut self, key: KeyCode) -> anyhow::Result<()> {
        use KeyCode::*;
        match (&mut self.mode, key) {
            (Mode::Browse, Esc) => std::process::exit(0),
            (_, Esc) => self.mode = Mode::Browse,
            (Mode::Browse, Up | Char('k')) => self.selected = self.selected.saturating_sub(1),
            (Mode::Browse, Down | Char('j')) => {
                self.selected = (self.selected + 1).min(self.names.len().saturating_sub(1))
            }
            (Mode::Browse, Char('n')) => {
                workspace::call("snapshot.select", &json!({}))?;
            }
            (Mode::Browse, _) => {
                let Some(name) = self.names.get(self.selected) else {
                    return Ok(());
                };
                match key {
                    Enter => {
                        workspace::call("snapshot.restore", &json!({"name": name}))?;
                    }
                    Char('d') => self.mode = Mode::Duplicate(name.clone(), String::new()),
                    Delete => self.mode = Mode::Delete(name.clone()),
                    _ => {}
                }
            }
            (Mode::Delete(name), Char('y')) => {
                workspace::call("snapshot.delete", &json!({"name":name}))?;
                self.mode = Mode::Browse;
                self.refresh()?;
            }
            (Mode::Delete(_), Char('n')) => self.mode = Mode::Browse,
            (Mode::Duplicate(name, draft), Enter) => {
                let mut params = json!({"name":name});
                if !draft.is_empty() {
                    params["copy"] = json!(draft);
                }
                let result = workspace::call("snapshot.duplicate", &params)?;
                self.mode = Mode::Browse;
                self.refresh()?;
                if let Some(i) = self
                    .names
                    .iter()
                    .position(|n| Some(n.as_str()) == result["name"].as_str())
                {
                    self.selected = i;
                }
            }
            (Mode::Duplicate(_, draft), Backspace) => {
                draft.pop();
            }
            (Mode::Duplicate(_, draft), Char(c))
                if draft.len() < 32 && (c.is_ascii_alphanumeric() || "-_.".contains(c)) =>
            {
                draft.push(c)
            }
            _ => {}
        }
        Ok(())
    }
}

impl Component for Snapshots {
    fn tick(&mut self) -> bool {
        if !matches!(self.mode, Mode::Browse) {
            return false;
        }
        self.refresh().unwrap_or_else(|e| {
            self.error = Some(e.to_string());
            true
        })
    }

    fn event(&mut self, event: Event) -> bool {
        use crossterm::event::KeyEventKind;
        let key = match event {
            Event::Key(key) if key.kind == KeyEventKind::Press => key.code,
            Event::Key(key) if key.kind == KeyEventKind::Repeat => match (&self.mode, key.code) {
                (Mode::Browse, KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k'))
                | (Mode::Duplicate(..), KeyCode::Char(_) | KeyCode::Backspace) => key.code,
                _ => return false,
            },
            Event::FocusGained => return self.tick(),
            Event::Mouse(mouse) if matches!(self.mode, Mode::Browse) => match mouse.kind {
                MouseEventKind::ScrollUp => KeyCode::Up,
                MouseEventKind::ScrollDown => KeyCode::Down,
                MouseEventKind::Down(MouseButton::Left) if usize::from(mouse.row) < self.rows => {
                    self.selected = self.offset + usize::from(mouse.row);
                    KeyCode::Enter
                }
                _ => return false,
            },
            _ => return false,
        };
        self.error = self.key(key).err().map(|e| e.to_string());
        true
    }

    fn render(&mut self, buf: &mut Buffer) {
        let area = buf.area;
        if area.is_empty() {
            return;
        }
        buf.set_style(area, Style::default().bg(PANEL).fg(TEXT));
        let [list, action, hint] = Layout::vertical([
            Constraint::Fill(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let visible = usize::from(list.height);
        self.offset = self
            .offset
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(visible))
            .min(self.names.len().saturating_sub(visible));
        self.rows = visible.min(self.names.len() - self.offset);
        if self.names.is_empty() {
            Line::from(" No saved snapshots")
                .fg(MUTED)
                .render(list, buf);
        }
        for (i, (name, row)) in self
            .names
            .iter()
            .skip(self.offset)
            .zip(list.rows())
            .enumerate()
        {
            let selected = self.offset + i == self.selected;
            if selected {
                buf.set_style(row, Style::new().bg(SELECTED));
            }
            Line::from(format!(" ✦ {name}"))
                .fg(if selected { BLUE } else { TEXT })
                .render(row, buf);
        }
        super::scrollbar(buf, list, self.names.len(), visible, self.offset);
        let help = match &self.mode {
            Mode::Browse if self.names.is_empty() => " n New",
            Mode::Browse => " ↵ Open  n New  d Copy  Del Delete",
            Mode::Duplicate(_, draft) => {
                Line::from(format!(" Copy as {draft}█"))
                    .fg(BLUE)
                    .render(action, buf);
                " ↵ Save  Esc Cancel"
            }
            Mode::Delete(name) => {
                Line::from(format!(" Delete {name}?"))
                    .fg(BLUE)
                    .render(action, buf);
                " y Delete  Esc Cancel"
            }
        };
        if let Some(error) = &self.error {
            Line::from(error.as_str()).light_red().render(hint, buf);
        } else {
            Line::from(help).fg(MUTED).render(hint, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyEventKind};

    #[test]
    fn held_keys_scroll_without_repeating_snapshot_actions() {
        let mut snapshots = Snapshots {
            names: vec!["first".parse().unwrap(), "second".parse().unwrap()],
            ..Default::default()
        };
        let repeat = |code| {
            Event::Key(KeyEvent::new_with_kind(
                code,
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            ))
        };
        assert!(snapshots.event(repeat(KeyCode::Down)));
        assert_eq!(snapshots.selected, 1);
        for code in [KeyCode::Enter, KeyCode::Delete, KeyCode::Char('d')] {
            assert!(!snapshots.event(repeat(code)));
        }
        assert!(matches!(snapshots.mode, Mode::Browse));
    }
}
