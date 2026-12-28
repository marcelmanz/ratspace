//! Independent text grids for panes with a local font adjustment.
//! Frames, connectors and the camera stay on the shared desktop grid.
use super::{MAX_FONT_SIZE, TerminalRenderer, draw_component};
use crate::{
    multiplexer::{Pane, PaneId},
    terminal::buffer,
};
use anyhow::Result;
use ratatui::{buffer::Buffer as Cells, layout::Rect};
use ratatui_smithay::RatatuiSmithay;
use rustc_hash::FxHashMap;
use smithay::{
    backend::renderer::element::memory::MemoryRenderBuffer,
    utils::{Logical, Rectangle},
};

type Area = Rectangle<i32, Logical>;

#[derive(Default)]
pub(super) struct PaneFonts {
    cache: FxHashMap<PaneId, Raster>,
    images: FxHashMap<PaneId, (std::sync::Weak<[u8]>, MemoryRenderBuffer)>,
    layers: Vec<FontLayer>,
    translucent: bool,
}

struct Raster {
    renderer: RatatuiSmithay,
    font: f32,
    cells: Cells,
    visible: bool,
}

/// A visible piece of a pane. Bounds are in desktop cells, source in texture pixels.
#[derive(Clone)]
pub(in crate::compositor) struct FontLayer {
    pub pixels: MemoryRenderBuffer,
    pub bounds: Area,
    pub source: Rectangle<f64, Logical>,
}

fn project(part: Area, full: Area, source: Rectangle<f64, Logical>) -> Rectangle<f64, Logical> {
    let sx = source.size.w / f64::from(full.size.w);
    let sy = source.size.h / f64::from(full.size.h);
    Rectangle::new(
        (
            source.loc.x + f64::from(part.loc.x - full.loc.x) * sx,
            source.loc.y + f64::from(part.loc.y - full.loc.y) * sy,
        )
            .into(),
        (f64::from(part.size.w) * sx, f64::from(part.size.h) * sy).into(),
    )
}

impl PaneFonts {
    pub(super) fn begin(&mut self, translucent: bool) {
        self.translucent = translucent;
        self.layers.clear();
        self.images
            .retain(|_, (pixels, _)| pixels.strong_count() > 0);
        // Keep renderers only for visible panes, with one frame of grace.
        self.cache
            .retain(|_, raster| std::mem::take(&mut raster.visible));
    }

    /// Later panes cover earlier ones, including their borders.
    pub(super) fn cover(&mut self, area: Area) {
        for i in (0..self.layers.len()).rev() {
            if !self.layers[i].bounds.overlaps(area) {
                continue;
            }
            let old = self.layers.swap_remove(i);
            for bounds in old.bounds.subtract_rect(area) {
                self.layers.push(FontLayer {
                    source: project(bounds, old.bounds, old.source),
                    bounds,
                    pixels: old.pixels.clone(),
                });
            }
        }
    }
}

// Built-in components use a panel fill instead of the terminal default.
// In translucent panes let that fill share the grid background, keeping
// explicit selections and syntax highlights opaque.
fn reset_panel(cells: &mut Cells, area: Rect) {
    for pos in area.intersection(cells.area).positions() {
        let cell = &mut cells[pos];
        if cell.bg == crate::components::PANEL {
            cell.bg = ratatui::style::Color::Reset;
        }
    }
}

impl TerminalRenderer {
    pub(in crate::compositor) fn font_layers(&self) -> &[FontLayer] {
        &self.pane_fonts.layers
    }

    pub(super) fn draw_grid_pane(
        &mut self,
        id: PaneId,
        pane: &Pane,
        frame: Rect,
        focused: bool,
        fullscreen_scale: Option<f32>,
    ) -> Result<Option<(u16, u16)>> {
        let rect = |r: Rect| {
            Area::new(
                (i32::from(r.x), i32::from(r.y)).into(),
                (i32::from(r.width), i32::from(r.height)).into(),
            )
        };
        self.pane_fonts.cover(rect(frame));
        let inner = if fullscreen_scale.is_some() {
            frame
        } else {
            self.pane_style.inner_area(frame)
        };
        let scale = pane.font_scale * fullscreen_scale.unwrap_or(1.0);
        if scale == 1.0 {
            super::draw_pane(pane, inner, &mut self.cells);
            self.draw_image(id, pane, rect(inner));
            if self.pane_fonts.translucent && pane.component_frame().is_some() {
                reset_panel(&mut self.cells, inner);
            }
            if focused
                && let Some(screen) = pane.terminal()
                && !screen.vi_active()
                && screen.scroll_offset() == 0
            {
                return Ok(Self::visible_cursor(screen.screen(), inner));
            }
        } else {
            self.draw_scaled_pane(id, pane, rect(inner), focused, scale)?;
        }
        Ok(None)
    }

