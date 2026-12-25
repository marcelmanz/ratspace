//! Map Wayland windows once the client has supplied its initial parent and app ID.
use super::State;
use crate::multiplexer::{Pane, PaneId, SplitAxis};
use smithay::{
    desktop::Window, reexports::wayland_server::Resource, wayland::shell::xdg::ToplevelSurface,
};

impl State {
    /// Find the shell that launched a Wayland client by walking its process ancestry.
    fn pane_for_process(&self, mut pid: u32) -> Option<PaneId> {
        let mux = self.multiplexer.as_ref()?;
        while pid > 1 {
            if let Some(pane) = mux
                .pane_ids()
                .find(|id| mux.pane(*id).and_then(|pane| pane.process_id()) == Some(pid))
            {
                return Some(pane);
            }
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            let parent = status
                .lines()
                .find_map(|line| line.strip_prefix("PPid:")?.trim().parse::<u32>().ok())?;
            if parent == pid {
                break;
            }
            pid = parent;
        }
        None
    }

    fn create_dialog_pane(&mut self, parent: PaneId) -> Option<PaneId> {
        if self.closing_panes.contains(&parent) {
            return None;
        }
        let grid = if self.space.visible {
            self.space.layout_size
        } else {
            self.terminal_size()
        };
        let area = ratatui::layout::Rect::new(0, 0, grid.0, grid.1);
        let mux = self.multiplexer.as_mut()?;
        let bounds = mux
            .arrange(area)
            .into_iter()
            .find_map(|(id, rect)| (id == parent).then_some(rect))
            .unwrap_or(area);
        let axis = SplitAxis::for_pane(bounds, self.output_size, grid);
        mux.split_beside(parent, Pane::dialog(parent), axis)
    }

    pub(super) fn map_toplevel(&mut self, surface: ToplevelSurface) {
        let wl_surface = surface.wl_surface().clone();
        let pid = wl_surface
            .client()
            .and_then(|client| client.get_credentials(&self.display_handle).ok())
            .and_then(|credentials| u32::try_from(credentials.pid).ok())
            .filter(|pid| *pid > 0);
        self.api.register_app(wl_surface.clone(), pid);
        let parent = surface
            .parent()
            .and_then(|parent| self.window_pane_id(&parent));
        if parent.is_some()
            && self.space.transition.is_some()
            && let Err(error) = self.finish_space_animations()
        {
            self.stop_with_error(error);
            return;
        }
        let dialog = parent.and_then(|parent| self.create_dialog_pane(parent));
        let pane_id = dialog
            .or_else(|| pid.and_then(|pid| self.pane_for_process(pid)))
            .or_else(|| {
                let mux = self.multiplexer.as_ref()?;
                let pane = mux.active_pane()?;
                if pane.is_dialog() {
                    pane.source()
                } else {
                    Some(mux.active_pane_id())
                }
            });
        let focused = pane_id.is_some_and(|id| {
            self.multiplexer
                .as_ref()
                .is_some_and(|mux| mux.active_pane_id() == id)
        });
        let location = pane_id
            .and_then(|pane_id| {
                self.pane_bounds_target(pane_id)
                    .map(|(location, _)| location)
            })
            .unwrap_or((0, 0));
        let window = Window::new_wayland_window(surface);
        self.desktop.map_element(window, location, focused);
        if let Some(pane_id) = pane_id {
            self.api.record(
                pane_id,
                "Window opened",
                &format!("app-{}", self.api.app_number(&wl_surface)),
            );
            self.terminal_visible_panes.remove(&pane_id);
            self.window_panes.push((wl_surface.clone(), pane_id));
            if self.space.visible {
                if dialog.is_none() {
                    self.space_register_app(wl_surface.clone(), pane_id);
                } else if !focused {
                    self.sync_space_layout();
                }
            }
        }
        if focused {
            if self.space.visible {
                let target = super::space::Target::App(wl_surface);
                self.space.selected = Some(target.clone());
                self.space_focus(Some(target));
                if let Some(id) = dialog {
                    self.relocate_space_pane(id);
                }
            } else {
                self.set_app_focus(Some(wl_surface));
            }
        }
        self.desktop.refresh();
        let result = if dialog.is_some() {
            self.resize_terminal()
        } else if self.space.visible {
            self.update_space_placements(true)
        } else {
            self.redraw_terminal()
        };
        if let Err(error) = result {
            self.stop_with_error(error.context("map graphical app"));
        }
        self.request_redraw();
    }
}
