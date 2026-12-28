//! Draw remote images in the same Ratatui buffer as pane borders and text.
use crate::{Surface, View};
use image::RgbaImage;
use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};
use ratatui_image::{
    Image,
    protocol::{Protocol, halfblocks::Halfblocks, kitty::Kitty},
};

impl View {
    pub(super) fn kitty_pane(&self) -> Option<u64> {
        if !self.kitty || self.space {
            return None;
        }
        let region = self.regions.iter().find(|r| r.id == self.active)?;
        // ratatui-image's Kitty placeholders address at most 297 rows/columns.
        if region.area.width > 297 + 2 || region.area.height > 297 + 2 {
            return None;
        }
        self.meta
            .as_ref()?
            .panes
            .iter()
            .find(|pane| pane.id == self.active && pane.graphical)
            .map(|pane| pane.id)
    }
}

impl Surface {
    pub(super) fn draw_image(&mut self, buf: &mut Buffer, dest: Rect, kitty: bool) {
        let Some(image) = &self.image else { return };
        if dest.is_empty() {
            return;
        }

        // Encode at the exact cell size used for mouse coordinates. Keep the
        // encoded image across unrelated grid updates and Space animations.
        let size = dest.as_size();
        if self
            .encoded
            .as_ref()
            .is_none_or(|p| p.size() != size || matches!(p, Protocol::Kitty(_)) != kitty)
        {
            let Some(rgba) = RgbaImage::from_raw(
                image.width.into(),
                image.height.into(),
                image.pixels.to_vec(),
            ) else {
                return;
            };
            self.encoded = if kitty {
                // One focused pane at a time. Reuse its ID across frames and
                // use compressed inline data because the terminal may be remote.
                Kitty::new(rgba.into(), size, 0x525350, false, true, false).map(Protocol::Kitty)
            } else {
                Halfblocks::new(rgba.into(), size).map(Protocol::Halfblocks)
            }
            .ok();
        }
        if let Some(protocol) = &self.encoded {
            Image::new(protocol).render(dest, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{
        backend::{Backend, CrosstermBackend},
        style::Color,
    };

    fn preview() -> Surface {
        Surface {
            image: Some(crate::Image {
                area: Rect::new(0, 0, 1, 1),
                width: 1,
                height: 2,
                pixels: [255, 0, 0, 255, 0, 0, 255, 255].into(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn previews_keep_both_vertical_pixels() {
        let mut frame = preview();
        let mut buf = Buffer::empty(Rect::new(0, 0, 3, 3));
        frame.draw_image(&mut buf, Rect::new(1, 1, 1, 1), false);
        assert_eq!(buf[(1, 1)].fg, Color::Rgb(255, 0, 0));
        assert_eq!(buf[(1, 1)].bg, Color::Rgb(0, 0, 255));
        assert_eq!(buf[(0, 0)].symbol(), " ");
    }

    #[test]
    fn kitty_transmits_once_until_resize_or_mode_change() {
        let mut frame = preview();
        let bounds = Rect::new(0, 0, 10, 1);
        let mut previous = Buffer::empty(bounds);
        let mut draw = |width, kitty| {
            let area = Rect::new(0, 0, width, 1);
            let mut buf = Buffer::empty(bounds);
            frame.draw_image(&mut buf, area, kitty);
            let mut bytes = Vec::new();
            CrosstermBackend::new(&mut bytes)
                .draw(previous.diff(&buf).into_iter())
                .unwrap();
            previous = buf;
            String::from_utf8(bytes).unwrap()
        };
        assert!(draw(10, true).contains("a=T"));
        assert!(!draw(10, true).contains("a=T"));
        assert!(draw(9, true).contains("a=T"));
        assert!(draw(9, false).contains('▀'));
        assert!(draw(9, true).contains("a=T"));
    }
}
