//! The same one-row title strip for tiled, floating and Space panes.
use ratatui::{
    buffer::{Buffer, CellWidth},
    layout::Rect,
    style::{Color, Style},
    text::Span,
    widgets::Widget,
};

use super::{Pane, TerminalRenderer, UiPalette, program_marker};
use crate::terminal::status::{Report, State};

impl UiPalette {
    pub(super) fn header(&self, focused: bool, selected: bool) -> Style {
        if focused {
            Style::default().fg(self.text).bg(self.active)
        } else if selected {
            Style::default().fg(self.text).bg(self.selected)
        } else {
            Style::default().fg(self.muted).bg(self.inactive)
        }
    }
}

pub(super) struct Title<'a> {
    text: &'a str,
    accent: Option<Color>,
    name_width: u16,
}

impl<'a> From<&'a str> for Title<'a> {
    fn from(text: &'a str) -> Self {
        Self {
            text,
            accent: None,
            name_width: 0,
        }
    }
}

impl<'a> From<&'a Pane> for Title<'a> {
    fn from(pane: &'a Pane) -> Self {
        let mut title = Self::from(pane.header_title());
        if let Some(remote) = pane.remote() {
            title.accent = Some(remote.profile.color.fg());
            title.name_width = remote.display_name().cell_width();
        }
        title
    }
}

impl TerminalRenderer {
    pub(super) fn draw_grid_frame(&mut self, pane: &Pane, area: Rect, active: bool, grabbed: bool) {
        self.pane_style
            .frame(active, grabbed)
            .render(area, &mut self.cells);
        let inner = self.pane_style.inner_area(area);
        self.renderer
            .cover_edges(area.x.into(), area.y.into(), area.width, area.height);
        if inner.y > area.y {
            self.draw_header(
                (inner.x.into(), area.y.into()),
                inner.width,
                inner.x > area.x,
                (active, grabbed),
                pane.into(),
                pane.statuses().indicator(),
            );
        }
    }

    pub(super) fn draw_header(
        &mut self,
        (x, y): (i32, i32),
        width: u16,
        framed: bool,
        (focused, selected): (bool, bool),
        title: Title<'_>,
        status: Option<&Report>,
    ) {
        let style = self.ui.header(focused, selected);
        let caps = if !framed || width == 0 {
            Caps::None
        } else if let Some(color) = self.pane_style.rounded_border(focused)
            && let Color::Rgb(r, g, b) = self.palette.resolve_color(color, self.ui.text)
        {
            self.renderer
                .rounded_top_edge(x - 1, y, width.saturating_add(2), [r, g, b]);
            Caps::Rounded
        } else {
            Caps::Flat
        };
        draw(&mut self.cells, (x, y), width, caps, style, title, status);
    }
}

enum Caps {
    None,
    Flat,
    Rounded,
}

