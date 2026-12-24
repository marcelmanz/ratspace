//! One front-to-back scene for hardware outputs and shared software frames.
use crate::compositor::state::State;
use anyhow::{Context, Result};
use smithay::{
    backend::renderer::{
        ImportAll, ImportMem, Renderer,
        element::{
            Kind,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::{Relocate, RelocateRenderElement},
        },
    },
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::Resource,
    utils::Rectangle,
};

smithay::backend::renderer::element::render_elements! {
    pub(super) OutputElement<R> where R: ImportAll + ImportMem, R::TextureId: Clone;
    Terminal=MemoryRenderBufferRenderElement<R>,
    Window=RelocateRenderElement<crate::compositor::state::PaneWindowRenderElement<R>>,
    Layer=smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<R>,
}

pub(super) fn elements<R>(
    state: &State,
    renderer: &mut R,
    output: &Output,
) -> Result<Vec<OutputElement<R>>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Clone + Send + 'static,
    R::Error: std::error::Error + Send + Sync + 'static,
{
    let mut elements = Vec::new();
    let transition = if state.viewing_session() {
        None
    } else {
        state.tab_transition()
    };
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
    // A viewer frame already includes all guest layers and decorations.
    if state.viewing_session() {
        elements.extend(terminal_element);
        return Ok(elements);
    }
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
        elements.extend(
            render_elements_from_surface_tree::<_, WaylandSurfaceRenderElement<R>>(
                renderer,
                &surface,
                location,
                scale,
                1.0,
                Kind::Cursor,
            )
            .into_iter()
            .map(OutputElement::Layer),
        );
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
    let app_elements =
        state.render_window_elements(renderer, output.current_scale().fractional_scale(), false);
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
            .render_window_elements(renderer, output.current_scale().fractional_scale(), true)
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
    Ok(elements)
}
