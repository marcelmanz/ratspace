mod connectors;
mod header;
mod pane_fonts;
pub(super) use pane_fonts::FontLayer;

use anyhow::{Context, Result, bail};
use fux_vt::{Mode, Screen};
use ratatui::style::{Color, Modifier, Style};
use ratatui::{buffer::Buffer as RatatuiBuffer, layout::Rect};
use ratatui_smithay::RatatuiSmithay;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::Rectangle;

use crate::{
    config::{BarConfig, FontConfig, StatusColors, ThemeConfig, UiThemeConfig},
    multiplexer::{Multiplexer, MultiplexerAction, Pane, PaneId},
    terminal::{buffer::Buffer, status::State as ProgramState},
};

use super::{palette::Palette, pane_style::PaneStyle, state::space::Space};

const FONT_SIZE_STEP: f32 = 1.0;
const MIN_FONT_SIZE: f32 = 8.0;
const MAX_FONT_SIZE: f32 = 72.0;

struct TabCache {
    tabs: Vec<TabLabel>,
    active: usize,
    output_width: i32,
    notice: Option<&'static str>,
    status: Vec<super::status::Block>,
}

struct TabLabel {
    name: String,
    status: Option<ProgramState>,
}

fn draw_pane(pane: &Pane, area: Rect, cells: &mut RatatuiBuffer) {
    if let Some(terminal) = pane.terminal() {
        let rows: Vec<_> = (0..area.height).collect();
        Buffer::new(terminal, area).render_rows(&rows, cells);
    } else {
        draw_component(
            pane,
            (area.x.into(), area.y.into()),
            (area.width, area.height),
            cells,
        );
    }
}

/// Clip the retained pane-local frame to the viewport, including negative Space origins.
fn draw_component(
    pane: &Pane,
    (x, y): (i32, i32),
    (width, height): (u16, u16),
    cells: &mut RatatuiBuffer,
) {
    let Some(frame) = pane.component_frame() else {
        return;
    };
    draw_frame(frame, (x, y), (width, height), cells);
}

fn draw_frame(
    frame: &RatatuiBuffer,
    (x, y): (i32, i32),
    (width, height): (u16, u16),
    cells: &mut RatatuiBuffer,
) {
    let left = x.max(0);
    let right = (x + i32::from(width.min(frame.area.width))).min(i32::from(cells.area.width));
    if right <= left {
        return;
    }
    let bottom = (y + i32::from(height.min(frame.area.height))).min(i32::from(cells.area.height));
    let len = (right - left) as usize;
    for row in y.max(0)..bottom {
        let src = frame.index_of((left - x) as u16, (row - y) as u16);
        let dst = cells.index_of(left as u16, row as u16);
        cells.content[dst..dst + len].clone_from_slice(&frame.content[src..src + len]);
    }
}

/// Only the last cells remain during exit. The PTY and input target are gone.
pub(super) struct PaneExit {
    started: std::time::Instant,
    origin: (f64, f64),
    frame: RatatuiBuffer,
    title: String,
}

impl PaneExit {
    pub(super) fn capture(
        pane: &Pane,
        (x, y, width, height): (f64, f64, u16, u16),
        style: PaneStyle,
    ) -> Option<Self> {
        if usize::from(width) * usize::from(height) > 131072 {
            return None;
        }
        let mut frame = RatatuiBuffer::empty(Rect::new(0, 0, width, height));
        let (ix, iy, w, h) = style.space_content(width, height);
        draw_pane(pane, Rect::new(ix, iy, w, h), &mut frame);
        Some(Self {
            started: std::time::Instant::now(),
            origin: (x, y),
            title: pane.title().to_owned(),
            frame,
        })
    }

    pub(super) fn scale(&self, now: std::time::Instant) -> f64 {
        let t = (now.duration_since(self.started).as_secs_f64() / 0.20).min(1.0);
        1.0 - t * t * (3.0 - 2.0 * t)
    }
}

fn program_marker(state: ProgramState) -> (&'static str, Color) {
    match state {
        ProgramState::Blocked => ("?", Color::Yellow),
        ProgramState::Error => ("!", Color::Red),
        ProgramState::Working => ("●", Color::Cyan),
        ProgramState::Done => ("✓", Color::Green),
        ProgramState::Idle | ProgramState::Clear => ("", Color::Reset),
    }
}

