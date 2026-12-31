//! A session keeps its GLES context across attaches so clients can keep
//! submitting DMA-BUFs even when the viewer changes or disconnects.
mod viewer;
pub(crate) use viewer::GpuFrame;

use super::{Damage, FORMAT, MemoryRenderBuffer, Surface, check_size};
use crate::{
    compositor::state::State,
    output,
    session::wire::{self, Reply},
};
use anyhow::{Context, Result, ensure};
use smithay::{
    backend::{
        allocator::{
            Allocator, Buffer, Modifier,
            dmabuf::{AsDmabuf, Dmabuf},
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{DrmNode, NodeType},
        egl::{EGLContext, EGLDisplay},
        renderer::{
            Bind, ExportMem, ImportDma, Offscreen, Renderer,
            damage::OutputDamageTracker,
            gles::{GlesRenderbuffer, GlesRenderer},
        },
    },
    output::Output,
    utils::{Physical, Rectangle, Transform},
};
use std::{cell::RefCell, fs::File, os::unix::net::UnixStream, rc::Rc};

pub(crate) struct Gpu {
    pub(crate) renderer: Rc<RefCell<GlesRenderer>>,
    allocator: GbmAllocator<std::sync::Arc<File>>,
    node: DrmNode,
}

impl Gpu {
    pub(crate) fn device(&self) -> u64 {
        self.node.dev_id()
    }

    pub fn new(device: u64) -> Result<Self> {
        // Never open a primary node or accept a path from the viewer.
        let node = DrmNode::from_dev_id(device)?;
        ensure!(node.ty() == NodeType::Render, "expected a DRM render node");
        let file = File::options()
            .read(true)
            .write(true)
            .open(node.dev_path().context("missing DRM render node")?)?;
        ensure!(DrmNode::from_file(&file)? == node, "render node changed");
        let gbm = GbmDevice::new(std::sync::Arc::new(file))?;
        // SAFETY: the display owns the GBM device and the new context is used
        // exclusively by this session's event loop.
        let display = unsafe { EGLDisplay::new(gbm.clone()) }?;
        let context = EGLContext::new(&display)?;
        let renderer = unsafe { GlesRenderer::new(context) }?;
        Ok(Self {
            renderer: Rc::new(RefCell::new(renderer)),
            allocator: GbmAllocator::new(gbm, GbmBufferFlags::RENDERING),
            node,
        })
    }

    pub fn advertise(&self, state: &mut State) {
        let global = output::dmabuf_global(state, &self.renderer.borrow(), Some(self.node));
        let renderer = self.renderer.clone();
        state.install_dmabuf_support(
            Some(self.node),
            global,
            Rc::new(move |buffer| {
                let mut renderer = renderer.borrow_mut();
                // Detached clients may allocate and retire buffers indefinitely
                // without a frame finish to clear the import cache.
                let _ = renderer.cleanup_texture_cache();
                renderer.import_dmabuf(buffer, None).is_ok()
            }),
        );
    }

    #[cfg(test)]
    pub(crate) fn allocate_linear(&mut self, size: (i32, i32)) -> Result<Dmabuf> {
        self.allocate(size)
    }

    fn allocate(&mut self, (width, height): (i32, i32)) -> Result<Dmabuf> {
        let mut buffer = self
            .allocator
            .create_buffer(width as u32, height as u32, FORMAT, &[Modifier::Linear])?
            .export()?;
        ensure!(
            buffer.num_planes() == 1
                && buffer.offsets().next() == Some(0)
                && buffer.format().modifier == Modifier::Linear,
            "unsupported session buffer layout"
        );
        // Probe before advertising the fast path to clients.
        self.renderer.borrow_mut().bind(&mut buffer)?;
        Ok(buffer)
    }

    pub fn direct(&mut self, output: &Output, size: (i32, i32)) -> Result<GpuSurface> {
        check_size(size.0, size.1)?;
        Ok(GpuSurface {
            tracker: OutputDamageTracker::from_output(output),
            buffers: [self.allocate(size)?, self.allocate(size)?],
            sent: [false; 2],
            next: 0,
        })
    }

    pub fn matches(&self, device: Option<u64>) -> bool {
        device == Some(self.node.dev_id())
    }
}

/// The viewer samples the front slot until it receives the next one.
/// Smithay flushes GLES work at frame finish. Both processes use implicit
/// DMA-BUF synchronization on the same render node.
pub(crate) struct GpuSurface {
    tracker: OutputDamageTracker,
    buffers: [Dmabuf; 2],
    sent: [bool; 2],
    next: usize,
}

impl GpuSurface {
    pub(crate) fn front(&mut self) -> Option<&mut Dmabuf> {
        let slot = self.next ^ 1;
        self.sent[slot].then_some(&mut self.buffers[slot])
    }

    /// Read only the closing pane, once, before the front slot is reused.
    pub(crate) fn snapshot_region(
        &mut self,
        gpu: &Gpu,
        rect: Rectangle<i32, Physical>,
    ) -> Option<MemoryRenderBuffer> {
        let front = self.next ^ 1;
        let buffer = &mut self.buffers[front];
        if !self.sent[front]
            || rect.is_empty()
            || !Rectangle::from_size((buffer.size().w, buffer.size().h).into()).contains_rect(rect)
        {
            return None;
        }
        let mut renderer = gpu.renderer.try_borrow_mut().ok()?;
        let target = renderer.bind(buffer).ok()?;
        let mapping = renderer
            .copy_framebuffer(
                &target,
                Rectangle::new(
                    (rect.loc.x, rect.loc.y).into(),
                    (rect.size.w, rect.size.h).into(),
                ),
                FORMAT,
            )
            .ok()?;
        let bytes = renderer.map_texture(&mapping).ok()?;
        Some(MemoryRenderBuffer::from_slice(
            bytes,
            FORMAT,
            (rect.size.w, rect.size.h),
            1,
            Transform::Normal,
            None,
        ))
    }

    pub fn present(
        &mut self,
        gpu: &Gpu,
        state: &State,
        output: &Output,
        socket: &UnixStream,
    ) -> Result<bool> {
        let renderer = &mut *gpu.renderer.borrow_mut();
        let slot = self.next;
        let buffer = &mut self.buffers[slot];
        let elements = output::scene::elements(state, renderer, output)?;
        let mut target = renderer.bind(buffer)?;
        let age = if self.sent[slot] { 2 } else { 0 };
        let result = self.tracker.render_output(
            renderer,
            &mut target,
            age,
            &elements,
            state.output_clear_color(),
        )?;
        let Some(damage) = result.damage.and_then(|d| Damage::from_rects(d)) else {
            return Ok(false);
        };
        drop(target);
        let first = !self.sent[slot];
        wire::send(
            socket,
            &Reply::GpuFrame {
                width: buffer.size().w,
                height: buffer.size().h,
                damage: damage.bounds,
                regions: damage.regions,
                slot,
                stride: first.then(|| buffer.strides().next().unwrap()),
            },
            if first { buffer.handles().next() } else { None },
        )?;
        self.sent[slot] = true;
        self.next ^= 1;
        Ok(true)
    }
}

/// A viewer on another GPU (or a software viewer) still needs to see the
/// session's existing hardware-backed windows. Read back only changed rows.
pub(crate) struct Readback {
    target: GlesRenderbuffer,
    surface: Surface,
}

impl Readback {
    pub(crate) fn memory(&self) -> &Surface {
        &self.surface
    }

    pub(crate) fn snapshot_region(
        &self,
        rect: Rectangle<i32, Physical>,
    ) -> Option<MemoryRenderBuffer> {
        self.surface.snapshot_region(rect)
    }

    pub fn new(gpu: &Gpu, output: &Output, size: (i32, i32)) -> Result<Self> {
        let surface = Surface::new(output, size.0, size.1)?;
        let target = gpu
            .renderer
            .borrow_mut()
            .create_buffer(FORMAT, size.into())?;
        Ok(Self { target, surface })
    }

    pub fn present(
        &mut self,
        gpu: &Gpu,
        state: &State,
        output: &Output,
        socket: &UnixStream,
    ) -> Result<bool> {
        let renderer = &mut *gpu.renderer.borrow_mut();
        let elements = output::scene::elements(state, renderer, output)?;
        let mut target = renderer.bind(&mut self.target)?;
        let surface = &mut self.surface;
        let result = surface.tracker.render_output(
            renderer,
            &mut target,
            usize::from(!surface.first),
            &elements,
            state.output_clear_color(),
        )?;
        let Some(damage) = result.damage.and_then(|d| Damage::from_rects(d)) else {
            return Ok(false);
        };
        // Keep a single GPU synchronization point even for scattered changes.
        let [x, y, w, h] = damage.bounds;
        let mapping = renderer.copy_framebuffer(
            &target,
            Rectangle::new((x, y).into(), (w, h).into()),
            FORMAT,
        )?;
        let bytes = renderer.map_texture(&mapping)?;
        let stride = surface.size.0 as usize * 4;
        for (row, data) in bytes.chunks_exact(w as usize * 4).enumerate() {
            let start = (y as usize + row) * stride + x as usize * 4;
            surface.mapping[start..start + data.len()].copy_from_slice(data);
        }
        surface.publish(socket, damage)
    }
}
