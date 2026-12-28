//! Render just the requested window, independently of occlusion, zoom and pane chrome.
use super::{Request, RpcError, State, WlSurface};
use crate::api::server::Frame as Screenshot;
use anyhow::{Context, Result, ensure};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ExportMem, Frame, ImportAll, Offscreen,
            element::{AsRenderElements, surface::WaylandSurfaceRenderElement},
            gles::{GlesRenderbuffer, GlesRenderer},
            pixman::PixmanRenderer,
            utils::draw_render_elements,
        },
    },
    desktop::Window,
    utils::{Rectangle, Transform},
};
use std::cell::RefCell;

pub(super) struct Capture {
    surface: WlSurface,
    reply: Reply,
}

enum Reply {
    Screenshot(crate::api::server::CaptureReply),
    Viewer { peer: u64, pane: u64 },
}

impl Capture {
    pub(super) fn viewer(surface: WlSurface, peer: u64, pane: u64) -> Self {
        Self {
            surface,
            reply: Reply::Viewer { peer, pane },
        }
    }

    fn finish(self, state: &mut State, result: Result<image::RgbaImage>) {
        match self.reply {
            Reply::Screenshot(tx) => {
                let _ = tx.send(result.map(Screenshot::Window));
            }
            Reply::Viewer { peer, pane } => state.stream_picture(peer, pane, result.ok()),
        }
    }
}

impl State {
    pub(super) fn queue_capture(
        &mut self,
        req: &Request,
        reply: crate::api::server::CaptureReply,
    ) -> Result<serde_json::Value, RpcError> {
        if req.method == "pane.screenshot" {
            let pane = super::PaneId::from_external(req.numeric_id("pane")?)
                .and_then(|id| self.multiplexer.as_ref()?.pane(id))
                .filter(|p| p.is_open() && p.terminal().is_some())
                .ok_or_else(|| RpcError::invalid("expected a live terminal pane"))?;
            let (w, h) = pane.size();
            if usize::from(w) * usize::from(h) > 131072 {
                return Err(RpcError::invalid("terminal grid too large"));
            }
            let renderer = self
                .terminal_renderer
                .as_ref()
                .ok_or_else(|| RpcError::invalid("display unavailable"))?;
            let _ = reply.send(Ok(renderer.terminal_frame(pane, self.space.mux_font_size)));
            return Ok(serde_json::Value::Null);
        }
        let (_, surface) = self.app_target(req)?;
        if self.api.capture.is_some() {
            return Err(RpcError::new(-32000, "another window capture is pending"));
        }
        self.api.capture = Some(Capture {
            surface,
            reply: Reply::Screenshot(reply),
        });
        self.request_redraw();
        Ok(serde_json::Value::Null)
    }

    pub(crate) fn capture_gpu(&mut self, renderer: &mut GlesRenderer) {
        if let Some(job) = self.api.capture.take() {
            let result = self.capture_window::<_, GlesRenderbuffer>(renderer, &job.surface);
            job.finish(self, result);
        }
    }

    pub(crate) fn capture_session(&mut self) {
        if self.api.capture.is_none() {
            return;
        }
        if let Some(gpu) = &self.session_gpu {
            let renderer = gpu.renderer.clone();
            self.capture_gpu(&mut renderer.borrow_mut());
            return;
        }
        if let Some(job) = self.api.capture.take() {
            let result = (|| {
                if self.pixman.is_none() {
                    self.pixman = Some(RefCell::new(PixmanRenderer::new()?));
                }
                self.capture_window(
                    &mut *self.pixman.as_ref().unwrap().borrow_mut(),
                    &job.surface,
                )
            })();
            job.finish(self, result);
        }
    }

    fn capture_window<R, T>(
        &self,
        renderer: &mut R,
        surface: &WlSurface,
    ) -> Result<image::RgbaImage>
    where
        R: ImportAll + Offscreen<T> + ExportMem,
        R::TextureId: Clone + 'static,
        R::Error: std::error::Error + Send + Sync + 'static,
        Window: AsRenderElements<R, RenderElement = WaylandSurfaceRenderElement<R>>,
    {
        let window = self
            .desktop
            .elements()
            .find(|w| w.toplevel().is_some_and(|t| t.wl_surface() == surface))
            .context("window closed")?;
        let geometry = window.geometry();
        let output = self.output.as_ref().context("missing output")?;
        let scale = output.current_scale().fractional_scale();
        let geometry = geometry.to_physical_precise_round(scale);
        let (w, h) = (geometry.size.w, geometry.size.h);
        crate::output::shared::check_size(w, h)?;
        let elements: Vec<WaylandSurfaceRenderElement<R>> = window.render_elements(
            renderer,
            (-geometry.loc.x, -geometry.loc.y).into(),
            scale.into(),
            1.,
        );
        ensure!(!elements.is_empty(), "window has no committed frame");
        let format = Fourcc::Abgr8888;
        let mut target = renderer.create_buffer(format, (w, h).into())?;
        let mut bound = renderer.bind(&mut target)?;
        let mut frame = renderer.render(&mut bound, geometry.size, Transform::Normal)?;
        let damage = [Rectangle::from_size(geometry.size)];
        frame.clear([0., 0., 0., 1.].into(), &damage)?;
        draw_render_elements::<R, _, _>(&mut frame, scale, &elements, &damage)?;
        let _sync = frame.finish()?;
        let mapping =
            renderer.copy_framebuffer(&bound, Rectangle::from_size((w, h).into()), format)?;
        let bytes = renderer.map_texture(&mapping)?;
        // A hidden app gets one callback per capture, without a background timer.
        if !self.window_needs_frame(surface, output) {
            window.send_frame(output, self.start_time.elapsed(), None, |_, _| {
                Some(output.clone())
            });
        }
        // Transform::Normal places the first logical row at byte zero on
        // both backends, including GLES offscreen renderbuffers.
        image::RgbaImage::from_raw(w as u32, h as u32, bytes.to_owned())
            .context("incomplete window capture")
    }
}
