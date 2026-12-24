//! XCursor theme loading for the direct TTY output.

use crate::config::PointerConfig;
use anyhow::{Context, Result, bail};
use rustc_hash::{FxHashMap, FxHashSet};
use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    input::pointer::CursorIcon,
    utils::Transform,
};
use xcursor::CursorTheme;

pub(super) struct CursorImage {
    pub(super) buffer: MemoryRenderBuffer,
    pub(super) hotspot: (f64, f64),
    pub(super) size: (i32, i32),
    pub(super) source_size: (u32, u32),
}

pub(super) struct Cursors {
    theme: CursorTheme,
    size: u32,
    images: FxHashMap<CursorIcon, CursorImage>,
    missing: FxHashSet<CursorIcon>,
}

impl Cursors {
    pub(super) fn new(config: &PointerConfig, scale: f64) -> Result<Self> {
        let theme = config
            .cursor_theme
            .clone()
            .or_else(|| std::env::var("XCURSOR_THEME").ok())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "default".into());
        let size = config
            .cursor_size
            .or_else(|| {
                std::env::var("XCURSOR_SIZE")
                    .ok()
                    .and_then(|s| s.parse().ok())
            })
            .unwrap_or(32);
        if !(8..=256).contains(&size) {
            bail!("pointer.cursor_size must be between 8 and 256");
        }
        let mut cursors = Self {
            theme: CursorTheme::load(&theme),
            size: (f64::from(size) * scale).round() as u32,
            images: FxHashMap::default(),
            missing: FxHashSet::default(),
        };
        cursors.load(CursorIcon::Default).with_context(|| format!("load cursor from theme {theme:?}; install an XCursor theme or set pointer.cursor_theme"))?;
        Ok(cursors)
    }

    pub(super) fn image(&mut self, icon: CursorIcon) -> &CursorImage {
        if !self.images.contains_key(&icon)
            && !self.missing.contains(&icon)
            && self.load(icon).is_err()
        {
            self.missing.insert(icon);
        }
        self.images
            .get(&icon)
            .or_else(|| self.images.get(&CursorIcon::Default))
            .expect("default cursor loaded at startup")
    }

    fn load(&mut self, icon: CursorIcon) -> Result<()> {
        let path = self
            .theme
            .load_icon(icon.name())
            .or_else(|| {
                (icon == CursorIcon::Default)
                    .then(|| self.theme.load_icon("left_ptr"))
                    .flatten()
            })
            .or_else(|| CursorTheme::load("Adwaita").load_icon(icon.name()))
            .or_else(|| {
                (icon == CursorIcon::Default)
                    .then(|| CursorTheme::load("Adwaita").load_icon("left_ptr"))
                    .flatten()
            })
            .context("cursor icon not found")?;
        let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let images = xcursor::parser::parse_xcursor(&bytes).context("parse cursor image")?;
        let image = images
            .into_iter()
            .min_by_key(|image| image.size.abs_diff(self.size))
            .context("cursor has no images")?;
        let factor = f64::from(self.size) / f64::from(image.size.max(1));
        let size = (
            (f64::from(image.width) * factor).round().max(1.0) as i32,
            (f64::from(image.height) * factor).round().max(1.0) as i32,
        );
        let buffer = MemoryRenderBuffer::from_slice(
            &image.pixels_rgba,
            Fourcc::Argb8888,
            (image.width as i32, image.height as i32),
            1,
            Transform::Normal,
            None,
        );
        self.images.insert(
            icon,
            CursorImage {
                buffer,
                hotspot: (
                    f64::from(image.xhot) * factor,
                    f64::from(image.yhot) * factor,
                ),
                size,
                source_size: (image.width, image.height),
            },
        );
        Ok(())
    }
}
