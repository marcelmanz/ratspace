use super::{Terminal, links::WebId};
use fux_vt::{Attributes, Color as VtColor, Mode, UnderlineStyle};
use ratatui::{
    buffer::Buffer as RatatuiBuffer,
    style::{Color, Modifier, Style},
};

/// Render the visible part of a VT screen into a cleared pane. Space origins can be negative.
#[optimize(speed)]
pub(crate) fn render_clipped(
    terminal: &Terminal,
    origin: (i32, i32),
    size: (u16, u16),
    buffer: &mut RatatuiBuffer,
) {
    let screen = terminal.screen();
    let window = screen.window();
    let (x, y) = origin;
    let width = i32::from(size.0.min(window.cols()));
    let height = i32::from(size.1.min(window.rows()));
    let left = x.max(i32::from(buffer.area.x));
    let top = y.max(i32::from(buffer.area.y));
    let right = x.saturating_add(width).min(i32::from(buffer.area.right()));
    let bottom = y
        .saturating_add(height)
        .min(i32::from(buffer.area.bottom()));
    if left >= right || top >= bottom {
        return;
    }
    let urls = terminal.urls();
    let reverse = screen.mode(Mode::ReverseVideo);
    let start = screen
        .history_len()
        .saturating_sub(terminal.scroll_offset());
    let first_row = (top - y) as usize;
    let first_col = (left - x) as usize;
    for (dest_y, row) in (top..bottom).zip(screen.rows().skip(start + first_row)) {
        let y_abs = start + (dest_y - y) as usize;
        let mut next = urls.partition_point(|url| url.end < (y_abs, first_col as u16));
        for (dest_x, cell) in (left..right).zip(row.cells().skip(first_col)) {
            if cell.is_wide_continuation() || (cell.is_wide() && dest_x + 1 >= right) {
                continue;
            }
            let attributes = cell.attributes();
            let symbol = if attributes.hidden() {
                " "
            } else {
                cell.shown()
            };
            let selected = terminal.selection.is_some_and(|s| {
                s.contains((dest_y - y) as usize, (dest_x - x) as u16, cell.is_wide())
            });
            let mut style = cell_style(attributes, reverse ^ selected);
            if let Some(vi) = terminal.vi.as_deref() {
                let pos = (start + (dest_y - y) as usize, (dest_x - x) as u16);
                let contains =
                    |s: super::selection::Selection| s.contains(pos.0, pos.1, cell.is_wide());
                if pos == vi.cursor {
                    style = Style::default().fg(Color::Black).bg(Color::Yellow);
                } else if vi.selection.is_some_and(contains) {
                    style = cell_style(attributes, !reverse);
                } else if vi.search.highlight.is_some_and(contains) {
                    style = Style::default().fg(Color::Black).bg(Color::LightBlue);
                }
            }
            let col = (dest_x - x) as u16;
            let pos = (y_abs, col);
            while urls.get(next).is_some_and(|url| url.end < pos) {
                next += 1;
            }
            let link = if let Some(url) = urls.get(next).filter(|url| url.start <= pos) {
                Some(WebId::Plain(url.start.0, url.start.1))
            } else if row.has_links() && !attributes.hidden() {
                row.link(col.into())
                    .filter(|l| super::links::is_web_link(l))
                    .map(|l| WebId::Explicit(l.key()))
            } else {
                None
            };
            if let Some(link) = link {
                style = style.add_modifier(Modifier::UNDERLINED);
                if terminal.hovered_link == Some(link) && !selected && !terminal.vi_active() {
                    let color = if style.fg == Some(Color::Indexed(14)) {
                        Color::LightYellow
                    } else {
                        Color::LightCyan
                    };
                    style = style.fg(color).remove_modifier(Modifier::DIM);
                }
            }
            let pos = (dest_x as u16, dest_y as u16);
            // Printable ASCII already occupies one cell. Keep Ratatui's grapheme
            // and width handling for everything else.
            if matches!(symbol.as_bytes(), [b' '..=b'~']) {
                buffer[pos].set_symbol(symbol).set_style(style);
            } else {
                buffer.set_stringn(
                    pos.0,
                    pos.1,
                    symbol,
                    if cell.is_wide() { 2 } else { 1 },
                    style,
                );
            }
        }
    }
}

fn cell_style(attributes: Attributes, reverse_video: bool) -> Style {
    let style = Style::default()
        .fg(color(attributes.foreground()))
        .bg(color(attributes.background()));
    let mut modifiers = Modifier::empty();
    if attributes.bold() {
        modifiers |= Modifier::BOLD;
    }
    if attributes.dim() {
        modifiers |= Modifier::DIM;
    }
    if attributes.italic() {
        modifiers |= Modifier::ITALIC;
    }
    if attributes.underline_style() != UnderlineStyle::None {
        modifiers |= Modifier::UNDERLINED;
    }
    if attributes.strikeout() {
        modifiers |= Modifier::CROSSED_OUT;
    }
    if attributes.inverse() ^ reverse_video {
        modifiers |= Modifier::REVERSED;
    }
    style.add_modifier(modifiers)
}

fn color(color: VtColor) -> Color {
    match color {
        VtColor::Default => Color::Reset,
        VtColor::Idx(index) => Color::Indexed(index),
        VtColor::Rgb(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::selection::Selection;
    use ratatui::layout::Rect;

    #[test]
    fn ascii_and_unicode_keep_styles_and_selection_across_clipping() {
        let mut term = Terminal::new(12, 2).unwrap();
        term.process_output("\x1b[1;31mAB\x1b[0m界e\u{301}\x1b[8mX".as_bytes())
            .unwrap();
        term.selection = Some(Selection::new((0, 1), (0, 2)));
        let mut cells = RatatuiBuffer::empty(Rect::new(0, 0, 6, 1));
        render_clipped(&term, (-1, 0), (12, 2), &mut cells);
        let first = &cells[(0, 0)];
        assert_eq!(first.symbol(), "B");
        assert_eq!(first.fg, Color::Indexed(1));
        assert!(first.modifier.contains(Modifier::BOLD | Modifier::REVERSED));
        assert_eq!(cells[(1, 0)].symbol(), "界");
        assert!(cells[(1, 0)].modifier.contains(Modifier::REVERSED));
        assert_eq!(cells[(2, 0)].symbol(), " ");
        assert_eq!(cells[(3, 0)].symbol(), "e\u{301}");
        assert_eq!(cells[(4, 0)].symbol(), " ");
    }

    #[test]
    fn clipped_wide_glyph_does_not_overwrite_a_neighbor() {
        let mut term = Terminal::new(5, 1).unwrap();
        term.process_output("a界b".as_bytes()).unwrap();
        let mut cells = RatatuiBuffer::empty(Rect::new(0, 0, 4, 1));
        cells[(2, 0)].set_symbol("|");
        render_clipped(&term, (0, 0), (2, 1), &mut cells);
        assert_eq!(cells[(0, 0)].symbol(), "a");
        assert_eq!(cells[(1, 0)].symbol(), " ");
        assert_eq!(cells[(2, 0)].symbol(), "|");
    }

    #[test]
    fn clipped_rows_start_at_the_visible_scrollback_offset() {
        let mut term = Terminal::new(5, 2).unwrap();
        term.process_output(b"a\r\nb\r\nc\r\nd").unwrap();
        term.scroll(1);
        let mut cells = RatatuiBuffer::empty(Rect::new(0, 0, 1, 1));
        render_clipped(&term, (0, -1), (5, 2), &mut cells);
        assert_eq!(cells[(0, 0)].symbol(), "c");
    }
}
