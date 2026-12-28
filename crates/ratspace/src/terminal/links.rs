//! Web links and local file references in the terminal viewport.
mod files;
mod urls;

use super::Terminal;
pub(crate) use files::{FilePosition, FileReference};
use fux_vt::Hyperlink;
pub(super) use urls::{Index, web_urls};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WebId {
    Explicit(u64),
    Plain(usize, u16),
}

pub(super) fn is_web_link(link: &Hyperlink) -> bool {
    let uri = link.uri();
    // Bound the work per cell even for long, non-web OSC 8 destinations.
    ["https://", "http://"].iter().any(|prefix| {
        uri.get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
            && uri
                .as_bytes()
                .get(prefix.len())
                .is_some_and(|b| !matches!(b, b'/' | b'?' | b'#' | b' '))
    })
}

impl Terminal {
    pub(crate) fn web_link(&self, row: u16, col: u16) -> Option<(WebId, String)> {
        self.web_target(row, col, |id, uri| (id, uri.to_owned()))
    }

    pub(crate) fn web_id(&self, row: u16, col: u16) -> Option<WebId> {
        self.web_target(row, col, |id, _| id)
    }

    fn web_target<T>(&self, row: u16, col: u16, f: impl FnOnce(WebId, &str) -> T) -> Option<T> {
        let screen = self.screen();
        let y = screen.history_len() - self.scroll_offset() + usize::from(row);
        let line = screen.rows().nth(y)?;
        if let Some(link) = line.link(col.into()) {
            return (is_web_link(link) && !line.cell(col.into())?.attributes().hidden())
                .then(|| f(WebId::Explicit(link.key()), link.uri()));
        }
        let urls = self.urls();
        let pos = (y, col);
        let url = urls.get(urls.partition_point(|u| u.end < pos))?;
        (url.start <= pos).then(|| f(WebId::Plain(url.start.0, url.start.1), &url.uri))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::buffer::render_clipped;
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        style::{Color, Modifier},
    };

    #[test]
    fn links_follow_wide_glyphs_and_scrollback() {
        let mut term = Terminal::new(8, 2).unwrap();
        term.process_output(
            "\x1b]8;;https://example.org\x1b\\界x\x1b]8;;\x1b\\!\r\nnow\r\nlater".as_bytes(),
        )
        .unwrap();
        assert!(term.web_link(0, 0).is_none());
        term.scroll(1);
        for col in 0..3 {
            assert_eq!(term.web_link(0, col).unwrap().1, "https://example.org");
        }
        assert!(term.web_link(0, 3).is_none());
        let mut buffer = Buffer::empty(Rect::new(0, 0, 2, 1));
        render_clipped(&term, (-2, 0), (8, 2), &mut buffer);
        assert!(buffer[(0, 0)].modifier.contains(Modifier::UNDERLINED));
        assert!(!buffer[(1, 0)].modifier.contains(Modifier::UNDERLINED));
    }

    #[test]
    fn plain_links_follow_wrapped_cells_and_scrollback() {
        let mut term = Terminal::new(10, 2).unwrap();
        term.process_output("界 https://example.org/界.\r\nnext".as_bytes())
            .unwrap();
        let uri = "https://example.org/界";
        assert_eq!(term.web_link(0, 0).unwrap().1, uri);
        assert!(term.web_link(0, 6).is_none());
        term.scroll(2);
        assert!(term.web_link(0, 2).is_none());
        assert_eq!(term.web_link(0, 3).unwrap().1, uri);
        assert_eq!(term.web_id(0, 3), term.web_id(1, 4));
    }

    #[test]
    fn hover_only_highlights_the_pointed_occurrence_and_tracks_edits() {
        let mut term = Terminal::new(60, 2).unwrap();
        term.process_output(b"(https://e.org/a_(b)). https://e.org/a_(b)")
            .unwrap();
        let (id, uri) = term.web_link(0, 1).unwrap();
        assert_eq!(uri, "https://e.org/a_(b)");
        assert!(term.web_id(0, 1 + uri.len() as u16).is_none());
        term.hovered_link = Some(id);
        let mut cells = Buffer::empty(Rect::new(0, 0, 40, 1));
        render_clipped(&term, (-2, 0), (60, 2), &mut cells);
        for col in [0, 22] {
            assert!(cells[(col, 0)].modifier.contains(Modifier::UNDERLINED));
        }
        assert_eq!(cells[(0, 0)].fg, Color::LightCyan);
        assert_ne!(cells[(22, 0)].fg, Color::LightCyan);
        term.process_output(b"\r\x1b[2Kgone").unwrap();
        assert!(term.web_id(0, 1).is_none());
        term.process_output(b" http://").unwrap();
        assert!(term.web_id(0, 5).is_none());
        term.process_output(b"[::1]:8080/").unwrap();
        assert_eq!(term.web_link(0, 5).unwrap().1, "http://[::1]:8080/");
    }

    #[test]
    fn editing_one_line_preserves_later_links_and_reflow_updates_positions() {
        let mut term = Terminal::new(40, 4).unwrap();
        term.process_output(b"https://first.org\r\ntext\r\nhttps://second.org")
            .unwrap();
        assert_eq!(term.web_link(2, 0).unwrap().1, "https://second.org");
        term.process_output(b"\x1b[H\x1b[2Kgone").unwrap();
        assert!(term.web_id(0, 0).is_none());
        assert_eq!(term.web_link(2, 0).unwrap().1, "https://second.org");
        term.resize(12, 4).unwrap();
        assert_eq!(term.web_link(3, 0).unwrap().1, "https://second.org");
    }

    #[test]
    fn concealed_links_and_other_schemes_are_inert() {
        let mut term = Terminal::new(40, 1).unwrap();
        term.process_output(
            concat!(
                "\x1b]8;;file:///tmp/test\x07a",
                "\x1b]8;;javascript:alert(1)\x07b",
                "\x1b]8;;https://example.org\x07\x1b[8mc\x1b[28m",
                "\x1b]8;;javascript:alert(1)\x07https://example.org\x1b]8;;\x07",
                "\x1b[8m https://x.org\x1b[28m",
            )
            .as_bytes(),
        )
        .unwrap();
        for col in 0..40 {
            assert!(term.web_link(0, col).is_none());
        }
    }
}
