//! Fairly drain shell output and component updates on the compositor thread.
use super::State;
use crate::{
    multiplexer::{Multiplexer, Pane},
    terminal::pty::OutputPoll,
};
use anyhow::{Context, Result};
use std::time::{Duration, Instant};

impl State {
    fn tick_desktop(&mut self, now: Instant) -> Result<()> {
        self.repeat_pane_key(now)?;
        self.animate_bar(now);
        if let Some((started, _)) = self.notice {
            let elapsed = started.elapsed();
            if self.pane_mode.is_none()
                && self.leader_pressed_at.is_none()
                && self.bar_opacities_at(now).0 <= 0.0
            {
                self.notice = None;
                self.request_redraw();
            } else if self.animations.enabled && elapsed < Duration::from_millis(160) {
                self.request_redraw();
            }
        }
        if self.space.visible {
            self.update_space_zoom()?;
            self.animate_space()?;
            if self.space.visible
                && self.space.transition.is_none()
                && self.animations.enabled
                && let Some(interval) = self.star_interval
            {
                let now = Instant::now();
                let last = self.space.last_star_update.get_or_insert(now);
                if now.duration_since(*last) >= interval {
                    *last = now;
                    self.space.star_tick = self.space.star_tick.wrapping_add(1);
                    self.redraw_terminal()?;
                    self.request_redraw();
                }
            }
        }
        let focused = self.focused_pane_id().filter(|_| self.pane_mode.is_none());
        if let Some(repeat) = &mut self.shell_key_repeat {
            if Some(repeat.pane) != focused {
                self.shell_key_repeat = None;
            } else if now >= repeat.next_repeat {
                repeat.next_repeat += repeat.interval;
                let event = repeat.event;
                self.send_pane_key(event)?;
            }
        }

        Ok(())
    }

