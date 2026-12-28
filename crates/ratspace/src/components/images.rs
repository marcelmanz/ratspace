//! Decoding and downsampling run in the receiving component, never in the compositor.
use anyhow::{Result, ensure};
use image::{DynamicImage, ImageReader};
use ratspace_component::prelude::*;
use std::{io::BufReader, path::Path};

pub(super) fn regular(path: &Path) -> Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    let f = std::fs::File::from(open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    ensure!(f.metadata()?.is_file(), "Select a regular file");
    Ok(f)
}

pub(super) fn png(path: &Path) -> Result<DynamicImage> {
    decode(path)
}

pub(super) fn decode(path: &Path) -> Result<DynamicImage> {
    let file = regular(path)?;
    ensure!(
        file.metadata()?.len() <= 80 * 1024 * 1024,
        "Image too large"
    );
    let mut reader = ImageReader::new(BufReader::new(file)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?)
}

pub(super) fn save(image: image::RgbaImage) -> Result<String> {
    Ok(serde_json::from_value(
        crate::api::server::save_capture(image)?["path"].take(),
    )?)
}

/// Map a normalized selection into the raster. The selection stays anchored on resize.
#[derive(Clone, Copy)]
pub(super) struct Region {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Default for Region {
    fn default() -> Self {
        Self {
            x: 25,
            y: 25,
            w: 50,
            h: 50,
        }
    }
}

impl Region {
    pub fn bounds(self, width: u32, height: u32) -> (u32, u32, u32, u32) {
        let x = self.x * width / 100;
        let y = self.y * height / 100;
        (
            x,
            y,
            ((self.x + self.w) * width).div_ceil(100) - x,
            ((self.y + self.h) * height).div_ceil(100) - y,
        )
    }

    pub fn adjust(&mut self, code: KeyCode, resize: bool) -> bool {
        let (dx, dy) = match code {
            KeyCode::Left => (-5, 0),
            KeyCode::Right => (5, 0),
            KeyCode::Up => (0, -5),
            KeyCode::Down => (0, 5),
            _ => return false,
        };
        if resize {
            self.w = self.w.saturating_add_signed(dx).clamp(5, 100 - self.x);
            self.h = self.h.saturating_add_signed(dy).clamp(5, 100 - self.y);
        } else {
            self.x = self.x.saturating_add_signed(dx).min(100 - self.w);
            self.y = self.y.saturating_add_signed(dy).min(100 - self.h);
        }
        true
    }
}

pub(super) use ratspace_component::protocol::Image;

/// Keep a single reusable raster for ordinary draws. Crop editing uses a smaller
/// copy so moving the selection never pushes a full screenshot through the pipe.
pub(super) fn prepare(image: &DynamicImage, region: Option<Region>) -> Image {
    let (width, height) = if region.is_some() {
        (640, 400)
    } else {
        (1536, 1024)
    };
    let mut rgba = if image.width() > width || image.height() > height {
        image.thumbnail(width, height).into_rgba8()
    } else {
        image.to_rgba8()
    };
    let bounds = region.map(|r| r.bounds(rgba.width(), rgba.height()));
    for (x, y, p) in rgba.enumerate_pixels_mut() {
        let dim = bounds.is_some_and(|(l, t, w, h)| x < l || x >= l + w || y < t || y >= t + h);
        let alpha = u16::from(p[3]) / if dim { 4 } else { 1 };
        if alpha != 255 {
            for c in &mut p.0[..3] {
                *c = ((u16::from(*c) * alpha + 127) / 255) as u8;
            }
        }
    }
    Image {
        area: Rect::default(),
        width: rgba.width() as u16,
        height: rgba.height() as u16,
        pixels: rgba.into_raw().into(),
    }
}

pub(super) fn draw(image: &Image, body: Rect) {
    if !body.is_empty() {
        ratspace_component::protocol::draw_image(Image {
            area: body,
            ..image.clone()
        });
    }
}

pub(super) fn patch_lines(patch: &str) -> Vec<Line<'static>> {
    use super::monitor::{BLUE, GREEN, TEXT};
    patch
        .lines()
        .map(|line| {
            let color = match line.as_bytes().first() {
                Some(b'+') => GREEN,
                Some(b'-') => Color::LightRed,
                Some(b'@') => BLUE,
                _ => TEXT,
            };
            Line::from(line.replace(char::is_control, " ")).fg(color)
        })
        .collect()
}

/// Only rotate files this component generated automatically. User-requested PNGs
/// and paths received from another pane are never registered here.
#[derive(Default)]
pub(super) struct Recent(std::collections::VecDeque<String>);

impl Recent {
    pub fn remember(&mut self, path: &str) {
        self.0.push_back(path.into());
        if self.0.len() > 8
            && let Some(old) = self.0.pop_front()
        {
            let _ = std::fs::remove_file(old);
        }
    }
}
