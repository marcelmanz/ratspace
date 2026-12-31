//! Rendering and placement of Wayland application windows.

use super::State;
use crate::multiplexer::PaneId;
use anyhow::{Context, Result};
use smithay::{
    backend::renderer::{
        ImportAll, Renderer,
        element::{
            AsRenderElements,
            surface::WaylandSurfaceRenderElement,
            utils::{
                ConstrainAlign, ConstrainScaleBehavior, CropRenderElement, RelocateRenderElement,
                RescaleRenderElement, constrain_as_render_elements,
            },
        },
    },
    desktop::Window,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
};

/// App surface elements scaled and clipped to their assigned pane.
pub(crate) type PaneWindowRenderElement<R> = CropRenderElement<
    CropRenderElement<RelocateRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<R>>>>,
>;

/// Drawing and hit testing must use the same origin and buffer scale.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowFit {
    Center,
    TopLeft,
    Resizing(Size<i32, Logical>),
}

impl WindowFit {
    fn alignment(self) -> ConstrainAlign {
        match self {
            Self::Center => ConstrainAlign::CENTER,
            Self::TopLeft | Self::Resizing(_) => ConstrainAlign::TOP_LEFT,
        }
    }

    // While an interactive resize is in flight, project the old buffer at
    // the camera scale and clip the excess instead of stretching its contents.
    fn reference(self, mut geometry: Rectangle<i32, Logical>) -> Rectangle<i32, Logical> {
        if let Self::Resizing(size) = self {
            geometry.size = size;
        }
        geometry
    }
}

/// Maps a window's XDG geometry to its assigned pane, preserving aspect ratio.
pub(super) struct WindowMapping {
    bounds: Rectangle<i32, Logical>,
    scale: f64,
    origin: Point<f64, Logical>,
}

impl WindowMapping {
    fn new(
        geometry: Rectangle<i32, Logical>,
        location: (i32, i32),
        size: Size<i32, Logical>,
        output_scale: f64,
        fit: WindowFit,
    ) -> Option<Self> {
        if geometry.size.w <= 0 || geometry.size.h <= 0 || size.w <= 0 || size.h <= 0 {
            return None;
        }
        // Match Smithay's physical-pixel rounding in constrain_render_elements.
        let reference: Rectangle<i32, Physical> = fit
            .reference(geometry)
            .to_physical_precise_round(output_scale);
        let target_size: Size<i32, Physical> = size.to_physical_precise_round(output_scale);
        if reference.size.w <= 0 || reference.size.h <= 0 {
            return None;
        }
        let scale = (f64::from(target_size.w) / f64::from(reference.size.w))
            .min(f64::from(target_size.h) / f64::from(reference.size.h));
        if scale <= 0.0 {
            return None;
        }
        let origin: Point<i32, Physical> = (Point::<i32, Logical>::from(location) - geometry.loc)
            .to_physical_precise_round(output_scale);
        let offset = |start, length, target| {
            let mut offset = f64::from(start) * (1.0 - scale);
            if fit == WindowFit::Center {
                offset += (f64::from(target) - f64::from(length) * scale) / 2.0;
            }
            offset.round()
        };
        let offset_x = offset(reference.loc.x, reference.size.w, target_size.w);
        let offset_y = offset(reference.loc.y, reference.size.h, target_size.h);
        Some(Self {
            bounds: Rectangle::new(location.into(), size),
            scale,
            origin: (
                (f64::from(origin.x) + offset_x) / output_scale,
                (f64::from(origin.y) + offset_y) / output_scale,
            )
                .into(),
        })
    }

    pub(super) fn contains(&self, point: Point<f64, Logical>) -> bool {
        point.x >= f64::from(self.bounds.loc.x)
            && point.y >= f64::from(self.bounds.loc.y)
            && point.x < f64::from(self.bounds.loc.x + self.bounds.size.w)
            && point.y < f64::from(self.bounds.loc.y + self.bounds.size.h)
    }

    pub(super) fn window_point(&self, point: Point<f64, Logical>) -> Point<f64, Logical> {
        (
            (point.x - self.origin.x) / self.scale,
            (point.y - self.origin.y) / self.scale,
        )
            .into()
    }
}

impl State {
    fn window_fit(
        &self,
        surface: &WlSurface,
        previous_tab: bool,
        geometry: Size<i32, Logical>,
    ) -> WindowFit {
        if previous_tab || !self.space.visible || self.fullscreen.is_some() {
            WindowFit::Center
        } else if self.space.transition.is_none()
            && super::xdg_shell::clip_during_resize(
                surface,
                geometry,
                self.pane_mode == Some(super::PaneMode::Resize),
            )
            && let Some(size) = self.space_app_size(surface)
            && geometry != size
        {
            WindowFit::Resizing(size)
        } else {
            WindowFit::TopLeft
        }
    }

