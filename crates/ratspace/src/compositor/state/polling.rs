//! Fairly drain shell output and component updates on the compositor thread.
use super::State;
use crate::{
    multiplexer::{Multiplexer, Pane},
    notifications::appearance::Kind,
    terminal::{copy::Copied, pty::OutputPoll},
};
use anyhow::{Context, Result};
use crossterm::event::{KeyEvent, KeyEventKind};
use std::time::{Duration, Instant};

// A single full-color redraw can span dozens of PTY reads. Bound the time
// before yielding to input, independently of how the kernel split the writes.
const OUTPUT_BUDGET: Duration = Duration::from_millis(4);

impl State {
    pub(in crate::compositor) fn tick_desktop(&mut self, now: Instant) -> Result<()> {
        self.animate_meteor(now);
        if self.idle() {
            return Ok(());
        }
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
        if self.fullscreen.is_none() && self.space.visible {
            self.update_space_zoom()?;
            self.animate_space()?;
        }
        if self.fullscreen.is_none()
            && (self.space.visible || self.empty_tab_sky())
            && self.space.transition.is_none()
            && self.animations.enabled
            && let Some(interval) = self.star_interval
        {
            let last = self.space.last_star_update.get_or_insert(now);
            if now.saturating_duration_since(*last) >= interval {
                *last = now;
                self.space.star_tick = self.space.star_tick.wrapping_add(1);
                self.queue_terminal_redraw();
            }
        }
        let focused = self.focused_pane_id().filter(|_| self.pane_mode.is_none());
        if let Some(repeat) = &mut self.shell_key_repeat {
            if Some(repeat.pane) != focused {
                self.shell_key_repeat = None;
            } else if now >= repeat.next_repeat {
                repeat.next_repeat += repeat.interval;
                let event = KeyEvent {
                    kind: KeyEventKind::Repeat,
                    ..repeat.event
                };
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
        let mut next = self.poll_hover_focus(now)?;
        let headless = self.detached() || self.viewing_session();
        if headless && self.space.camera_animation.is_some() {
            self.animate_space()?;
        }
        let focused = self.focused_pane_id().filter(|_| self.pane_mode.is_none());
        let mut more = false;
        let mut changed = !headless
            && self
                .terminal_renderer
                .as_mut()
                .is_some_and(|renderer| renderer.transfers.frame_due(now));
        let mut layout_changed = false;
        let mut pane_ids: Vec<_> = self
            .multiplexer
            .as_ref()
            .into_iter()
            .flat_map(Multiplexer::panes)
            .filter(|(_, pane)| !pane.is_window_only())
            .map(|(id, pane)| (id, pane.component_name().is_some()))
            .collect();
        let count = pane_ids.len();
        let start = self.shell_poll_cursor.checked_rem(count).unwrap_or(0);
        pane_ids.rotate_left(start);
        let poll_start = Instant::now();
        let mut visited = 0;
        let streaming = self.has_stream_viewers();
        let check_titles = (!headless || streaming) && now >= self.next_title_check;
        if check_titles {
            self.next_title_check = now + Duration::from_millis(400);
        }
        let tabs_visible = !headless && self.bar_opacities_at(now).0 > 0.0;
        for (pane_id, component) in pane_ids {
            visited += 1;
            let mut received = false;
            let visible = !headless
                && if let Some(full) = &self.fullscreen {
                    full.app.is_none() && full.pane == pane_id
                } else if self.space.visible {
                    self.space_terminal_visible(pane_id)
                } else {
                    self.multiplexer
                        .as_ref()
                        .is_some_and(|mux| mux.pane_is_visible(pane_id))
                        && !self.app_covers_terminal(pane_id)
                };
            let has_focus =
                (visible && focused == Some(pane_id) && self.host_clipboard_focus() != Some(false))
                    || self.peer_focus(pane_id);
            let watch_tab = !visible && tabs_visible;
            let pane_visible = visible || (headless && component);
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
                    if !received {
                        pane.report_focus(has_focus);
                    }
                    if check_titles && !received && (pane_visible || streaming) {
                        changed |= pane.refresh_title();
                    }
                    let focused = focused == Some(pane_id);
                    match pane.poll_editor() {
                        Ok(true) => {
                            if focused && !pane.editing_scrollback() {
                                self.shell_key_repeat = None;
                            }
                            changed |= visible;
                            next = Some(now);
                        }
                        Err(error) => {
                            eprintln!("ratspace: scrollback editor: {error:#}");
                            self.pty_reapers.extend(pane.close_editor());
                            changed |= visible;
                        }
                        Ok(false) => {}
                    }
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
                        if !received {
                            self.schedule_save();
                        }
                        received = true;
                        self.stream_terminal(pane_id, &bytes);
                        let pane = self
                            .multiplexer
                            .as_mut()
                            .and_then(|multiplexer| multiplexer.pane_mut(pane_id))
                            .context("pane disappeared")?;
                        let marker = |pane: &Pane| pane.statuses().indicator().map(|r| r.state);
                        let before = if watch_tab { marker(pane) } else { None };
                        let alerts = pane.process_output(&bytes, has_focus)?;
                        pane.report_focus(has_focus);
                        // Discard background requests now so they cannot overwrite a
                        // later selection when focus returns to this terminal.
                        let copied = pane.take_copied().filter(|_| focused == Some(pane_id));
                        changed |= visible || (watch_tab && before != marker(pane));
                        if pane.statuses().changed() {
                            self.publish_status(pane_id);
                            changed |= self.space.visible;
                        }
                        if !alerts.is_empty() {
                            self.terminal_alerts(pane_id, alerts);
                        }
                        match copied {
                            Some(Copied::Text(text)) => self.copy_text(text),
                            Some(Copied::TooLarge) => {
                                let summary = "Copy too large";
                                let pane = Some(pane_id.external());
                                let already_warned = self
                                    .inbox
                                    .list()
                                    .any(|notice| notice.summary == summary && notice.pane == pane);
                                if !already_warned {
                                    self.notify(
                                        Kind::Warning,
                                        summary,
                                        "The limit is about 48 KiB. The clipboard was not changed.",
                                        Some(pane_id),
                                    );
                                }
                            }
                            None => {}
                        }
                        if poll_start.elapsed() >= OUTPUT_BUDGET {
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
            if more || (layout_changed && poll_start.elapsed() >= OUTPUT_BUDGET) {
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
                self.request_redraw();
            } else {
                self.queue_terminal_redraw();
            }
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