/// Cell ranges for workspace numbers, shared with mouse hit testing.
fn tab_positions(tabs: &[TabLabel], active: usize, width: u16) -> Vec<(usize, u16, u16)> {
    if width == 0 || tabs.is_empty() {
        return Vec::new();
    }
    let budget = width;
    let active = active.min(tabs.len() - 1);
    let item_width = |i: usize| -> u16 {
        (ratatui::text::Line::from(tabs[i].name.as_str())
            .width()
            .saturating_add(2))
        .min(u16::MAX as usize) as u16
    };
    let mut start = active;
    let mut used = item_width(active).min(budget);
    while start > 0 && used.saturating_add(item_width(start - 1)) <= budget / 2 {
        start -= 1;
        used += item_width(start);
    }
    let mut end = active + 1;
    while end < tabs.len() && used.saturating_add(item_width(end)) <= budget {
        used += item_width(end);
        end += 1;
    }
    while start > 0 && used.saturating_add(item_width(start - 1)) <= budget {
        start -= 1;
        used += item_width(start);
    }
    let mut x = 0u16;
    (start..end)
        .filter_map(|i| {
            let w = item_width(i).min(budget.saturating_sub(x));
            let item = (i, x, w);
            x += w;
            (w > 0).then_some(item)
        })
        .collect()
}

/// Draw a clipped box, including corners, without iterating over off-screen space.
fn draw_space_frame(
    cells: &mut RatatuiBuffer,
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
    symbols: ratatui::symbols::border::Set<'_>,
    style: Style,
) {
    if right <= left || bottom <= top {
        return;
    }
    let width = i64::from(cells.area.width);
    let height = i64::from(cells.area.height);
    let mut put = |x: i64, y: i64, symbol: &str| {
        if x >= 0 && y >= 0 && x < width && y < height {
            cells.set_string(x as u16, y as u16, symbol, style);
        }
    };
    for x in (left + 1).max(0)..right.min(width) {
        put(x, bottom, symbols.horizontal_bottom);
    }
    for y in (top + 1).max(0)..bottom.min(height) {
        put(left, y, symbols.vertical_left);
        put(right, y, symbols.vertical_right);
    }
    put(left, top, symbols.top_left);
    put(right, top, symbols.top_right);
    put(left, bottom, symbols.bottom_left);
    put(right, bottom, symbols.bottom_right);
}

/// Draw stars in world coordinates, including their individual lifetimes.
fn draw_space_stars(
    cells: &mut RatatuiBuffer,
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
            cells.set_string(
                (x - left) as u16,
                (y - top) as u16,
                symbol,
                Style::default().fg(color),
            );
        }
    }
}

struct UiPalette {
    text: Color,
    muted: Color,
    active: Color,
    selected: Color,
    inactive: Color,
    star_dim: [u8; 3],
    star_medium: [u8; 3],
    star_bright: [u8; 3],
    twinkle_strength: u8,
    animate_stars: bool,
    space_background: [u8; 3],
}

fn color(value: &str) -> Result<Color> {
    value
        .parse()
        .with_context(|| format!("invalid color {value}"))
}

struct BarPalette {
    text: Color,
    muted: Color,
    active: Color,
    selected: Color,
    inactive: Color,
}

#[derive(Default)]
struct StatusWidth {
    name: Option<String>,
    instance: Option<String>,
    columns: u16,
}

impl BarPalette {
    fn new(colors: &UiThemeConfig) -> Result<Self> {
        Ok(Self {
            text: color(&colors.text).context("invalid theme.bar.text")?,
            muted: color(&colors.muted).context("invalid theme.bar.muted")?,
            active: color(&colors.active).context("invalid theme.bar.active")?,
            selected: color(&colors.selected).context("invalid theme.bar.selected")?,
            inactive: color(&colors.inactive).context("invalid theme.bar.inactive")?,
        })
    }
}

