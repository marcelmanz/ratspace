use std::sync::OnceLock;

use anyhow::{Context, Result, anyhow};
use ratatui::{
    buffer::{Buffer, CellDiffOption, CellWidth},
    style::Modifier,
};
use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::Transform,
};

use crate::{
    color::ColorResolver,
    edge::Edges,
    font::{FontRenderer, GlyphKey},
    pixels::{self, PaintCell},
};

/// Rasterizes Ratatui cells into a damage-tracked Smithay memory buffer.
pub struct RatatuiSmithay {
    width: i32,
    height: i32,
    // A workspace can need font metrics long before it has a display.
    pixels: OnceLock<MemoryRenderBuffer>,
    previous_cells: Buffer,
    edges: Edges,
    previous_edges: Edges,
    font: FontRenderer,
    colors: ColorResolver,
    bottom_margin_color: Option<[u8; 3]>,
    cursor: Option<(u16, u16)>,
    needs_full_redraw: bool,
}

impl RatatuiSmithay {
    /// Creates a renderer with a system font family and terminal colors.
    pub fn new(
        width: i32,
        height: i32,
        font_size: f32,
        font_family: impl Into<String>,
        default_foreground: [u8; 3],
        default_background: [u8; 3],
    ) -> Result<Self> {
        let width = width.max(1);
        let height = height.max(1);
        let font = FontRenderer::new(font_size, font_family)?;

        Ok(Self {
            width,
            height,
            pixels: OnceLock::new(),
            previous_cells: Buffer::default(),
            edges: Edges::default(),
            previous_edges: Edges::default(),
            font,
            colors: ColorResolver::new(default_foreground, default_background),
            bottom_margin_color: None,
            cursor: None,
            needs_full_redraw: true,
        })
    }

    /// Returns how many terminal cells fit in the output dimensions.
    pub fn cell_size(&self) -> (u16, u16) {
        self.font.cell_size(self.width, self.height)
    }

    /// Returns the physical pixel dimensions of a terminal cell.
    pub fn cell_pixel_size(&self) -> (usize, usize) {
        (self.font.cell_width(), self.font.cell_height())
    }

    /// Sets the color of pixels below the last complete terminal row.
    pub fn set_bottom_margin_color(&mut self, color: [u8; 3]) {
        if self.bottom_margin_color != Some(color) {
            self.bottom_margin_color = Some(color);
            self.needs_full_redraw = true;
        }
    }

    /// Resizes the pixel buffer and resets cell history for a full repaint.
    pub fn resize(&mut self, width: i32, height: i32) {
        self.width = width.max(1);
        self.height = height.max(1);
        if let Some(pixels) = self.pixels.get_mut() {
            pixels.render().resize((self.width, self.height));
        }
        self.edges.reset();
        self.previous_edges.reset();
        self.cursor = None;
        self.needs_full_redraw = true;
    }

    /// Rebuilds font metrics and clears the pixel buffer for a full repaint.
    pub fn set_font_size(&mut self, font_size: f32) -> Result<()> {
        self.font.set_size(font_size)?;
        self.edges.reset();
        self.previous_edges.reset();
        self.cursor = None;
        self.needs_full_redraw = true;
        Ok(())
    }

    /// Queue a rounded top edge over a text row for the next draw. The two
    /// end cells join vertical box-drawing strokes in the following row.
    /// Pass the unclipped origin and width so offscreen corners stay offscreen.
    pub fn rounded_top_edge(&mut self, x: i32, y: i32, width: u16, color: [u8; 3]) {
        let (cols, rows) = self.cell_size();
        if width >= 3 && (0..i32::from(rows)).contains(&y) {
            self.edges.set(
                cols,
                y as u16,
                x,
                x.saturating_add(i32::from(width) - 1),
                color,
            );
        }
    }

    /// Mask queued edges behind a later widget in the same frame.
    pub fn cover_edges(&mut self, x: i32, y: i32, width: u16, height: u16) {
        self.edges.cover(x, y, width, height);
    }

