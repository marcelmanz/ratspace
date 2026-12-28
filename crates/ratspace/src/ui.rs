//! Space visuals shared by the desktop, session picker and native components.
pub(crate) mod picker;
use crate::config::ThemeConfig;
use anyhow::{Context, Result, bail};
use ratatui::{
    buffer::Buffer,
    style::{Color, Style},
};

pub(crate) const LOGO: [&str; 6] = [
    r"               __",
    r"   _________ _/ /__________  ____ _________",
    r"  / ___/ __ `/ __/ ___/ __ \/ __ `/ ___/ _ \",
    r" / /  / /_/ / /_(__  ) /_/ / /_/ / /__/  __/",
    r"/_/   \__,_/\__/____/ .___/\__,_/\___/\___/",
    r"                   /_/",
];

/// Draw stars in world coordinates, including their individual lifetimes.
#[optimize(speed)]
pub(crate) fn draw_space_stars(
    cells: &mut Buffer,
    world_x: i32,
    world_y: i32,
    tick: u8,
    theme: &UiPalette,
    twinkle_strength: u8,
) {
    const TILE_WIDTH: i64 = 8;
    const TILE_HEIGHT: i64 = 4;
    let left = i64::from(world_x);
    let top = i64::from(world_y);
    let right = left + i64::from(cells.area.width);
    let bottom = top + i64::from(cells.area.height);
    if right <= left || bottom <= top {
        return;
    }
    for tile_y in top.div_euclid(TILE_HEIGHT)..=(bottom - 1).div_euclid(TILE_HEIGHT) {
        for tile_x in left.div_euclid(TILE_WIDTH)..=(right - 1).div_euclid(TILE_WIDTH) {
            // Mix signed tile coordinates without a random seed or per-frame allocation.
            let mut hash = (tile_x as u64).wrapping_mul(0x9e3779b97f4a7c15)
                ^ (tile_y as u64).wrapping_mul(0xbf58476d1ce4e5b9);
            hash ^= hash >> 30;
            hash = hash.wrapping_mul(0xbf58476d1ce4e5b9);
            hash ^= hash >> 27;
            hash = hash.wrapping_mul(0x94d049bb133111eb);
            hash ^= hash >> 31;
            if hash & 1 == 0 {
                continue;
            }
            // Keep a few stars in place; the rest disappear between lifetimes.
            // A new position is chosen only while a star is fully invisible.
            let mut visibility = 8u8;
            if theme.animate_stars && (hash >> 18) & 3 != 0 {
                let age = tick.wrapping_add((hash >> 24) as u8);
                let phase = age % 64;
                visibility = match phase {
                    0..=7 => phase,
                    8..=35 => 8,
                    36..=43 => 44 - phase,
                    _ => 0,
                };
                if visibility == 0 {
                    continue;
                }
                hash ^= u64::from(age / 64).wrapping_mul(0x9e3779b97f4a7c15);
                hash ^= hash >> 30;
                hash = hash.wrapping_mul(0xbf58476d1ce4e5b9);
                hash ^= hash >> 27;
                hash = hash.wrapping_mul(0x94d049bb133111eb);
                hash ^= hash >> 31;
            }
            let x = tile_x * TILE_WIDTH + ((hash >> 1) % TILE_WIDTH as u64) as i64;
            let y = tile_y * TILE_HEIGHT + ((hash >> 4) % TILE_HEIGHT as u64) as i64;
            if x < left || x >= right || y < top || y >= bottom {
                continue;
            }
            let (symbol, [r, g, b]) = match (hash >> 6) & 7 {
                0 => ("✦", theme.star_bright),
                1 | 2 => ("*", theme.star_medium),
                _ => ("·", theme.star_dim),
            };
            let glow = if theme.animate_stars && (hash >> 9) & 3 != 0 {
                let phase = tick.wrapping_add((hash >> 11) as u8) % 16;
                (u16::from(twinkle_strength) * u16::from(phase.min(16 - phase)) / 8) as u8
            } else {
                0
            };
            let blend = |background: u8, star: u8| {
                (i32::from(background)
                    + (i32::from(star.saturating_add(glow)) - i32::from(background))
                        * i32::from(visibility)
                        / 8) as u8
            };
            let color = Color::Rgb(
                blend(theme.space_background[0], r),
                blend(theme.space_background[1], g),
                blend(theme.space_background[2], b),
            );
            let col = cells.area.x + (x - left) as u16;
            let row = cells.area.y + (y - top) as u16;
            cells[(col, row)].set_symbol(symbol).set_fg(color);
        }
    }
}

