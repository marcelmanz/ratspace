use smithay::utils::{Buffer as BufferCoords, Rectangle};

use crate::font::GlyphMask;

/// Holds one changed terminal cell ready for pixel painting.
pub(super) struct PaintCell {
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) columns: u16,
    pub(super) edge: Option<crate::edge::Edge>,
    pub(super) glyph: Option<crate::font::GlyphKey>,
    pub(super) foreground: [u8; 3],
    pub(super) background: [u8; 3],
}

/// Paints a cell background and blends its cached glyph mask.
pub(super) fn paint_cell(
    buffer: &mut [u8],
    (pixel_width, pixel_height): (usize, usize),
    (cell_width, cell_height): (usize, usize),
    paint: &PaintCell,
    glyph: Option<&GlyphMask>,
    outside: [u8; 3],
) {
    let x = usize::from(paint.x) * cell_width;
    let y = usize::from(paint.y) * cell_height;
    let width = cell_width * usize::from(paint.columns);
    fill_rect(
        buffer,
        pixel_width,
        pixel_height,
        x,
        y,
        width,
        cell_height,
        paint.background,
    );
    if let Some(edge) = paint.edge {
        let visible = width.min(pixel_width.saturating_sub(x));
        for dy in 0..cell_height.min(pixel_height.saturating_sub(y)) {
            let start = ((y + dy) * pixel_width + x) * 4;
            edge.paint(
                &mut buffer[start..start + visible * 4],
                dy,
                cell_width,
                outside,
            );
        }
    }
    if let Some(glyph) = glyph {
        // Six-dot Braille occupies the upper three rows of a four-row
        // character. Center the grip below the stroke without moving text.
        let offset = if paint.edge.is_some() && paint.glyph.as_ref().is_some_and(|k| k.text == "⠿")
        {
            (cell_height / 2).saturating_sub(glyph.ink_center().1 as usize)
        } else {
            0
        };
        blend_mask(
            buffer,
            pixel_width,
            pixel_height.min(y + cell_height),
            x,
            y + offset,
            glyph,
            paint.foreground,
        );
    }
}

/// Fills a clipped rectangle in the retained RGBA buffer.
pub(super) fn fill_rect(
    buffer: &mut [u8],
    pixel_width: usize,
    pixel_height: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    color: [u8; 3],
) {
    let right = x.saturating_add(width).min(pixel_width);
    let bottom = y.saturating_add(height).min(pixel_height);
    for row in y.min(pixel_height)..bottom {
        for col in x.min(pixel_width)..right {
            let index = (row * pixel_width + col) * 4;
            buffer[index..index + 4].copy_from_slice(&[color[0], color[1], color[2], 255]);
        }
    }
}

/// Blends a glyph's mask and optional color image over its background.
pub(super) fn blend_mask(
    buffer: &mut [u8],
    pixel_width: usize,
    pixel_height: usize,
    x: usize,
    y: usize,
    glyph: &GlyphMask,
    foreground: [u8; 3],
) {
    for mask_y in 0..glyph.height {
        let target_y = y + mask_y;
        if target_y >= pixel_height {
            break;
        }
        for mask_x in 0..glyph.width {
            let target_x = x + mask_x;
            if target_x >= pixel_width {
                break;
            }
            let coverage = glyph.alpha[mask_y * glyph.width + mask_x] as u32;
            if coverage == 0 && glyph.color.is_none() {
                continue;
            }
            let index = (target_y * pixel_width + target_x) * 4;
            if coverage != 0 {
                for channel in 0..3 {
                    let background = buffer[index + channel] as u32;
                    buffer[index + channel] = ((foreground[channel] as u32 * coverage
                        + background * (255 - coverage)
                        + 127)
                        / 255) as u8;
                }
            }
            if let Some(color) = &glyph.color {
                let offset = (mask_y * glyph.width + mask_x) * 4;
                let opacity = u32::from(color[offset + 3]);
                if opacity != 0 {
                    for channel in 0..3 {
                        let background = u32::from(buffer[index + channel]);
                        buffer[index + channel] = (u32::from(color[offset + channel])
                            + (background * (255 - opacity) + 127) / 255)
                            .min(255) as u8;
                    }
                }
            }
            buffer[index + 3] = 255;
        }
    }
}

/// Inverts the cell under a block cursor.
pub(super) fn invert_cell(
    buffer: &mut [u8],
    pixel_width: usize,
    pixel_height: usize,
    cell_width: usize,
    cell_height: usize,
    x: u16,
    y: u16,
) {
    let x = usize::from(x) * cell_width;
    let y = usize::from(y) * cell_height;
    for row in y..y.saturating_add(cell_height).min(pixel_height) {
        for col in x..x.saturating_add(cell_width).min(pixel_width) {
            let index = (row * pixel_width + col) * 4;
            buffer[index] = 255 - buffer[index];
            buffer[index + 1] = 255 - buffer[index + 1];
            buffer[index + 2] = 255 - buffer[index + 2];
        }
    }
}

/// Builds damage rectangles for each terminal row that changed.
pub(super) fn damage_rectangles(
    width: i32,
    height: i32,
    cell_height: usize,
    rows: &[u16],
) -> Vec<Rectangle<i32, BufferCoords>> {
    rows.iter()
        .map(|row| {
            let y = i32::from(*row) * cell_height as i32;
            Rectangle::new(
                (0, y).into(),
                (width, (height - y).min(cell_height as i32)).into(),
            )
        })
        .collect()
}

/// Adds an in-bounds row to a damage list once.
pub(super) fn add_row(rows: &mut Vec<u16>, row: u16, row_count: u16) {
    if row < row_count && !rows.contains(&row) {
        rows.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::{GlyphMask, blend_mask};

    #[test]
    fn blends_color_glyphs_without_tinting_them() {
        let glyph = GlyphMask {
            width: 2,
            height: 1,
            alpha: vec![0, 0],
            color: Some(vec![80, 40, 10, 128, 0, 0, 0, 0]),
        };
        let mut pixels = vec![20, 40, 60, 255, 20, 40, 60, 255];
        blend_mask(&mut pixels, 2, 1, 0, 0, &glyph, [255, 255, 255]);
        assert_eq!(pixels, [90, 60, 40, 255, 20, 40, 60, 255]);
    }

    #[test]
    fn blends_monochrome_glyphs_and_clips_at_the_edge() {
        let glyph = GlyphMask {
            width: 2,
            height: 1,
            alpha: vec![128, 255],
            color: None,
        };
        let mut pixels = vec![20, 40, 60, 255];
        blend_mask(&mut pixels, 1, 1, 0, 0, &glyph, [220, 140, 60]);
        assert_eq!(pixels, [120, 90, 60, 255]);
    }
}