    /// Draws changed cell rows and updates the cursor overlay.
    pub fn draw(
        &mut self,
        cells: &Buffer,
        dirty_rows: &[u16],
        cursor: Option<(u16, u16)>,
    ) -> Result<()> {
        let (cols, rows) = self.cell_size();
        if cells.area.width != cols || cells.area.height != rows {
            return Err(anyhow!(
                "cell buffer size {}x{} does not match renderer size {}x{}",
                cells.area.width,
                cells.area.height,
                cols,
                rows
            ));
        }

        if self.needs_full_redraw {
            self.previous_cells
                .resize(ratatui::layout::Rect::new(0, 0, cols, rows));
        }
        let cursor = cursor.filter(|(x, y)| *x < cols && *y < rows);
        let previous_cursor = self.cursor;
        let cursor_changed = previous_cursor != cursor;
        let full_redraw = self.needs_full_redraw;
        let mut rows_to_check = if full_redraw {
            (0..rows).collect::<Vec<_>>()
        } else {
            dirty_rows.to_vec()
        };
        if cursor_changed {
            if let Some((_, row)) = previous_cursor {
                pixels::add_row(&mut rows_to_check, row, rows);
            }
            if let Some((_, row)) = cursor {
                pixels::add_row(&mut rows_to_check, row, rows);
            }
        }
        // Decoration-only changes must repaint even with no dirty text rows.
        if !full_redraw {
            rows_to_check.extend(self.edges.occupied_rows());
            rows_to_check.extend(self.previous_edges.occupied_rows());
        }
        rows_to_check.sort_unstable();
        rows_to_check.dedup();

        let mut paint_cells = Vec::new();
        let mut damaged_rows = Vec::new();
        for &y in &rows_to_check {
            if y >= rows {
                continue;
            }
            let edges = self.edges.row(y);
            let previous_edges = self.previous_edges.row(y);
            let mut row_damaged = false;
            for x in 0..cols {
                let cell = &cells[(x, y)];
                let cursor_cell = cursor_changed
                    && (previous_cursor == Some((x, y))
                        || cursor == Some((x, y))
                        || (x + 1 < cols
                            && cell.cell_width() > 1
                            && (previous_cursor == Some((x + 1, y))
                                || cursor == Some((x + 1, y)))));
                let edge = edges.get(usize::from(x)).copied().flatten();
                if !full_redraw
                    && !cursor_cell
                    && self.previous_cells[(x, y)] == *cell
                    && edge == previous_edges.get(usize::from(x)).copied().flatten()
                {
                    continue;
                }

                self.previous_cells[(x, y)] = cell.clone();
                let wide_continuation = x > 0 && cells[(x - 1, y)].cell_width() > 1;
                if cell.diff_option == CellDiffOption::Skip || wide_continuation {
                    continue;
                }

                let columns = cell.cell_width().clamp(1, cols - x);
                let (foreground, background) = self.colors.cell_colors(cell);
                let modifiers = cell.modifier;
                let blank = cell.symbol() == " "
                    && !modifiers.intersects(Modifier::UNDERLINED | Modifier::CROSSED_OUT);
                let glyph = if modifiers.contains(Modifier::HIDDEN) || blank {
                    None
                } else {
                    Some(GlyphKey {
                        text: Self::decorated_text(
                            cell.symbol(),
                            modifiers.contains(Modifier::UNDERLINED),
                            modifiers.contains(Modifier::CROSSED_OUT),
                        ),
                        bold: modifiers.contains(Modifier::BOLD),
                        italic: modifiers.contains(Modifier::ITALIC),
                        underline: modifiers.contains(Modifier::UNDERLINED),
                        strikeout: modifiers.contains(Modifier::CROSSED_OUT),
                        columns,
                    })
                };
                if let Some(glyph) = &glyph {
                    self.font.ensure_glyph(glyph)?;
                }
                paint_cells.push(PaintCell {
                    x,
                    y,
                    columns,
                    edge,
                    glyph,
                    foreground,
                    background,
                });
                row_damaged = true;
            }
            if row_damaged {
                damaged_rows.push(y);
            }
        }

        std::mem::swap(&mut self.edges, &mut self.previous_edges);
        self.edges.reset();

        let cursor_overwritten = cursor.is_some_and(|(x, y)| {
            paint_cells.iter().any(|paint| {
                paint.y == y && x >= paint.x && x < paint.x.saturating_add(paint.columns)
            })
        });
        if cursor_changed {
            if let Some((_, row)) = previous_cursor {
                pixels::add_row(&mut damaged_rows, row, rows);
            }
            if let Some((_, row)) = cursor {
                pixels::add_row(&mut damaged_rows, row, rows);
            }
        } else if cursor_overwritten && let Some((_, row)) = cursor {
            pixels::add_row(&mut damaged_rows, row, rows);
        }

        if full_redraw {
            damaged_rows = (0..rows).collect();
        }
        if paint_cells.is_empty() && damaged_rows.is_empty() {
            self.cursor = cursor;
            return Ok(());
        }

        let mut damage = pixels::damage_rectangles(
            self.width,
            self.height,
            self.font.cell_height(),
            &damaged_rows,
        );
        let pixel_width = self.width as usize;
        let pixel_height = self.height as usize;
        let cell_width = self.font.cell_width();
        let cell_height = self.font.cell_height();
        let grid_height = cell_height * usize::from(rows);
        if damaged_rows.contains(&(rows - 1)) && grid_height < pixel_height {
            damage.push(smithay::utils::Rectangle::new(
                (0, grid_height as i32).into(),
                (self.width, (pixel_height - grid_height) as i32).into(),
            ));
        }
        let outside = self.bottom_margin_color.unwrap_or(self.colors.background());
        let right_edge_backgrounds: Vec<_> = damaged_rows
            .iter()
            .map(|&row| {
                let background = if self.previous_edges.ends_in_corner(row) {
                    outside
                } else {
                    self.colors.cell_colors(&cells[(cols - 1, row)]).1
                };
                (row, background)
            })
            .collect();
        let bottom_edge_backgrounds: Vec<_> = if damaged_rows.contains(&(rows - 1)) {
            (0..cols)
                .map(|col| self.colors.cell_colors(&cells[(col, rows - 1)]).1)
                .collect()
        } else {
            Vec::new()
        };
        let font = &self.font;
        self.pixels()
            .clone()
            .render()
            .draw(|buffer| {
                for paint in &paint_cells {
                    let glyph = paint.glyph.as_ref().and_then(|key| font.glyph(key));
                    pixels::paint_cell(
                        buffer,
                        (pixel_width, pixel_height),
                        (cell_width, cell_height),
                        paint,
                        glyph,
                        outside,
                    );
                }
                let grid_width = cell_width * usize::from(cols);
                for (row, background) in &right_edge_backgrounds {
                    pixels::fill_rect(
                        buffer,
                        pixel_width,
                        pixel_height,
                        grid_width,
                        usize::from(*row) * cell_height,
                        pixel_width.saturating_sub(grid_width),
                        cell_height,
                        *background,
                    );
                }
                if !bottom_edge_backgrounds.is_empty() {
                    if let Some(background) = self.bottom_margin_color {
                        pixels::fill_rect(
                            buffer,
                            pixel_width,
                            pixel_height,
                            0,
                            grid_height,
                            pixel_width,
                            pixel_height.saturating_sub(grid_height),
                            background,
                        );
                    } else {
                        for (col, background) in bottom_edge_backgrounds.iter().enumerate() {
                            pixels::fill_rect(
                                buffer,
                                pixel_width,
                                pixel_height,
                                col * cell_width,
                                grid_height,
                                cell_width,
                                pixel_height.saturating_sub(grid_height),
                                *background,
                            );
                        }
                    }
                }
                if cursor_changed || cursor_overwritten || full_redraw {
                    if let Some((x, y)) = cursor {
                        pixels::invert_cell(
                            buffer,
                            pixel_width,
                            pixel_height,
                            cell_width,
                            cell_height,
                            x,
                            y,
                        );
                    }
                }
                Ok::<_, anyhow::Error>(damage)
            })
            .context("update Smithay terminal buffer")?;

        self.cursor = cursor;
        self.needs_full_redraw = false;
        Ok(())
    }

