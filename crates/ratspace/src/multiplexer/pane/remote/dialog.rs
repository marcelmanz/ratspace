//! Draw over either terminal cells or the dimmed last frame of a graphical app.
use ratatui::{
    buffer::Buffer,
    layout::{Margin, Rect},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, BorderType, Clear, Widget},
};

// An explicit fill stays opaque even when normal pane backgrounds are translucent.
const SURFACE: Color = Color::Rgb(28, 38, 55);
const TEXT: Color = Color::Rgb(223, 231, 242);
const MUTED: Color = Color::Rgb(157, 174, 197);
const WARNING: Color = Color::Rgb(245, 156, 154);

fn panel(buf: &mut Buffer, width: usize, height: u16) -> Rect {
    let area = buf.area;
    let w = width.min(usize::from(area.width)) as u16;
    let h = height.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    // Styling alone leaves the old symbols and attributes intact.
    Clear.render(rect, buf);
    buf.set_style(rect, Style::new().bg(SURFACE).fg(TEXT));
    rect
}

pub(super) fn offline(buf: &mut Buffer, host: &str, accent: Color) {
    let line = Line::from(vec![
        "● Offline".fg(accent).bold(),
        "  ".into(),
        host.into(),
    ]);
    let area = panel(buf, line.width() + 4, 1);
    line.centered().render(area, buf);
}

pub(super) fn confirm(buf: &mut Buffer, host: Option<&str>, accent: Color) {
    let close = host.map(|name| format!("Close on {name}"));
    let width = close.as_deref().map_or(0, |s| Line::from(s).width());
    let rows = if close.is_some() { 3 } else { 2 };
    let framed = buf.area.width >= 24 && buf.area.height >= rows + 2;
    let full_height = if host.is_some() { 9 } else { 6 };
    let roomy = buf.area.width >= 32 && buf.area.height >= full_height;
    let height = match (roomy, framed) {
        (true, _) => full_height,
        (_, true) => rows + 2,
        _ => rows,
    };
    let area = panel(buf, (width + 9).max(32), height);
    let body = if framed {
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(Style::new().fg(accent))
            .title(" Remote pane ".bold())
            .render(area, buf);
        area.inner(Margin::new(2, 1))
    } else {
        area
    };

    let mut lines = body.rows();
    let mut draw = |line: Line| {
        if let Some(row) = lines.next() {
            line.render(row, buf);
        }
    };
    let gap = if framed { "  " } else { " " };
    draw(Line::from(vec![
        " r ".bg(accent).fg(SURFACE).bold(),
        gap.into(),
        "Remove locally".into(),
    ]));
    if roomy {
        let detail = if host.is_some() {
            "     Keeps it running"
        } else {
            "     The remote is offline"
        };
        draw(Line::from(detail).fg(MUTED));
        draw(Line::default());
    }
    if let Some(label) = close {
        draw(Line::from(vec![
            " c ".bg(WARNING).fg(SURFACE).bold(),
            gap.into(),
            label.into(),
        ]));
        if roomy {
            draw(Line::from("     Closes it for everyone").fg(MUTED));
            draw(Line::default());
        }
    }
    draw(Line::from(vec![
        "Esc".fg(MUTED).bold(),
        gap.into(),
        "Cancel".fg(MUTED),
    ]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{buffer::Cell, style::Modifier};

    fn background(w: u16, h: u16) -> Buffer {
        let mut cell = Cell::new("▀");
        cell.set_style(Style::new().bg(Color::Red).dim().reversed());
        Buffer::filled(Rect::new(0, 0, w, h), cell)
    }

    fn text(buf: &Buffer) -> String {
        buf.area
            .rows()
            .map(|row| row.positions().map(|p| buf[p].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn dialog_replaces_the_whole_rectangle_and_nothing_outside_it() {
        let mut buf = background(60, 16);
        let original = buf[(0, 0)].clone();
        confirm(&mut buf, Some("server"), Color::Cyan);
        let area = Rect::new(14, 3, 32, 9);
        for pos in buf.area.positions() {
            let cell = &buf[pos];
            if area.contains(pos) {
                assert_ne!(cell.symbol(), "▀");
                assert!(!cell.modifier.intersects(Modifier::DIM | Modifier::REVERSED));
                assert!(matches!(cell.bg, SURFACE | Color::Cyan | WARNING));
            } else {
                assert_eq!(cell, &original);
            }
        }
        let dialog = text(&buf);
        assert!(dialog.contains("Remove locally"));
        assert!(dialog.contains("Close on server"));
        assert!(dialog.contains("Esc  Cancel"));
    }

    #[test]
    fn small_splits_keep_actions_and_offline_panes_omit_remote_close() {
        let mut buf = background(18, 3);
        confirm(&mut buf, Some("lab"), Color::Cyan);
        assert_eq!(
            text(&buf),
            " r  Remove locally\n c  Close on lab  \nEsc Cancel        "
        );
        let mut buf = background(24, 4);
        confirm(&mut buf, None, Color::Cyan);
        let dialog = text(&buf);
        assert!(dialog.contains("Remove locally") && dialog.contains("Cancel"));
        assert!(!dialog.contains("Close on") && !dialog.contains('▀'));
        offline(&mut buf, "lab", Color::Cyan);
        assert!(text(&buf).contains("  ● Offline  lab  "));
    }
}