impl UiPalette {
    fn new(theme: &ThemeConfig) -> Result<Self> {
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
}

/// Adapts VT screen changes into the Ratatui and Smithay terminal renderer.
pub(super) struct TerminalRenderer {
    renderer: RatatuiSmithay,
    pub(super) transfers: super::transfers::Transfers,
    pane_fonts: pane_fonts::PaneFonts,
    tab_renderer: RatatuiSmithay,
    splash_renderer: Option<RatatuiSmithay>,
    font_family: String,
    tab_cache: Option<TabCache>,
    tab_width: usize,
    tab_hits: Vec<(usize, u16, u16)>,
    notice_width: usize,
    status_start: usize,
    status_width: usize,
    status_hits: Vec<(usize, u16, u16)>,
    status_widths: Vec<StatusWidth>,
    status_colors: StatusColors,
    cells: RatatuiBuffer,
    palette: Palette,
    ui: UiPalette,
    bar: BarPalette,
    pane_style: PaneStyle,
    font_size: f32,
    default_font_size: f32,
}

impl TerminalRenderer {
    pub(super) fn background_rgba(&self) -> [f32; 4] {
        let [r, g, b] = self.palette.background_rgb();
        [
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
            1.0,
        ]
    }

    pub(super) fn snapshot(&self) -> MemoryRenderBuffer {
        self.renderer.snapshot()
    }

    /// Prepare the splash using the same font and colors as Space.
    pub(super) fn start_splash(&mut self, width: i32, height: i32) -> Result<()> {
        let mut renderer = RatatuiSmithay::new(
            width,
            height,
            self.font_size,
            &self.font_family,
            self.palette.foreground_rgb(),
            self.ui.space_background,
        )?;
        renderer.set_bottom_margin_color(self.ui.space_background);
        self.splash_renderer = Some(renderer);
        self.draw_splash(0, 0)
    }

    /// Fade the wordmark into the same starfield used by Space.
    pub(super) fn draw_splash(&mut self, step: u8, star_tick: u8) -> Result<()> {
        const LOGO: [&str; 6] = [
            r"               __",
            r"   _________ _/ /__________  ____ _________",
            r"  / ___/ __ `/ __/ ___/ __ \/ __ `/ ___/ _ \",
            r" / /  / /_/ / /_(__  ) /_/ / /_/ / /__/  __/",
            r"/_/   \__,_/\__/____/ .___/\__,_/\___/\___/",
            r"                   /_/",
        ];
        let Some(renderer) = &mut self.splash_renderer else {
            return Ok(());
        };
        let area = Self::area(renderer);
        let mut cells = RatatuiBuffer::empty(area);
        let [r, g, b] = self.ui.space_background;
        for y in 0..area.height {
            for x in 0..area.width {
                cells[(x, y)].set_bg(Color::Rgb(r, g, b));
            }
        }
        draw_space_stars(
            &mut cells,
            0,
            0,
            star_tick,
            &self.ui,
            self.ui
                .twinkle_strength
                .saturating_add(self.ui.twinkle_strength / 2),
        );
        let fade = |color| match color {
            Color::Rgb(r, g, b) => {
                let blend = |background: u8, foreground: u8| {
                    (i32::from(background)
                        + (i32::from(foreground) - i32::from(background)) * i32::from(step.min(4))
                            / 4) as u8
                };
                Color::Rgb(
                    blend(self.ui.space_background[0], r),
                    blend(self.ui.space_background[1], g),
                    blend(self.ui.space_background[2], b),
                )
            }
            color => color,
        };
        let style = Style::default()
            .fg(fade(self.ui.text))
            .bg(Color::Rgb(r, g, b));
        let logo_width = LOGO.iter().map(|line| line.len()).max().unwrap_or(0);
        let prompt_y = if area.height >= 3 {
            (area.height / 2 + 5).min(area.height - 2)
        } else {
            area.height
        };
        let logo_height = LOGO.len() as u16;
        if usize::from(area.width) >= logo_width && prompt_y >= logo_height {
            let x = (area.width - logo_width as u16) / 2;
            let y = ((area.height - logo_height) / 2).min(prompt_y - logo_height);
            for (row, line) in LOGO.iter().enumerate() {
                cells.set_string(x, y + row as u16, line, style);
            }
        } else if area.width > 0 && area.height > 0 {
            let text = "ratspace";
            let width = usize::from(area.width).min(text.len());
            let x = (area.width - width as u16) / 2;
            let y = (area.height / 2).min(prompt_y - 1);
            cells.set_stringn(x, y, text, width, style);
        }
        if prompt_y < area.height {
            let yellow = self.palette.resolve_color(Color::Yellow, self.ui.text);
            draw_splash_menu(&mut cells, prompt_y, style, fade(yellow));
        }
        let rows: Vec<_> = (0..area.height).collect();
        renderer.draw(&cells, &rows, None)
    }

