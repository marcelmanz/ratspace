//! Shared selection, input and layout for the terminal and native Sessions pane.
mod delete;
mod draw;
mod rename;

use rename::Rename;

use super::{Info, Name, Target};
use crate::ui::picker::PickerTheme;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::Rect;
use ratspace_component::workspace::request;
use std::{os::unix::net::UnixStream, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Open,
    Attach,
    Switch,
}

pub(crate) enum Action {
    Open(Name),
    Restore(Name),
    Create(Option<Name>),
    Cancel,
    Redraw,
    Ignore,
}

#[derive(PartialEq, Eq)]
pub(crate) enum Entry {
    Live(Info),
    Saved(Name),
}

impl Entry {
    fn name(&self) -> &Name {
        match self {
            Self::Live(info) => &info.name,
            Self::Saved(name) => name,
        }
    }

    fn attached(&self) -> bool {
        matches!(self, Self::Live(info) if info.attached)
    }
}

impl Target {
    fn prepare(entry: &Entry) -> anyhow::Result<Self> {
        match entry {
            Entry::Live(info) => Ok(Self::Live(info.clone())),
            Entry::Saved(name) => Self::saved(name.clone()),
        }
    }

    fn matches(&self, entry: Option<&Entry>) -> bool {
        match (self, entry) {
            (Self::Live(old), Some(Entry::Live(now))) => {
                now.socket == old.socket && now.name == old.name && now.attached == old.attached
            }
            (Self::Saved(name, _), Some(Entry::Saved(now))) => name == now,
            _ => false,
        }
    }
}

pub(crate) fn entries(live: Vec<Info>, saved: Vec<Name>) -> Vec<Entry> {
    let mut rows: Vec<_> = live.into_iter().map(Entry::Live).collect();
    // Prefer live hosts and keep the same session selected as its state changes.
    let live_count = rows.len();
    for name in saved {
        if !rows[..live_count].iter().any(|row| row.name() == &name) {
            rows.push(Entry::Saved(name));
        }
    }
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
    deleting: Option<Target>,
    renaming: Option<Rename>,
    confirmation_visible: bool,
    pub message: Option<String>,
    theme: PickerTheme,
    tick: u8,
}

impl Picker {
    pub fn load(mode: Mode, current: Option<Name>, sessions: Vec<Entry>) -> anyhow::Result<Self> {
        let theme = PickerTheme::load()?;
        Ok(Self::new(mode, current, sessions, theme))
    }

    fn new(mode: Mode, current: Option<Name>, sessions: Vec<Entry>, theme: PickerTheme) -> Self {
        let selected = sessions
            .iter()
            .position(|s| !s.attached() && Some(s.name()) != current.as_ref())
            .unwrap_or(if mode == Mode::Attach {
                0
            } else {
                sessions.len()
            });
        Self {
            mode,
            current,
            sessions,
            selected,
            offset: 0,
            rows: Rect::default(),
            name: String::new(),
            editing: mode == Mode::Open,
            deleting: None,
            renaming: None,
            confirmation_visible: false,
            message: None,
            theme,
            tick: 0,
        }
    }

    pub fn interval(&self) -> Option<Duration> {
        self.theme.interval
    }

    pub fn animate(&mut self) {
        if self.interval().is_some() {
            self.tick = self.tick.wrapping_add(1);
        }
    }