/// Clip in pane coordinates so panning past the left edge never shifts the title.
fn draw(
    cells: &mut Buffer,
    (left, row): (i32, i32),
    width: u16,
    caps: Caps,
    style: Style,
    title: Title<'_>,
    status: Option<&Report>,
) {
    let end = left + i32::from(width);
    let right = end.min(i32::from(cells.area.width));
    if row < 0 || row >= i32::from(cells.area.height) || width == 0 {
        return;
    }
    let y = row as u16;
    // The side strokes run through the middle of their cells.
    if !matches!(caps, Caps::None) {
        for (x, cap) in [(left - 1, "▐"), (end, "▌")] {
            if let Ok(x) = u16::try_from(x)
                && let Some(cell) = cells.cell_mut((x, y))
            {
                cell.reset();
                if matches!(caps, Caps::Rounded) {
                    cell.set_style(style);
                } else {
                    cell.set_symbol(cap).set_fg(style.bg.unwrap_or_default());
                }
            }
        }
    }
    if left.max(0) >= right {
        return;
    }
    for x in left.max(0)..right {
        let cell = &mut cells[(x as u16, y)];
        cell.reset();
        cell.set_style(style);
    }
    if left >= 0 {
        cells[(left as u16, y)].set_symbol("⠿");
    }
    let mut limit = end;
    if width > 1
        && let Some(report) = status
    {
        let (symbol, color) = program_marker(report.state);
        let progress = report.progress.map(|n| match report.state {
            State::Blocked => format!("? {n}%"),
            _ => format!("{n}%"),
        });
        let label = progress
            .as_deref()
            .filter(|s| s.len() < usize::from(width))
            .unwrap_or(symbol);
        let start = end - i32::from(label.cell_width());
        if start >= 0 && end <= right {
            cells.set_string(start as u16, y, label, style.fg(color));
        }
        limit = start - 1;
    }
    let mut x = left + 2;
    if x >= limit.min(right) {
        return;
    }
    let truncated = i32::from(title.text.cell_width()) > limit - x;
    if truncated {
        limit -= 1;
        if limit >= 0 && limit < right {
            cells[(limit as u16, y)].set_symbol("…");
        }
    }
    let name_end = x + i32::from(title.name_width);
    for grapheme in Span::raw(title.text).styled_graphemes(style) {
        let width = i32::from(grapheme.symbol.cell_width());
        if x + width > limit.min(right) {
            break;
        }
        if x >= 0 && width > 0 {
            let cell = &mut cells[(x as u16, y)];
            cell.set_symbol(grapheme.symbol);
            if x < name_end
                && let Some(color) = title.accent
            {
                cell.set_fg(color);
            }
        }
        x += width;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn header_clips_wide_text_without_moving_or_overwriting_the_frame() {
        let mut cells = Buffer::with_lines(["XXXXXXXXXX"]);
        draw(
            &mut cells,
            (1, 0),
            8,
            Caps::None,
            Style::default(),
            "文abcdef".into(),
            None,
        );
        assert_eq!(cells[(0, 0)].symbol(), "X");
        assert_eq!(cells[(1, 0)].symbol(), "⠿");
        assert_eq!(cells[(3, 0)].symbol(), "文");
        assert_eq!(cells[(5, 0)].symbol(), "a");
        assert_eq!(cells[(8, 0)].symbol(), "…");
        assert_eq!(cells[(9, 0)].symbol(), "X");
        draw(
            &mut cells,
            (-3, 0),
            10,
            Caps::None,
            Style::default(),
            "文abc".into(),
            None,
        );
        assert_eq!(cells[(0, 0)].symbol(), " ");
        assert_eq!(cells[(1, 0)].symbol(), "a");
    }

    #[test]
    fn remote_accent_stops_after_the_name_when_panned() {
        let mut cells = Buffer::with_lines(["          "]);
        draw(
            &mut cells,
            (-4, 0),
            14,
            Caps::None,
            Style::default().fg(Color::White),
            Title {
                text: "文lab · bash",
                accent: Some(Color::Cyan),
                name_width: 5,
            },
            None,
        );
        assert_eq!(cells[(0, 0)].symbol(), "l");
        assert_eq!(cells[(2, 0)].fg, Color::Cyan);
        assert_eq!(cells[(3, 0)].fg, Color::White);
    }

    #[test]
    fn status_keeps_its_place_even_on_tiny_panes() {
        let mut cells = Buffer::with_lines(["XXXXXXXXXXXX"]);
        let report: Report = serde_json::from_str(r#"{"state":"blocked","progress":42}"#).unwrap();
        let style = Style::default().bg(Color::Blue);
        draw(
            &mut cells,
            (0, 0),
            12,
            Caps::None,
            style,
            "Preview".into(),
            Some(&report),
        );
        assert_eq!(cells[(5, 0)].symbol(), "…");
        assert_eq!(cells[(7, 0)].symbol(), "?");
        assert_eq!(cells[(11, 0)].symbol(), "%");
        assert_eq!(cells[(11, 0)].bg, Color::Blue);
        draw(
            &mut cells,
            (0, 0),
            2,
            Caps::None,
            style,
            "Preview".into(),
            Some(&report),
        );
        assert_eq!(cells[(0, 0)].symbol(), "⠿");
        assert_eq!(cells[(1, 0)].symbol(), "?");
    }
}