    pub(super) fn splash_pixels(&self) -> Option<&MemoryRenderBuffer> {
        self.splash_renderer.as_ref().map(RatatuiSmithay::pixels)
    }

    pub(super) fn end_splash(&mut self) {
        self.splash_renderer = None;
    }
    /// Draw the space and all live terminal screens in world coordinates.
    pub(super) fn draw_space(
        &mut self,
        space: &Space,
        mux: &Multiplexer,
        hidden: &[PaneId],
    ) -> Result<()> {
        use super::state::space::Target;
        self.pane_fonts.begin();
        let area = Self::area(&self.renderer);
        self.cells.reset();
        let [r, g, b] = self.ui.space_background;
        for y in 0..area.height {
            for x in 0..area.width {
                self.cells[(x, y)].set_bg(Color::Rgb(r, g, b));
            }
        }
        self.renderer
            .set_bottom_margin_color(self.ui.space_background);
        let world_x = space.x.floor() as i32;
        let world_y = space.y.floor() as i32;
        draw_space_stars(
            &mut self.cells,
            world_x,
            world_y,
            space.star_tick,
            &self.ui,
            self.ui.twinkle_strength,
        );
        let now = std::time::Instant::now();
        let ports = connectors::draw_space(self, space, mux, hidden, now);
        for exit in &space.exits {
            let scale = exit.scale(now);
            let width = (f64::from(exit.frame.area.width) * scale).round() as u16;
            let height = (f64::from(exit.frame.area.height) * scale).round() as u16;
            if width < 2 || height < 2 {
                continue;
            }
            let x = exit.origin.0.floor() as i32 - world_x;
            let y = exit.origin.1.floor() as i32 - world_y;
            draw_frame(&exit.frame, (x, y), (width, height), &mut self.cells);
            if let Some((symbols, border)) = self.pane_style.space_frame(false) {
                draw_space_frame(
                    &mut self.cells,
                    x.into(),
                    y.into(),
                    i64::from(x) + i64::from(width) - 1,
                    i64::from(y) + i64::from(height) - 1,
                    symbols,
                    border,
                );
            }
            let (inset, _, content_width, _) = self.pane_style.space_content(width, height);
            self.renderer.cover_edges(x, y, width, height);
            self.draw_header(
                (x + i32::from(inset), y),
                content_width,
                inset != 0,
                (false, false),
                &exit.title,
                None,
            );
        }
        let mut cursor = None;
        for item in &space.items {
            let Target::Terminal(id) = &item.target else {
                continue;
            };
            if hidden.contains(id) {
                continue;
            }
            let (ix, iy, width, height) = space.geometry_at(item, now);
            let x = ix.floor() as i32 - world_x;
            let y = iy.floor() as i32 - world_y;
            if x >= i32::from(area.width)
                || y >= i32::from(area.height)
                || x + i32::from(width) <= 0
                || y + i32::from(height) <= 0
            {
                continue;
            }
            let focused = space.focus.as_ref() == Some(&item.target);
            self.pane_fonts.cover(Rectangle::new(
                (x, y).into(),
                (i32::from(width), i32::from(height)).into(),
            ));
            let selected = space.selected.as_ref() == Some(&item.target);
            let left = x.max(0);
            let right = (x + i32::from(width)).min(i32::from(area.width));
            let top = y.max(0);
            let bottom = (y + i32::from(height)).min(i32::from(area.height));
            for sy in top..bottom {
                for sx in left..right {
                    let cell = &mut self.cells[(sx as u16, sy as u16)];
                    cell.reset();
                }
            }
            let (inset_x, inset_y, content_width, content_height) =
                self.pane_style.space_content(width, height);
            if let Some((symbols, border)) = self.pane_style.space_frame(focused) {
                draw_space_frame(
                    &mut self.cells,
                    i64::from(x),
                    i64::from(y),
                    i64::from(x) + i64::from(width) - 1,
                    i64::from(y) + i64::from(height) - 1,
                    symbols,
                    border,
                );
            }
            let Some(pane) = mux.pane(*id) else { continue };
            self.renderer.cover_edges(x, y, width, height);
            self.draw_header(
                (x + i32::from(inset_x), y),
                content_width,
                inset_x != 0,
                (focused, selected),
                pane.title(),
                pane.statuses().indicator(),
            );
            if inset_x != 0 && width >= 3 && height >= 3 {
                ports.join(*id, &mut self.cells);
            }
            let scale = pane.font_scale * space.text_scale();
            if scale != 1.0 {
                self.draw_scaled_pane(
                    *id,
                    pane,
                    Rectangle::new(
                        (x + i32::from(inset_x), y + i32::from(inset_y)).into(),
                        (i32::from(content_width), i32::from(content_height)).into(),
                    ),
                    focused,
                    scale,
                )?;
                continue;
            }
            let Some(terminal) = pane.terminal() else {
                draw_component(
                    pane,
                    (x + i32::from(inset_x), y + i32::from(inset_y)),
                    (content_width, content_height),
                    &mut self.cells,
                );
                continue;
            };
            let screen = terminal.screen();
            Buffer::render_clipped(
                terminal,
                (x + i32::from(inset_x), y + i32::from(inset_y)),
                (content_width, content_height),
                &mut self.cells,
            );
            if focused && terminal.scroll_offset() == 0 && screen.mode(Mode::ShowCursor) {
                let (row, col) = screen.cursor_position();
                let (sx, sy) = (
                    x + i32::from(inset_x) + i32::from(col),
                    y + i32::from(inset_y) + i32::from(row),
                );
                if row < content_height
                    && col < content_width
                    && sx >= 0
                    && sy >= 0
                    && sx < i32::from(area.width)
                    && sy < i32::from(area.height)
                {
                    cursor = Some((sx as u16, sy as u16));
                }
            }
        }
        connectors::draw_wire(&mut self.cells, space, self.ui.text);
        let rows: Vec<_> = (0..area.height).collect();
        self.palette.resolve_rows(&mut self.cells, &rows);
        self.renderer.draw(&self.cells, &rows, cursor)
    }
    /// Creates a font renderer and a cell buffer for one compositor output.
    pub(super) fn new(
        width: i32,
        height: i32,
        font: &FontConfig,
        bar: &BarConfig,
        theme: &ThemeConfig,
        pane_style: PaneStyle,
    ) -> Result<Self> {
        let palette = Palette::new(theme)?;
        let ui = UiPalette::new(theme)?;
        let bar_palette = BarPalette::new(&theme.bar)?;
        let mut renderer = RatatuiSmithay::new(
            width,
            height,
            font.size,
            &font.family,
            palette.foreground_rgb(),
            palette.background_rgb(),
        )?;
        renderer.set_bottom_margin_color(palette.background_rgb());
        let tab_renderer = RatatuiSmithay::new(
            width,
            height,
            bar.font_size.unwrap_or(font.size),
            &font.family,
            palette.foreground_rgb(),
            palette.background_rgb(),
        )
        .context("initialize bar font")?;
        let cells = RatatuiBuffer::empty(Self::area(&renderer));

        Ok(Self {
            renderer,
            transfers: Default::default(),
            pane_fonts: Default::default(),
            tab_renderer,
            splash_renderer: None,
            font_family: font.family.clone(),
            tab_cache: None,
            tab_width: 0,
            tab_hits: Vec::new(),
            notice_width: 0,
            status_start: 0,
            status_width: 0,
            status_hits: Vec::new(),
            status_widths: Vec::new(),
            status_colors: bar.status_colors,
            cells,
            palette,
            ui,
            bar: bar_palette,
            pane_style,
            font_size: font.size,
            default_font_size: font.size,
        })
    }