    pub fn refresh(&mut self, sessions: Vec<Entry>) -> bool {
        if self.sessions == sessions {
            return false;
        }
        // A live session keeps its socket even when another picker renames it.
        let find_live = |entry: &Entry| match entry {
            Entry::Live(old) => sessions
                .iter()
                .position(|row| matches!(row, Entry::Live(now) if now.socket == old.socket)),
            Entry::Saved(_) => None,
        };
        if let Some(current) = &self.current
            && let Some(index) = self
                .sessions
                .iter()
                .find(|row| row.name() == current)
                .and_then(find_live)
        {
            self.current = Some(sessions[index].name().clone());
        }
        // Keep the highlighted session (or the draft) when the list is re-sorted.
        self.selected = match self.sessions.get(self.selected) {
            Some(old) => find_live(old)
                .or_else(|| sessions.iter().position(|s| s.name() == old.name()))
                .unwrap_or_else(|| self.selected.min(sessions.len().saturating_sub(1))),
            None if self.mode == Mode::Attach => 0,
            None => sessions.len(),
        };
        self.sessions = sessions;
        if let Some(target) = self
            .deleting
            .as_ref()
            .or_else(|| self.renaming.as_ref().map(|r| &r.target))
            && !target.matches(self.sessions.get(self.selected))
        {
            self.deleting = None;
            self.renaming = None;
            self.message = Some("Session changed, select it again".into());
        }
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
                .position(|s| s.name().as_str() == self.name)
        {
            self.selected = i;
            self.editing = self.mode == Mode::Open;
        }
        if let Some(session) = self.sessions.get(self.selected) {
            if self.current.as_ref() == Some(session.name()) {
                return Action::Cancel;
            }
            if session.attached() {
                self.message = Some(format!("In use. Run ratspace detach {}", session.name()));
                return Action::Redraw;
            }
            if matches!(session, Entry::Saved(_)) {
                return Action::Restore(session.name().clone());
            }
            return Action::Open(session.name().clone());
        }
        if self.mode == Mode::Attach {
            return Action::Ignore;
        }
        if self.name.is_empty() {
            return Action::Create(None);
        }
        if let Ok(name) = self.name.parse() {
            return Action::Create(Some(name));
        }
        self.message = Some("Invalid session name".into());
        Action::Redraw
    }