    // Drawing and pointer hit testing must use exactly the same transform.
    fn presented_bounds(
        &self,
        surface: &WlSurface,
        pane: PaneId,
    ) -> Option<Rectangle<i32, Logical>> {
        if let Some(full) = &self.fullscreen {
            if full.app.as_ref() != Some(surface) {
                return None;
            }
            return Some(Rectangle::from_size(self.output_logical_size()?));
        }
        let (origin, size) = if self.space.visible {
            self.space_app_bounds(surface)?
        } else {
            self.pane_bounds(pane)?
        };
        Some(Rectangle::new(origin.into(), size))
    }

    pub(super) fn window_mapping(&self, window: &Window) -> Option<WindowMapping> {
        let surface = window.toplevel()?.wl_surface();
        let bounds = self.presented_bounds(surface, self.window_pane_id(surface)?)?;
        let scale = self.output.as_ref()?.current_scale().fractional_scale();
        let geometry = window.geometry();
        WindowMapping::new(
            geometry,
            bounds.loc.into(),
            bounds.size,
            scale,
            self.window_fit(surface, false, geometry.size),
        )
    }

    // Background tabs and off-camera panes cannot contribute to this frame.
    // Keep callbacks during transitions and for detached sessions (already paced at 10 Hz).
    pub(super) fn window_needs_frame(
        &self,
        surface: &WlSurface,
        output: &smithay::output::Output,
    ) -> bool {
        if self.detached()
            || self.space.transition.is_some()
            || self.tab_transition.is_some()
            || self
                .window_fade
                .as_ref()
                .is_some_and(|fade| fade.surface == *surface)
        {
            return true;
        }
        let Some(id) = self.window_pane_id(surface) else {
            return true;
        };
        if let Some(full) = &self.fullscreen {
            return full.app.as_ref() == Some(surface);
        }
        if self.terminal_visible_panes.contains(&id) {
            return false;
        }
        if !self.space.visible {
            return self
                .multiplexer
                .as_ref()
                .is_none_or(|m| m.pane_is_visible(id));
        }
        let Some((origin, size)) = self.space_app_bounds(surface) else {
            return true;
        };
        self.output_geometry_size(output).is_none_or(|viewport| {
            Rectangle::from_size(viewport).overlaps(Rectangle::new(origin.into(), size))
        })
    }

