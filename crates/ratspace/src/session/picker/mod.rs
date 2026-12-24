//! Shared selection, input and layout for the terminal and native Sessions pane.
mod draw;

use super::{Info, Name};
use crate::{
    config::ThemeConfig,
    ui::{self, UiPalette},
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{layout::Rect, style::Color};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Open,
    Attach,
    Switch,
}

pub(crate) enum Action {
    Open(Name),
    Restore(Name),
    Create(Name),
    Cancel,
    Redraw,
    Ignore,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Entry {
    name: Name,
    attached: bool,
    // Only a live host has a current output size.
    size: Option<(i32, i32)>,
}

pub(crate) fn entries(live: Vec<Info>, saved: Vec<Name>) -> Vec<Entry> {
    let mut rows: Vec<_> = live
        .into_iter()
        .map(|s| Entry {
            name: s.name,
            attached: s.attached,
            size: Some((s.width, s.height)),
        })
        .collect();
    // Prefer live hosts and keep the same session selected as its state changes.
    let mut stopped = Vec::new();
    for name in saved {
        if !rows.iter().any(|row| row.name == name) {
            stopped.push(Entry {
                name,
                attached: false,
                size: None,
            });
        }
    }
    rows.extend(stopped);
    rows
}

pub(crate) struct Picker {
    mode: Mode,
    current: Option<Name>,
    sessions: Vec<Entry>,
    selected: usize,
    offset: usize,
    rows: Rect,
    name: String,
    editing: bool,
    pub error: Option<String>,
    ui: UiPalette,
    accent: Color,
    available: Color,
    tick: u8,
    pub interval: Option<Duration>,
}

impl Picker {
    pub fn new(
        mode: Mode,
        current: Option<Name>,
        sessions: Vec<Entry>,
        theme: &ThemeConfig,
    ) -> anyhow::Result<Self> {
        let ui = UiPalette::new(theme)?;
        let selected = sessions
            .iter()
            .position(|s| !s.attached && Some(&s.name) != current.as_ref())
            .unwrap_or(if mode == Mode::Attach {
                0
            } else {
                sessions.len()
            });
        Ok(Self {
            mode,
            current,
            sessions,
            selected,
            offset: 0,
            rows: Rect::default(),
            name: String::new(),
            editing: mode == Mode::Open,
            error: None,
            accent: ui::color(&theme.normal.yellow)?,
            available: ui::color(&theme.normal.green)?,
            interval: ui
                .animate_stars
                .then(|| Duration::from_millis(theme.space.twinkle_interval_ms.max(50))),
            ui,
            tick: 0,
        })
    }

    pub fn animate(&mut self) {
        if self.interval.is_some() {
            self.tick = self.tick.wrapping_add(1);
        }
    }

    pub fn refresh(&mut self, sessions: Vec<Entry>) -> bool {
        if self.sessions == sessions {
            return false;
        }
        // Keep the highlighted session (or the draft) when the list is re-sorted.
        self.selected = match self.sessions.get(self.selected) {
            Some(old) => sessions
                .iter()
                .position(|s| s.name == old.name)
                .unwrap_or_else(|| self.selected.min(sessions.len().saturating_sub(1))),
            None if self.mode == Mode::Attach => 0,
            None => sessions.len(),
        };
        self.sessions = sessions;
        self.error = None;
        true
    }

    fn count(&self) -> usize {
        self.sessions.len() + usize::from(self.mode != Mode::Attach)
    }

    fn choose(&mut self) -> Action {
        if self.mode == Mode::Switch && self.selected == self.sessions.len() && !self.editing {
            self.editing = true;
            return Action::Redraw;
        }
        if self.mode != Mode::Attach
            && self.selected == self.sessions.len()
            && let Some(i) = self
                .sessions
                .iter()
                .position(|s| s.name.as_str() == self.name)
        {
            self.selected = i;
            self.editing = self.mode == Mode::Open;
        }
        if let Some(session) = self.sessions.get(self.selected) {
            if self.current.as_ref() == Some(&session.name) {
                return Action::Cancel;
            }
            if session.attached {
                self.error = Some(format!("In use. Run ratspace detach {}", session.name));
                return Action::Redraw;
            }
            if session.size.is_none() {
                return Action::Restore(session.name.clone());
            }
            return Action::Open(session.name.clone());
        }
        if self.mode == Mode::Attach {
            return Action::Ignore;
        }
        if let Ok(name) = self.name.parse() {
            return Action::Create(name);
        }
        self.error = Some("Type a session name first".into());
        Action::Redraw
    }