    pub(super) fn next_font_size(&self, base: f32, action: MultiplexerAction) -> f32 {
        match action {
            MultiplexerAction::IncreaseFontSize | MultiplexerAction::IncreasePaneFontSize => {
                base + FONT_SIZE_STEP
            }
            MultiplexerAction::DecreaseFontSize | MultiplexerAction::DecreasePaneFontSize => {
                base - FONT_SIZE_STEP
            }
            MultiplexerAction::ResetFontSize => self.default_font_size,
            _ => base,
        }
        .clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    }

    /// Zoom the space further out than the normal terminal font limit.
    pub(super) fn adjust_space_font_size(&mut self, amount: f32) -> Result<bool> {
        self.set_space_font_size(self.font_size + amount)
    }

    pub(super) fn set_space_font_size(&mut self, size: f32) -> Result<bool> {
        self.set_font_size_with_minimum(size, 3.0)
    }

    pub(super) fn set_font_size(&mut self, size: f32) -> Result<bool> {
        self.set_font_size_with_minimum(size, MIN_FONT_SIZE)
    }

    fn set_font_size_with_minimum(&mut self, size: f32, minimum: f32) -> Result<bool> {
        let size = size.clamp(minimum, MAX_FONT_SIZE);
        if size == self.font_size {
            return Ok(false);
        }

        self.renderer.set_font_size(size)?;
        self.font_size = size;
        self.cells = RatatuiBuffer::empty(Self::area(&self.renderer));
        Ok(true)
    }

