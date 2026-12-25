use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use fux_vt::keys::{Direction, Key, KeyPress, Keystroke, Modifiers, encode};

use super::Terminal;

/// Encodes a Crossterm key event using the active VT keyboard mode.
pub fn encode_key(event: KeyEvent, terminal: &Terminal) -> Option<Vec<u8>> {
    if event.kind == KeyEventKind::Release {
        return None;
    }

    let (key, is_back_tab) = key_code(event.code)?;
    let event_modifiers = event.modifiers;
    let press = KeyPress::new(
        key,
        Modifiers {
            ctrl: event_modifiers.contains(KeyModifiers::CONTROL),
            alt: event_modifiers.contains(KeyModifiers::ALT),
            // KeyPress::new would uppercase the resolved text again on Shift+Caps Lock.
            shift: is_back_tab
                || (!matches!(key, Key::Char(_)) && event_modifiers.contains(KeyModifiers::SHIFT)),
        },
    );
    let mut bytes = Vec::new();
    encode::key_bytes(Keystroke::from(press), terminal.key_mode(), &mut bytes);
    Some(bytes)
}

fn key_code(code: KeyCode) -> Option<(Key, bool)> {
    Some(match code {
        KeyCode::Char(character) => (Key::Char(character), false),
        KeyCode::Enter => (Key::Enter, false),
        KeyCode::Tab => (Key::Tab, false),
        KeyCode::BackTab => (Key::Tab, true),
        KeyCode::Backspace => (Key::Backspace, false),
        KeyCode::Esc => (Key::Escape, false),
        KeyCode::Left => (Key::Arrow(Direction::Left), false),
        KeyCode::Right => (Key::Arrow(Direction::Right), false),
        KeyCode::Up => (Key::Arrow(Direction::Up), false),
        KeyCode::Down => (Key::Arrow(Direction::Down), false),
        KeyCode::Home => (Key::Home, false),
        KeyCode::End => (Key::End, false),
        KeyCode::PageUp => (Key::PageUp, false),
        KeyCode::PageDown => (Key::PageDown, false),
        KeyCode::Insert => (Key::Insert, false),
        KeyCode::Delete => (Key::Delete, false),
        KeyCode::F(number) => {
            let key = format!("F{number}").parse::<KeyPress>().ok()?.key;
            (key, false)
        }
        KeyCode::Null => (Key::Char('\0'), false),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modified_enter_follows_the_programs_keyboard_mode() {
        let mut terminal = Terminal::new(80, 24).unwrap();
        let enter = |terminal: &Terminal, modifiers| {
            encode_key(KeyEvent::new(KeyCode::Enter, modifiers), terminal).unwrap()
        };
        assert_eq!(enter(&terminal, KeyModifiers::CONTROL), b"\r");

        // Codex pushes flags 1, 2 and 4. We report the supported flags, 1 and 4.
        let reply = terminal.process_output(b"\x1b[>7u\x1b[?u").unwrap();
        assert_eq!(reply, b"\x1b[?5u");
        assert_eq!(enter(&terminal, KeyModifiers::NONE), b"\r");
        assert_eq!(enter(&terminal, KeyModifiers::CONTROL), b"\x1b[13;5u");
        assert_eq!(enter(&terminal, KeyModifiers::SHIFT), b"\x1b[13;2u");
        terminal.process_output(b"\x1b[<u").unwrap();
        assert_eq!(enter(&terminal, KeyModifiers::CONTROL), b"\r");
    }

    #[test]
    fn preserves_resolved_text_and_shifted_navigation() {
        let terminal = Terminal::new(80, 24).unwrap();
        let encode = |key, modifiers| encode_key(KeyEvent::new(key, modifiers), &terminal).unwrap();
        assert_eq!(encode(KeyCode::Char('A'), KeyModifiers::NONE), b"A");
        assert_eq!(encode(KeyCode::Char('a'), KeyModifiers::SHIFT), b"a");
        assert_eq!(encode(KeyCode::Char('!'), KeyModifiers::SHIFT), b"!");
        assert_eq!(encode(KeyCode::Char('C'), KeyModifiers::CONTROL), [3]);
        assert_eq!(encode(KeyCode::Left, KeyModifiers::SHIFT), b"\x1b[1;2D");
        assert_eq!(encode(KeyCode::BackTab, KeyModifiers::SHIFT), b"\x1b[Z");
    }
}