#[derive(PartialEq)]
pub(crate) struct UiPalette {
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) active: Color,
    pub(crate) selected: Color,
    pub(crate) inactive: Color,
    star_dim: [u8; 3],
    pub(crate) star_medium: [u8; 3],
    star_bright: [u8; 3],
    pub(crate) twinkle_strength: u8,
    pub(crate) animate_stars: bool,
    pub(crate) space_background: [u8; 3],
}

pub(crate) fn color(value: &str) -> Result<Color> {
    value
        .parse()
        .with_context(|| format!("invalid color {value}"))
}

impl UiPalette {
    pub(crate) fn new(theme: &ThemeConfig) -> Result<Self> {
        fn rgb(value: &str) -> Result<[u8; 3]> {
            let Color::Rgb(r, g, b) = color(value)? else {
                bail!("star color must be a hex RGB color: {value}")
            };
            Ok([r, g, b])
        }

        let ui = &theme.ui;
        Ok(Self {
            text: color(&ui.text)?,
            muted: color(&ui.muted)?,
            active: color(&ui.active)?,
            selected: color(&ui.selected)?,
            inactive: color(&ui.inactive)?,
            star_dim: rgb(&theme.space.star_dim)?,
            star_medium: rgb(&theme.space.star_medium)?,
            star_bright: rgb(&theme.space.star_bright)?,
            twinkle_strength: theme.space.twinkle_strength,
            animate_stars: theme.space.twinkle_strength > 0 && theme.space.twinkle_interval_ms > 0,
            space_background: rgb(&theme.space.background)?,
        })
    }

    pub(crate) fn background(&self) -> Color {
        let [r, g, b] = self.space_background;
        Color::Rgb(r, g, b)
    }

    pub(crate) fn sky(&self, cells: &mut Buffer, tick: u8) {
        cells.set_style(cells.area, Style::default().bg(self.background()));
        draw_space_stars(
            cells,
            0,
            0,
            tick,
            self,
            self.twinkle_strength
                .saturating_add(self.twinkle_strength / 2),
        );
    }
}

pub(crate) fn logo_width() -> u16 {
    LOGO.iter().map(|line| line.len()).max().unwrap_or_default() as u16
}

pub(crate) fn wordmark(cells: &mut Buffer, y: u16, style: Style) {
    let x = cells.area.width.saturating_sub(logo_width()) / 2;
    for (row, line) in LOGO.iter().enumerate() {
        cells.set_string(x, y + row as u16, line, style);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    fn star_theme(animate_stars: bool) -> UiPalette {
        UiPalette {
            text: Color::White,
            muted: Color::Gray,
            active: Color::Black,
            selected: Color::Black,
            inactive: Color::Black,
            star_dim: [57, 72, 91],
            star_medium: [88, 105, 126],
            star_bright: [130, 146, 165],
            twinkle_strength: 64,
            animate_stars,
            space_background: [17, 24, 39],
        }
    }

    #[test]
    fn stars_appear_and_disappear_over_their_lifetimes() {
        let theme = star_theme(true);
        let mut first = Buffer::empty(Rect::new(0, 0, 96, 48));
        let mut later = first.clone();
        draw_space_stars(&mut first, 0, 0, 0, &theme, theme.twinkle_strength);
        draw_space_stars(&mut later, 0, 0, 32, &theme, theme.twinkle_strength);
        assert!(
            first
                .content
                .iter()
                .zip(&later.content)
                .any(|(a, b)| a.symbol() != " " && b.symbol() == " ")
        );
        assert!(
            first
                .content
                .iter()
                .zip(&later.content)
                .any(|(a, b)| a.symbol() == " " && b.symbol() != " ")
        );
    }

    #[test]
    fn disabled_star_animation_keeps_the_field_stable() {
        let theme = star_theme(false);
        let mut first = Buffer::empty(Rect::new(0, 0, 96, 48));
        let mut later = first.clone();
        draw_space_stars(&mut first, 0, 0, 0, &theme, theme.twinkle_strength);
        draw_space_stars(&mut later, 0, 0, 100, &theme, theme.twinkle_strength);
        assert_eq!(first, later);
    }
}
