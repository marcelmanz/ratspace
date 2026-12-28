//! One front-to-back scene for physical outputs and session frames.
use crate::compositor::state::State;
use anyhow::{Context, Result};
use smithay::{
    backend::renderer::{
        ImportAll, ImportDma, ImportMem, Renderer, RendererSuper,
        element::{
            Kind,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            texture::TextureRenderElement,
            utils::{Relocate, RelocateRenderElement, RescaleRenderElement},
        },
    },
    input::pointer::{CursorImageStatus, CursorImageSurfaceData},
    output::Output,
    reexports::wayland_server::Resource,
    utils::Rectangle,
};

type Thumbnail<R> = RescaleRenderElement<TextureRenderElement<<R as RendererSuper>::TextureId>>;

smithay::backend::renderer::element::render_elements! {
    pub(super) OutputElement<R> where R: ImportAll + ImportMem, R::TextureId: Clone;
    Beam=smithay::backend::renderer::element::solid::SolidColorRenderElement,
    Terminal=MemoryRenderBufferRenderElement<R>,
    Window=RelocateRenderElement<crate::compositor::state::PaneWindowRenderElement<R>>,
    Thumbnail=Thumbnail<R>,
    Session=TextureRenderElement<<R as RendererSuper>::TextureId>,
    Layer=smithay::backend::renderer::element::surface::WaylandSurfaceRenderElement<R>,
}