    /// Release the last frame and cell history while keeping the font and layout.
    /// The next draw repaints the entire output, even with no damaged rows.
    pub fn release_frame(&mut self) {
        self.pixels.take();
        self.previous_cells = Buffer::default();
        self.edges.reset();
        self.previous_edges.reset();
        self.cursor = None;
        self.needs_full_redraw = true;
    }

    /// Returns the Smithay buffer containing the latest terminal image.
    pub fn pixels(&self) -> &MemoryRenderBuffer {
        self.pixels.get_or_init(|| {
            MemoryRenderBuffer::new(
                Fourcc::Abgr8888,
                (self.width, self.height),
                1,
                Transform::Normal,
                None,
            )
        })
    }

    /// Copies the current image for a short-lived workspace transition.
    pub fn snapshot(&self) -> MemoryRenderBuffer {
        let mut pixels = self.pixels().clone();
        let mut snapshot = None;
        let _ = pixels.render().draw(|bytes| {
            snapshot = Some(MemoryRenderBuffer::from_slice(
                bytes,
                Fourcc::Abgr8888,
                (self.width, self.height),
                1,
                Transform::Normal,
                None,
            ));
            Ok::<_, std::convert::Infallible>(Vec::new())
        });
        snapshot.expect("snapshot closure always runs")
    }

