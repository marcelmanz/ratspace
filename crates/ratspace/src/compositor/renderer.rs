mod connectors;
mod header;
mod pane_fonts;
mod snapshots;
pub(super) mod toast;
pub(super) use pane_fonts::FontLayer;

use crate::ui::{self, LOGO, UiPalette, color, draw_space_stars};
use anyhow::{Context, Result};
use fux_vt::{Mode, Screen};
use ratatui::style::{Color, Modifier, Style};
use ratatui::{buffer::Buffer as RatatuiBuffer, layout::Rect};
use ratatui_smithay::RatatuiSmithay;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::Rectangle;

use crate::{
    config::{Config, StatusColors, UiThemeConfig},
    multiplexer::{Multiplexer, MultiplexerAction, Pane, PaneId},
    terminal::{buffer, status::State as ProgramState},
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
        buffer::render_clipped(
            terminal,
            (area.x.into(), area.y.into()),
            (area.width, area.height),
            cells,
        );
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
    clock: super::animation::Animation,
    origin: (f64, f64),
    frame: RatatuiBuffer,
    title: String,
}

impl PaneExit {
    pub(super) fn capture(
        pane: &Pane,
        (x, y, width, height): (f64, f64, u16, u16),
        style: PaneStyle,
        duration: std::time::Duration,
    ) -> Option<Self> {
        if usize::from(width) * usize::from(height) > 131072 {
            return None;
        }
        let mut frame = RatatuiBuffer::empty(Rect::new(0, 0, width, height));
        let (ix, iy, w, h) = style.space_content(width, height);
        draw_pane(pane, Rect::new(ix, iy, w, h), &mut frame);
        Some(Self {
            clock: super::animation::Animation::new(std::time::Instant::now(), duration),
            origin: (x, y),
            title: pane.title().to_owned(),
            frame,
        })
    }