pub(super) fn elements<R>(
    state: &State,
    renderer: &mut R,
    output: &Output,
) -> Result<Vec<OutputElement<R>>>
where
    R: Renderer + ImportAll + ImportMem + ImportDma,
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
    let memory = state.terminal_pixels();
    let gpu = state.gpu_frame();
    let terminal_element = if memory.is_some() || gpu.is_some() {
        // Smithay defaults the texture source to the logical destination size.
        // Always sample the full pixel frame, including on scaled outputs.
        let source = Rectangle::from_size(state.terminal_source_size().into());
        let logical_size = state
            .output_geometry_size(output)
            .context("output is not mapped in the desktop space")?;
        let mut size = logical_size;
        let mut position = (f64::from(incoming_offset), 0.0);
        let mut opacity = state.session_opacity();
        if let Some(t) = state.detach_progress() {
            use smithay::backend::renderer::{
                element::{Id, solid::SolidColorRenderElement},
                utils::CommitCounter,
            };
            let (width, height, glow) = collapse(t);
            size.w = (f64::from(size.w) * width).round().max(1.) as i32;
            size.h = (f64::from(size.h) * height).round().max(1.) as i32;
            let scale = output.current_scale().fractional_scale();
            let x = f64::from(logical_size.w - size.w) * scale / 2.;
            let y = f64::from(logical_size.h - size.h) * scale / 2.;
            position = (x, y);
            opacity = Some(width as f32);
            if glow > 0. {
                let beam = Rectangle::new(
                    (
                        x.round() as i32,
                        (f64::from(logical_size.h) * scale / 2.).round() as i32 - 1,
                    )
                        .into(),
                    (((f64::from(size.w) * scale).round() as i32).max(1), 2).into(),
                );
                elements.push(OutputElement::Beam(SolidColorRenderElement::new(
                    Id::new(),
                    beam,
                    CommitCounter::default(),
                    [glow * 0.81, glow * 0.94, glow, glow],
                    Kind::Unspecified,
                )));
            }
        }
        if let Some(frame) = gpu {
            let texture = renderer
                .import_dmabuf(frame.buffer(), None)
                .context("import session GPU frame")?;
            Some(OutputElement::Session(
                TextureRenderElement::from_texture_with_damage(
                    frame.id.clone(),
                    renderer.context_id(),
                    position,
                    texture,
                    1,
                    smithay::utils::Transform::Normal,
                    opacity,
                    Some(source),
                    Some(size),
                    None,
                    frame.damage.snapshot(),
                    Kind::Unspecified,
                ),
            ))
        } else {
            let terminal_pixels = memory.context("missing terminal pixels")?;
            Some(OutputElement::Terminal(
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    position,
                    terminal_pixels,
                    opacity,
                    Some(source),
                    Some(size),
                    Kind::Unspecified,
                )
                .context("upload terminal buffer")?,
            ))
        }
    } else {
        None
    };
    // A viewer frame already includes all guest layers and decorations.
    if state.viewing_session() {
        elements.extend(terminal_element);
        return Ok(elements);
    }
    let scale = output.current_scale().fractional_scale();
    if let Some((pixels, rect)) = state
        .cast_panel()
        .or_else(|| state.snapshot_panel().map(|p| (p.pixels, p.rect)))
    {
        elements.push(OutputElement::Terminal(
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                rect.loc.to_f64(),
                pixels,
                None,
                None,
                Some(rect.size.to_f64().to_logical(scale).to_i32_ceil()),
                Kind::Unspecified,
            )
            .context("upload selection panel")?,
        ));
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
    for banner in state.notification_overlays() {
        let scale = output.current_scale().fractional_scale();
        for (pixels, rect) in banner
            .pulse
            .into_iter()
            .chain([(banner.pixels, banner.rect)])
        {
            elements.push(OutputElement::Terminal(
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    rect.loc.to_f64(),
                    pixels,
                    Some(banner.alpha),
                    Some(Rectangle::from_size(
                        (f64::from(rect.size.w), f64::from(rect.size.h)).into(),
                    )),
                    Some(rect.size.to_f64().to_logical(scale).to_i32_ceil()),
                    Kind::Unspecified,
                )
                .context("upload desktop notification")?,
            ));
        }
    }
    if let Some(rect) = state
        .cast_outline()
        .or_else(|| state.snapshot_outline(scale))
    {
        use smithay::backend::renderer::{
            element::{Id, solid::SolidColorRenderElement},
            utils::CommitCounter,
        };
        let (x, y) = (rect.loc.x, rect.loc.y);
        let (w, h) = (rect.size.w, rect.size.h);
        let t = (2. * scale).round().max(1.) as i32;
        for (left, top, width, height) in [
            (x, y, w, t),
            (x, y, t, h),
            (x + w, y, t, h + t),
            (x, y + h, w, t),
        ] {
            elements.push(OutputElement::Beam(SolidColorRenderElement::new(
                Id::new(),
                Rectangle::new((left, top).into(), (width, height).into()),
                CommitCounter::default(),
                [1., 0.78, 0.22, 1.],
                Kind::Unspecified,
            )));
        }
    }
    let mut meteor = state
        .render_meteor(renderer, output)
        .context("upload shooting star")?
        .map(OutputElement::Terminal);
    if let Some((pixels, source_size, opacity)) = state.splash_overlay() {
        elements.extend(meteor.take());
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
    if let Some(exit) = state.floating_exit_element(renderer, scale)? {
        elements.push(OutputElement::Terminal(exit));
    }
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
    elements.extend(meteor);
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
    if let Some(image) = state.wallpaper() {
        let size = state
            .output_geometry_size(output)
            .context("output is not mapped")?;
        elements.push(OutputElement::Terminal(
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (0.0, 0.0),
                &image.pixels,
                None,
                Some(super::wallpaper::cover(image.size, size)),
                Some(size),
                Kind::Unspecified,
            )
            .context("upload wallpaper")?,
        ));
    }
    Ok(elements)
}

// Collapse the raster vertically before pinching the remaining scanline shut.
fn collapse(t: f64) -> (f64, f64, f32) {
    let vertical = (t / 0.68).min(1.);
    let height = 1. - vertical * vertical * (3. - 2. * vertical);
    let width = 1. - ((t - 0.68) / (1. - 0.68)).clamp(0., 1.).powi(2);
    let glow = ((t - 0.45) / 0.23).clamp(0., 1.) * width;
    (width, height, glow as f32)
}

#[test]
fn raster_closes_before_the_beam_fades() {
    assert_eq!(collapse(0.), (1., 1., 0.));
    assert_eq!(collapse(0.68), (1., 0., 1.));
    assert!(collapse(0.84).0 < 1.);
    assert_eq!(collapse(1.), (0., 0., 0.));
}
