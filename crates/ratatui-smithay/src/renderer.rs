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
    pixels::{self, Ink, PaintCell},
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
    background_pixel: [u8; 4],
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
            background_pixel: pixels::rgba(default_background, 255),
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

    /// Set the alpha of the default background (0 transparent, 255 opaque).
    /// Text, the cursor and explicit colors stay legible over the layers below.
    pub fn set_background_alpha(&mut self, alpha: u8) {
        if self.background_pixel[3] != alpha {
            self.background_pixel = pixels::rgba(self.colors.background(), alpha);
            self.needs_full_redraw = true;
        }
    }

    fn background(&self, rgb: [u8; 3]) -> [u8; 4] {
        if rgb == self.colors.background() {
            self.background_pixel
        } else {
            pixels::rgba(rgb, 255)
        }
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
        let (width, height) = (width.max(1), height.max(1));
        // Smithay 0.7 only invalidates imported textures when the byte count
        // changes. A different stride at the same pixel count needs a fresh buffer.
        if width != self.width
            && i64::from(width) * i64::from(height)
                == i64::from(self.width) * i64::from(self.height)
        {
            self.pixels.take();
        } else if let Some(pixels) = self.pixels.get_mut() {
            pixels.render().resize((width, height));
        }
        self.width = width;
        self.height = height;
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
        let mut spans = vec![0..0; usize::from(rows)];
        for &y in &rows_to_check {
            if y >= rows {
                continue;
            }
            let edges = self.edges.row(y);
            let previous_edges = self.previous_edges.row(y);
            let span = &mut spans[usize::from(y)];
            let mut previous_covered_until = 0u16;
            let mut covered_until = 0u16;
            for x in 0..cols {
                let previous = &self.previous_cells[(x, y)];
                let was_covered = x < previous_covered_until;
                if !full_redraw && !was_covered && previous.diff_option != CellDiffOption::Skip {
                    let previous_columns = previous.cell_width().clamp(1, cols - x);
                    if previous_columns > 1 {
                        previous_covered_until = x + previous_columns;
                    }
                }

                let cell = &cells[(x, y)];
                let covered = x < covered_until;
                let skipped = covered || cell.diff_option == CellDiffOption::Skip;
                let columns = if skipped {
                    0
                } else {
                    cell.cell_width().clamp(1, cols - x)
                };
                if columns > 1 {
                    covered_until = x + columns;
                }

                let edge = edges.get(usize::from(x)).copied().flatten();
                let cursor_cell = cursor_changed
                    && [previous_cursor, cursor]
                        .into_iter()
                        .flatten()
                        .any(|(cx, cy)| cy == y && cx >= x && cx < x + columns.max(1));
                let edge_changed = edge != previous_edges.get(usize::from(x)).copied().flatten()
                    || (columns > 1
                        && (x + 1..x + columns).any(|cx| {
                            edges.get(usize::from(cx)).copied().flatten()
                                != previous_edges.get(usize::from(cx)).copied().flatten()
                        }));
                // Trailing columns of a vanished wide glyph keep the old right half
                // even when their own cell value is still blank.
                if !full_redraw
                    && !cursor_cell
                    && !edge_changed
                    && was_covered == covered
                    && cell.diff_option != CellDiffOption::AlwaysUpdate
                    && *previous == *cell
                {
                    continue;
                }

                self.previous_cells[(x, y)] = cell.clone();
                if skipped {
                    continue;
                }
                let (foreground, background) = self.colors.cell_colors(cell);
                let background = self.background(background);
                let modifiers = cell.modifier;
                let underline = modifiers.contains(Modifier::UNDERLINED);
                let strikeout = modifiers.contains(Modifier::CROSSED_OUT);
                let italic = modifiers.contains(Modifier::ITALIC);
                let plain = edge.is_none() && !underline && !strikeout && !italic;
                let ink = match cell.symbol() {
                    _ if modifiers.contains(Modifier::HIDDEN) => Ink::Blank,
                    " " if !underline && !strikeout => Ink::Blank,
                    "▀" if plain => Ink::Upper,
                    "▄" if plain => Ink::Lower,
                    "█" if plain => Ink::Full,
                    text => {
                        let key = GlyphKey {
                            text: Self::decorated_text(text, underline, strikeout),
                            bold: modifiers.contains(Modifier::BOLD),
                            italic,
                            underline,
                            strikeout,
                            columns,
                        };
                        self.font.ensure_glyph(&key)?;
                        Ink::Text(key)
                    }
                };
                paint_cells.push(PaintCell {
                    x,
                    y,
                    columns,
                    edge,
                    ink,
                    foreground,
                    background,
                });
                if span.start == span.end {
                    span.start = x;
                }
                span.end = x + columns;
            }
        }

        std::mem::swap(&mut self.edges, &mut self.previous_edges);
        self.edges.reset();

        let cursor_overwritten = cursor.is_some_and(|(x, y)| {
            paint_cells.iter().any(|paint| {
                paint.y == y && x >= paint.x && x < paint.x.saturating_add(paint.columns)
            })
        });
        if full_redraw {
            spans.fill(0..cols);
        } else if cursor_changed {
            for (x, y) in previous_cursor.into_iter().chain(cursor) {
                let span = &mut spans[usize::from(y)];
                if span.start == span.end {
                    *span = x..x + 1;
                } else {
                    span.start = span.start.min(x);
                    span.end = span.end.max(x + 1);
                }
            }
        } else if paint_cells.is_empty() {
            return Ok(());
        }

        let (cell_width, cell_height) = self.cell_pixel_size();
        let damage = pixels::damage_rectangles(
            (self.width, self.height),
            (cell_width, cell_height),
            cols,
            &spans,
        );
        let pixel_width = self.width as usize;
        let pixel_height = self.height as usize;
        let grid_width = cell_width * usize::from(cols);
        let grid_height = cell_height * usize::from(rows);
        let outside = self.background(self.bottom_margin_color.unwrap_or(self.colors.background()));
        let mut right_edge_backgrounds = Vec::new();
        if grid_width < pixel_width {
            for (row, span) in spans.iter().enumerate() {
                if span.end != cols {
                    continue;
                }
                let row = row as u16;
                let background = if self.previous_edges.ends_in_corner(row) {
                    outside
                } else {
                    self.background(self.colors.cell_colors(&cells[(cols - 1, row)]).1)
                };
                right_edge_backgrounds.push((row, background));
            }
        }
        let bottom = spans[usize::from(rows - 1)].clone();
        let bottom_edge_backgrounds: Vec<_> =
            if grid_height < pixel_height && self.bottom_margin_color.is_none() {
                bottom
                    .clone()
                    .map(|col| self.background(self.colors.cell_colors(&cells[(col, rows - 1)]).1))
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
                    pixels::paint_cell(
                        buffer,
                        (pixel_width, pixel_height),
                        (cell_width, cell_height),
                        paint,
                        font,
                        outside,
                    );
                }
                for (row, background) in &right_edge_backgrounds {
                    pixels::fill_rect(
                        buffer,
                        (pixel_width, pixel_height),
                        grid_width,
                        usize::from(*row) * cell_height,
                        pixel_width.saturating_sub(grid_width),
                        cell_height,
                        *background,
                    );
                }
                // A fixed margin only changes on full redraws. Otherwise the
                // last row's backgrounds extend to the bottom of the output.
                if full_redraw && self.bottom_margin_color.is_some() && grid_height < pixel_height {
                    pixels::fill_rect(
                        buffer,
                        (pixel_width, pixel_height),
                        0,
                        grid_height,
                        pixel_width,
                        pixel_height - grid_height,
                        outside,
                    );
                }
                for (col, background) in bottom.zip(&bottom_edge_backgrounds) {
                    pixels::fill_rect(
                        buffer,
                        (pixel_width, pixel_height),
                        usize::from(col) * cell_width,
                        grid_height,
                        cell_width,
                        pixel_height - grid_height,
                        *background,
                    );
                }
                if (cursor_changed || cursor_overwritten || full_redraw)
                    && let Some(cursor) = cursor
                {
                    pixels::invert_cell(
                        buffer,
                        (pixel_width, pixel_height),
                        (cell_width, cell_height),
                        cursor,
                        self.colors.background(),
                    );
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
    fn blocks_cover_the_cell_and_preserve_transparent_backgrounds() {
        let mut renderer =
            RatatuiSmithay::new(160, 80, 16.0, "monospace", [255; 3], [0; 3]).unwrap();
        renderer.set_background_alpha(0);
        let (cols, rows) = renderer.cell_size();
        let (w, h) = renderer.cell_pixel_size();
        let mut cells = Buffer::empty(Rect::new(0, 0, cols, rows));
        cells.set_string(0, 0, "▀▄█", ratatui::style::Color::Rgb(1, 2, 3));
        renderer.draw(&cells, &[], None).unwrap();

        let ink = [1, 2, 3, 255];
        let clear = [0; 4];
        renderer
            .pixels()
            .clone()
            .render()
            .draw(|bytes| {
                let (pixels, _) = bytes.as_chunks::<4>();
                for (y, row) in pixels.as_chunks::<160>().0.iter().take(h).enumerate() {
                    let top = y < h.div_ceil(2);
                    let expected = if top {
                        [ink, clear, ink]
                    } else {
                        [clear, ink, ink]
                    };
                    for (cell, color) in row.chunks_exact(w).zip(expected) {
                        assert!(cell.iter().all(|pixel| *pixel == color));
                    }
                }
                Ok::<_, ()>(Vec::new())
            })
            .unwrap();
    }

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

    #[test]
    fn clearing_or_panning_a_wide_glyph_repaints_its_trailing_cell() {
        let bg = [17, 24, 39];
        let chip = [200, 100, 50];
        let mut renderer = RatatuiSmithay::new(160, 80, 16.0, "monospace", [255; 3], bg).unwrap();
        let (cols, rows) = renderer.cell_size();
        let (w, h) = renderer.cell_pixel_size();
        let area = Rect::new(0, 0, cols, rows);
        let style = ratatui::style::Style::default()
            .fg(ratatui::style::Color::Rgb(136, 174, 186))
            .bg(ratatui::style::Color::Rgb(chip[0], chip[1], chip[2]));

        let cell_all = |renderer: &RatatuiSmithay, col: u16, expected: [u8; 4]| {
            let mut ok = true;
            renderer
                .pixels()
                .clone()
                .render()
                .draw(|bytes| {
                    let (pixels, _) = bytes.as_chunks::<4>();
                    let start = usize::from(col) * w;
                    for row in pixels.as_chunks::<160>().0.iter().take(h) {
                        if !row[start..start + w].iter().all(|p| *p == expected) {
                            ok = false;
                            break;
                        }
                    }
                    Ok::<_, ()>(Vec::new())
                })
                .unwrap();
            ok
        };

        let clear = [bg[0], bg[1], bg[2], 255];

        // 1. Wide glyph disappears: trailing column 3 must clear even though its cell stays empty.
        let mut cells = Buffer::empty(area);
        cells.set_string(2, 0, "📎", style);
        renderer.draw(&cells, &[0], None).unwrap();
        assert!(!cell_all(&renderer, 2, clear));
        assert!(!cell_all(&renderer, 3, clear));

        let empty = Buffer::empty(area);
        renderer.draw(&empty, &[0], None).unwrap();
        assert!(cell_all(&renderer, 2, clear));
        assert!(cell_all(&renderer, 3, clear));

        // 2. Wide glyph pans left by one cell (2..4 -> 1..3): column 3 must clear.
        renderer.draw(&cells, &[0], None).unwrap();
        let mut panned_left = Buffer::empty(area);
        panned_left.set_string(1, 0, "📎", style);
        renderer.draw(&panned_left, &[0], None).unwrap();
        assert!(!cell_all(&renderer, 1, clear));
        assert!(!cell_all(&renderer, 2, clear));
        assert!(cell_all(&renderer, 3, clear));

        // 3. Adjacent wide glyphs (1..3, 3..5) replaced by one at 2..4: columns 1 and 4 must clear.
        let mut two = Buffer::empty(area);
        two.set_string(1, 0, "📎", style);
        two.set_string(3, 0, "📎", style);
        renderer.draw(&two, &[0], None).unwrap();
        assert!(!cell_all(&renderer, 4, clear));

        renderer.draw(&cells, &[0], None).unwrap();
        assert!(cell_all(&renderer, 1, clear));
        assert!(!cell_all(&renderer, 2, clear));
        assert!(!cell_all(&renderer, 3, clear));
        assert!(cell_all(&renderer, 4, clear));
    }
}