    pub fn event(&mut self, event: Event) -> Action {
        use KeyCode::*;
        let key = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if k.code == Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    return Action::Cancel;
                }
                k.code
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => Up,
                MouseEventKind::ScrollDown => Down,
                MouseEventKind::Down(MouseButton::Left)
                    if self.rows.contains((mouse.column, mouse.row).into()) =>
                {
                    self.selected = self.offset + usize::from(mouse.row - self.rows.y);
                    self.editing = self.mode == Mode::Open || self.selected == self.sessions.len();
                    if self.selected == self.sessions.len() {
                        self.error = None;
                        return Action::Redraw;
                    }
                    Enter
                }
                _ => return Action::Ignore,
            },
            Event::Resize(..) => return Action::Redraw,
            _ => return Action::Ignore,
        };
        self.error = None;
        let last = self.count().saturating_sub(1);
        let navigating = !self.editing;
        match key {
            Esc => return Action::Cancel,
            Enter => return self.choose(),
            Up | BackTab => self.selected = self.selected.saturating_sub(1),
            Down | Tab => self.selected = (self.selected + 1).min(last),
            Home => self.selected = 0,
            End => self.selected = last,
            Char('j') if navigating => self.selected = (self.selected + 1).min(last),
            Char('k') if navigating => self.selected = self.selected.saturating_sub(1),
            Char('l') if navigating => return self.choose(),
            Char('h') if navigating => return Action::Cancel,
            Char('n') if navigating && self.mode == Mode::Switch => {
                self.selected = last;
                self.editing = true;
            }
            Char(_) if navigating => return Action::Ignore,
            Backspace if self.editing && self.selected == self.sessions.len() => {
                self.name.pop();
            }
            Char(c)
                if self.mode != Mode::Attach
                    && self.name.len() < 32
                    && (c.is_ascii_alphanumeric()
                        || (!self.name.is_empty() && "-_.".contains(c))) =>
            {
                self.selected = self.sessions.len();
                self.name.push(c);
            }
            _ => return Action::Ignore,
        }
        if self.mode == Mode::Switch && self.selected != last {
            self.editing = false;
        }
        Action::Redraw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;

    fn info(name: &str, attached: bool) -> Entry {
        Entry {
            name: name.parse().unwrap(),
            attached,
            size: Some((1920, 1080)),
        }
    }

    #[test]
    fn stopped_sessions_are_distinct_from_live_desktops() {
        let saved = entries(vec![], vec!["work".parse().unwrap()]);
        let mut p = picker(Mode::Switch, saved);
        assert!(matches!(p.choose(), Action::Restore(name) if name.as_str()=="work"));
        p.refresh(vec![info("work", false)]);
        assert!(matches!(p.choose(), Action::Open(name) if name.as_str()=="work"));
    }

    fn picker(mode: Mode, sessions: Vec<Entry>) -> Picker {
        let config: crate::Config =
            toml::from_str(include_str!("../../../config/ratspace.toml")).unwrap();
        Picker::new(mode, None, sessions, &config.theme).unwrap()
    }

    #[test]
    fn refresh_tracks_names_and_preserves_a_draft() {
        let mut picker = picker(Mode::Open, vec![info("work", false)]);
        picker.refresh(vec![info("dev", false), info("work", false)]);
        assert_eq!(picker.selected, 1);
        for c in "lab".chars() {
            picker.event(Event::Key(KeyCode::Char(c).into()));
        }
        picker.refresh(vec![info("work", false)]);
        assert!(matches!(picker.choose(), Action::Create(name) if name.as_str() == "lab"));
        picker.refresh(vec![info("lab", true)]);
        assert!(matches!(picker.choose(), Action::Redraw));
        assert!(picker.error.unwrap().contains("ratspace detach lab"));
    }

    #[test]
    fn switcher_keeps_navigation_separate_from_session_names() {
        let mut picker = picker(Mode::Switch, vec![info("work", true), info("other", false)]);
        picker.current = Some("work".parse().unwrap());
        assert_eq!(picker.selected, 1);
        for c in "jk".chars() {
            picker.event(Event::Key(KeyCode::Char(c).into()));
        }
        assert_eq!(picker.selected, 1);
        for c in "nhjkl".chars() {
            picker.event(Event::Key(KeyCode::Char(c).into()));
        }
        assert!(matches!(picker.choose(), Action::Create(name) if name.as_str() == "hjkl"));
        picker.event(Event::Key(KeyCode::Home.into()));
        assert!(matches!(picker.choose(), Action::Cancel));
    }

    #[test]
    fn clicking_a_scrolled_row_chooses_the_visible_session() {
        use crossterm::event::MouseEvent;
        let mut picker = picker(
            Mode::Switch,
            vec![info("first", false), info("last", false)],
        );
        picker.event(Event::Key(KeyCode::Down.into()));
        picker.draw(&mut Buffer::empty(Rect::new(0, 0, 35, 4)));
        let click = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: picker.rows.x + 2,
            row: picker.rows.y,
            modifiers: KeyModifiers::NONE,
        });
        assert!(matches!(picker.event(click), Action::Open(name) if name.as_str() == "last"));
    }

    #[test]
    fn tiny_terminals_scroll_to_the_selected_row() {
        let mut picker = picker(
            Mode::Open,
            (0..20)
                .map(|i| info(&format!("session-{i}"), false))
                .collect(),
        );
        for width in [1, 7, 8, 24, 45, 80] {
            for height in [1, 2, 3, 4, 6, 17, 26] {
                let mut buf = Buffer::empty(Rect::new(0, 0, width, height));
                for key in [KeyCode::Home, KeyCode::End, KeyCode::Up] {
                    picker.event(Event::Key(key.into()));
                    picker.draw(&mut buf);
                    assert!(
                        (picker.offset..picker.offset + usize::from(picker.rows.height))
                            .contains(&picker.selected)
                    );
                }
            }
        }
    }

    #[test]
    fn attach_never_creates_a_session_when_the_last_entry_exits() {
        let mut picker = picker(Mode::Attach, vec![info("work", false)]);
        picker.refresh(Vec::new());
        assert!(matches!(picker.choose(), Action::Ignore));
        picker.refresh(vec![info("dev", false)]);
        assert!(matches!(picker.choose(), Action::Open(name) if name.as_str() == "dev"));
    }
}