    /// Parse output fairly. Return the next required wakeup, if any.
    pub(in crate::compositor) fn poll_shell(&mut self) -> Result<Option<Instant>> {
        self.pty_reapers.retain(|reaper| !reaper.is_finished());
        if self.idle() {
            return Ok(None);
        }
        let now = Instant::now();
        let headless = self.detached() || self.viewing_session();
        if headless {
            if self.space.camera_animation.is_some() {
                self.animate_space()?;
            }
        } else {
            self.tick_desktop(now)?;
        }
        let focused = self.focused_pane_id().filter(|_| self.pane_mode.is_none());
        let mut next = None;
        let mut more = false;
        let mut changed = !headless
            && self
                .terminal_renderer
                .as_mut()
                .is_some_and(|renderer| renderer.transfers.frame_due(now));
        // A single libinput dispatch can deliver a burst of fractional scroll events.
        changed |= std::mem::take(&mut self.scroll_dirty);
        let mut layout_changed = false;
        let mut pane_ids: Vec<_> = self
            .multiplexer
            .as_ref()
            .into_iter()
            .flat_map(Multiplexer::panes)
            .filter(|(_, pane)| !pane.is_dialog())
            .map(|(id, pane)| (id, pane.component_name().is_some()))
            .collect();
        let count = pane_ids.len();
        let start = self.shell_poll_cursor.checked_rem(count).unwrap_or(0);
        pane_ids.rotate_left(start);
        let poll_start = Instant::now();
        let mut visited = 0;
        let check_titles = !headless && now >= self.next_title_check;
        if check_titles {
            self.next_title_check = now + Duration::from_millis(400);
        }
        let tabs_visible = !headless && self.space.visible && self.tab_overlay().is_some();
        for (pane_id, component) in pane_ids {
            visited += 1;
            let mut chunks = 0;
            let visible =
                !headless && (!self.space.visible || self.space_terminal_visible(pane_id));
            let watch_tab = !visible && tabs_visible;
            let pane_visible = (headless && component)
                || (component || check_titles)
                    && visible
                    && (self.space.visible
                        || self
                            .multiplexer
                            .as_ref()
                            .is_some_and(|mux| mux.pane_is_visible(pane_id)));
            loop {
                let output = {
                    let Some(pane) = self
                        .multiplexer
                        .as_mut()
                        .and_then(|multiplexer| multiplexer.pane_mut(pane_id))
                    else {
                        break;
                    };
                    if !pane.is_open() {
                        break;
                    }
                    if check_titles && chunks == 0 && pane_visible {
                        changed |= pane.refresh_title();
                    }
                    let focused = focused == Some(pane_id);
                    let output = pane.poll_output(pane_visible, focused);
                    if headless
                        && !matches!(output, OutputPoll::Data(_) | OutputPoll::Closed)
                        && let Some(due) = pane.next_poll(focused)
                    {
                        next = Some(next.map_or(due, |current: Instant| current.min(due)));
                    }
                    output
                };
                match output {
                    OutputPoll::Data(bytes) => {
                        if chunks == 0 {
                            self.schedule_save();
                        }
                        chunks += 1;
                        let pane = self
                            .multiplexer
                            .as_mut()
                            .and_then(|multiplexer| multiplexer.pane_mut(pane_id))
                            .context("pane disappeared")?;
                        let marker = |pane: &Pane| pane.statuses().indicator().map(|r| r.state);
                        let before = if watch_tab { marker(pane) } else { None };
                        pane.process_output(&bytes)?;
                        if let Some((state, detail)) = pane.statuses_mut().take_change() {
                            self.api.record(pane_id, &format!("{state:?}"), detail);
                        }
                        changed |= visible || (watch_tab && before != marker(pane));
                        // Yield to input even if a PTY continuously produces output.
                        if chunks >= 4 || poll_start.elapsed() >= Duration::from_millis(4) {
                            more = true;
                            break;
                        }
                    }
                    OutputPoll::Redraw => {
                        changed |= !headless && pane_visible;
                        break;
                    }
                    OutputPoll::Empty => break,
                    OutputPoll::Closed => {
                        if component {
                            // Drop stale pointer grabs and restore focus just as for an explicit close.
                            self.finish_close_pane(pane_id)?;
                            return Ok(Some(Instant::now()));
                        }
                        self.reap_shell(pane_id)?;
                        layout_changed = true;
                        changed = true;
                        break;
                    }
                }
            }
            if (chunks > 0 || layout_changed) && poll_start.elapsed() >= Duration::from_millis(4) {
                break;
            }
        }
        self.shell_poll_cursor = (start + visited).checked_rem(count).unwrap_or(0);
        if changed {
            if layout_changed {
                if self.space.visible {
                    self.sync_space_layout();
                }
                self.resize_terminal()?;
            } else {
                self.redraw_terminal()?;
            }
            self.request_redraw();
        }
        if self
            .multiplexer
            .as_ref()
            .is_some_and(Multiplexer::all_panes_closed)
        {
            self.return_to_splash()?;
        }
        // A bounded drain may consume the only wakeup for several queued messages.
        if more || visited < count || layout_changed {
            next = Some(Instant::now());
        }
        Ok(next)
    }

    fn reap_shell(&mut self, closed_pane_id: crate::multiplexer::PaneId) -> Result<()> {
        self.forget_pane(closed_pane_id)?;
        let previous_active = self.multiplexer.as_ref().map(Multiplexer::active_pane_id);
        self.begin_pane_animation();
        let (mut pane, replacement_pane_id) = self
            .multiplexer
            .as_mut()
            .and_then(|multiplexer| multiplexer.remove_closed_pane(closed_pane_id))
            .context("closed pane disappeared")?;
        let code = pane.wait()?;
        self.api.complete(closed_pane_id, &pane, code);
        if let Some(replacement_pane_id) = replacement_pane_id {
            for (_, assigned_pane_id) in &mut self.window_panes {
                if *assigned_pane_id == closed_pane_id {
                    *assigned_pane_id = replacement_pane_id;
                }
            }
        } else {
            self.window_panes
                .retain(|(_, assigned_pane_id)| *assigned_pane_id != closed_pane_id);
        }
        self.finish_pane_animation();
        self.focus_after_close(previous_active);
        Ok(())
    }
}