    pub fn event(&mut self, event: Event) -> Action {
        use KeyCode::*;
        if self.renaming.is_some() {
            return self.edit_name(event);
        }
        if self.deleting.is_some() {
            return self.confirm_delete(event);
        }
        let key = match event {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if k.code == Char('c') && k.modifiers.contains(KeyModifiers::CONTROL) {
                    return Action::Cancel;
                }
                if k.code == Char('r')
                    && k.modifiers.is_empty()
                    && let Some(Entry::Live(info)) = self.sessions.get(self.selected)
                {
                    if k.kind != KeyEventKind::Press {
                        return Action::Ignore;
                    }
                    let result = UnixStream::connect(&info.socket).and_then(|stream| {
                        request(stream, "config.reload", &serde_json::json!({}))
                    });
                    self.message = Some(match result {
                        Ok(_) => format!("Reloaded {}", info.name),
                        Err(error) => format!(
                            "Reload failed. {}",
                            error.to_string().lines().next().unwrap_or_default()
                        ),
                    });
                    return Action::Redraw;
                }
                if matches!(k.code, F(2) | Char('d') | Delete)
                    && k.modifiers.is_empty()
                    && k.kind == KeyEventKind::Press
                    && let Some(entry) = self.sessions.get(self.selected)
                {
                    self.message = None;
                    self.confirmation_visible = false;
                    match Target::prepare(entry) {
                        Ok(target) if k.code == F(2) => self.renaming = Some(Rename::new(target)),
                        Ok(delete) => self.deleting = Some(delete),
                        Err(e) => self.message = Some(e.to_string()),
                    }
                    return Action::Redraw;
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
                        self.message = None;
                        return Action::Redraw;
                    }
                    Enter
                }
                _ => return Action::Ignore,
            },
            Event::Resize(..) => return Action::Redraw,
            _ => return Action::Ignore,
        };
        self.message = None;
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
        Entry::Live(Info {
            name: name.parse().unwrap(),
            pid: 42,
            socket: format!("{name}/api-1").into(),
            wayland_display: format!("{name}/wl-1").into(),
            width: 1920,
            height: 1080,
            attached,
            app_names: Vec::new(),
        })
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
        let theme = PickerTheme::new(&crate::config::Config::builtin().unwrap().theme).unwrap();
        Picker::new(mode, None, sessions, theme)
    }

    #[test]
    fn blank_new_session_requests_an_automatic_name() {
        let mut open = picker(Mode::Open, vec![]);
        assert!(matches!(open.choose(), Action::Create(None)));
        let mut switch = picker(Mode::Switch, vec![]);
        assert!(matches!(switch.choose(), Action::Redraw));
        assert!(matches!(switch.choose(), Action::Create(None)));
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
        assert!(matches!(picker.choose(), Action::Create(Some(name)) if name.as_str() == "lab"));
        picker.refresh(vec![info("lab", true)]);
        assert!(matches!(picker.choose(), Action::Redraw));
        assert!(picker.message.unwrap().contains("ratspace detach lab"));
    }

    #[test]
    fn external_rename_follows_the_host_and_cancels_stale_edits() {
        let mut p = picker(Mode::Attach, vec![info("work", true)]);
        p.current = Some("work".parse().unwrap());
        p.event(Event::Key(KeyCode::F(2).into()));
        assert!(p.renaming.is_some());
        let mut renamed = info("work", true);
        if let Entry::Live(host) = &mut renamed {
            host.name = "orbit".parse().unwrap();
        }
        p.refresh(vec![info("other", false), renamed]);
        assert_eq!(p.selected, 1);
        assert_eq!(p.current.unwrap().as_str(), "orbit");
        assert!(p.renaming.is_none());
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
        assert!(matches!(picker.choose(), Action::Create(Some(name)) if name.as_str() == "hjkl"));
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
    fn confirmation_follows_the_host_and_never_opens_another_row() {
        for mode in [Mode::Open, Mode::Switch, Mode::Attach] {
            let mut p = picker(mode, vec![info("work", false)]);
            for cancel in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Enter] {
                p.event(Event::Key(KeyCode::Char('d').into()));
                assert!(p.deleting.is_some());
                p.event(Event::Key(KeyCode::Down.into()));
                assert_eq!(p.selected, 0);
                assert!(matches!(p.event(Event::Key(cancel.into())), Action::Redraw));
                assert!(p.deleting.is_none());
            }
            p.event(Event::Key(KeyCode::Char('d').into()));
            p.refresh(vec![info("a", false), info("work", false)]);
            assert_eq!(p.selected, 1);
            assert!(p.deleting.is_some());
            let mut replacement = info("work", false);
            if let Entry::Live(host) = &mut replacement {
                host.socket = "work/api-2".into();
            }
            p.refresh(vec![replacement]);
            assert!(p.deleting.is_none());
            assert!(p.message.is_some());
        }
    }

    #[test]
    fn cannot_confirm_a_clipped_name_or_repeat_a_confirmation() {
        let mut p = picker(Mode::Open, vec![info("a-long-session-name", false)]);
        p.event(Event::Key(KeyCode::Char('d').into()));
        let mut yes = crossterm::event::KeyEvent::from(KeyCode::Char('y'));
        for (width, height) in [(12, 5), (80, 2)] {
            p.draw(&mut Buffer::empty(Rect::new(0, 0, width, height)));
            assert!(matches!(p.event(Event::Key(yes)), Action::Ignore));
        }
        p.draw(&mut Buffer::empty(Rect::new(0, 0, 60, 8)));
        assert!(p.confirmation_visible);
        yes.kind = KeyEventKind::Repeat;
        assert!(matches!(p.event(Event::Key(yes)), Action::Ignore));
        assert!(p.deleting.is_some());
    }

    #[test]
    fn a_new_session_name_can_start_with_a_picker_shortcut() {
        for mode in [Mode::Open, Mode::Switch] {
            for name in ["red", "dynamic"] {
                let mut p = picker(mode, vec![info("work", false)]);
                p.event(Event::Key(KeyCode::End.into()));
                if mode == Mode::Switch {
                    p.event(Event::Key(KeyCode::Enter.into()));
                }
                for c in name.chars() {
                    p.event(Event::Key(KeyCode::Char(c).into()));
                }
                assert!(
                    matches!(p.choose(), Action::Create(Some(draft)) if draft.as_str() == name)
                );
            }
        }
    }

    #[test]
    fn live_apps_fit_between_the_session_and_status() {
        let mut entry = info("cheese-orbit", false);
        let Entry::Live(session) = &mut entry else {
            unreachable!()
        };
        session.app_names = ["discord", "firefox", "spotify", "telegram"]
            .map(String::from)
            .into();
        let mut picker = picker(Mode::Open, vec![entry]);
        for width in [80, 60, 42, 24] {
            let mut buf = Buffer::empty(Rect::new(0, 0, width, 10));
            picker.draw(&mut buf);
            let row = picker.rows.y;
            let text: String = (0..width).map(|x| buf[(x, row)].symbol()).collect();
            assert!(text.contains("Detached"), "{text}");
            if width >= 42 {
                assert!(text.contains("cheese-orbit"), "{text}");
            }
            match width {
                80 | 60 => assert!(text.contains("discord · firefox +2"), "{text}"),
                42 => assert!(text.contains("disco… +3"), "{text}"),
                _ => assert!(!text.contains("discord"), "{text}"),
            }
        }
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
