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
            ImportDma, ImportEgl, ImportMemWl,
            damage::OutputDamageTracker,
            element::{
                Kind,
                memory::MemoryRenderBufferRenderElement,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
                utils::{Relocate, RelocateRenderElement},
            },
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::{calloop::EventLoop, wayland_server::Resource},
    utils::{Rectangle, Transform},
    wayland::dmabuf::{DmabufFeedbackBuilder, DmabufState},
};

use crate::compositor::state::State;

smithay::backend::renderer::element::render_elements! {
    OutputElement<=GlesRenderer>;
    Terminal=MemoryRenderBufferRenderElement<GlesRenderer>,
    Window=RelocateRenderElement<crate::compositor::state::PaneWindowRenderElement<GlesRenderer>>,
    Layer=smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<GlesRenderer>,
}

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
        state.set_redraw_requester(Rc::new(move || {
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
            WinitEvent::CloseRequested => state.stop(),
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
            let mut elements = Vec::new();
            if let Some(((x, y), CursorImageStatus::Surface(surface))) = state.pointer_cursor()
                && surface.is_alive()
            {
                let hotspot = smithay::wayland::compositor::with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .and_then(|data| data.lock().ok().map(|attrs| attrs.hotspot))
                        .unwrap_or_default()
                });
                let scale = output.current_scale().fractional_scale();
                let location = (
                    ((x - f64::from(hotspot.x)) * scale).round() as i32,
                    ((y - f64::from(hotspot.y)) * scale).round() as i32,
                );
                elements.extend(render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<GlesRenderer>>(
                    renderer, &surface, location, scale, 1.0, Kind::Cursor,
                ).into_iter().map(OutputElement::Layer));
            }
            if let Some((pixels, source_size, opacity)) = state.splash_overlay() {
                let logical_size = state
                    .output_geometry_size(output)
                    .context("output is not mapped in the desktop space")?;
                elements.push(OutputElement::Terminal(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        (0.0, 0.0),
                        pixels,
                        Some(opacity),
                        Some(Rectangle::from_size(source_size.into())),
                        Some(logical_size),
                        Kind::Unspecified,
                    )
                    .context("upload startup splash")?,
                ));
            }
            // App surfaces are front-to-back, with each window contained in its pane.
            let app_elements = state.render_window_elements(
                renderer,
                output.current_scale().fractional_scale(),
                false,
            );
            let transition = state.tab_transition();
            let incoming_offset = transition.map_or(0, |(_, _, _, incoming)| incoming);
            let terminal_element = if let Some(terminal_pixels) = state.terminal_pixels() {
                let source_size = state.terminal_source_size();
                let logical_size = state
                    .output_geometry_size(output)
                    .context("output is not mapped in the desktop space")?;
                // Map the physical pixel buffer onto the output's logical bounds.
                Some(OutputElement::Terminal(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        (f64::from(incoming_offset), 0.0),
                        terminal_pixels,
                        None,
                        Some(Rectangle::from_size(source_size.into())),
                        Some(logical_size),
                        Kind::Unspecified,
                    )
                    .context("upload terminal buffer")?,
                ))
            } else {
                None
            };
            if let Some((pixels, (width, height), opacity)) = state.tab_overlay() {
                let scale = output.current_scale().fractional_scale();
                let size = (
                    (width as f64 / scale).ceil() as i32,
                    (height as f64 / scale).ceil() as i32,
                );
                elements.push(OutputElement::Terminal(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        (0.0, state.animated_bar_y(height, opacity)),
                        pixels,
                        Some(opacity),
                        Some(smithay::utils::Rectangle::from_size(
                            (width as f64, height as f64).into(),
                        )),
                        Some(size.into()),
                        Kind::Unspecified,
                    )
                    .context("upload workspace overlay")?,
                ));
            }
            if let Some((pixels, (width, height), offset, opacity)) = state.status_overlay() {
                let physical = output
                    .current_mode()
                    .context("output has no current mode")?
                    .size;
                let scale = output.current_scale().fractional_scale();
                let size = (
                    (width as f64 / scale).ceil() as i32,
                    (height as f64 / scale).ceil() as i32,
                );
                elements.push(OutputElement::Terminal(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        (
                            f64::from(physical.w) - width as f64,
                            state.animated_bar_y(height, opacity),
                        ),
                        pixels,
                        Some(opacity),
                        Some(Rectangle::new(
                            (offset as f64, 0.0).into(),
                            (width as f64, height as f64).into(),
                        )),
                        Some(size.into()),
                        Kind::Unspecified,
                    )
                    .context("upload status overlay")?,
                ));
            }
            if let Some((pixels, (width, height), offset, opacity)) = state.notice_overlay() {
                let scale = output.current_scale().fractional_scale();
                let size = (
                    (width as f64 / scale).ceil() as i32,
                    (height as f64 / scale).ceil() as i32,
                );
                elements.push(OutputElement::Terminal(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        (offset as f64, state.animated_bar_y(height, opacity)),
                        pixels,
                        Some(opacity),
                        Some(smithay::utils::Rectangle::new(
                            (offset as f64, 0.0).into(),
                            (width as f64, height as f64).into(),
                        )),
                        Some(size.into()),
                        Kind::Unspecified,
                    )
                    .context("upload notification")?,
                ));
            }
            elements.extend(
                state
                    .render_layer_elements(
                        renderer,
                        output,
                        &[
                            smithay::wayland::shell::wlr_layer::Layer::Overlay,
                            smithay::wayland::shell::wlr_layer::Layer::Top,
                        ],
                    )
                    .into_iter()
                    .map(OutputElement::Layer),
            );
            // Application surfaces render above their pane terminals.
            elements.extend(app_elements.into_iter().map(|element| {
                OutputElement::Window(RelocateRenderElement::from_element(
                    element,
                    (incoming_offset, 0),
                    Relocate::Relative,
                ))
            }));
            elements.extend(
                state
                    .render_font_layers(renderer, incoming_offset, false)?
                    .into_iter()
                    .map(OutputElement::Terminal),
            );
            elements.extend(terminal_element);
            if let Some((pixels, source_size, offset, _)) = transition {
                let logical_size = state
                    .output_geometry_size(output)
                    .context("output is not mapped in the desktop space")?;
                let old_terminal = OutputElement::Terminal(
                    MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        (f64::from(offset), 0.0),
                        pixels,
                        None,
                        Some(Rectangle::from_size(source_size.into())),
                        Some(logical_size),
                        Kind::Unspecified,
                    )
                    .context("upload previous workspace")?,
                );
                let old_windows = state
                    .render_window_elements(
                        renderer,
                        output.current_scale().fractional_scale(),
                        true,
                    )
                    .into_iter()
                    .map(|element| {
                        OutputElement::Window(RelocateRenderElement::from_element(
                            element,
                            (offset, 0),
                            Relocate::Relative,
                        ))
                    });
                elements.extend(old_windows);
                elements.extend(
                    state
                        .render_font_layers(renderer, offset, true)?
                        .into_iter()
                        .map(OutputElement::Terminal),
                );
                elements.push(old_terminal);
            }
            elements.extend(
                state
                    .render_layer_elements(
                        renderer,
                        output,
                        &[
                            smithay::wayland::shell::wlr_layer::Layer::Bottom,
                            smithay::wayland::shell::wlr_layer::Layer::Background,
                        ],
                    )
                    .into_iter()
                    .map(OutputElement::Layer),
            );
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
