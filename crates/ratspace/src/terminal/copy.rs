//! Clipboard copies requested by programs with OSC 52.
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use fux_vt::Kept;

/// A clipboard copy requested by a program.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Copied {
    Text(String),
    TooLarge,
}

/// Decodes an OSC 52 set request, or returns `None` when it should be ignored.
// https://invisible-island.net/xterm/ctlseqs/ctlseqs.html
pub(super) fn decode(selection: &[u8], data: Kept<'_>) -> Option<Copied> {
    let is_clipboard = selection.is_empty() || selection.contains(&b'c');
    if !is_clipboard {
        return None;
    }
    if data.cut {
        return Some(Copied::TooLarge);
    }
    let mut encoded = std::borrow::Cow::Borrowed(data.bytes);
    if encoded.iter().any(u8::is_ascii_whitespace) {
        encoded.to_mut().retain(|byte| !byte.is_ascii_whitespace());
    }
    let engine = if encoded.ends_with(b"=") {
        STANDARD
    } else {
        STANDARD_NO_PAD
    };
    let decoded = engine.decode(encoded).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    if text.is_empty() {
        return None;
    }
    Some(Copied::Text(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    fn whole(bytes: &[u8]) -> Kept<'_> {
        Kept { bytes, cut: false }
    }

    #[test]
    fn clipboard_and_default_selections_accept_optional_padding() {
        let expected = Some(Copied::Text("hi".into()));
        for selection in ["", "c", "pc"] {
            for data in ["aGk=", "aGk", "aG k=\n"] {
                assert_eq!(
                    decode(selection.as_bytes(), whole(data.as_bytes())),
                    expected
                );
            }
        }
    }

    #[test]
    fn unusable_requests_are_ignored() {
        let valid = b"aGk=";
        for selection in ["p", "s", "0"] {
            assert_eq!(decode(selection.as_bytes(), whole(valid)), None);
        }
        let read_request = "?";
        let empty = "";
        let invalid_base64 = "aGk!";
        let invalid_utf8 = "/w==";
        for data in [read_request, empty, invalid_base64, invalid_utf8] {
            assert_eq!(decode(b"c", whole(data.as_bytes())), None, "{data:?}");
        }
    }

    #[test]
    fn cut_data_is_too_large_even_when_it_decodes() {
        let cut = Kept {
            bytes: b"aGk=",
            cut: true,
        };
        assert_eq!(decode(b"c", cut), Some(Copied::TooLarge));
        assert_eq!(decode(b"p", cut), None);
    }

    #[test]
    fn split_sequences_are_copied_once() {
        for sequence in ["\x1b]52;c;aGk=\x07", "\x1b]52;c;aGk=\x1b\\"] {
            let mut term = Terminal::new(80, 24).unwrap();
            let mut copies = Vec::new();
            for byte in sequence.as_bytes() {
                term.process_output(&[*byte]).unwrap();
                copies.extend(term.take_copied());
            }
            assert_eq!(copies, [Copied::Text("hi".into())]);
        }
    }

    #[test]
    fn latest_copy_wins_over_earlier_and_ignored_requests() {
        let mut term = Terminal::new(80, 24).unwrap();
        term.process_output(b"\x1b]52;c;b2xk\x07\x1b]52;c;bmV3\x07")
            .unwrap();
        term.process_output(b"\x1b]52;c;?\x07\x1b]52;p;b2xk\x07")
            .unwrap();
        assert_eq!(term.take_copied(), Some(Copied::Text("new".into())));
    }

    #[test]
    fn data_over_the_parser_limit_is_too_large() {
        let mut term = Terminal::new(80, 24).unwrap();
        let data = "A".repeat(fux_vt::OSC_PAYLOAD_LIMIT);
        term.process_output(format!("\x1b]52;c;{data}\x07").as_bytes())
            .unwrap();
        assert_eq!(term.take_copied(), Some(Copied::TooLarge));
    }
}
