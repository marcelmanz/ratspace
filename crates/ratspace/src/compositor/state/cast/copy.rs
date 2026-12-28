//! Export the composited front buffer. Never give the recorder ownership of
//! either viewer slot or render a second desktop just to capture a crop.
use super::{Rect, State, cursor::Sprite, protocol::Frame};
use crate::compositor::state::view::surface::ViewSurface;
use anyhow::{Context, Result, ensure};
use smithay::{
    backend::{
        allocator::{Buffer, Fourcc, Modifier, dmabuf::Dmabuf},
        renderer::{Bind, Blit, ExportMem, TextureFilter},
    },
    reexports::{
        wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::FailureReason,
        wayland_server::{
            Resource,
            protocol::{wl_buffer::WlBuffer, wl_output, wl_shm},
        },
    },
    utils::Rectangle,
    wayland::{dmabuf::get_dmabuf, shm::with_buffer_contents_mut},
};

impl State {
    pub(super) fn capture_device(&self) -> Option<u64> {
        let surface = self.attachment.as_ref()?.surface.as_ref()?.borrow();
        if matches!(*surface, ViewSurface::Direct(_)) {
            Some(self.session_gpu.as_ref()?.device())
        } else {
            None
        }
    }

    pub(super) fn copy_cast(
        &mut self,
        frame: &Frame,
        buffer: &WlBuffer,
        rect: Rect,
        cursor: bool,
    ) -> bool {
        if !frame.is_alive() {
            return false;
        }
        if !buffer.is_alive() {
            frame.failed(FailureReason::Unknown);
            return false;
        }
        let sprite = if cursor { self.cast_cursor(rect) } else { None };
        let result = self.write_cast(buffer, rect, sprite);
        if let Err(e) = result {
            eprintln!("ratspace: screencast: {e:#}");
            frame.failed(FailureReason::BufferConstraints);
            return false;
        }
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        frame.transform(wl_output::Transform::Normal);
        frame.damage(0, 0, rect.size.w, rect.size.h);
        frame.presentation_time(
            (now.tv_sec >> 32) as u32,
            now.tv_sec as u32,
            now.tv_nsec as u32,
        );
        frame.ready();
        true
    }

    fn write_cast(&self, buffer: &WlBuffer, rect: Rect, sprite: Option<Sprite>) -> Result<()> {
        ensure!(
            Rect::from_size(self.output_size.into()).contains_rect(rect),
            "invalid capture area"
        );
        let mut view = self
            .attachment
            .as_ref()
            .and_then(|a| a.surface.as_ref())
            .context("display detached")?
            .borrow_mut();
        let memory = match &mut *view {
            ViewSurface::Software(s) => s,
            ViewSurface::Readback(s) => s.memory(),
            ViewSurface::Direct(s) => {
                let src = s.front().context("missing front buffer")?;
                let gpu = self.session_gpu.as_ref().context("missing renderer")?;
                let mut renderer = gpu.renderer.borrow_mut();
                let src_target = renderer.bind(src)?;
                if let Ok(dmabuf) = get_dmabuf(buffer) {
                    check_dmabuf(dmabuf, rect)?;
                    let mut dst = dmabuf.clone();
                    let mut target = renderer.bind(&mut dst)?;
                    renderer.blit(
                        &src_target,
                        &mut target,
                        rect,
                        Rectangle::from_size(rect.size),
                        TextureFilter::Nearest,
                    )?;
                    if let Some(cursor) = sprite {
                        cursor.draw(&mut renderer, &mut target, rect.size)?;
                    } else {
                        // Submit the copy for implicit synchronization without
                        // waiting on the CPU for the GPU to finish.
                        renderer.with_context(|gl| unsafe { gl.Flush() })?;
                    }
                    return Ok(());
                }
                // Compatibility path for consumers which cannot import DMA-BUF.
                let area = Rectangle::new(
                    (rect.loc.x, rect.loc.y).into(),
                    (rect.size.w, rect.size.h).into(),
                );
                let mapping = renderer.copy_framebuffer(&src_target, area, Fourcc::Abgr8888)?;
                let pixels = renderer.map_texture(&mapping)?;
                return copy_shm(
                    buffer,
                    Rect::from_size(rect.size),
                    pixels,
                    rect.size.w as usize * 4,
                    sprite,
                );
            }
        };
        let (bytes, stride) = memory.pixels().context("missing front buffer")?;
        copy_shm(buffer, rect, bytes, stride, sprite)
    }
}

fn check_dmabuf(buffer: &Dmabuf, rect: Rect) -> Result<()> {
    ensure!(
        buffer.width() == rect.size.w as u32
            && buffer.height() == rect.size.h as u32
            && buffer.format().code == Fourcc::Abgr8888
            && buffer.format().modifier == Modifier::Linear,
        "incompatible DMA-BUF"
    );
    Ok(())
}

fn copy_shm(
    buffer: &WlBuffer,
    rect: Rect,
    pixels: &[u8],
    pitch: usize,
    mut sprite: Option<Sprite>,
) -> Result<()> {
    let (width, height) = (rect.size.w, rect.size.h);
    let len = width as usize * 4;
    let start = rect.loc.y as usize * pitch + rect.loc.x as usize * 4;
    ensure!(
        start + (height as usize - 1) * pitch + len <= pixels.len(),
        "invalid frame bounds"
    );
    with_buffer_contents_mut(buffer, |ptr, cap, data| -> Result<()> {
        ensure!(
            data.width == width
                && data.height == height
                && data.stride >= width * 4
                && data.offset >= 0
                && data.format == wl_shm::Format::Abgr8888,
            "invalid SHM buffer"
        );
        let offset = data.offset as usize;
        let stride = data.stride as usize;
        ensure!(
            (height as usize - 1)
                .checked_mul(stride)
                .and_then(|n| n.checked_add(offset))
                .and_then(|n| n.checked_add(len))
                .is_some_and(|end| end <= cap),
            "short SHM buffer"
        );
        // SAFETY: both ranges are checked, the source is private, and Smithay
        // protects this callback against a client truncating its pool.
        unsafe {
            if pitch == len && stride == len {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr().add(start),
                    ptr.add(offset),
                    len * height as usize,
                );
            } else {
                for y in 0..height as usize {
                    std::ptr::copy_nonoverlapping(
                        pixels.as_ptr().add(start + y * pitch),
                        ptr.add(offset + y * stride),
                        len,
                    );
                }
            }
            if let Some(cursor) = &mut sprite {
                cursor.blend(ptr.add(offset), stride, rect.size);
            }
        }
        Ok(())
    })??;
    Ok(())
}
