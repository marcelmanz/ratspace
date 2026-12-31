//! Closing panes and graphical windows without blocking the compositor.

use anyhow::Result;
use smithay::{
    desktop::find_popup_root_surface, reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::compositor::get_parent,
};

use crate::multiplexer::{Multiplexer, PaneId};

use super::{State, space::Target};

impl State {
    pub(super) fn close_active_pane(&mut self) -> Result<()> {
        if let Some(r) = self
            .multiplexer
            .as_mut()
            .and_then(Multiplexer::active_pane_mut)
            .and_then(|p| p.remote_mut())
        {
            r.confirm = true;
            r.fit();
            self.queue_terminal_redraw();
            return Ok(());
        }
        if let Some(id) = self.focused_pane_id()
            && let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id))
            && let Some(reaper) = pane.close_editor()
        {
            self.pty_reapers.push(reaper);
            self.queue_terminal_redraw();
            return Ok(());
        }
        if let Some(pane) = self
            .multiplexer
            .as_ref()
            .filter(|mux| !mux.active_tab_empty())
            .map(Multiplexer::active_pane_id)
        {
            self.request_close_pane(pane)?;
        }
        Ok(())
    }

    pub(super) fn close_active_tab(&mut self) -> Result<()> {
        let (panes, changed) = self
            .multiplexer
            .as_mut()
            .map(Multiplexer::release_active_tab)
            .unwrap_or_default();
        if changed {
            self.refresh_membership()?;
            if self.space.visible {
                self.pan_space_tab();
            }
        }
        for pane in panes {
            self.request_close_pane(pane)?;
        }
        Ok(())
    }

    pub(super) fn close_focused_window(&self) {
        let Some(surface) = self
            .app_focus
            .as_ref()
            .map(|surface| self.app_root_surface(surface))
        else {
            return;
        };
        if let Some(toplevel) = self
            .desktop
            .elements()
            .filter_map(|window| window.toplevel())
            .find(|toplevel| *toplevel.wl_surface() == surface)
        {
            toplevel.send_close();
        }
    }

    /// Resolve keyboard focus on a subsurface or popup to its toplevel.
    pub(super) fn app_root_surface(&self, surface: &WlSurface) -> WlSurface {
        let mut surface = surface.clone();
        while let Some(parent) = get_parent(&surface) {
            surface = parent;
        }
        if let Some(popup) = self.popups.find_popup(&surface)
            && let Ok(root) = find_popup_root_surface(&popup)
        {
            surface = root;
        }
        surface
    }

    pub(super) fn request_close_pane(&mut self, pane: PaneId) -> Result<()> {
        let windows: Vec<_> = self
            .desktop
            .elements()
            .filter_map(|window| window.toplevel())
            .filter(|window| {
                self.window_panes
                    .iter()
                    .any(|(surface, id)| *id == pane && surface == window.wl_surface())
            })
            .cloned()
            .collect();
        if windows.is_empty() {
            self.finish_close_pane(pane)
        } else {
            self.closing_panes.insert(pane);
            for window in windows {
                window.send_close();
            }
            // An idle client may never commit another frame to flush this request.
            self.flush_clients()?;
            Ok(())
        }
    }

    /// Return the placeholder to remove after a toplevel disappears.
    pub(super) fn release_window(&mut self, id: PaneId) -> Option<PaneId> {
        let mux = self.multiplexer.as_mut()?;
        let pane = mux.pane(id)?;
        if pane.is_dialog() {
            return Some(id);
        }
        if pane.is_window_only() {
            // Closing a middle window must not take its independent children with it.
            let parent = pane.source()?;
            for other in mux.panes_mut() {
                if other.is_window_only() && !other.is_dialog() && other.source() == Some(id) {
                    other.sources[0] = parent;
                }
            }
            return Some(id);
        }
        let active = mux.active_pane_id();
        let (_, slot) = self
            .window_panes
            .iter_mut()
            .filter(|(_, other)| {
                !self.closing_panes.contains(other)
                    && mux.pane(*other).is_some_and(|p| {
                        p.is_window_only() && !p.is_dialog() && p.source() == Some(id)
                    })
            })
            .min_by_key(|(_, other)| *other != active)?;
        let child = *slot;
        *slot = id;
        self.closing_panes.remove(&id);
        self.terminal_visible_panes.remove(&id);
        mux.inherit_window(id, child);
        self.space.inherit_window(id, child);
        Some(child)
    }

    pub(super) fn forget_pane(&mut self, id: PaneId) -> Result<()> {
        if let Some(activation) = &mut self.host.activation {
            activation
                .get_mut()
                .retain_tokens(|_, data| data.user_data.get::<PaneId>() != Some(&id));
        }
        self.capture_floating_exit(id);
        // A shell may exit on its own while a drag or selection is in progress.
        self.schedule_save();
        self.closing_panes.remove(&id);
        self.forget_ports(id);
        self.terminal_visible_panes.remove(&id);
        if self.dragged_pane == Some(id) || self.drag_target_pane == Some(id) {
            self.dragged_pane = None;
            self.drag_target_pane = None;
            self.drag_preview_area = None;
        }
        if self
            .resize_drag
            .as_ref()
            .is_some_and(|(pane, ..)| *pane == id)
        {
            self.resize_drag = None;
        }
        if self.selecting.as_ref().is_some_and(|drag| drag.id == id) {
            self.selecting = None;
        }
        if self
            .terminal_mouse_button
            .as_ref()
            .is_some_and(|(pane, ..)| *pane == id)
        {
            self.terminal_mouse_button = None;
        }
        if let Some(renderer) = &mut self.terminal_renderer {
            renderer.transfers.forget(id);
        }
        self.space.handle = None;
        if self.space.wire.is_some_and(|wire| {
            wire.from.pane == id
                || wire.target == Some(id)
                || wire.original.is_some_and(|(a, b)| a == id || b == id)
        }) {
            self.space.wire = None;
        }
        use ratspace_component::workspace::Scope;
        let children: Vec<_> = self
            .multiplexer
            .iter()
            .flat_map(Multiplexer::panes)
            .filter(|(_, pane)| pane.sources.contains(&id))
            .map(|(child, pane)| (child, pane.scope()))
            .collect();
        for (child, scope) in children {
            if scope == Some(Scope::Workspace)
                || self
                    .multiplexer
                    .as_ref()
                    .and_then(|m| m.pane(child))
                    .is_some_and(|p| p.sources.len() > 1)
            {
                if let Some(pane) = self
                    .multiplexer
                    .as_mut()
                    .and_then(|mux| mux.pane_mut(child))
                {
                    pane.sources.retain(|source| *source != id);
                    pane.invalidate();
                }
            } else {
                self.request_close_pane(child)?;
            }
        }
        let target = Target::Terminal(id);
        if !self.detached()
            && self.space.visible
            && self.space.transition.is_none()
            && !self.animations.close.is_zero()
            && self.space_terminal_visible(id)
            && let Some(item) = self.space.item(&target)
            && let Some(pane) = self.multiplexer.as_ref().and_then(|mux| mux.pane(id))
            && !pane.is_window_only()
            && let Some(exit) = super::super::renderer::PaneExit::capture(
                pane,
                self.space.geometry(item),
                self.pane_style,
                self.animations.close,
            )
        {
            self.space.exits.push(exit);
        }
        self.space.forget(&target);
        Ok(())
    }

    pub(super) fn finish_close_pane(&mut self, pane_id: PaneId) -> Result<()> {
        let previous = self.multiplexer.as_ref().map(Multiplexer::active_pane_id);
        self.remove_imported(pane_id);
        self.forget_pane(pane_id)?;
        self.begin_pane_animation();
        let Some((pane, _)) = self
            .multiplexer
            .as_mut()
            .and_then(|mux| mux.remove_pane(pane_id))
        else {
            self.pending_pane_geometry = None;
            return Ok(());
        };
        let from_splash = self.splash_picker.take_if(|id| *id == pane_id).is_some();
        self.api.complete(pane_id, &pane, 130);
        self.pty_reapers.extend(pane.close());
        if self
            .multiplexer
            .as_ref()
            .is_some_and(Multiplexer::all_panes_closed)
        {
            return self.return_to_splash();
        }
        self.finish_pane_animation();
        self.focus_after_close(previous);
        if self.space.visible {
            self.sync_space_layout();
        }
        self.resize_terminal()?;
        if from_splash && previous == Some(pane_id) && !self.space.visible {
            self.start_splash()?;
        }
        self.request_redraw();
        Ok(())
    }

    pub(super) fn focus_after_close(&mut self, previous: Option<PaneId>) {
        let active = self
            .multiplexer
            .as_ref()
            .filter(|mux| !mux.active_tab_empty())
            .map(Multiplexer::active_pane_id);
        if previous != active || (self.space.visible && self.space.focus.is_none()) {
            let focused = self.focused_window_for_active_pane();
            if self.space.visible {
                let target = focused
                    .map(Target::App)
                    .or_else(|| active.map(Target::Terminal));
                self.space.selected = target.clone();
                self.space_focus(target);
                if active.is_none() {
                    self.pan_space_tab();
                } else if previous != active
                    && self.space.transition.is_none()
                    && active.is_some_and(|id| !self.space_pane_in_view(id))
                {
                    self.follow_space_pane();
                }
            } else {
                self.set_app_focus(focused);
            }
        }
    }
}