    /// Reuse text-layer clipping and occlusion for component images. The child
    /// decodes the file and premultiplies pixels once, never during a pan.
    pub(super) fn draw_image(&mut self, id: PaneId, pane: &Pane, area: Area) {
        let Some(im) = pane.component_image() else {
            return;
        };
        let (cols, rows) = pane.size();
        if cols == 0 || rows == 0 {
            return;
        }
        let (cw, ch) = self.renderer.cell_pixel_size();
        let r = im.area;
        let x = |n: u16| {
            area.loc.x + (area.size.w as f64 * f64::from(n) / f64::from(cols)).round() as i32
        };
        let y = |n: u16| {
            area.loc.y + (area.size.h as f64 * f64::from(n) / f64::from(rows)).round() as i32
        };
        let (w, h) = (x(r.right()) - x(r.x), y(r.bottom()) - y(r.y));
        if w <= 0 || h <= 0 {
            return;
        }
        let factor = (w as f64 * cw as f64 / f64::from(im.width))
            .min(h as f64 * ch as f64 / f64::from(im.height));
        let iw = ((factor * f64::from(im.width) / cw as f64).round() as i32).clamp(1, w);
        let ih = ((factor * f64::from(im.height) / ch as f64).round() as i32).clamp(1, h);
        let full = Area::new(
            (x(r.x) + (w - iw) / 2, y(r.y) + (h - ih) / 2).into(),
            (iw, ih).into(),
        );
        if let Some(remote) = pane.remote().filter(|r| r.graphical) {
            // Use the rendered letterbox, including rounding and the actual font aspect ratio.
            let col = |i: i32| (i as f64 * f64::from(cols) / area.size.w as f64).round() as u16;
            let row = |i: i32| (i as f64 * f64::from(rows) / area.size.h as f64).round() as u16;
            remote.image_bounds.set(Some(Rect::new(
                col(full.loc.x - area.loc.x),
                row(full.loc.y - area.loc.y),
                col(iw).max(1),
                row(ih).max(1),
            )));
        }
        let (cols, rows) = self.cell_size();
        let Some(bounds) =
            full.intersection(Area::from_size((i32::from(cols), i32::from(rows)).into()))
        else {
            return;
        };
        self.pane_fonts.cover(bounds);
        let key = std::sync::Arc::downgrade(&im.pixels);
        let cache = &mut self.pane_fonts.images;
        if cache.get(&id).is_none_or(|(old, _)| !old.ptr_eq(&key)) {
            let pixels = MemoryRenderBuffer::from_slice(
                &im.pixels,
                smithay::backend::allocator::Fourcc::Abgr8888,
                (i32::from(im.width), i32::from(im.height)),
                1,
                smithay::utils::Transform::Normal,
                None,
            );
            cache.insert(id, (key, pixels));
        }
        let source = project(
            bounds,
            full,
            Rectangle::from_size((f64::from(im.width), f64::from(im.height)).into()),
        );
        self.pane_fonts.layers.push(FontLayer {
            bounds,
            source,
            pixels: cache[&id].1.clone(),
        });
    }

