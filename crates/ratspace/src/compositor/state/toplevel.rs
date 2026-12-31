//! Map Wayland windows once the client has supplied its initial parent and app ID.
use super::State;
use crate::multiplexer::{Pane, PaneId, SplitAxis};
use smithay::{
    desktop::Window,
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    wayland::{
        compositor::with_states,
        shell::xdg::{ToplevelSurface, XdgToplevelSurfaceData},
    },
};

impl State {
    /// Find the shell that launched a Wayland client by walking its process ancestry.
    pub(super) fn pane_for_process(&self, mut pid: u32) -> Option<PaneId> {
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

    /// Only a new app with a known launching process can move a pane. A fallback
    /// association with the focused terminal is insufficient for a placement rule.
    fn window_group(
        &self,
        surface: &ToplevelSurface,
        owner: PaneId,
    ) -> Option<crate::multiplexer::Membership> {
        if self.window_groups.is_empty()
            || surface.parent().is_some()
            || self.multiplexer.as_ref()?.pane(owner)?.explicit_tab
            || self.window_panes.iter().any(|(_, id)| *id == owner)
        {
            return None;
        }
        with_states(surface.wl_surface(), |states| {
            let data = states
                .data_map
                .get::<XdgToplevelSurfaceData>()?
                .lock()
                .ok()?;
            self.window_groups.get(data.app_id.as_ref()?).cloned()
        })
    }

    // Ctrl+N creates an independent toplevel. Wayland supplies no opener for
    // these, so prefer the focused window on the same client connection.
    fn window_opener(
        &self,
        surface: &WlSurface,
        x11: bool,
        origin: Option<PaneId>,
    ) -> Option<PaneId> {
        let mux = self.multiplexer.as_ref()?;
        let active = mux.active_pane_id();
        // Independent X11 clients share a single Wayland connection.
        let target = origin.unwrap_or(active);
        self.window_panes
            .iter()
            .rev()
            .filter(|(other, id)| {
                other.id().same_client_as(&surface.id())
                    && (!x11 || *id == target)
                    && !self.closing_panes.contains(id)
                    && mux.pane(*id).is_some_and(|p| !p.is_dialog())
            })
            .map(|(_, id)| *id)
            .min_by_key(|id| *id != active)
    }

    fn split_window(&mut self, parent: PaneId) -> Option<PaneId> {
        let axis = match self.pane_bounds_target(parent) {
            Some((_, size)) if size.h > size.w => SplitAxis::TopBottom,
            _ => SplitAxis::LeftRight,
        };
        self.multiplexer.as_mut()?.open_window(parent, axis)
    }

    fn create_dialog_pane(&mut self, parent: PaneId) -> Option<PaneId> {
        if self.closing_panes.contains(&parent) {
            return None;
        }
        self.multiplexer.as_mut()?.open_dialog(parent)
    }

    // A portal can import the parent handle after its first surface commit.
    // Keep the existing window and API identity when assigning its dialog pane.
    pub(super) fn adopt_dialog(&mut self, surface: &ToplevelSurface) {
        let child = surface.wl_surface();
        let Some(parent) = surface.parent().and_then(|p| self.window_pane_id(&p)) else {
            return;
        };
        let Some(index) = self.window_panes.iter().position(|(s, _)| s == child) else {
            return; // Still pending its first commit.
        };
        let old = self.window_panes[index].1;
        if self
            .multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(old))
            .is_none_or(Pane::is_dialog)
        {
            return;
        }
        if self.space.transition.is_some()
            && let Err(error) = self.finish_space_animations()
        {
            self.stop_with_error(error);
            return;
        }
        let Some(dialog) = self.create_dialog_pane(parent) else {
            return;
        };
        self.window_panes[index].1 = dialog;
        // A late parent can turn a provisional independent tile into a dialog.
        if self
            .multiplexer
            .as_ref()
            .and_then(|m| m.pane(old))
            .is_some_and(Pane::is_window_only)
            && let Err(error) = self.finish_close_pane(old)
        {
            self.stop_with_error(error);
            return;
        }
        let focused = self
            .multiplexer
            .as_ref()
            .is_some_and(|mux| mux.active_pane_id() == dialog);
        if !focused && self.app_focus.as_ref() == Some(child) {
            self.set_app_focus(self.focused_window_for_active_pane());
            if self.space.visible {
                self.sync_space_focus();
            }
        }
        self.finish_mapping(child.clone(), Some(dialog), focused, true);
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
        let x11 = pid.is_some_and(|p| self.is_xwayland_pid(p));
        let origin = if x11 {
            self.x11_origin(&wl_surface)
        } else {
            None
        };
        let opener = if surface.parent().is_none() {
            self.window_opener(&wl_surface, x11, origin)
        } else {
            None
        };
        let owner = if parent.is_none() && opener.is_none() {
            if x11 {
                origin
            } else {
                pid.and_then(|pid| self.pane_for_process(pid))
            }
        } else {
            None
        };
        let group = owner.and_then(|id| Some((id, self.window_group(&surface, id)?)));
        if (parent.is_some() || opener.is_some() || group.is_some())
            && self.space.transition.is_some()
            && let Err(error) = self.finish_space_animations()
        {
            self.stop_with_error(error);
            return;
        }
        let extra = parent
            .and_then(|parent| self.create_dialog_pane(parent))
            .or_else(|| opener.and_then(|id| self.split_window(id)));
        let grouped = group.filter(|(id, number)| {
            let grid = if self.space.visible {
                self.space.layout_size
            } else {
                self.terminal_size()
            };
            self.multiplexer.as_mut().is_some_and(|mux| match number {
                crate::multiplexer::Membership::Tabs(tabs) if tabs.len() == 1 => {
                    mux.move_to_tab(*id, tabs[0], grid, self.output_size)
                }
                _ => mux.set_membership(*id, number, grid, self.output_size),
            })
        });
        let layout_changed = extra.is_some() || grouped.is_some();
        let pane_id = extra.or(owner).or(parent).or(opener).or_else(|| {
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
        let fullscreen = super::fullscreen::requested(&surface).then(|| surface.clone());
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
        }
        self.finish_mapping(wl_surface, pane_id, focused, layout_changed);
        if let Some(surface) = fullscreen {
            self.app_fullscreen_request(surface, true);
        }
        if let Some((id, rule)) = grouped {
            self.notify_membership(id, Some(&rule));
        }
    }

    fn finish_mapping(
        &mut self,
        wl_surface: WlSurface,
        pane_id: Option<PaneId>,
        focused: bool,
        layout_changed: bool,
    ) {
        if self.space.visible {
            if !layout_changed && let Some(id) = pane_id {
                self.space_register_app(wl_surface.clone(), id);
            }
            if focused {
                let target = super::space::Target::App(wl_surface);
                self.space.selected = Some(target.clone());
                self.space_focus(Some(target));
            }
            if layout_changed && let Some(id) = pane_id {
                self.relocate_space_pane(id);
            }
        } else if focused {
            self.set_app_focus(Some(wl_surface));
        }
        self.desktop.refresh();
        let result = if layout_changed {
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