    pub(super) fn font_size(&self) -> f32 {
        self.font_size
    }

    /// Returns the output size in terminal cells.
    pub(super) fn cell_size(&self) -> (u16, u16) {
        self.renderer.cell_size()
    }

    pub(super) fn cell_pixel_size(&self) -> (usize, usize) {
        self.renderer.cell_pixel_size()
    }

    /// Resizes the Smithay pixel buffer and resets the retained cell state.
    pub(super) fn resize(&mut self, width: i32, height: i32) {
        self.renderer.resize(width, height);
        self.cells = RatatuiBuffer::empty(Self::area(&self.renderer));
    }

    /// Combines pane screens into one output buffer and repaints changed cells.
    pub(super) fn draw_panes(
        &mut self,
        panes: &[(PaneId, &Pane, Rect)],
        active_pane: PaneId,
        floating_panes: &[PaneId],
        hidden_panes: &[PaneId],
        grabbed_pane: Option<PaneId>,
        cursor_pane: Option<PaneId>,
    ) -> Result<()> {
        self.renderer
            .set_bottom_margin_color(self.palette.background_rgb());
        let area = Self::area(&self.renderer);
        self.cells = RatatuiBuffer::empty(area);
        self.pane_fonts.begin();
        for floating in [false, true] {
            if floating {
                connectors::join_tiled(self, panes, floating_panes, hidden_panes);
            }
            for &(id, pane, frame) in panes {
                if floating_panes.contains(&id) != floating || hidden_panes.contains(&id) {
                    continue;
                }
                self.draw_grid_pane(id, pane, frame, cursor_pane)?;
                self.draw_grid_frame(pane, frame, id == active_pane, Some(id) == grabbed_pane);
            }
        }
        // Clear covered cells before resolving the palette once for the complete scene.
        for (id, _, frame) in panes {
            if hidden_panes.contains(id) {
                self.renderer.cover_edges(
                    frame.x.into(),
                    frame.y.into(),
                    frame.width,
                    frame.height,
                );
                for pos in frame.intersection(area).positions() {
                    self.cells[pos].reset();
                }
            }
        }
        let changed_rows: Vec<_> = (0..area.height).collect();
        self.palette.resolve_rows(&mut self.cells, &changed_rows);

        let cursor = cursor_pane.and_then(|active| {
            panes
                .iter()
                .find(|(id, pane, _)| *id == active && pane.font_scale == 1.0)
                .and_then(|(_, pane, pane_area)| {
                    let screen = pane.terminal()?;
                    (screen.scroll_offset() == 0)
                        .then(|| {
                            Self::visible_cursor(
                                screen.screen(),
                                self.pane_style.inner_area(*pane_area),
                            )
                        })
                        .flatten()
                })
        });
        self.renderer.draw(&self.cells, &changed_rows, cursor)?;
        Ok(())
    }

