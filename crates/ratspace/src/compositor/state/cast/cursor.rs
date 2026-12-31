//! Named cursors are drawn by the physical viewer. Add them to the
//! recorder's buffer independently, so the local cursor stays responsive.
use super::{Capture, Rect, State};
use crate::config::PointerConfig;
use smithay::{
    backend::renderer::{
        element::{
            Element, Kind, RenderElement,
            memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
        },
        gles::{GlesFrame, GlesRenderer},
    },
    utils::{Physical, Size},
};

#[cfg(feature = "tty")]
#[derive(Default)]
pub(super) struct Theme {
    config: PointerConfig,
    cache: std::cell::OnceCell<Option<crate::output::cursor::Cursors>>,
    scale: f64,
}

#[cfg(feature = "tty")]
impl Theme {
    pub(super) fn clear(&mut self) {
        self.cache.take();
    }
}

impl Capture {
    pub(in crate::compositor::state) fn new(pointer: &PointerConfig) -> Self {
        let mut cast = Self::default();
        cast.set_pointer(pointer);
        cast
    }

    pub(in crate::compositor::state) fn set_pointer(&mut self, _pointer: &PointerConfig) {
        #[cfg(feature = "tty")]
        {
            self.cursors.config = _pointer.clone();
            self.cursors.clear();
        }
    }
}

pub(super) struct Sprite {
    buffer: MemoryRenderBuffer,
    source: (u32, u32),
    rect: Rect,
}

impl State {
    #[cfg(feature = "tty")]
    pub(super) fn cast_cursor(&mut self, crop: Rect) -> Option<Sprite> {
        let ((x, y), smithay::input::pointer::CursorImageStatus::Named(icon)) =
            self.pointer_cursor()?
        else {
            return None;
        };
        let scale = self.output.as_ref()?.current_scale().fractional_scale();
        let theme = &mut self.cast.cursors;
        if theme.scale != scale {
            theme.clear();
            theme.scale = scale;
        }
        theme
            .cache
            .get_or_init(|| crate::output::cursor::Cursors::new(&theme.config, scale).ok());
        let image = theme.cache.get_mut()?.as_mut()?.image(icon);
        let loc = (
            (x * scale - image.hotspot.0).round() as i32 - crop.loc.x,
            (y * scale - image.hotspot.1).round() as i32 - crop.loc.y,
        );
        let rect = Rect::new(loc.into(), image.size.into());
        rect.overlaps(Rect::from_size(crop.size)).then(|| Sprite {
            buffer: image.buffer.clone(),
            source: image.source_size,
            rect,
        })
    }

    #[cfg(not(feature = "tty"))]
    pub(super) fn cast_cursor(&mut self, _: Rect) -> Option<Sprite> {
        None
    }
}

impl Sprite {
    pub(super) fn element(
        &self,
        renderer: &mut GlesRenderer,
    ) -> anyhow::Result<MemoryRenderBufferRenderElement<GlesRenderer>> {
        Ok(MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            self.rect.loc.to_f64(),
            &self.buffer,
            None,
            None,
            None,
            Kind::Cursor,
        )?)
    }

    pub(super) fn draw_into(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        element: &MemoryRenderBufferRenderElement<GlesRenderer>,
    ) -> anyhow::Result<()> {
        element.draw(
            frame,
            element.src(),
            self.rect,
            &[Rect::from_size(self.rect.size)],
            &[],
        )?;
        Ok(())
    }

    /// The caller validates that dst has at least size.h rows of size.w RGBA pixels.
    pub(super) unsafe fn blend(&mut self, dst: *mut u8, stride: usize, size: Size<i32, Physical>) {
        let Some(clip) = self.rect.intersection(Rect::from_size(size)) else {
            return;
        };
        let (w, h) = (self.source.0 as usize, self.source.1 as usize);
        let _ = self.buffer.render().draw::<_, ()>(|pixels| {
            for y in clip.loc.y..clip.loc.y + clip.size.h {
                let sy = (y - self.rect.loc.y) as usize * h / self.rect.size.h as usize;
                for x in clip.loc.x..clip.loc.x + clip.size.w {
                    let sx = (x - self.rect.loc.x) as usize * w / self.rect.size.w as usize;
                    let pixel = &pixels[4 * (sy * w + sx)..][..4];
                    if pixel[3] == 0 {
                        continue;
                    }
                    // XCursor is premultiplied BGRA, the captured output is RGBA.
                    // SAFETY: clipped to the checked mapping. No Rust references
                    // into memory shared with the recorder.
                    unsafe {
                        let p = dst.add(y as usize * stride + x as usize * 4);
                        for (i, c) in [pixel[2], pixel[1], pixel[0], pixel[3]]
                            .into_iter()
                            .enumerate()
                        {
                            let old = p.add(i).read();
                            p.add(i).write(c.saturating_add(
                                (u16::from(old) * u16::from(255 - pixel[3]) / 255) as u8,
                            ));
                        }
                    }
                }
            }
            Ok(Vec::new())
        });
    }
}