    pub(super) fn scale(&self, now: std::time::Instant) -> f64 {
        let t = self.clock.progress(now);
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

#[derive(PartialEq)]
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

/// Adapts VT screen changes into the Ratatui and Smithay terminal renderer.
pub(super) struct TerminalRenderer {
    renderer: RatatuiSmithay,
    pub(super) transfers: super::transfers::Transfers,
    pub(super) connections: Vec<super::state::space::links::Connection>,
    pane_fonts: pane_fonts::PaneFonts,
    tab_renderer: RatatuiSmithay,
    pub(super) toasts: Option<toast::Toasts>,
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
    pub(super) pane_alpha: u8,
    font_size: f32,
    default_font_size: f32,
    bar_font_size: f32,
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

    pub(super) fn snapshot_name_renderer(&self) -> Result<RatatuiSmithay> {
        RatatuiSmithay::new(
            1,
            1,
            self.bar_font_size.clamp(12., 16.),
            &self.font_family,
            self.palette.foreground_rgb(),
            self.ui.space_background,
        )
    }

    pub(super) fn snapshot(&self) -> MemoryRenderBuffer {
        self.renderer.snapshot()
    }

    /// Prepare the splash using the same font and colors as Space.
    pub(super) fn start_splash(
        &mut self,
        width: i32,
        height: i32,
        step: u8,
        star_tick: u8,
    ) -> Result<()> {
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
        self.draw_splash(step, star_tick)
    }

    /// Fade the wordmark into the same starfield used by Space.
    pub(super) fn draw_splash(&mut self, step: u8, star_tick: u8) -> Result<()> {
        let Some(renderer) = &mut self.splash_renderer else {
            return Ok(());
        };
        let area = Self::area(renderer);
        let mut cells = RatatuiBuffer::empty(area);
        self.ui.sky(&mut cells, star_tick);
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
            .bg(self.ui.background());
        let menu_height = SPLASH_MENU.len() as u16;
        let prompt_y = (area.height / 2 + 5).min(area.height.saturating_sub(menu_height));
        let logo_height = LOGO.len() as u16;
        if area.width >= ui::logo_width() && prompt_y >= logo_height {
            let y = ((area.height - logo_height) / 2).min(prompt_y - logo_height);
            ui::wordmark(&mut cells, y, style);
        } else if area.width > 0 && prompt_y > 0 {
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
    /// Empty numbered tabs show the wallpaper unobscured, or just the sky.
    pub(super) fn draw_empty_tab(&mut self, stars: Option<u8>) -> Result<()> {
        self.pane_fonts.begin(false);
        let area = self.clear_cells();
        self.renderer
            .set_background_alpha(if stars.is_some() { 255 } else { 0 });
        if let Some(tick) = stars {
            self.renderer
                .set_bottom_margin_color(self.ui.space_background);
            self.ui.sky(&mut self.cells, tick);
        }
        self.renderer
            .draw(&self.cells, &(0..area.height).collect::<Vec<_>>(), None)
    }

    /// Draw the space and all live terminal screens in world coordinates.
    pub(super) fn draw_space(
        &mut self,
        space: &Space,
        mux: &Multiplexer,
        hidden: &[PaneId],
    ) -> Result<()> {
        use super::state::space::Target;
        self.renderer.set_background_alpha(255);
        self.pane_fonts.begin(false);
        let area = self.clear_cells();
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
        snapshots::draw(&mut self.cells, space, mux, &self.ui);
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
                pane.header_title(),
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
                self.draw_image(
                    *id,
                    pane,
                    Rectangle::new(
                        (x + i32::from(inset_x), y + i32::from(inset_y)).into(),
                        (i32::from(content_width), i32::from(content_height)).into(),
                    ),
                );
                draw_component(
                    pane,
                    (x + i32::from(inset_x), y + i32::from(inset_y)),
                    (content_width, content_height),
                    &mut self.cells,
                );
                continue;
            };
            let screen = terminal.screen();
            buffer::render_clipped(
                terminal,
                (x + i32::from(inset_x), y + i32::from(inset_y)),
                (content_width, content_height),
                &mut self.cells,
            );
            if focused
                && !terminal.vi_active()
                && terminal.scroll_offset() == 0
                && screen.mode(Mode::ShowCursor)
            {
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
        config: &Config,
        pane_style: PaneStyle,
    ) -> Result<Self> {
        let Config {
            font, bar, theme, ..
        } = config;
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

        Ok(Self {
            renderer,
            connections: Vec::new(),
            transfers: super::transfers::Transfers::new(config.compositor.animations.transfer),
            pane_fonts: Default::default(),
            tab_renderer,
            toasts: None,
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
            cells: RatatuiBuffer::default(),
            palette,
            ui,
            bar: bar_palette,
            pane_style,
            pane_alpha: theme.pane_alpha(),
            font_size: font.size,
            default_font_size: font.size,
            bar_font_size: bar.font_size.unwrap_or(font.size),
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
        Ok(true)
    }

    /// Keep font and glyph caches for input, environment and status-only edits.
    pub(super) fn matches_config(&self, config: &Config, style: PaneStyle) -> Result<bool> {
        Ok(self.default_font_size == config.font.size
            && self.bar_font_size == config.bar.font_size.unwrap_or(config.font.size)
            && self.font_family == config.font.family
            && self.status_colors == config.bar.status_colors
            && self.pane_style == style
            && self.palette == Palette::new(&config.theme)?
            && self.ui == UiPalette::new(&config.theme)?
            && self.bar == BarPalette::new(&config.theme.bar)?)
    }

    pub(super) fn default_font_size(&self) -> f32 {
        self.default_font_size
    }

    pub(super) fn terminal_frame(&self, pane: &Pane, size: f32) -> crate::api::server::Frame {
        let (w, h) = pane.size();
        let mut cells = RatatuiBuffer::empty(Rect::new(0, 0, w, h));
        draw_pane(pane, cells.area, &mut cells);
        self.palette
            .resolve_rows(&mut cells, &(0..h).collect::<Vec<_>>());
        crate::api::server::Frame::Terminal {
            cells,
            font: self.font_family.clone(),
            size: (size * pane.font_scale).clamp(6.0, 96.0),
            fg: self.palette.foreground_rgb(),
            bg: self.palette.background_rgb(),
        }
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

    /// Detached hosts only need layout metrics and the live terminal grids.
    pub(super) fn release_frames(&mut self) {
        self.renderer.release_frame();
        self.cells = RatatuiBuffer::default();
        self.pane_fonts = Default::default();
        self.tab_renderer.release_frame();
        self.tab_cache = None;
    }

    /// Resizes the Smithay pixel buffer and resets the retained cell state.
    pub(super) fn resize(&mut self, width: i32, height: i32) {
        self.renderer.resize(width, height);
    }

    fn clear_area(&mut self, area: Rect) {
        self.renderer
            .cover_edges(area.x.into(), area.y.into(), area.width, area.height);
        for pos in area.intersection(self.cells.area).positions() {
            self.cells[pos].reset();
        }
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
        let area = self.clear_cells();
        self.renderer.set_background_alpha(self.pane_alpha);
        self.pane_fonts.begin(self.pane_alpha < 255);
        for floating in [false, true] {
            if floating {
                connectors::join_tiled(self, panes, floating_panes, hidden_panes);
            }
            for &(id, pane, frame) in panes {
                if floating_panes.contains(&id) != floating {
                    continue;
                }
                let hidden = hidden_panes.contains(&id);
                // Tiled panes already have a clear buffer. Only floating panes
                // can inherit text and styles from a pane underneath.
                if floating || hidden {
                    self.clear_area(frame);
                }
                if hidden {
                    continue;
                }
                self.draw_grid_pane(id, pane, frame, cursor_pane)?;
                self.draw_grid_frame(pane, frame, id == active_pane, Some(id) == grabbed_pane);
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
                    (!screen.vi_active() && screen.scroll_offset() == 0)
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

    pub(super) fn tab_cell_height(&self) -> usize {
        self.tab_renderer.cell_pixel_size().1
    }

    pub(super) fn tab_pixels(&self) -> (&MemoryRenderBuffer, (usize, usize)) {
        let (_, height) = self.tab_renderer.cell_pixel_size();
        (self.tab_renderer.pixels(), (self.tab_width, height))
    }

    /// Returns the memory buffer used by the compositor output.
    pub(super) fn pixels(&self) -> &MemoryRenderBuffer {
        self.renderer.pixels()
    }

    /// Keep layout-only workspaces allocation-free until their first draw.
    fn clear_cells(&mut self) -> Rect {
        let area = Self::area(&self.renderer);
        self.cells.resize(area);
        self.cells.reset();
        area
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

const SPLASH_MENU: [(&str, &str); 3] = [
    ("Enter", " the space"),
    ("o", " to open a session"),
    ("q", " to quit"),
];

fn draw_splash_menu(cells: &mut RatatuiBuffer, y: u16, style: Style, yellow: Color) {
    for (row, (key, label)) in (y..cells.area.height).zip(SPLASH_MENU) {
        let width = (key.len() + label.len()) as u16;
        let x = cells.area.width.saturating_sub(width) / 2;
        let (end, _) = cells.set_stringn(x, row, key, key.len(), style.fg(yellow));
        cells.set_string(end, row, label, style);
    }
}

#[cfg(test)]
mod tests {
    use super::draw_splash_menu;
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        style::{Color, Style},
    };

    #[test]
    fn splash_centers_each_line_and_highlights_only_the_keys() {
        let mut cells = Buffer::empty(Rect::new(0, 0, 21, 3));
        let text = Style::default().fg(Color::White);
        draw_splash_menu(&mut cells, 0, text, Color::Yellow);
        for (y, line, hotkey) in [
            (0, "   Enter the space   ", 3..8),
            (1, " o to open a session ", 1..2),
            (2, "      q to quit      ", 6..7),
        ] {
            for (x, ch) in line.char_indices() {
                let cell = &cells[(x as u16, y)];
                assert_eq!(cell.symbol(), ch.to_string());
                assert_eq!(cell.fg == Color::Yellow, hotkey.contains(&x));
            }
        }
    }
}
