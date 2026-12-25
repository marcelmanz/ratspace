//! Draw component links below panes, then join them to each pane's own frame.

use ratatui::{
    buffer::{Buffer, CellDiffOption},
    layout::Rect,
    style::Color,
    symbols::merge::MergeStrategy,
};
use std::{num::NonZeroU16, time::Instant};

use super::{Multiplexer, Pane, PaneId, Space, TerminalRenderer};
use crate::compositor::state::space::{SpaceItem, Target};

/// Inclusive cell bounds. Keep off-screen endpoints signed until rasterization.
#[derive(Clone, Copy)]
struct Bounds {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

impl Bounds {
    fn new(left: i64, top: i64, width: u16, height: u16) -> Self {
        Self {
            left,
            top,
            right: left + i64::from(width) - 1,
            bottom: top + i64::from(height) - 1,
        }
    }

    fn transpose(self) -> Self {
        Self {
            left: self.top,
            top: self.left,
            right: self.bottom,
            bottom: self.right,
        }
    }
}

impl From<Rect> for Bounds {
    fn from(rect: Rect) -> Self {
        Self::new(rect.x.into(), rect.y.into(), rect.width, rect.height)
    }
}

struct Port {
    x: i64,
    y: i64,
    vertical: bool,
    mark: Mark,
    highlight: Option<Color>,
}

enum Mark {
    Join(&'static str),
    Arrow(&'static str),
}

impl Port {
    fn distance(&self, other: &Self) -> i64 {
        (self.x - other.x).abs() + (self.y - other.y).abs()
    }

    fn join(&self, cells: &mut Buffer) {
        // A top edge is a title strip, so its connector stops one cell above it.
        if matches!(self.mark, Mark::Join("╵")) {
            return;
        }
        if let (Ok(x), Ok(y)) = (u16::try_from(self.x), u16::try_from(self.y))
            && let Some(cell) = cells.cell_mut((x, y))
        {
            if let Some(color) = self.highlight {
                cell.set_fg(color);
            }
            match self.mark {
                Mark::Join(stroke) => cell.merge_symbol(stroke, MergeStrategy::Fuzzy),
                Mark::Arrow(arrow) => {
                    cell.merge_symbol(
                        match arrow {
                            "▸" => "╴",
                            "◂" => "╶",
                            "▾" => "╵",
                            _ => "╷",
                        },
                        MergeStrategy::Fuzzy,
                    );
                    // Overstrike the line in a single cell, even where routes coincide.
                    let Some(stroke @ '─'..='╿') = cell.symbol().chars().next() else {
                        cell.set_symbol(arrow);
                        return;
                    };
                    let symbol = format!("{stroke}{arrow}");
                    cell.set_symbol(&symbol)
                        .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::MIN))
                }
            };
        }
    }
}

// Round toward the leading edge even when a pane moves through the viewport origin.
fn middle(start: i64, end: i64) -> i64 {
    start + (end - start) / 2
}

/// Route along the larger gap, accounting for tall terminal cells. Transpose
/// vertical links so both orientations share one left-to-right routing rule.
fn route(
    mut a: Bounds,
    mut b: Bounds,
    canvas: Option<(&mut Buffer, Color, bool)>,
) -> Option<[Port; 2]> {
    let dx = (a.left - b.right).max(b.left - a.right);
    let dy = (a.top - b.bottom).max(b.top - a.bottom);
    if dx <= 0 && dy <= 0 {
        return None;
    }
    let vertical = dy > 0 && (dx <= 0 || (dy - 1) * 2 > dx - 1);
    if vertical {
        a = a.transpose();
        b = b.transpose();
    }
    let reversed = a.left > b.left;
    if reversed {
        std::mem::swap(&mut a, &mut b);
    }
    let (start, end) = (a.right, b.left);
    let port = |u, v, mark| {
        let (x, y) = if vertical { (v, u) } else { (u, v) };
        Port {
            x,
            y,
            vertical,
            mark,
            highlight: None,
        }
    };
    let arrow = match (vertical, reversed) {
        (false, false) => "▸",
        (false, true) => "◂",
        (true, false) => "▾",
        (true, true) => "▴",
    };
    let mut inline = false;
    let (y1, y2) = if end == start + 1 {
        // Touching frames only have room for a shared join, away from corners.
        let top = a.top.max(b.top) + 1;
        let bottom = a.bottom.min(b.bottom) - 1;
        if top > bottom {
            return None;
        }
        let y = middle(top, bottom);
        (y, y)
    } else {
        let (cells, color, framed) = canvas?;
        let y1 = middle(a.top, a.bottom);
        let y2 = middle(b.top, b.bottom);
        draw_step(cells, color, vertical, (start, y1), (end, y2));
        // Keep downward arrows in the gap, clear of the destination title.
        let (u, v) = if reversed {
            (start + 1, y1)
        } else {
            (end - 1, y2)
        };
        inline = (vertical && !reversed) || (!framed && (y1 == y2 || u != middle(start, end)));
        if inline {
            port(u, v, Mark::Arrow(arrow)).join(cells);
        }
        (y1, y2)
    };
    let mut ports = [
        port(start, y1, Mark::Join(if vertical { "╷" } else { "╶" })),
        port(end, y2, Mark::Join(if vertical { "╵" } else { "╴" })),
    ];
    if reversed {
        ports.reverse();
    }
    if !inline {
        // For touching rows, the upper pane's bottom border is the only free cell.
        let tip = if vertical && !reversed { 0 } else { 1 };
        ports[tip].mark = Mark::Arrow(arrow);
    }
    Some(ports)
}

/// Clip each leg before iterating. Both panes can be far outside the viewport.
fn draw_step(
    cells: &mut Buffer,
    color: Color,
    vertical: bool,
    (start, y1): (i64, i64),
    (end, y2): (i64, i64),
) {
    let (width, height) = (i64::from(cells.area.width), i64::from(cells.area.height));
    let (along, across) = if vertical {
        (height, width)
    } else {
        (width, height)
    };
    if end <= 0 || start >= along - 1 || y1.max(y2) < 0 || y1.min(y2) >= across {
        return;
    }
    let mut put = |u, v, horizontal: &str, transposed: &str| {
        if (0..along).contains(&u) && (0..across).contains(&v) {
            let (x, y, glyph) = if vertical {
                (v, u, transposed)
            } else {
                (u, v, horizontal)
            };
            let cell = &mut cells[(x as u16, y as u16)];
            // Ratatui's merge preserves non-border symbols, including stars.
            if matches!(cell.symbol().chars().next(), Some('─'..='╿')) {
                cell.merge_symbol(glyph, MergeStrategy::Fuzzy);
            } else {
                cell.set_symbol(glyph);
            }
            cell.set_fg(color);
        }
    };
    let mid = middle(start, end);
    for u in (start + 1).max(0)..end.min(along) {
        if y1 == y2 || u != mid {
            put(u, if u < mid { y1 } else { y2 }, "─", "│");
        }
    }
    if y1 == y2 {
        return;
    }
    for v in (y1.min(y2) + 1).max(0)..y1.max(y2).min(across) {
        put(mid, v, "│", "─");
    }
    if y1 < y2 {
        put(mid, y1, "╮", "╰");
        put(mid, y2, "╰", "╮");
    } else {
        put(mid, y1, "╯", "╯");
        put(mid, y2, "╭", "╭");
    }
}

#[derive(Default)]
pub(super) struct Ports(Vec<(PaneId, Port)>);

/// Walk the same three legs as draw_step, in source order. The midpoint must
/// round toward the smaller coordinate even when the signal travels backwards.
fn pulse(ports: &mut [Port; 2], step: i64, yellow: Color) -> Option<(u16, u16)> {
    let vertical = ports[0].vertical;
    let coordinates = |p: &Port| if vertical { (p.y, p.x) } else { (p.x, p.y) };
    let (start, y1) = coordinates(&ports[0]);
    let (end, y2) = coordinates(&ports[1]);
    let mid = middle(start.min(end), start.max(end));
    let first = (mid - start).abs();
    let turn = (y2 - y1).abs();
    let length = (end - start).abs() + turn;
    if step == 0 || step == length {
        ports[usize::from(step == length)].highlight = Some(yellow);
        return None;
    }
    let across = (step - first).clamp(0, turn);
    let u = start + (end - start).signum() * (step - across);
    let v = y1 + (y2 - y1).signum() * across;
    let (x, y) = if vertical { (v, u) } else { (u, v) };
    Some((x.try_into().ok()?, y.try_into().ok()?))
}

impl Ports {
    pub(super) fn join(&self, id: PaneId, cells: &mut Buffer) {
        for (pane, port) in &self.0 {
            if *pane == id {
                port.join(cells);
            }
        }
    }
}

pub(super) fn draw_space(
    renderer: &mut TerminalRenderer,
    space: &Space,
    mux: &Multiplexer,
    hidden: &[PaneId],
    now: Instant,
) -> Ports {
    let cells = &mut renderer.cells;
    let ui = &renderer.ui;
    let framed = renderer.pane_style.space_frame(false).is_some();
    let yellow = renderer.palette.resolve_color(Color::Yellow, ui.text);
    let bounds = |item: &SpaceItem| {
        let (x, y, w, h) = space.geometry_at(item, now);
        Bounds::new(
            x.floor() as i64 - space.x.floor() as i64,
            y.floor() as i64 - space.y.floor() as i64,
            w,
            h,
        )
    };
    let mut ports = Ports::default();
    let mut dots = Vec::new();
    for item in &space.items {
        let Target::Terminal(id) = item.target else {
            continue;
        };
        let Some(pane) = mux.pane(id) else { continue };
        for &source in &pane.sources {
            if (hidden.contains(&id) && !pane.is_dialog()) || mux.pane(source).is_none() {
                continue;
            }
            let Some(parent) = space.item(&Target::Terminal(source)) else {
                continue;
            };
            let focused = space.focus.as_ref().or(space.selected.as_ref());
            let color = if focused == Some(&item.target) || focused == Some(&parent.target) {
                ui.muted
            } else {
                let [r, g, b] = ui.star_medium;
                Color::Rgb(r, g, b)
            };
            if let Some(mut ends) =
                route(bounds(parent), bounds(item), Some((cells, color, framed)))
            {
                let length = ends[0].distance(&ends[1]);
                if let Some(step) = renderer.transfers.step(source, id, now, length)
                    && let Some(dot) = pulse(&mut ends, step, yellow)
                {
                    dots.push(dot);
                }
                let [a, b] = ends;
                ports.0.extend([(source, a), (id, b)]);
            }
        }
    }
    // Merge all crossing lines first. Panes drawn later still occlude the pulse.
    for dot in dots {
        if let Some(cell) = cells.cell_mut(dot) {
            cell.set_fg(yellow);
            let mut chars = cell.symbol().chars();
            if let (Some(stroke @ '─'..='╿'), None) = (chars.next(), chars.next()) {
                cell.set_symbol(&format!("{stroke}•"))
                    .set_diff_option(CellDiffOption::ForcedWidth(NonZeroU16::MIN));
            }
        }
    }
    ports
}

pub(super) fn draw_wire(cells: &mut Buffer, space: &Space, color: Color) {
    let local = |(x, y): (i64, i64)| (x - space.x.floor() as i64, y - space.y.floor() as i64);
    let dot = |cells: &mut Buffer, (x, y), symbol| {
        if let (Ok(x), Ok(y)) = (u16::try_from(x), u16::try_from(y))
            && let Some(cell) = cells.cell_mut((x, y))
        {
            cell.set_symbol(symbol).set_fg(color);
        }
    };
    if let Some(wire) = space.wire {
        let start = local(wire.from.point);
        let end = local(wire.to);
        let (mut a, mut b) = (start, end);
        let vertical = a.0.abs_diff(b.0) < a.1.abs_diff(b.1) * 2;
        if vertical {
            a = (a.1, a.0);
            b = (b.1, b.0);
        }
        if a.0 > b.0 {
            std::mem::swap(&mut a, &mut b)
        }
        draw_step(cells, color, vertical, a, b);
        dot(cells, start, "●");
        dot(cells, end, if wire.target.is_some() { "⊕" } else { "○" });
    } else if let Some(handle) = space.handle {
        dot(cells, local(handle.point), "⊕");
    }
}

pub(super) fn join_tiled(
    renderer: &mut TerminalRenderer,
    panes: &[(PaneId, &Pane, Rect)],
    floating: &[PaneId],
    hidden: &[PaneId],
) {
    let now = Instant::now();
    let style = renderer.pane_style;
    let yellow = renderer
        .palette
        .resolve_color(Color::Yellow, renderer.ui.text);
    let framed =
        |id, area| style.has_border(area) && !floating.contains(&id) && !hidden.contains(&id);
    for &(id, pane, area) in panes {
        for &source in &pane.sources {
            if framed(id, area)
                && let Some(&(_, _, parent)) = panes.iter().find(|(other, _, _)| *other == source)
                && framed(source, parent)
                && let Some(mut ports) = route(parent.into(), area.into(), None)
            {
                if let Some(step) = renderer.transfers.step(source, id, now, 1) {
                    ports[step as usize].highlight = Some(yellow);
                }
                for port in ports {
                    port.join(&mut renderer.cells);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::CellWidth;

    #[test]
    fn pulse_follows_both_turns_in_either_direction() {
        let a = Bounds::new(0, 0, 3, 3);
        let b = Bounds::new(7, 2, 3, 3);
        for (source, target) in [(a, b), (b, a), (a, b.transpose()), (b.transpose(), a)] {
            let mut cells = Buffer::empty(Rect::new(0, 0, 10, 10));
            let mut ends = route(source, target, Some((&mut cells, Color::Gray, true))).unwrap();
            let length = ends[0].distance(&ends[1]);
            let mut previous = (ends[0].x, ends[0].y);
            for step in 1..length {
                let point = pulse(&mut ends, step, Color::Yellow).unwrap();
                assert_ne!(cells[point].symbol(), " ");
                let next = (i64::from(point.0), i64::from(point.1));
                assert_eq!(previous.0.abs_diff(next.0) + previous.1.abs_diff(next.1), 1);
                previous = next;
            }
            assert_eq!(pulse(&mut ends, length, Color::Yellow), None);
            assert_eq!(ends[1].highlight, Some(Color::Yellow));
        }
    }

    #[test]
    fn touching_frames_join_only_along_the_shared_edge() {
        let mut cells = Buffer::with_lines(["┌──┐   ", "│  │┌─┐", "│  ││ │", "│  │└─┘", "└──┘   "]);
        let a = Bounds::new(0, 0, 4, 5);
        let b = Bounds::new(4, 1, 3, 3);
        let [right, left] = route(b, a, None).unwrap();
        assert_eq!((right.x, left.x), (4, 3));
        right.join(&mut cells);
        left.join(&mut cells);
        assert_eq!(cells[(3, 2)].symbol(), "├◂");
        assert_eq!(cells[(4, 2)].symbol(), "┤");
        assert!(route(a, Bounds::new(4, 3, 3, 3), None).is_none());
        assert!(route(a, Bounds::new(5, 0, 3, 3), None).is_none());
    }

    #[test]
    fn arrow_points_into_the_component_on_every_side() {
        let center = Bounds::new(5, 5, 3, 3);
        for (x, y, tip, arrow) in [
            (10, 5, (9, 6), "─▸"),
            (0, 5, (3, 6), "─◂"),
            (5, 10, (6, 9), "│▾"),
            (5, 0, (6, 3), "│▴"),
        ] {
            let mut cells = Buffer::empty(Rect::new(0, 0, 13, 13));
            let ports = route(
                center,
                Bounds::new(x, y, 3, 3),
                Some((&mut cells, Color::Gray, false)),
            )
            .unwrap();
            for port in ports {
                port.join(&mut cells);
            }
            assert_eq!(cells[tip].symbol(), arrow);
            assert_eq!(cells[tip].cell_width(), 1);
            assert_eq!(cells[((x + 1) as u16, (y + 1) as u16)].symbol(), " ");
        }
    }

    #[test]
    fn vertical_links_leave_the_title_intact() {
        let mut cells = Buffer::with_lines(["     ", "     ", "─────", "Title", "     ", "     "]);
        let a = Bounds::new(0, 0, 5, 3);
        let b = Bounds::new(0, 3, 5, 3);
        for port in route(a, b, None).unwrap() {
            port.join(&mut cells);
        }
        assert!(cells[(2, 2)].symbol().contains('▾'));
        assert_eq!(cells[(2, 3)].symbol(), "t");
    }

    #[test]
    fn framed_arrow_ends_on_destination_without_a_trailing_stroke() {
        let mut cells = Buffer::with_lines(["         ", "  │   │  ", "         "]);
        let [_, tip] = route(
            Bounds::new(0, 0, 3, 3),
            Bounds::new(6, 0, 3, 3),
            Some((&mut cells, Color::Gray, true)),
        )
        .unwrap();
        tip.join(&mut cells);
        assert_eq!(cells[(5, 1)].symbol(), "─");
        assert_eq!(cells[(6, 1)].symbol(), "┤▸");
    }

    #[test]
    fn step_tracks_pane_centers_in_both_orientations() {
        let mut cells = Buffer::empty(Rect::new(0, 0, 9, 9));
        let a = Bounds::new(0, 0, 3, 3);
        let b = Bounds::new(6, 2, 3, 3);
        route(a, b, Some((&mut cells, Color::Reset, false))).unwrap();
        assert_eq!(cells[(3, 1)].symbol(), "─");
        assert_eq!(cells[(4, 1)].symbol(), "╮");
        assert_eq!(cells[(4, 2)].symbol(), "│");
        assert_eq!(cells[(4, 3)].symbol(), "╰");
        assert_eq!(cells[(5, 3)].symbol(), "─▸");
        cells.reset();
        route(b.transpose(), a, Some((&mut cells, Color::Reset, false))).unwrap();
        assert_eq!(cells[(1, 3)].symbol(), "│▴");
        assert_eq!(cells[(1, 4)].symbol(), "╰");
        assert_eq!(cells[(2, 4)].symbol(), "─");
        assert_eq!(cells[(3, 4)].symbol(), "╮");
        assert_eq!(cells[(3, 5)].symbol(), "│");
    }

    #[test]
    fn offscreen_links_cross_and_merge_over_stars() {
        let mut cells = Buffer::with_lines(["   ", " ✦ ", "   "]);
        let a = Bounds::new(-1_000_000_000, 0, 3, 3);
        let b = Bounds::new(1_000_000_000, 0, 3, 3);
        route(a, b, Some((&mut cells, Color::Gray, false))).unwrap();
        route(
            a.transpose(),
            b.transpose(),
            Some((&mut cells, Color::Gray, false)),
        )
        .unwrap();
        assert_eq!(cells[(0, 1)].symbol(), "─");
        assert_eq!(cells[(1, 1)].symbol(), "┼");
        assert_eq!(cells[(1, 2)].symbol(), "│");
        assert_eq!(cells[(1, 1)].fg, Color::Gray);
    }

    #[test]
    fn overlapping_panes_have_no_link() {
        let mut cells = Buffer::empty(Rect::new(0, 0, 8, 8));
        let a = Bounds::new(1, 1, 4, 4);
        let b = Bounds::new(3, 2, 3, 3);
        assert!(route(a, b, Some((&mut cells, Color::Gray, false))).is_none());
        assert_eq!(cells, Buffer::empty(cells.area));
    }
}
