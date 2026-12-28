//! Keyboard navigation is opt-in. The live pane records are the queue.
use super::{PaneId, State};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Navigation {
    origin: Option<PaneId>,
    last: Option<PaneId>,
    visit: u64,
}

impl State {
    pub(in crate::compositor::state) fn navigate_attention(&mut self, back: bool) {
        self.prune_approvals();
        let Some(mux) = &self.multiplexer else { return };
        let current = mux.active_pane_id();
        let focused = (!self.space.visible || self.space.focus.is_some()).then_some(current);
        let nav = &self.api.attention;
        let target = if back {
            nav.origin.filter(|&id| {
                Some(id) != focused
                    && !self.closing_panes.contains(&id)
                    && mux.pane(id).is_some_and(|p| p.is_open())
            })
        } else {
            // New requests first. Revisit unresolved questions in least recently
            // visited order, so one waiting program can't starve another.
            mux.panes()
                .filter(|(id, pane)| {
                    Some(*id) != focused && pane.is_open() && !self.closing_panes.contains(id)
                })
                .filter_map(|(id, pane)| Some((pane.statuses().attention_order()?, id)))
                .min()
                .map(|(_, id)| id)
        };
        let Some(target) = target else {
            let message = if back {
                "No previous pane"
            } else {
                "Nothing else needs attention"
            };
            self.notice = Some((Instant::now(), message));
            self.queue_terminal_redraw();
            return;
        };
        // Use the ordinary tab transition or Space camera. Preserve whichever
        // side of the pane (graphical app or shell) the user left in front.
        self.notice = if back {
            None
        } else if self.api.approvals.iter().any(|entry| entry.pane == target)
            || mux
                .pane(target)
                .and_then(|p| p.remote())
                .is_some_and(|r| r.approval.is_some())
        {
            Some((Instant::now(), "Review in Notifications"))
        } else {
            mux.pane(target)
                .and_then(|p| p.statuses().attention())
                .map(|report| (Instant::now(), report.label()))
        };
        let surface = self.focused_window_for_pane(target);
        if self.api_focus_target(target, surface).is_err() {
            self.notice = Some((Instant::now(), "Pane unavailable"));
            self.queue_terminal_redraw();
            return;
        }
        self.schedule_save();
        let nav = &mut self.api.attention;
        if back {
            nav.origin = None;
            nav.last = None;
            return;
        }
        if nav.last != Some(current) || nav.origin.is_none() {
            nav.origin = Some(current);
        }
        nav.last = Some(target);
        nav.visit += 1;
        if let Some(pane) = self.multiplexer.as_mut().and_then(|m| m.pane_mut(target)) {
            pane.statuses_mut().visit(nav.visit);
        }
    }
}