    /// Render the compact workspace overlay into its own buffer.
    pub(super) fn draw_tabs(
        &mut self,
        mux: &Multiplexer,
        output_width: i32,
        notice: Option<&'static str>,
        status: &[super::status::Block],
    ) -> Result<()> {
        let active = mux.active_tab_index();
        if self.tab_cache.as_ref().is_some_and(|old| {
            old.active == active
                && old.output_width == output_width
                && old.notice == notice
                && old.status == status
                && old
                    .tabs
                    .iter()
                    .map(|t| (t.name.as_str(), t.status))
                    .eq(mux.tab_labels())
        }) {
            return Ok(());
        }
        let tabs: Vec<_> = mux
            .tab_labels()
            .map(|(name, status)| TabLabel {
                name: name.to_owned(),
                status,
            })
            .collect();
        let (cell_width, cell_height) = self.tab_renderer.cell_pixel_size();
        let max_cols = (output_width.max(1) as usize / cell_width).min(u16::MAX as usize) as u16;
        let label = notice.map(|label| format!(" {label} "));
        let label_cols = label.as_ref().map_or(0, |label| {
            ratatui::text::Line::from(label.as_str())
                .width()
                .min(u16::MAX as usize) as u16
        });
        let label_cols = label_cols.min(max_cols.saturating_sub(1));
        self.tab_hits = tab_positions(&tabs, active, max_cols.saturating_sub(label_cols));
        let tab_cols = self.tab_hits.last().map_or(0, |(_, x, width)| x + width);
        if !status.is_empty() {
            self.status_widths
                .resize_with(status.len(), StatusWidth::default);
            for (index, block) in status.iter().enumerate() {
                let width = &mut self.status_widths[index];
                if width.name != block.name || width.instance != block.instance {
                    *width = StatusWidth {
                        name: block.name.clone(),
                        instance: block.instance.clone(),
                        columns: 0,
                    };
                }
                if !block.full_text.is_empty() {
                    // Reserve a spare cell, while preventing one unusually long value
                    // from permanently occupying the whole status area.
                    let columns = ratatui::text::Line::from(block.full_text.as_str())
                        .width()
                        .saturating_add(3)
                        .min(usize::from((max_cols / 2).max(8)))
                        as u16;
                    width.columns = width.columns.max(columns);
                }
            }
        }
        let mut available = max_cols.saturating_sub(tab_cols.saturating_add(label_cols));
        let mut selected = Vec::new();
        for (index, block) in status.iter().enumerate().rev() {
            if block.full_text.is_empty() {
                continue;
            }
            if available < 3 {
                break;
            }
            let full = ratatui::text::Line::from(block.full_text.as_str()).width();
            let text = if full.saturating_add(2) > usize::from(available) {
                block.short_text.as_deref().unwrap_or(&block.full_text)
            } else {
                &block.full_text
            };
            let current_width = full.saturating_add(2).min(u16::MAX as usize) as u16;
            let width = self.status_widths[index]
                .columns
                .max(current_width)
                .min(available);
            selected.push((index, text, width));
            available -= width;
        }
        selected.reverse();
        let status_cols: u16 = selected.iter().map(|(_, _, width)| *width).sum();
        let status_start = max_cols.saturating_sub(status_cols);
        let cols = if status_cols > 0 {
            max_cols
        } else {
            tab_cols.saturating_add(label_cols).max(1)
        };
        self.tab_width = usize::from(tab_cols) * cell_width;
        self.notice_width = usize::from(label_cols) * cell_width;
        self.status_start = usize::from(status_start) * cell_width;
        self.status_width = usize::from(status_cols) * cell_width;
        self.status_hits.clear();
        self.tab_renderer
            .resize((usize::from(cols) * cell_width) as i32, cell_height as i32);
        let mut cells = RatatuiBuffer::empty(Self::area(&self.tab_renderer));
        for &(index, start, width) in &self.tab_hits {
            let TabLabel { name, status } = &tabs[index];
            let style = if index == active {
                Style::default()
                    .fg(self.bar.text)
                    .bg(self.bar.active)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(self.bar.muted).bg(self.bar.inactive)
            };
            cells.set_stringn(start, 0, format!(" {name} "), usize::from(width), style);
            // Use existing padding so progress never shifts tab numbers or hit regions.
            if let Some(state) = status
                && usize::from(width) >= name.len() + 2
            {
                let (symbol, color) = program_marker(*state);
                cells.set_stringn(
                    start + width - 1,
                    0,
                    symbol,
                    1,
                    style.fg(self.palette.resolve_color(color, self.bar.text)),
                );
            }
        }
        if let Some(label) = label {
            cells.set_stringn(
                tab_cols,
                0,
                label,
                usize::from(label_cols),
                Style::default().fg(self.bar.text).bg(self.bar.selected),
            );
        }
        let mut x = status_start;
        let count = selected.len();
        for (position, (index, text, width)) in selected.into_iter().enumerate() {
            let block = &status[index];
            let provider_colors =
                matches!(self.status_colors, StatusColors::Provider) || block.urgent;
            let fg = provider_colors
                .then(|| {
                    block
                        .color
                        .as_deref()
                        .and_then(|color| color.parse::<Color>().ok())
                })
                .flatten()
                .unwrap_or(self.bar.text);
            let bg = provider_colors
                .then(|| {
                    block
                        .background
                        .as_deref()
                        .and_then(|color| color.parse::<Color>().ok())
                })
                .flatten()
                .unwrap_or(self.bar.inactive);
            let style = Style::default().fg(fg).bg(bg);
            cells.set_style(Rect::new(x, 0, width, 1), style);
            cells.set_stringn(x, 0, format!(" {text} "), usize::from(width), style);
            if position + 1 < count && block.separator && width > 0 {
                cells.set_stringn(x + width - 1, 0, "│", 1, style.fg(self.bar.muted));
            }
            if block.urgent {
                cells.set_style(
                    Rect::new(x, 0, width, 1),
                    style.add_modifier(Modifier::BOLD),
                );
            }
            self.status_hits.push((index, x - status_start, width));
            x = x.saturating_add(width);
        }
        self.tab_renderer.draw(&cells, &[0], None)?;
        self.tab_cache = Some(TabCache {
            tabs,
            active,
            output_width,
            notice,
            status: status.to_vec(),
        });
        Ok(())
    }