    /// Builds the text string with combining marks used for terminal decorations.
    fn decorated_text(text: &str, underline: bool, strikeout: bool) -> String {
        let mut output = String::with_capacity(text.len() * 2);
        for character in text.chars() {
            output.push(character);
            if strikeout {
                output.push('\u{0336}');
            }
            if underline {
                output.push('\u{0332}');
            }
        }
        output
    }
}

impl std::fmt::Debug for RatatuiSmithay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RatatuiSmithay")
            .field("size", &(self.width, self.height))
            .field(
                "cell_size",
                &(self.font.cell_width(), self.font.cell_height()),
            )
            .field("font_family", &self.font.font_family())
            .field("font_size", &self.font.font_size())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::layout::Rect;

    #[test]
    fn layout_is_lazy_and_first_frame_uses_the_latest_size() {
        let mut renderer =
            RatatuiSmithay::new(1920, 1080, 16.0, "monospace", [255; 3], [0; 3]).unwrap();
        renderer.resize(640, 480);
        renderer.set_font_size(20.0).unwrap();
        let (cols, rows) = renderer.cell_size();
        let cells = Buffer::empty(Rect::new(0, 0, cols, rows));
        renderer.rounded_top_edge(0, 0, cols, [255; 3]);
        assert!(renderer.pixels.get().is_none());
        assert!(renderer.previous_cells.content.is_empty());
        renderer.draw(&cells, &[], None).unwrap();
        assert!(renderer.pixels.get().is_some());
        assert_eq!(renderer.previous_cells.area, cells.area);
        assert!(renderer.previous_edges.ends_in_corner(0));
        renderer.release_frame();
        assert!(renderer.pixels.get().is_none());
        assert!(renderer.previous_cells.content.is_empty());
        assert_eq!(renderer.cell_size(), (cols, rows));
        renderer.draw(&cells, &[], None).unwrap();
        assert!(renderer.pixels.get().is_some());
        assert!(!renderer.previous_edges.ends_in_corner(0));
        renderer.resize(320, 200);
        let (cols, rows) = renderer.cell_size();
        let cells = Buffer::empty(Rect::new(0, 0, cols, rows));
        renderer.draw(&cells, &[], None).unwrap();
        assert_eq!(renderer.previous_cells.area, cells.area);
    }
}
