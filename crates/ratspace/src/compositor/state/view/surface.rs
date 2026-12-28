//! Select a presentation path per attachment. Existing client buffers belong
//! to the session GPU, even if a different device later views the desktop.
use super::State;
use crate::output::shared::{
    Surface,
    gpu::{Gpu, GpuSurface, Readback},
};
use anyhow::{Context, Result};
use smithay::{backend::renderer::pixman::PixmanRenderer, output::Output};
use std::{cell::RefCell, os::unix::net::UnixStream};

pub(in crate::compositor::state) enum ViewSurface {
    Software(Surface),
    Direct(GpuSurface),
    Readback(Readback),
}

impl ViewSurface {
    pub(super) fn present(
        &mut self,
        state: &State,
        output: &Output,
        socket: &UnixStream,
    ) -> Result<bool> {
        let gpu = || state.session_gpu.as_ref().context("missing session GPU");
        match self {
            Self::Software(surface) => {
                let renderer = state.pixman.as_ref().context("missing software renderer")?;
                surface.present(&mut renderer.borrow_mut(), state, output, socket)
            }
            Self::Direct(surface) => surface.present(gpu()?, state, output, socket),
            Self::Readback(surface) => surface.present(gpu()?, state, output, socket),
        }
    }
}

impl State {
    pub(in crate::compositor::state) fn snapshot_region(
        &self,
        rect: smithay::utils::Rectangle<i32, smithay::utils::Physical>,
    ) -> Option<super::super::MemoryRenderBuffer> {
        let mut surface = self
            .attachment
            .as_ref()?
            .surface
            .as_ref()?
            .try_borrow_mut()
            .ok()?;
        match &mut *surface {
            ViewSurface::Software(s) => s.snapshot_region(rect),
            ViewSurface::Direct(s) => s.snapshot_region(self.session_gpu.as_ref()?, rect),
            ViewSurface::Readback(s) => s.snapshot_region(rect),
        }
    }

    pub(super) fn new_view_surface(
        &mut self,
        output: &Output,
        size: (i32, i32),
        node: Option<u64>,
    ) -> Result<ViewSurface> {
        if let Some(gpu) = &mut self.session_gpu {
            if gpu.matches(node)
                && let Ok(surface) = gpu.direct(output, size)
            {
                return Ok(ViewSurface::Direct(surface));
            }
            return Ok(ViewSurface::Readback(Readback::new(gpu, output, size)?));
        }
        if let Some(node) = node
            && std::env::var_os("RATSPACE_DISABLE_GPU").is_none()
        {
            match Gpu::new(node).and_then(|mut gpu| Ok((gpu.direct(output, size)?, gpu))) {
                Ok((surface, gpu)) => {
                    gpu.advertise(self);
                    self.session_gpu = Some(gpu);
                    self.pixman = None;
                    return Ok(ViewSurface::Direct(surface));
                }
                Err(error) => eprintln!("ratspace: using software rendering: {error:#}"),
            }
        }
        if self.pixman.is_none() {
            self.pixman = Some(RefCell::new(PixmanRenderer::new()?));
        }
        Ok(ViewSurface::Software(Surface::new(output, size.0, size.1)?))
    }
}
