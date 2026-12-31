//! Layer-shell surfaces for external panels, notifications and desktop widgets.

use smithay::{
    backend::renderer::{
        ImportAll,
        element::{AsRenderElements, surface::WaylandSurfaceRenderElement},
    },
    delegate_layer_shell,
    desktop::{LayerSurface, PopupKind, WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        shell::wlr_layer::{
            KeyboardInteractivity, Layer, LayerSurface as WlrSurface, LayerSurfaceData,
            WlrLayerShellHandler, WlrLayerShellState,
        },
    },
};

use super::State;

delegate_layer_shell!(State);

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrSurface,
        requested: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let output = requested
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.output.clone());
        let Some(output) = output.filter(|output| self.output.as_ref() == Some(output)) else {
            surface.send_close();
            return;
        };
        if let Err(error) =
            layer_map_for_output(&output).map_layer(&LayerSurface::new(surface.clone(), namespace))
        {
            eprintln!("ratspace: cannot map layer surface: {error}");
            surface.send_close();
        }
        self.request_redraw();
    }

    fn layer_destroyed(&mut self, surface: WlrSurface) {
        if let Some(output) = &self.output {
            let mut map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|layer| layer.layer_surface() == &surface)
                .cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
            }
        }
        if self.layer_focus.as_ref() == Some(surface.wl_surface()) {
            self.restore_layer_focus();
        }
        self.update_exclusive_layer_focus();
        self.request_redraw();
    }
}

impl State {
    pub(super) fn commit_layer(&mut self, surface: &WlSurface) {
        self.popups.commit(surface);
        let Some(output) = self.output.clone() else {
            return;
        };
        let mut map = layer_map_for_output(&output);
        let layer = map
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .cloned();
        let changed_layer = layer.is_some();
        if let Some(layer) = layer {
            map.arrange();
            let initial = with_states(surface, |states| {
                states
                    .data_map
                    .get::<LayerSurfaceData>()
                    .is_some_and(|data| data.lock().unwrap().initial_configure_sent)
            });
            if !initial {
                layer.layer_surface().send_configure();
            }
        }
        drop(map);
        if let Some(PopupKind::Xdg(popup)) = self.popups.find_popup(surface)
            && !popup.is_initial_configure_sent()
        {
            let _ = popup.send_configure();
        }
        if changed_layer {
            self.update_exclusive_layer_focus();
        }
    }

    pub(super) fn arrange_layers(&self) {
        if let Some(output) = &self.output {
            layer_map_for_output(output).arrange();
        }
    }

    pub(crate) fn render_layer_elements<R: ImportAll>(
        &self,
        renderer: &mut R,
        output: &Output,
        layers: &[Layer],
    ) -> Vec<WaylandSurfaceRenderElement<R>>
    where
        R::TextureId: Clone + 'static,
    {
        let map = layer_map_for_output(output);
        let scale = output.current_scale().fractional_scale();
        let mut elements = Vec::new();
        for kind in layers {
            for layer in map.layers_on(*kind).rev() {
                let Some(geometry) = map.layer_geometry(layer) else {
                    continue;
                };
                let origin = geometry.loc - layer.bbox().loc;
                elements.extend(layer.render_elements(
                    renderer,
                    origin.to_physical_precise_round(scale),
                    scale.into(),
                    1.0,
                ));
            }
        }
        elements
    }

    pub(super) fn layer_at_pointer(
        &self,
        point: (f64, f64),
    ) -> Option<(WlSurface, Point<f64, Logical>, Option<WlSurface>)> {
        let output = self.output.as_ref()?;
        let map = layer_map_for_output(output);
        let point = Point::<f64, Logical>::from(point);
        for kind in [Layer::Overlay, Layer::Top] {
            for layer in map.layers_on(kind).rev() {
                let Some(geometry) = map.layer_geometry(layer) else {
                    continue;
                };
                let origin = (geometry.loc - layer.bbox().loc).to_f64();
                if let Some((surface, offset)) =
                    layer.surface_under(point - origin, WindowSurfaceType::ALL)
                {
                    return Some((
                        surface,
                        origin + offset.to_f64(),
                        layer
                            .can_receive_keyboard_focus()
                            .then(|| layer.layer_surface().wl_surface().clone()),
                    ));
                }
            }
        }
        None
    }

    pub(super) fn focus_layer(&mut self, surface: WlSurface) {
        self.pending_hover = None;
        self.shell_key_repeat = None;
        self.release_popup_grab(Some(&surface));
        self.layer_focus = Some(surface.clone());
        let keyboard = self.seat.get_keyboard().expect("keyboard was created");
        keyboard.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
    }

    pub(super) fn restore_layer_focus(&mut self) {
        self.pending_hover = None;
        if self.layer_focus.take().is_some() {
            self.release_popup_grab(None);
            let keyboard = self.seat.get_keyboard().expect("keyboard was created");
            keyboard.set_focus(self, self.app_focus.clone(), SERIAL_COUNTER.next_serial());
        }
    }

    pub(super) fn exclusive_layer(&self) -> Option<WlSurface> {
        let map = layer_map_for_output(self.output.as_ref()?);
        [Layer::Overlay, Layer::Top].into_iter().find_map(|kind| {
            map.layers_on(kind).rev().find_map(|layer| {
                let surface = layer.layer_surface().wl_surface();
                let interactive = with_states(surface, |states| {
                    states
                        .cached_state
                        .get::<smithay::wayland::shell::wlr_layer::LayerSurfaceCachedState>()
                        .current()
                        .keyboard_interactivity
                });
                (interactive == KeyboardInteractivity::Exclusive
                    && layer.bbox().size.w > 0
                    && layer.bbox().size.h > 0)
                    .then(|| surface.clone())
            })
        })
    }

    pub(super) fn update_exclusive_layer_focus(&mut self) {
        let Some(output) = &self.output else { return };
        let exclusive = self.exclusive_layer();
        if let Some(surface) = exclusive {
            if self.layer_focus.as_ref() != Some(&surface) {
                self.focus_layer(surface);
            }
        } else if self.layer_focus.as_ref().is_some_and(|surface| {
            let map = layer_map_for_output(output);
            map.layer_for_surface(surface, WindowSurfaceType::ALL)
                .is_none_or(|layer| {
                    let size = layer.bbox().size;
                    !layer.can_receive_keyboard_focus() || size.w <= 0 || size.h <= 0
                })
        }) {
            self.restore_layer_focus();
        }
    }
}