    /// Renders each app and its popups contained within its assigned pane.
    pub(crate) fn render_window_elements<R>(
        &self,
        renderer: &mut R,
        output_scale: f64,
        previous_tab: bool,
    ) -> Vec<PaneWindowRenderElement<R>>
    where
        R: Renderer + ImportAll,
        R::TextureId: Clone + 'static,
        Window: AsRenderElements<R, RenderElement = WaylandSurfaceRenderElement<R>>,
    {
        let scale = Scale::from(output_scale);
        let mut elements = Vec::new();
        let mut windows: Vec<_> = self.desktop.elements().rev().cloned().collect();
        if windows.is_empty() {
            return elements;
        }
        // Sample animated geometry once so the app and its occluders agree.
        let arrangement = if previous_tab || self.space.visible || self.fullscreen.is_some() {
            Vec::new()
        } else {
            self.pane_arrangement()
        };
        windows.sort_by_key(|window| {
            if previous_tab {
                let floating = window.toplevel().is_some_and(|toplevel| {
                    self.tab_transition.as_ref().is_some_and(|tab| {
                        tab.windows.iter().any(|(surface, _, floating)| {
                            surface == toplevel.wl_surface() && *floating
                        })
                    })
                });
                return usize::from(!floating);
            }
            if self.space.visible {
                let rank = window
                    .toplevel()
                    .and_then(|t| {
                        self.space.items.iter().position(|item| {
                            item.target == super::space::Target::App(t.wl_surface().clone())
                        })
                    })
                    .unwrap_or(0);
                return usize::MAX - rank;
            }
            let is_floating = window
                .toplevel()
                .and_then(|toplevel| self.window_pane_id(toplevel.wl_surface()))
                .is_some_and(|pane| {
                    self.multiplexer
                        .as_ref()
                        .is_some_and(|multiplexer| multiplexer.pane_is_floating(pane))
                });
            usize::from(!is_floating)
        });
        for window in windows {
            let Some(surface) = window
                .toplevel()
                .map(|toplevel| toplevel.wl_surface().clone())
            else {
                continue;
            };
            let Some(pane_id) = self.window_pane_id(&surface) else {
                continue;
            };
            let window_fade = (!previous_tab)
                .then_some(self.window_fade.as_ref())
                .flatten()
                .filter(|animation| animation.surface == surface)
                .map(|animation| 1.0 - animation.amount());
            if !previous_tab
                && self.terminal_visible_panes.contains(&pane_id)
                && window_fade.is_none()
            {
                continue;
            }
            if !previous_tab
                && !self.space.visible
                && !self
                    .multiplexer
                    .as_ref()
                    .is_some_and(|multiplexer| multiplexer.pane_is_visible(pane_id))
            {
                continue;
            }
            let mut above = &[][..];
            let bounds_for_view = if previous_tab {
                self.tab_transition.as_ref().and_then(|tab| {
                    tab.windows.iter().find_map(|(old_surface, bounds, _)| {
                        (old_surface == &surface).then(|| Rectangle::new(bounds.0.into(), bounds.1))
                    })
                })
            } else if self.space.visible || self.fullscreen.is_some() {
                self.presented_bounds(&surface, pane_id)
            } else {
                let Some(index) = arrangement.iter().position(|(id, _)| *id == pane_id) else {
                    continue;
                };
                above = &arrangement[index + 1..];
                self.pane_area_bounds(arrangement[index].1)
                    .map(|(origin, size)| Rectangle::new(origin.into(), size))
            };
            let Some(Rectangle {
                loc: pane_location,
                size: pane_size,
            }) = bounds_for_view
            else {
                continue;
            };
            let bounds = window.geometry();
            if bounds.size.w <= 0 || bounds.size.h <= 0 || pane_size.w <= 0 || pane_size.h <= 0 {
                continue;
            }

            let pane_location_physical = pane_location.to_physical_precise_round(scale);
            let pane_size_physical = pane_size.to_physical_precise_round(scale);
            let constrain = Rectangle::new(pane_location_physical, pane_size_physical);
            if self.space.visible
                && self.space.transition.is_none()
                && !constrain.overlaps(Rectangle::from_size(self.output_size.into()))
            {
                continue;
            }
            // XDG geometry excludes client shadows and represents the size
            // configured for the window. Popups remain part of the surface tree.
            let fit = self.window_fit(&surface, previous_tab, bounds.size);
            let reference = fit.reference(bounds).to_physical_precise_round(scale);
            let render_location = (pane_location - bounds.loc).to_physical_precise_round(scale);

            let mut visible = vec![constrain];
            if !previous_tab && self.space.visible && self.fullscreen.is_none() {
                let app_index = self
                    .space
                    .items
                    .iter()
                    .position(|item| item.target == super::space::Target::App(surface.clone()))
                    .unwrap_or(self.space.items.len());
                let (cell_w, cell_h) = self
                    .terminal_renderer
                    .as_ref()
                    .map_or((1, 1), |r| r.cell_pixel_size());
                for item in self.space.items.iter().skip(app_index.saturating_add(1)) {
                    let super::space::Target::Terminal(id) = item.target else {
                        continue;
                    };
                    // The transitioning pane is behind its fading app.
                    if window_fade.is_some()
                        && self
                            .window_fade
                            .as_ref()
                            .is_some_and(|animation| animation.pane == id)
                    {
                        continue;
                    }
                    // Terminals replaced by an app do not cover anything themselves.
                    if !self.terminal_visible_panes.contains(&id)
                        && self.window_panes.iter().any(|(_, pane)| *pane == id)
                    {
                        continue;
                    }
                    let (x, y, width, height) = self.space.geometry(item);
                    let rect = Rectangle::new(
                        (
                            ((x.floor() - self.space.x.floor()) * cell_w as f64) as i32,
                            ((y.floor() - self.space.y.floor()) * cell_h as f64) as i32,
                        )
                            .into(),
                        (
                            (usize::from(width) * cell_w) as i32,
                            (usize::from(height) * cell_h) as i32,
                        )
                            .into(),
                    );
                    visible = Rectangle::subtract_rects_many_in_place(visible, [rect]);
                    if visible.is_empty() {
                        break;
                    }
                }
            }
            if let Some(mux) = &self.multiplexer {
                // Floating panes form the tail of the arrangement, in paint order.
                for &(id, area) in above.iter().rev() {
                    if !mux.pane_is_floating(id) || visible.is_empty() {
                        break;
                    }
                    if self.focused_window_for_pane(id).is_some() {
                        continue;
                    }
                    let Some((location, size)) = self.pane_area_bounds(area) else {
                        continue;
                    };
                    let location = Point::<i32, Logical>::from(location);
                    let rect = Rectangle::new(
                        location.to_physical_precise_round(scale),
                        size.to_physical_precise_round(scale),
                    );
                    visible = Rectangle::subtract_rects_many_in_place(visible, [rect]);
                }
            }
            for region in visible {
                let app_elements = constrain_as_render_elements::<
                    R,
                    Window,
                    CropRenderElement<
                        RelocateRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<R>>>,
                    >,
                >(
                    &window,
                    renderer,
                    render_location,
                    window_fade.unwrap_or(1.0),
                    constrain,
                    reference,
                    ConstrainScaleBehavior::Fit,
                    fit.alignment(),
                    scale,
                );
                elements.extend(
                    app_elements.into_iter().filter_map(|element| {
                        CropRenderElement::from_element(element, scale, region)
                    }),
                );
            }
        }
        elements
    }

