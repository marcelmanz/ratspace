//! Optional focus-follows-mouse with a configurable hover delay.

use std::time::{Duration, Instant};

use anyhow::Result;

use super::{State, space::Target};
use crate::multiplexer::PaneId;

#[derive(Clone, Copy)]
pub(super) struct PendingHover {
    pub(super) pane: PaneId,
    pub(super) entered_at: Instant,
    pub(super) deadline: Instant,
}

#[derive(Clone)]
enum HoverTarget {
    Tiled(PaneId),
    Space(Target),
}

impl State {
    pub(super) fn update_hover_focus(&mut self) {
        self.update_hover_focus_at(Instant::now());
    }

    fn update_hover_focus_at(&mut self, now: Instant) {
        if !self.hover_focus_enabled || self.hover_focus_suppressed() {
            self.pending_hover = None;
            return;
        }
        let Some(location) = self.pointer_location else {
            self.pending_hover = None;
            return;
        };
        let Some(target) = self.hover_target_at(location) else {
            self.pending_hover = None;
            return;
        };
        let Some(pane) = self.hover_target_pane(&target) else {
            self.pending_hover = None;
            return;
        };
        if self.hover_focused_pane() == Some(pane) {
            self.pending_hover = None;
            return;
        }
        match &self.pending_hover {
            Some(pending) if pending.pane == pane => {}
            _ => {
                self.pending_hover = Some(PendingHover {
                    pane,
                    entered_at: now,
                    deadline: now + Duration::from_millis(self.hover_focus_delay_ms),
                });
            }
        }
    }

    /// Apply an expired hover and return the next deadline, if one remains.
    pub(super) fn poll_hover_focus(&mut self, now: Instant) -> Result<Option<Instant>> {
        let Some(pending) = self.pending_hover else {
            return Ok(None);
        };
        if !self.hover_focus_enabled || self.hover_focus_suppressed() {
            self.pending_hover = None;
            return Ok(None);
        }
        if now < pending.deadline {
            return Ok(Some(pending.deadline));
        }
        let Some(location) = self.pointer_location else {
            self.pending_hover = None;
            return Ok(None);
        };
        let Some(target) = self.hover_target_at(location) else {
            self.pending_hover = None;
            return Ok(None);
        };
        let Some(pane) = self.hover_target_pane(&target) else {
            self.pending_hover = None;
            return Ok(None);
        };
        if pane != pending.pane {
            self.pending_hover = None;
            self.update_hover_focus_at(now);
            return Ok(self.pending_hover.map(|pending| pending.deadline));
        }
        if self.hover_focused_pane() == Some(pane) {
            self.pending_hover = None;
            return Ok(None);
        }
        self.pending_hover = None;
        match target {
            HoverTarget::Tiled(pane) => self.focus_layout_pane(pane)?,
            HoverTarget::Space(target) => {
                // Hover selects and focuses, but never raises or moves the camera.
                self.space.selected = Some(target.clone());
                self.space_focus(Some(target));
                self.redraw_terminal()?;
                self.request_redraw();
            }
        }
        Ok(None)
    }

    fn hover_target_at(&self, location: (f64, f64)) -> Option<HoverTarget> {
        if self.pointer_over_non_pane(location) {
            return None;
        }
        if self.space.visible && self.fullscreen.is_none() {
            let (x, y) = self.space_point(location);
            let target = self
                .space
                .at(x, y, &self.window_panes, &self.terminal_visible_panes)?;
            Some(HoverTarget::Space(target))
        } else {
            Some(HoverTarget::Tiled(self.pane_at_pointer(location)?.id))
        }
    }

    fn pointer_over_non_pane(&self, location: (f64, f64)) -> bool {
        if self.layer_at_pointer(location).is_some() || self.exclusive_layer().is_some() {
            return true;
        }
        if self.leader_pressed_at.is_some()
            && (self.tab_at_pointer(location).is_some() || self.status_hit(location).is_some())
        {
            return true;
        }
        let scale = self
            .output
            .as_ref()
            .map_or(1.0, |output| output.current_scale().fractional_scale());
        let point = ((location.0 * scale) as i32, (location.1 * scale) as i32);
        self.notification_overlays()
            .any(|overlay| overlay.rect.contains(point))
    }

    fn hover_target_pane(&self, target: &HoverTarget) -> Option<PaneId> {
        match target {
            HoverTarget::Tiled(pane) => Some(*pane),
            HoverTarget::Space(Target::Terminal(pane)) => Some(*pane),
            HoverTarget::Space(Target::App(surface)) => self.window_pane_id(surface),
        }
    }

    fn hover_focused_pane(&self) -> Option<PaneId> {
        if self.space.visible && self.fullscreen.is_none() {
            match self.space.focus.as_ref()? {
                Target::Terminal(pane) => Some(*pane),
                Target::App(surface) => self.window_pane_id(surface),
            }
        } else {
            let multiplexer = self.multiplexer.as_ref()?;
            Some(
                self.app_focus
                    .as_ref()
                    .and_then(|surface| self.window_pane_id(surface))
                    .unwrap_or_else(|| multiplexer.active_pane_id()),
            )
        }
    }

    fn hover_focus_suppressed(&self) -> bool {
        self.fullscreen.is_some()
            || self.splash.is_some()
            || self.dragged_pane.is_some()
            || self.resize_drag.is_some()
            || self.space.drag.is_some()
            || self.space.wire.is_some()
            || self.space.snapshots.is_some()
            || self.space.transition.is_some()
            || self.pane_mode.is_some()
            || self.popup_grab.is_some()
            || self.layer_focus.is_some()
            || self.exclusive_layer().is_some()
            || self.terminal_grabbed()
            || !self.layer_pointer_buttons.is_empty()
            || !self.overlay_pointer_buttons.is_empty()
            || self
                .seat
                .get_pointer()
                .is_some_and(|pointer| pointer.is_grabbed())
    }
}
