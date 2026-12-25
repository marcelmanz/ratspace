use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::{Context, Result, anyhow};
use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        egl::EGLDevice,
        renderer::{
            ImportDma, ImportEgl, ImportMemWl, damage::OutputDamageTracker, gles::GlesRenderer,
        },
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    input::pointer::{CursorIcon, CursorImageStatus},
    output::Output,
    reexports::{calloop::EventLoop, wayland_server::Resource},
    utils::Transform,
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::compositor::state::State;

/// Owns the initial size of Ratspace's nested Winit output.
pub(crate) struct WinitOutput {
    size: (i32, i32),
    scale_factor: f64,
}

/// Creates the nested window, advertises its output, and renders its events.
impl WinitOutput {
    /// Initializes a Winit window and registers it with the compositor event loop.
    pub(crate) fn init(
        event_loop: &mut EventLoop<'static, State>,
        state: &mut State,
    ) -> Result<Self> {
        let (mut backend, winit_events) = winit::init::<GlesRenderer>()
            .map_err(|error| anyhow!("initialize nested Winit output: {error:?}"))?;
        let _ = backend.renderer().bind_wl_display(state.display_handle());
        state.update_shm_formats(backend.renderer().shm_formats());
        let size = backend.window_size();
        let scale_factor = backend.scale_factor();
        let dmabuf_formats: Vec<_> = backend.renderer().dmabuf_formats().into_iter().collect();
        let default_feedback =
            EGLDevice::device_for_display(backend.renderer().egl_context().display())
                .ok()
                .and_then(|device| device.try_get_render_node().ok().flatten())
                .and_then(|node| {
                    DmabufFeedbackBuilder::new(node.dev_id(), dmabuf_formats.clone())
                        .build()
                        .ok()
                });
        let mut dmabuf_state = DmabufState::new();
        if let Some(feedback) = default_feedback {
            dmabuf_state
                .create_global_with_default_feedback::<State>(state.display_handle(), &feedback);
        } else {
            dmabuf_state.create_global::<State>(state.display_handle(), dmabuf_formats);
        }
        let output =
            super::virtual_output(state, size, scale_factor, Transform::Flipped180, "Winit");
        let mut damage_tracker = OutputDamageTracker::from_output(&output);
        let render_output = output.clone();
        let backend = Rc::new(RefCell::new(backend));
        state.install_host_clipboard(Rc::clone(&backend));
        let dmabuf_backend = Rc::clone(&backend);
        state.install_dmabuf_support(
            dmabuf_state,
            Rc::new(move |dmabuf: &Dmabuf| {
                dmabuf_backend
                    .borrow_mut()
                    .renderer()
                    .import_dmabuf(dmabuf, None)
                    .is_ok()
            }),
        );
        let redraw_backend = Rc::clone(&backend);
        let pending_redraw = Rc::new(Cell::new(false));
        let deferred_redraw = Rc::clone(&pending_redraw);
        state.set_redraw_requester(Rc::new(move |_| {
            if let Ok(backend) = redraw_backend.try_borrow() {
                backend.window().request_redraw();
            } else {
                deferred_redraw.set(true);
            }
        }));

        let keyboard_backend = Rc::clone(&backend);
        let cursor_visible = Cell::new(true);
        let cursor_icon = Cell::new(None);
        event_loop
            .handle()
            .insert_source(winit_events, move |event, _, state| {
                let mut backend = backend.borrow_mut();
                Self::handle_event(
                    event,
                    state,
                    &mut backend,
                    &mut damage_tracker,
                    &render_output,
                );
                let cursor = state
                    .pointer_cursor()
                    .map(|(_, image)| image)
                    .unwrap_or_else(CursorImageStatus::default_named);
                let icon = match cursor {
                    CursorImageStatus::Named(icon) => Some(icon),
                    CursorImageStatus::Hidden => None,
                    CursorImageStatus::Surface(surface) if surface.is_alive() => None,
                    _ => Some(CursorIcon::Default),
                };
                let visible = icon.is_some();
                if cursor_visible.replace(visible) != visible {
                    backend.window().set_cursor_visible(visible);
                }
                if cursor_icon.replace(icon) != icon
                    && let Some(icon) = icon
                {
                    backend.window().set_cursor(icon);
                }
                if pending_redraw.replace(false) {
                    backend.window().request_redraw();
                }
            })
            .map_err(|error| anyhow!("register Winit event source: {error:?}"))?;

        state.install_host_keyboard(keyboard_backend);

        Ok(Self {
            size: (size.w, size.h),
            scale_factor,
        })
    }

    /// Returns the nested window's initial pixel dimensions.
    pub(crate) fn size(&self) -> (i32, i32) {
        self.size
    }

    /// Returns the nested window's display scale factor.
    pub(crate) fn scale_factor(&self) -> f64 {
        self.scale_factor
    }

    /// Dispatches a Winit event to input handling, resize handling, or rendering.
    fn handle_event(
        event: WinitEvent,
        state: &mut State,
        backend: &mut WinitGraphicsBackend<GlesRenderer>,
        damage_tracker: &mut OutputDamageTracker,
        output: &Output,
    ) {
        match event {
            WinitEvent::Resized { size, scale_factor } => {
                if let Err(error) = state.set_output_size(size.w, size.h, scale_factor) {
                    state.stop_with_error(error.context("resize compositor output"));
                } else {
                    backend.window().request_redraw();
                }
            }
            WinitEvent::Input(event) => state.process_input_event(event),
            WinitEvent::Redraw => {
                if let Err(error) = Self::render_frame(backend, state, damage_tracker, output) {
                    state.stop_with_error(error.context("render compositor output"));
                }
            }
            WinitEvent::CloseRequested => state.close_output(),
            WinitEvent::Focus(focused) => state.host_focus(focused),
        }
    }

    /// Renders terminal and Wayland surfaces into the nested window.
    fn render_frame(
        backend: &mut WinitGraphicsBackend<GlesRenderer>,
        state: &mut State,
        damage_tracker: &mut OutputDamageTracker,
        output: &Output,
    ) -> Result<()> {
        // Query the age before binding because binding borrows the backend's renderer.
        let age = backend.buffer_age().unwrap_or(0);
        let damage = {
            let (renderer, mut framebuffer) = backend.bind().context("bind Winit framebuffer")?;
            let elements = super::scene::elements(state, renderer, output)?;
            let rendered = damage_tracker
                .render_output(
                    renderer,
                    &mut framebuffer,
                    age,
                    &elements,
                    state.output_clear_color(),
                )
                .context("render compositor frame")?;
            rendered.damage.cloned()
        };
        if let Some(damage) = damage {
            backend
                .submit(Some(&damage))
                .context("submit Winit frame")?;
        }

        state.send_frame_callbacks(output);
        Ok(())
    }
}