    /// Finds the pane assigned to a Wayland surface.
    pub(super) fn window_pane_id(&self, surface: &WlSurface) -> Option<PaneId> {
        self.window_panes
            .iter()
            .find_map(|(window, pane_id)| (window == surface).then_some(*pane_id))
    }

    /// Moves and resizes each application window to cover its assigned pane.
    pub(super) fn update_window_placements(&mut self) {
        let windows: Vec<_> = self.desktop.elements().cloned().collect();
        for window in windows {
            let Some(surface) = window
                .toplevel()
                .map(|toplevel| toplevel.wl_surface().clone())
            else {
                continue;
            };
            let Some(pane_id) = self.window_pane_id(&surface) else {
                continue;
            };
            let Some((location, size)) = self.pane_bounds_target(pane_id) else {
                continue;
            };
            self.desktop.map_element(window.clone(), location, false);
            super::xdg_shell::resize_toplevel(&window, size, false);
        }
        self.desktop.refresh();
    }

    pub(super) fn update_space_placements(&mut self, resize_apps: bool) -> Result<()> {
        if self.fullscreen.is_some() {
            return if resize_apps {
                self.resize_terminal()
            } else {
                Ok(())
            };
        }
        if resize_apps {
            for item in &self.space.items {
                let super::space::Target::Terminal(id) = item.target else {
                    continue;
                };
                let (_, _, cols, rows) = self.pane_style.space_content(item.width, item.height);
                if let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id)) {
                    pane.fit(cols, rows, self.space.text_scale())?;
                }
            }
        }
        let windows: Vec<_> = self.desktop.elements().cloned().collect();
        let mut moved = false;
        for window in windows {
            let Some(surface) = window.toplevel().map(|t| t.wl_surface().clone()) else {
                continue;
            };
            if let Some((location, _)) = self.space_app_bounds(&surface) {
                if self.desktop.element_location(&window) != Some(location.into()) {
                    self.desktop.map_element(window.clone(), location, false);
                    moved = true;
                }
                if resize_apps && let Some(size) = self.space_app_size(&surface) {
                    let resizing = self.space.resizing_app() == Some(&surface);
                    super::xdg_shell::resize_toplevel(&window, size, resizing);
                }
            }
        }
        if moved {
            self.desktop.refresh();
        }
        if self.terminal_renderer.is_some() && !self.detached() {
            // Pointer motion and camera ticks can both run before the next
            // presentation. Rasterize the Space grid once at its final position.
            self.queue_terminal_redraw();
        }
        if resize_apps {
            self.flush_clients().context("flush space clients")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_and_pending_resize_map_the_same_visual_point_to_the_client() {
        // The surface includes a client-side shadow outside its XDG geometry.
        let geometry = Rectangle::new((8, 4).into(), (800, 600).into());
        for zoom in [0.5, 1.0, 1.5] {
            for (fit, width) in [
                (WindowFit::TopLeft, 800),
                (WindowFit::Resizing((640, 600).into()), 640),
            ] {
                let mapping = WindowMapping::new(
                    geometry,
                    (-100, 40),
                    ((width as f64 * zoom) as i32, (600.0 * zoom) as i32).into(),
                    1.5,
                    fit,
                )
                .unwrap();
                let point = (-100.0 + 300.0 * zoom, 40.0 + 200.0 * zoom).into();
                assert!(mapping.contains(point));
                assert_eq!(mapping.window_point(point), (308., 204.).into());
            }
        }
    }
}
