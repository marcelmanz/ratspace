use crate::View;
use ratatui::{
    buffer::Buffer,
    layout::{Margin, Rect},
    style::{Color, Modifier, Style},
    widgets::{Block, Widget},
};
pub(super) const SKY: Color = Color::Rgb(13, 19, 32);
const STAR: Color = Color::Rgb(85, 101, 139);
pub(super) const GOLD: Color = Color::Rgb(241, 193, 85);

pub(super) fn crop(grid: &Buffer, r: Rect) -> (u16, u16) {
    let (w, h) = (r.width - 2, r.height - 2);
    if grid.area.width <= w && grid.area.height <= h {
        return (0, 0);
    }
    let i = grid
        .content
        .iter()
        .rposition(|c| c.modifier.contains(Modifier::REVERSED))
        .or_else(|| grid.content.iter().rposition(|c| c.symbol() != " "))
        .unwrap_or(0);
    let col = (i % usize::from(grid.area.width)) as u16;
    let row = (i / usize::from(grid.area.width)) as u16;
    (
        col.saturating_add(1).saturating_sub(w),
        row.saturating_add(1).saturating_sub(h),
    )
}

impl View {
    pub(super) fn draw(&mut self, b: &mut Buffer) {
        let Some(meta) = &self.meta else { return };
        if b.area.width < 3 || b.area.height < 2 {
            return;
        }
        if self.space {
            for y in 0..b.area.height {
                for x in 0..b.area.width {
                    let n = (x as i32 - (self.camera.x / 4.) as i32).wrapping_mul(15731)
                        ^ (y as i32 - (self.camera.y / 4.) as i32).wrapping_mul(789221);
                    let c = &mut b[(x, y)];
                    c.set_bg(SKY);
                    match n.unsigned_abs() % 131 {
                        2 => {
                            c.set_symbol("✦").set_fg(STAR);
                        }
                        5..=7 => {
                            c.set_symbol("·").set_fg(STAR);
                        }
                        _ => {}
                    }
                }
            }
            for p in &meta.panes {
                for src in &p.sources {
                    let find = |id| self.regions.iter().find(|r| r.id == id).map(|r| r.area);
                    if let (Some(a), Some(z)) = (find(*src), find(p.id)) {
                        let progress = self
                            .frames
                            .get(src)
                            .and_then(|s| s.changed)
                            .map(|t| t.elapsed().as_secs_f32() / 0.32)
                            .unwrap_or(1.);
                        connector(b, a, z, progress);
                    }
                }
            }
        }
        let kitty = self.kitty_pane();
        for r in &self.regions {
            let Some(pane) = meta.panes.iter().find(|p| p.id == r.id) else {
                continue;
            };
            let area = r.area;
            for y in area.rows() {
                for x in y.x..y.right() {
                    b[(x, y.y)].reset();
                }
            }
            let title = format!(
                " ⠿ {} ",
                pane.title
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(area.width as usize)
                    .collect::<String>()
            );
            Block::bordered()
                .border_style(Style::new().fg(if self.active == r.id { GOLD } else { STAR }))
                .title(title)
                .render(area, b);
            let Some(frame) = self.frames.get_mut(&r.id) else {
                continue;
            };
            let inner = area.inner(Margin::new(1, 1));
            if pane.graphical && frame.image.is_some() {
                frame.draw_image(b, inner, kitty == Some(r.id));
                continue;
            }
            if let Some(grid) = &frame.grid {
                let (sx, sy) = crop(grid, area);
                for y in 0..inner.height.min(grid.area.height.saturating_sub(sy)) {
                    for x in 0..inner.width.min(grid.area.width.saturating_sub(sx)) {
                        let c = &grid[(x + sx, y + sy)];
                        if !c.symbol().chars().any(char::is_control) {
                            b[(x + inner.x, y + inner.y)].clone_from(c)
                        }
                    }
                }
                if let Some(image) = &frame.image {
                    let dest = Rect::new(
                        inner.x.saturating_add(image.area.x),
                        inner.y.saturating_add(image.area.y),
                        image.area.width,
                        image.area.height,
                    )
                    .intersection(inner);
                    frame.draw_image(b, dest, false);
                }
            }
        }
        if meta.panes.is_empty() {
            let hint = if b.area.width >= 32 {
                "Press Enter to open a terminal"
            } else {
                "Enter: open terminal"
            };
            b.set_stringn(
                b.area.width.saturating_sub(hint.len() as u16) / 2,
                (b.area.height - 1) / 2,
                hint,
                b.area.width as usize,
                Style::new().fg(GOLD),
            );
        }
        let status = if self.confirm.is_some() {
            format!(" [c] Close on {}   [Esc] Cancel", meta.host)
        } else if let Some(mode) = self.mode {
            format!(
                " {} · arrows or hjkl · Esc to finish",
                if mode == 'm' { "Move" } else { "Resize" }
            )
        } else if let Some((notice, _)) = &self.notice {
            format!(" ✦ {notice}")
        } else {
            let tabs = meta
                .tabs
                .iter()
                .enumerate()
                .map(|(i, t)| {
                    if i == self.tab {
                        format!("[{}]", t.number)
                    } else {
                        t.number.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("  ");
            format!(
                " {tabs}   {}:{}  {}",
                meta.host,
                meta.session,
                if self.space { "Space" } else { "" }
            )
        };
        let (end, y) = b.set_stringn(
            0,
            b.area.height - 1,
            status.replace(char::is_control, ""),
            b.area.width as usize,
            Style::new().fg(GOLD).bg(SKY),
        );
        if self.help_offset.is_some() {
            self.draw_help(b);
        } else if self.confirm.is_none() && self.mode.is_none() && self.notice.is_none() {
            let leader = self.leader_name();
            let hint = "+? Help ";
            let x = b
                .area
                .width
                .saturating_sub((leader.len() + hint.len()) as u16);
            if x > end {
                let style = Style::new().fg(GOLD).bg(SKY);
                b.set_string(x, y, leader, style);
                b.set_string(x + leader.len() as u16, y, hint, style);
            }
        }
    }
}

fn connector(b: &mut Buffer, a: Rect, z: Rect, t: f32) {
    let (x, y) = (a.x + a.width / 2, a.y + a.height / 2);
    let (u, v) = (z.x + z.width / 2, z.y + z.height / 2);
    for i in x.min(u)..=x.max(u) {
        b[(i, y)].set_symbol("─").set_fg(STAR);
    }
    for j in y.min(v)..=y.max(v) {
        b[(u, j)].set_symbol("│").set_fg(STAR);
    }
    let bend = match (x < u, y < v) {
        (true, true) => "╮",
        (true, false) => "╯",
        (false, true) => "╭",
        (false, false) => "╰",
    };
    if x != u && y != v {
        b[(u, y)].set_symbol(bend);
    }
    if t < 1. {
        let n = ((x.abs_diff(u) as f32 + y.abs_diff(v) as f32) * t) as u16;
        let step = |i: u16, j: u16, d: u16| if i < j { i + d } else { i - d };
        let pos = if n < x.abs_diff(u) {
            (step(x, u, n), y)
        } else {
            (u, step(y, v, n - x.abs_diff(u)))
        };
        b[pos].set_symbol("●").set_fg(GOLD);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_the_cursor_when_a_host_grid_is_larger_than_the_terminal() {
        let mut grid = Buffer::empty(Rect::new(0, 0, 100, 50));
        grid[(98, 47)].modifier = Modifier::REVERSED;
        assert_eq!(crop(&grid, Rect::new(0, 0, 42, 22)), (59, 28));
    }
}
