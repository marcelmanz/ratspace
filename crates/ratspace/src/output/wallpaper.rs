//! A single stationary texture behind both tabs during a slide. Resizing only
//! changes the source rectangle, never the decoded image.
use crate::config::ThemeConfig;
use anyhow::{Context, Result, ensure};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    utils::{Logical, Rectangle, Size, Transform},
};
use std::path::{Path, PathBuf};

pub(crate) struct Wallpaper {
    path: Option<PathBuf>,
    pub image: Option<WallpaperImage>,
}

impl Wallpaper {
    pub fn new(theme: &ThemeConfig) -> Self {
        Self {
            path: theme
                .background_image
                .clone()
                .filter(|_| theme.pane_alpha() < 255),
            image: None,
        }
    }

    pub fn load(&mut self) -> Result<()> {
        if let Some(path) = &self.path {
            self.image = Some(
                WallpaperImage::load(path)
                    .with_context(|| format!("load wallpaper {}", path.display()))?,
            );
        }
        Ok(())
    }

    /// A moved or missing wallpaper must not prevent login or reattachment.
    pub fn load_or_warn(&mut self) {
        if let Err(error) = self.load() {
            eprintln!("ratspace: {error:#}");
        }
    }
}

pub(crate) struct WallpaperImage {
    pub pixels: MemoryRenderBuffer,
    pub size: Size<i32, Logical>,
}

impl WallpaperImage {
    fn load(path: &Path) -> Result<Self> {
        ensure!(path.is_file(), "expected a regular image file");
        let mut reader = ImageReader::open(path)?.with_guessed_format()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        limits.max_alloc = Some(256 * 1024 * 1024);
        reader.limits(limits);
        let mut decoder = reader.into_decoder()?;
        let (w, h) = decoder.dimensions();
        ensure!(
            w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 8192 * 4320,
            "wallpaper exceeds 8K pixel budget"
        );
        let orientation = decoder.orientation()?;
        let mut image = DynamicImage::from_decoder(decoder)?;
        image.apply_orientation(orientation);
        let has_alpha = image.color().has_alpha();
        let mut rgba = image.into_rgba8();
        let size = (rgba.width() as i32, rgba.height() as i32);
        if has_alpha {
            for pixel in rgba.pixels_mut() {
                let [r, g, b, a] = &mut pixel.0;
                if *a != 255 {
                    for channel in [r, g, b] {
                        *channel = ((u16::from(*channel) * u16::from(*a) + 127) / 255) as u8;
                    }
                }
            }
        }
        let pixels = MemoryRenderBuffer::from_slice(
            &rgba,
            Fourcc::Abgr8888,
            size,
            1,
            Transform::Normal,
            None,
        );
        Ok(Self {
            pixels,
            size: size.into(),
        })
    }
}

/// Center-crop to fill the output without stretching or letterboxing.
pub(super) fn cover(
    image: Size<i32, Logical>,
    output: Size<i32, Logical>,
) -> Rectangle<f64, Logical> {
    let image = image.to_f64();
    let output = output.to_f64();
    let scale = (image.w / output.w).min(image.h / output.h);
    let width = output.w * scale;
    let height = output.h * scale;
    Rectangle::new(
        ((image.w - width) / 2.0, (image.h - height) / 2.0).into(),
        (width, height).into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_crop_preserves_landscape_and_portrait_aspect_ratios() {
        let crop = cover((1600, 900).into(), (600, 900).into());
        assert_eq!(crop, Rectangle::new((500., 0.).into(), (600., 900.).into()));
        let crop = cover((800, 900).into(), (1600, 1000).into());
        assert_eq!(crop, Rectangle::new((0., 200.).into(), (800., 500.).into()));
    }
}