    pub(super) fn status_pixels(&self) -> (&MemoryRenderBuffer, (usize, usize), usize) {
        let (_, height) = self.tab_renderer.cell_pixel_size();
        (
            self.tab_renderer.pixels(),
            (self.status_width, height),
            self.status_start,
        )
    }

    pub(super) fn status_hit(&self, column: u16) -> Option<(usize, u16, u16)> {
        self.status_hits
            .iter()
            .copied()
            .find(|(_, start, width)| column >= *start && column < start.saturating_add(*width))
    }

    pub(super) fn tab_hit(&self, column: u16) -> Option<usize> {
        self.tab_hits.iter().find_map(|&(id, start, width)| {
            (column >= start && column < start.saturating_add(width)).then_some(id)
        })
    }

    pub(super) fn notice_pixels(&self) -> (&MemoryRenderBuffer, (usize, usize), usize) {
        let (_, height) = self.tab_renderer.cell_pixel_size();
        (
            self.tab_renderer.pixels(),
            (self.notice_width, height),
            self.tab_width,
        )
    }

    pub(super) fn tab_cell_width(&self) -> usize {
        self.tab_renderer.cell_pixel_size().0
    }

    pub(super) fn tab_pixels(&self) -> (&MemoryRenderBuffer, (usize, usize)) {
        let (_, height) = self.tab_renderer.cell_pixel_size();
        (self.tab_renderer.pixels(), (self.tab_width, height))
    }

    /// Returns the memory buffer used by the compositor output.
    pub(super) fn pixels(&self) -> &MemoryRenderBuffer {
        self.renderer.pixels()
    }

    /// Returns the terminal cell area matching the renderer's current size.
    fn area(renderer: &RatatuiSmithay) -> Rect {
        let (cols, rows) = renderer.cell_size();
        Rect::new(0, 0, cols, rows)
    }

    /// Returns the pane cursor in output-wide Ratatui x/y coordinates.
    fn visible_cursor(screen: &Screen, area: Rect) -> Option<(u16, u16)> {
        let (row, col) = screen.cursor_position();
        (screen.mode(Mode::ShowCursor) && row < area.height && col < area.width)
            .then_some((area.x.saturating_add(col), area.y.saturating_add(row)))
    }
}

fn draw_splash_menu(cells: &mut RatatuiBuffer, y: u16, style: Style, yellow: Color) {
    for (row, key, label) in [(y, "Enter", " the space"), (y + 1, "q", " to quit")] {
        let width = (key.len() + label.len()) as u16;
        let x = cells.area.width.saturating_sub(width) / 2;
        let (end, _) = cells.set_stringn(x, row, key, key.len(), style.fg(yellow));
        cells.set_string(end, row, label, style);
    }
}

#[cfg(test)]
mod tests {
    use super::{UiPalette, draw_space_stars, draw_splash_menu};
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        style::{Color, Style},
    };

    #[test]
    fn splash_centers_each_line_and_highlights_only_the_keys() {
        let mut cells = Buffer::empty(Rect::new(0, 0, 21, 2));
        let text = Style::default().fg(Color::White);
        draw_splash_menu(&mut cells, 0, text, Color::Yellow);
        for (y, line, hotkey) in [
            (0, "   Enter the space   ", 3..8),
            (1, "      q to quit      ", 6..7),
        ] {
            for (x, ch) in line.char_indices() {
                let cell = &cells[(x as u16, y)];
                assert_eq!(cell.symbol(), ch.to_string());
                assert_eq!(cell.fg == Color::Yellow, hotkey.contains(&x));
            }
        }
    }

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
