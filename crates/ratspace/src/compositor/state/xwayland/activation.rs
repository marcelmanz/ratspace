//! Route a satellite's first toplevel back to the pane that launched the X11 client.
use std::cell::{Cell, RefCell};

use smithay::{
    delegate_xdg_activation,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::{
        compositor::with_states,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
    },
};

use super::State;
use crate::multiplexer::PaneId;

struct Origin(Cell<Option<PaneId>>);

impl State {
    pub(super) fn enable_x11_placement(&mut self) {
        self.host.activation = Some(RefCell::new(XdgActivationState::new::<Self>(
            &self.display_handle,
        )));
    }

    pub(in crate::compositor::state) fn x11_origin(&self, surface: &WlSurface) -> Option<PaneId> {
        let id = with_states(surface, |states| states.data_map.get::<Origin>()?.0.take())?;
        let pane = self.multiplexer.as_ref()?.pane(id)?;
        (!pane.is_dialog() && !self.closing_panes.contains(&id)).then_some(id)
    }
}

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        self.host
            .activation
            .as_mut()
            .expect("activation global requires a managed X11 display")
            .get_mut()
    }

    fn token_created(&mut self, _: XdgActivationToken, _: XdgActivationTokenData) -> bool {
        // Only accept placement hints issued by Ratspace. Never grant focus.
        false
    }

    fn request_activation(
        &mut self,
        _: XdgActivationToken,
        data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if let Some(&id) = data.user_data.get::<PaneId>()
            && self
                .pending_toplevels
                .iter()
                .any(|t| t.wl_surface() == &surface)
        {
            with_states(&surface, |states| {
                states
                    .data_map
                    .get_or_insert(|| Origin(Cell::new(None)))
                    .0
                    .set(Some(id));
            });
        }
    }
}

delegate_xdg_activation!(State);