    pub(super) fn draw_scaled_pane(
        &mut self,
        id: PaneId,
        pane: &Pane,
        area: Area,
        focused: bool,
        scale: f32,
    ) -> Result<()> {
        let (width, height) = self.cell_size();
        let viewport = Area::from_size((i32::from(width), i32::from(height)).into());
        let Some(bounds) = area.intersection(viewport) else {
            return Ok(());
        };
        let (cols, rows) = pane.size();
        if cols == 0 || rows == 0 {
            return Ok(());
        }
        // Render only the visible local cells, including partial cells on each edge.
        let mut source = project(
            bounds,
            area,
            Rectangle::from_size((f64::from(cols), f64::from(rows)).into()),
        );
        let left = source.loc.x.floor() as u16;
        let top = source.loc.y.floor() as u16;
        let right = ((source.loc.x + source.size.w).ceil() as u16).min(cols);
        let bottom = ((source.loc.y + source.size.h).ceil() as u16).min(rows);
        let grid = Rect::new(0, 0, right - left, bottom - top);
        if grid.is_empty() {
            return Ok(());
        }
        let font = (self.font_size * scale).clamp(1.0, MAX_FONT_SIZE);
        let raster = match self.pane_fonts.cache.entry(id) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(Raster {
                renderer: RatatuiSmithay::new(
                    1,
                    1,
                    font,
                    &self.font_family,
                    self.palette.foreground_rgb(),
                    self.palette.background_rgb(),
                )?,
                font,
                cells: Cells::empty(Rect::default()),
                visible: true,
            }),
        };
        raster.visible = true;
        let resized = raster.font != font || raster.cells.area != grid;
        if font != raster.font {
            raster.renderer.set_font_size(font)?;
            raster.font = font;
        }
        let (cw, ch) = raster.renderer.cell_pixel_size();
        if resized {
            raster.renderer.resize(
                (usize::from(grid.width) * cw) as i32,
                (usize::from(grid.height) * ch) as i32,
            );
            raster.cells.resize(grid);
        }
        raster.cells.reset();
        let origin = (-i32::from(left), -i32::from(top));
        let cursor = if let Some(terminal) = pane.terminal() {
            buffer::render_clipped(terminal, origin, (cols, rows), &mut raster.cells);
            if focused && !terminal.vi_active() && terminal.scroll_offset() == 0 {
                Self::visible_cursor(terminal.screen(), Rect::new(0, 0, cols, rows))
                    .and_then(|(x, y)| Some((x.checked_sub(left)?, y.checked_sub(top)?)))
            } else {
                None
            }
        } else {
            draw_component(pane, origin, (cols, rows), &mut raster.cells);
            if self.pane_fonts.translucent {
                reset_panel(&mut raster.cells, grid);
            }
            None
        };
        let dirty = (0..grid.height).collect::<Vec<_>>();
        self.palette.resolve_rows(&mut raster.cells, &dirty);
        // The shared grid already supplies the pane tint beneath this font layer.
        raster
            .renderer
            .set_background_alpha(if self.pane_fonts.translucent { 0 } else { 255 });
        raster.renderer.draw(&raster.cells, &dirty, cursor)?;
        source.loc.x = (source.loc.x - f64::from(left)) * cw as f64;
        source.loc.y = (source.loc.y - f64::from(top)) * ch as f64;
        source.size.w *= cw as f64;
        source.size.h *= ch as f64;
        self.pane_fonts.layers.push(FontLayer {
            bounds,
            source,
            pixels: raster.renderer.pixels().clone(),
        });
        self.draw_image(id, pane, area);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::{backend::allocator::Fourcc, utils::Transform};

    #[test]
    fn clipped_grid_preserves_the_local_origin_and_partial_cells() {
        let grid = Area::new((-5, -3).into(), (40, 20).into());
        let visible = Area::from_size((24, 10).into());
        let source = project(visible, grid, Rectangle::from_size((30., 15.).into()));
        assert_eq!(source.loc, (3.75, 2.25).into());
        assert_eq!(source.size, (18., 7.5).into());
    }

    #[test]
    fn floating_pane_occludes_only_the_covered_text() {
        let mut fonts = PaneFonts::default();
        fonts.layers.push(FontLayer {
            pixels: MemoryRenderBuffer::new(Fourcc::Abgr8888, (1, 1), 1, Transform::Normal, None),
            bounds: Area::from_size((30, 20).into()),
            source: Rectangle::from_size((300., 400.).into()),
        });
        let cover = Area::new((10, 5).into(), (10, 10).into());
        fonts.cover(cover);
        let mut visible = 0;
        for layer in &fonts.layers {
            let b = layer.bounds;
            assert!(!b.overlaps(cover));
            assert_eq!(layer.source.loc.x, f64::from(b.loc.x * 10));
            assert_eq!(layer.source.loc.y, f64::from(b.loc.y * 20));
            visible += b.size.w * b.size.h;
        }
        assert_eq!(visible, 500);
        fonts.cover(Area::from_size((30, 20).into()));
        assert!(fonts.layers.is_empty());
    }
}
