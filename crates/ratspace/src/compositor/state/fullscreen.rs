//! Present one pane without changing the saved layout or Space camera.
use super::{State, xdg_shell};
use crate::multiplexer::PaneId;
use anyhow::Result;
use smithay::{
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as XdgState,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Size},
    wayland::shell::xdg::ToplevelSurface,
};

pub(super) struct Fullscreen {
    pub pane: PaneId,
    pub app: Option<WlSurface>,
}

impl State {
    pub(super) fn output_logical_size(&self) -> Option<Size<i32, Logical>> {
        self.output_geometry_size(self.output.as_ref()?)
    }

    pub(super) fn app_fullscreen_request(&mut self, surface: ToplevelSurface, enable: bool) {
        // A client may request fullscreen before it even has a pane. Combine
        // the state and the size in its first configure after mapping.
        if self.window_pane_id(surface.wl_surface()).is_none() {
            set_flag(&surface, enable);
            return;
        }
        let requested = surface.wl_surface();
        let active = self.fullscreen.as_ref().and_then(|f| f.app.as_ref()) == Some(requested);
        let focused = self
            .app_focus
            .as_ref()
            .is_some_and(|s| self.app_root_surface(s) == *requested);
        // Acknowledge repeated requests and deny background apps without
        // disturbing the pane that owns the display.
        if active == enable || (enable && !focused) {
            set_flag(&surface, active);
            if surface.is_initial_configure_sent() {
                surface.send_configure();
            }
            return;
        }
        let result = if enable {
            self.enter_fullscreen()
        } else {
            self.exit_fullscreen()
        };
        if let Err(error) = result {
            self.stop_with_error(error.context("handle window fullscreen request"));
        }
    }

    pub(super) fn enter_fullscreen(&mut self) -> Result<()> {
        self.exit_fullscreen()?;
        if self.space.visible {
            self.finish_space_animations()?;
            self.space.pending_zoom = 0.0;
        }
        let Some(mux) = self
            .multiplexer
            .as_ref()
            .filter(|mux| !mux.active_tab_empty())
        else {
            return Ok(());
        };
        let pane = mux.active_pane_id();
        let app = self.app_focus.as_ref().map(|s| self.app_root_surface(s));
        if let Some(surface) = &app {
            if self.window_pane_id(surface) != Some(pane) {
                return Ok(());
            }
        } else if self.focused_pane_id() != Some(pane) {
            return Ok(());
        }
        self.resize_drag = None;
        self.dragged_pane = None;
        self.space.drag = None;
        self.floating_exit = None;
        self.tab_transition = None;
        self.window_fade = None;
        self.pane_animations.clear();
        self.pending_pane_geometry = None;
        self.fullscreen = Some(Fullscreen { pane, app });
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn exit_fullscreen(&mut self) -> Result<()> {
        let Some(full) = self.fullscreen.take() else {
            return Ok(());
        };
        let toplevel = full
            .app
            .as_ref()
            .and_then(|app| xdg_shell::window_for_surface(&self.desktop, app))
            .and_then(|window| window.toplevel())
            .cloned();
        if let Some(surface) = &toplevel {
            set_flag(surface, false);
        }
        self.resize_terminal()?;
        // Switching tabs can hide the old window before the layout pass.
        if let Some(surface) = toplevel
            && surface.is_initial_configure_sent()
        {
            surface.send_pending_configure();
        }
        self.request_redraw();
        Ok(())
    }

    pub(super) fn fullscreen_lost_focus(&self) -> bool {
        self.fullscreen.as_ref().is_some_and(|full| {
            self.multiplexer
                .as_ref()
                .is_none_or(|mux| mux.active_tab_empty() || mux.active_pane_id() != full.pane)
                || self.app_focus.as_ref().map(|s| self.app_root_surface(s)) != full.app
        })
    }

    pub(super) fn fullscreen_scale(&self) -> f32 {
        if self.space.visible
            && let Some(renderer) = &self.terminal_renderer
        {
            self.space.mux_font_size / renderer.font_size()
        } else {
            1.0
        }
    }

    pub(super) fn fit_fullscreen(&mut self) -> Result<()> {
        let Some(full) = &self.fullscreen else {
            return Ok(());
        };
        if let Some(surface) = &full.app {
            if let Some(size) = self.output_logical_size()
                && let Some(window) = xdg_shell::window_for_surface(&self.desktop, surface).cloned()
            {
                self.desktop.map_element(window.clone(), (0, 0), false);
                if let Some(toplevel) = window.toplevel() {
                    set_flag(toplevel, true);
                }
                xdg_shell::resize_toplevel(&window, size, false);
                self.desktop.refresh();
            }
        } else {
            let (cols, rows) = self.terminal_size();
            let scale = self.fullscreen_scale();
            if let Some(pane) = self
                .multiplexer
                .as_mut()
                .and_then(|m| m.pane_mut(full.pane))
            {
                pane.fit(cols, rows, scale)?;
            }
        }
        self.queue_terminal_redraw();
        self.flush_clients()?;
        Ok(())
    }
}

pub(super) fn requested(surface: &ToplevelSurface) -> bool {
    surface.with_pending_state(|state| state.states.contains(XdgState::Fullscreen))
}

fn set_flag(surface: &ToplevelSurface, enable: bool) {
    surface.with_pending_state(|state| {
        if enable {
            state.states.set(XdgState::Fullscreen);
        } else {
            state.states.unset(XdgState::Fullscreen);
        }
    });
}
