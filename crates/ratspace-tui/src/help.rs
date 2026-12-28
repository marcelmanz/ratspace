//! Local shortcut reference for the terminal viewer.
use crate::{
    View,
    render::{GOLD, SKY},
};
use crossterm::event::{Event, KeyCode as K, KeyEventKind, KeyModifiers, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::Constraint::{Fill, Length},
    style::{Color, Style, Stylize},
    widgets::{Block, Clear, Padding, Row, Table, Widget},
};

const BINDINGS: &[(&str, &str)] = &[
    ("N / Enter", "Open a terminal"),
    ("T", "New tab"),
    ("C", "Component picker"),
    ("H / L", "Prev / next pane"),
    ("[ / ]", "Prev / next tab"),
    ("1–9", "Switch to tab"),
    ("\\", "Cycle layout"),
    ("M", "Move · hjkl or ↑↓←→"),
    ("R", "Resize · hjkl/↑↓←→"),
    ("Space", "Toggle Space"),
    ("Arrows", "Pan in Space"),
    ("= / +", "Zoom in (Space)"),
    ("-", "Zoom out (Space)"),
    ("0", "Fit panes (Space)"),
    ("Q", "Close pane"),
    ("D", "Detach"),
    ("?", "Toggle key bindings"),
];

impl View {
    pub(super) fn leader_name(&self) -> &'static str {
        match self.leader {
            Some(KeyModifiers::CONTROL) => "Ctrl",
            Some(KeyModifiers::SUPER) => "Super",
            _ => "Alt",
        }
    }

    /// Intercept all input while the popup is open, including paste and mouse clicks.
    pub(super) fn help_input(&mut self, event: &Event) -> bool {
        if let Event::Key(key) = event
            && key
                .modifiers
                .contains(self.leader.unwrap_or(KeyModifiers::ALT))
            && (key.code == K::Char('?')
                || (key.code == K::Char('/') && key.modifiers.contains(KeyModifiers::SHIFT)))
        {
            if key.kind == KeyEventKind::Press {
                self.help_offset = self.help_offset.is_none().then_some(0);
                self.drag = None;
                self.confirm = None;
            }
            return true;
        }
        let Some(offset) = &mut self.help_offset else {
            return false;
        };
        let page = self.bounds.height.saturating_sub(3).max(1) as usize;
        let delta = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => match key.code {
                K::Esc | K::Char('q') => {
                    self.help_offset = None;
                    return true;
                }
                K::Up | K::Char('k') => -1,
                K::Down | K::Char('j') => 1,
                K::PageUp => -(page as isize),
                K::PageDown => page as isize,
                _ => 0,
            },
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::ScrollUp => -1,
                MouseEventKind::ScrollDown => 1,
                _ => 0,
            },
            _ => 0,
        };
        *offset = offset
            .saturating_add_signed(delta)
            .min(BINDINGS.len().saturating_sub(page));
        true
    }

    pub(super) fn draw_help(&mut self, buf: &mut Buffer) {
        let area = buf
            .area
            .centered(Length(44), Length(BINDINGS.len() as u16 + 3));
        let page = area.height.saturating_sub(3) as usize;
        let last = BINDINGS.len().saturating_sub(page);
        let leader = format!("Hold {}", self.leader_name());
        let Some(offset) = &mut self.help_offset else {
            return;
        };
        *offset = (*offset).min(last);
        let footer = if last == 0 {
            " Esc close "
        } else {
            " ↑↓ scroll · Esc close "
        };
        let block = Block::bordered()
            .title(" ✦ Key bindings ")
            .title_bottom(footer)
            .border_style(Style::new().fg(GOLD))
            .style(Style::new().bg(SKY).fg(Color::Rgb(211, 223, 234)))
            .padding(Padding::horizontal(u16::from(area.width >= 36)));
        let keys = BINDINGS
            .iter()
            .skip(*offset)
            .take(page)
            .map(|&(key, action)| Row::new([key.fg(GOLD), action.into()]));
        Clear.render(area, buf);
        Table::new(keys, [Length(10), Fill(1)])
            .block(block)
            .header(
                Row::new([leader.as_str(), "Action"])
                    .fg(Color::Rgb(164, 207, 255))
                    .bold(),
            )
            .render(area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, MouseButton, MouseEvent};
    use ratatui::layout::Rect;

    fn key(code: K, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn help_captures_input_and_preserves_resize_mode() {
        let mut view = View {
            mode: Some('r'),
            ..Default::default()
        };
        let toggle = key(K::Char('?'), KeyModifiers::ALT);
        assert!(!view.help_input(&key(K::Char('?'), KeyModifiers::NONE)));
        assert!(view.help_input(&toggle));
        assert_eq!(view.help_offset, Some(0));
        assert!(view.help_input(&key(K::Enter, KeyModifiers::NONE)));
        assert!(view.help_input(&Event::Paste("never forward this".into())));
        assert!(view.help_input(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 8,
            row: 5,
            modifiers: KeyModifiers::NONE,
        })));
        assert!(view.help_input(&toggle));
        assert_eq!(view.help_offset, None);
        assert_eq!(view.mode, Some('r'));
    }

    #[test]
    fn help_uses_configured_leader_and_scrolls_on_small_screens() {
        let mut view = View {
            leader: Some(KeyModifiers::SUPER),
            bounds: Rect::new(0, 0, 32, 9),
            ..Default::default()
        };
        assert!(view.help_input(&key(
            K::Char('/'),
            KeyModifiers::SUPER | KeyModifiers::SHIFT
        )));
        let render = |view: &mut View| {
            let mut buf = Buffer::empty(view.bounds);
            view.draw_help(&mut buf);
            buf.content.iter().map(|c| c.symbol()).collect::<String>()
        };
        let first = render(&mut view);
        assert!(first.contains("Hold Super"));
        assert!(first.contains("Open a terminal"));
        assert!(!first.contains("Detach"));
        for _ in 0..3 {
            view.help_input(&key(K::PageDown, KeyModifiers::NONE));
        }
        assert!(render(&mut view).contains("Detach"));
        view.bounds.height = 24;
        let full = render(&mut view);
        for (_, action) in BINDINGS {
            assert!(full.contains(action), "{action}");
        }
        assert!(view.help_input(&key(K::Esc, KeyModifiers::NONE)));
        assert_eq!(view.help_offset, None);
    }
}
