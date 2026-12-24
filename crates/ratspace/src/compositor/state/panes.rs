//! Shell PTY polling, terminal rendering, and pane geometry.

use anyhow::{Context, Result};
use ratatui::layout::Rect;
use smithay::utils::{Logical, Size};

use crate::{
    multiplexer::{Multiplexer, MultiplexerAction, Pane, PaneId, SplitAxis},
    terminal::pty::OutputPoll,
};

use super::State;

pub(super) struct PaneHit {
    pub id: PaneId,
    pub offset: (u16, u16),
    pub part: PanePart,
}

pub(super) enum PanePart {
    Content,
    Header,
    Border,
    Resize(SplitAxis, i8),
}

impl State {
    /// Applies a configured terminal font-size action and resizes pane contents.
    pub(super) fn change_font_size(&mut self, action: MultiplexerAction) -> Result<()> {
        let focused = self.focused_pane_id();
        let renderer = self
            .terminal_renderer
            .as_mut()
            .context("terminal renderer not initialized")?;
        let base = if self.space.visible {
            self.space.mux_font_size
        } else {
            renderer.font_size()
        };
        let Some(mux) = self.multiplexer.as_mut() else {
            return Ok(());
        };
        let local = matches!(
            action,
            MultiplexerAction::IncreasePaneFontSize
                | MultiplexerAction::DecreasePaneFontSize
                | MultiplexerAction::ResetPaneFontSize
        );
        let next = if local {
            base
        } else {
            renderer.next_font_size(base, action)
        };
        let adjust = |pane: &mut Pane| {
            let size = renderer.next_font_size(base * pane.font_scale, action);
            let scale =
                if action == MultiplexerAction::ResetPaneFontSize || (size - next).abs() < 0.001 {
                    1.0
                } else {
                    size / next
                };
            let changed = pane.font_scale != scale;
            pane.font_scale = scale;
            changed
        };
        let mut changed = next != base;
        if local {
            if let Some(pane) = focused.and_then(|id| mux.pane_mut(id)) {
                changed = adjust(pane);
            }
        } else {
            for pane in mux.panes_mut() {
                changed |= adjust(pane);
            }
            if self.space.visible {
                self.space.mux_font_size = next;
            } else {
                renderer.set_font_size(next)?;
            }
        }
        if changed {
            self.resize_terminal()?;
            self.request_redraw();
        }
        Ok(())
    }

    /// Drains available shell output, parses it, and redraws changed cells.
    pub(in crate::compositor) fn poll_shell(&mut self) -> Result<()> {
        self.pty_reapers.retain(|reaper| !reaper.is_finished());
        if self.idle() {
            return Ok(());
        }
        let now = std::time::Instant::now();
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
            } else if elapsed < std::time::Duration::from_millis(160) {
                self.request_redraw();
            }
        }
        if self.space.visible {
            self.update_space_zoom()?;
            self.animate_space()?;
            if self.space.visible
                && self.space.transition.is_none()
                && let Some(interval) = self.star_interval
            {
                let now = std::time::Instant::now();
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

        let mut changed = self
            .terminal_renderer
            .as_mut()
            .is_some_and(|renderer| renderer.transfers.frame_due(now));
        let mut layout_changed = false;
        let mut pane_ids: Vec<_> = self
            .multiplexer
            .as_ref()
            .into_iter()
            .flat_map(Multiplexer::panes)
            .map(|(id, pane)| (id, pane.component_name().is_some()))
            .collect();
        let count = pane_ids.len();
        let start = self.shell_poll_cursor.checked_rem(count).unwrap_or(0);
        pane_ids.rotate_left(start);
        let poll_start = std::time::Instant::now();
        let mut visited = 0;
        let check_titles = now >= self.next_title_check;
        if check_titles {
            self.next_title_check = now + std::time::Duration::from_millis(400);
        }
        let tabs_visible = self.space.visible && self.tab_overlay().is_some();
        for (pane_id, component) in pane_ids {
            visited += 1;
            let mut chunks = 0;
            let visible = !self.space.visible || self.space_terminal_visible(pane_id);
            let watch_tab = !visible && tabs_visible;
            let pane_visible = (component || check_titles)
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
                    pane.poll_output(pane_visible, focused == Some(pane_id))
                };
                match output {
                    OutputPoll::Data(bytes) => {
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
                        if chunks >= 4
                            || poll_start.elapsed() >= std::time::Duration::from_millis(4)
                        {
                            break;
                        }
                    }
                    OutputPoll::Redraw => {
                        changed |= pane_visible;
                        break;
                    }
                    OutputPoll::Empty => break,
                    OutputPoll::Closed => {
                        if component {
                            // Drop stale pointer grabs and restore focus just as for an explicit close.
                            self.finish_close_pane(pane_id)?;
                            return Ok(());
                        }
                        let closed_pane_id = pane_id;
                        self.closing_panes.remove(&closed_pane_id);
                        self.forget_pane(closed_pane_id)?;
                        let previous_active =
                            self.multiplexer.as_ref().map(Multiplexer::active_pane_id);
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
                            self.window_panes.retain(|(_, assigned_pane_id)| {
                                *assigned_pane_id != closed_pane_id
                            });
                        }
                        self.finish_pane_animation();
                        self.focus_after_close(previous_active);
                        layout_changed = true;
                        changed = true;
                        break;
                    }
                }
            }
            if poll_start.elapsed() >= std::time::Duration::from_millis(4) {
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
        Ok(())
    }

    /// Composes all pane screens into the output-sized terminal pixel buffer.
    pub(super) fn redraw_terminal(&mut self) -> Result<()> {
        let Some(multiplexer) = &self.multiplexer else {
            return Ok(());
        };
        if self.leader_pressed_at.is_some() || self.notice.is_some() || self.tab_notice.is_some() {
            let show_status = self.bar_status_requested()
                || self.bar_opacities_at(std::time::Instant::now()).1 > 0.0;
            self.terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?
                .draw_tabs(
                    multiplexer,
                    self.output_size.0,
                    self.notice.map(|(_, label)| label),
                    if show_status {
                        &self.status_blocks
                    } else {
                        &[]
                    },
                )?;
        }
        if self.space.visible {
            let hidden: Vec<_> = self
                .window_panes
                .iter()
                .map(|(_, id)| *id)
                .filter(|id| {
                    !self.terminal_visible_panes.contains(id)
                        && self
                            .window_fade
                            .as_ref()
                            .is_none_or(|animation| animation.pane != *id)
                })
                .collect();
            return self
                .terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?
                .draw_space(&self.space, multiplexer, &hidden);
        }
        let pane_areas = self.pane_arrangement();
        let panes: Vec<_> = pane_areas
            .into_iter()
            .filter_map(|(id, pane_area)| multiplexer.pane(id).map(|pane| (id, pane, pane_area)))
            .collect();
        let active_pane = multiplexer.active_pane_id();
        let floating_panes: Vec<_> = multiplexer.floating_pane_ids().collect();
        let mut hidden_panes = Vec::new();
        for (_, pane_id) in &self.window_panes {
            if !self.terminal_visible_panes.contains(pane_id)
                && multiplexer.pane_is_visible(*pane_id)
                && self
                    .window_fade
                    .as_ref()
                    .is_none_or(|animation| animation.pane != *pane_id)
                && !hidden_panes.contains(pane_id)
            {
                hidden_panes.push(*pane_id);
            }
        }
        let cursor_pane = self.app_focus.is_none().then_some(active_pane);
        self.terminal_renderer
            .as_mut()
            .context("terminal renderer not initialized")?
            .draw_panes(
                &panes,
                active_pane,
                &floating_panes,
                &hidden_panes,
                self.dragged_pane,
                cursor_pane,
            )
    }

    /// Resizes every pane's VT screen and PTY to match its styled content area.
    pub(in crate::compositor) fn resize_terminal(&mut self) -> Result<()> {
        if self.space.visible {
            return self.update_space_placements(true);
        }
        let (cols, rows) = self.terminal_size();
        let pane_areas = self
            .multiplexer
            .as_ref()
            .map(|multiplexer| multiplexer.arrange(Rect::new(0, 0, cols, rows)))
            .unwrap_or_default();
        for (pane_id, area) in pane_areas {
            let content_area = self.pane_style.inner_area(area);
            if let Some(pane) = self
                .multiplexer
                .as_mut()
                .and_then(|multiplexer| multiplexer.pane_mut(pane_id))
            {
                pane.fit(content_area.width, content_area.height, 1.0)?;
            }
        }
        self.update_window_placements();
        if self.multiplexer.is_some() && self.terminal_renderer.is_some() {
            self.redraw_terminal()?;
        }
        self.display_handle
            .flush_clients()
            .context("flush Wayland clients after pane resize")?;
        Ok(())
    }

    /// Converts a pane's full cell area into Wayland logical coordinates.
    pub(super) fn pane_bounds(&self, pane_id: PaneId) -> Option<((i32, i32), Size<i32, Logical>)> {
        let output = self.output.as_ref()?;
        let output_size = self.desktop.output_geometry(output)?.size;
        let (cols, rows) = self.terminal_size();
        if cols == 0 || rows == 0 || output_size.w <= 0 || output_size.h <= 0 {
            return None;
        }
        let pane_area = self
            .pane_arrangement()
            .into_iter()
            .find_map(|(id, area)| (id == pane_id).then_some(area))?;
        let project = |start_cell: u16, length: u16, cells: u16, extent: i32| {
            let start_pixel = (i64::from(start_cell) * i64::from(extent) / i64::from(cells)) as i32;
            let end_cell = u32::from(start_cell) + u32::from(length);
            let end_pixel = (i64::from(end_cell) * i64::from(extent) / i64::from(cells)) as i32;
            (start_pixel, end_pixel - start_pixel)
        };
        let (x, width) = project(pane_area.x, pane_area.width, cols, output_size.w);
        let (y, height) = project(pane_area.y, pane_area.height, rows, output_size.h);
        Some(((x, y), (width, height).into()))
    }

    /// Hit test the same header and content rectangles used for drawing.
    pub(super) fn pane_at_pointer(&self, location: (f64, f64)) -> Option<PaneHit> {
        let multiplexer = self.multiplexer.as_ref()?;
        let output = self.output.as_ref()?;
        let output_size = self.desktop.output_geometry(output)?.size;
        let (cols, rows) = self.terminal_size();
        if output_size.w <= 0 || output_size.h <= 0 || cols == 0 || rows == 0 {
            return None;
        }
        let col = (location.0 / f64::from(output_size.w) * f64::from(cols)).floor() as u16;
        let row = (location.1 / f64::from(output_size.h) * f64::from(rows)).floor() as u16;
        let point = (col, row).into();
        let (id, area) = multiplexer
            .arrange(Rect::new(0, 0, cols, rows))
            .into_iter()
            .rev()
            .find(|(_, area)| area.contains(point))?;
        let inner = self.pane_style.inner_area(area);
        let part = if inner.contains(point) {
            PanePart::Content
        } else if row == area.y && (inner.x..inner.right()).contains(&col) {
            PanePart::Header
        } else if col == area.x && col > 0 {
            PanePart::Resize(SplitAxis::LeftRight, -1)
        } else if col + 1 == area.right() && area.right() < cols {
            PanePart::Resize(SplitAxis::LeftRight, 1)
        } else if row + 1 == area.bottom() && area.bottom() < rows {
            PanePart::Resize(SplitAxis::TopBottom, 1)
        } else {
            PanePart::Border
        };
        Some(PaneHit {
            id,
            offset: (col - area.x, row - area.y),
            part,
        })
    }

    pub(super) fn tab_at_pointer(&self, location: (f64, f64)) -> Option<usize> {
        let output = self.output.as_ref()?;
        let (_, (_, height), opacity) = self.tab_overlay()?;
        let scale = output.current_scale().fractional_scale();
        let y = location.1 * scale;
        let top = self.animated_bar_y(height, opacity);
        if location.0 < 0.0
            || y < top
            || y >= (top + height as f64).min(f64::from(self.output_size.1))
        {
            return None;
        }
        let renderer = self.terminal_renderer.as_ref()?;
        let col = (location.0 * scale / renderer.tab_cell_width() as f64).floor() as u16;
        renderer.tab_hit(col)
    }

    pub(super) fn pane_bounds_target(
        &self,
        pane_id: PaneId,
    ) -> Option<((i32, i32), Size<i32, Logical>)> {
        let multiplexer = self.multiplexer.as_ref()?;
        let output = self.output.as_ref()?;
        let output_size = self.desktop.output_geometry(output)?.size;
        let (cols, rows) = self.terminal_size();
        let area = multiplexer
            .arrange(Rect::new(0, 0, cols, rows))
            .into_iter()
            .find_map(|(id, area)| (id == pane_id).then_some(area))?;
        let project = |start: u16, length: u16, cells: u16, extent: i32| {
            let a = i64::from(start) * i64::from(extent) / i64::from(cells.max(1));
            let b = i64::from(start.saturating_add(length)) * i64::from(extent)
                / i64::from(cells.max(1));
            (a as i32, (b - a) as i32)
        };
        let (x, w) = project(area.x, area.width, cols, output_size.w);
        let (y, h) = project(area.y, area.height, rows, output_size.h);
        Some(((x, y), (w, h).into()))
    }

    /// Toggle a component in the current tab, keeping its source pane alive.
    pub(super) fn toggle_component(&mut self, name: &str) -> Result<()> {
        if let Some(mux) = &self.multiplexer
            && let Some(id) = mux.active_tab_pane_ids().into_iter().find(|id| {
                mux.pane(*id).is_some_and(|pane| {
                    pane.component_name() == Some(name)
                        && (*id == mux.active_pane_id()
                            || pane.sources.contains(&mux.active_pane_id()))
                })
            })
        {
            return self.request_close_pane(id);
        }
        self.split_active_pane(Some(crate::components::Launch {
            name,
            scope: Default::default(),
            file: None,
        }))
    }

    /// Splits the active pane along its longer pixel dimension.
    pub(super) fn split_active_pane(
        &mut self,
        component: Option<crate::components::Launch<'_>>,
    ) -> Result<()> {
        let (cols, rows) = self.terminal_size();
        let area = Rect::new(0, 0, cols, rows);
        let Some(multiplexer) = &self.multiplexer else {
            return Ok(());
        };
        let active_id = multiplexer.active_pane_id();
        let Some((_, active_area)) = multiplexer
            .arrange(area)
            .into_iter()
            .find(|(pane_id, _)| *pane_id == active_id)
        else {
            return Ok(());
        };
        let axis = SplitAxis::for_pane(active_area, self.output_size, (cols, rows));
        let dimension = match axis {
            SplitAxis::LeftRight => active_area.width,
            SplitAxis::TopBottom => active_area.height,
        };
        if !self.space.visible && dimension < 2 {
            return Ok(());
        }

        let (existing_pane_area, new_pane_area) = axis.divide(active_area);
        let existing_content_area = self.pane_style.inner_area(existing_pane_area);
        let new_content_area = self.pane_style.inner_area(new_pane_area);
        if !self.space.visible
            && (existing_content_area.width == 0
                || existing_content_area.height == 0
                || new_content_area.width == 0
                || new_content_area.height == 0)
        {
            return Ok(());
        }
        let id = multiplexer.next_pane_id();
        let pane = if let Some(launch) = component {
            let cwd = multiplexer
                .active_pane()
                .and_then(Pane::working_directory)
                .context("cannot determine source pane directory")?;
            Pane::component(
                launch,
                &cwd,
                &self.socket_name,
                &self.environment,
                id,
                Some(active_id),
            )?
        } else {
            Pane::new(
                new_content_area.width.max(1),
                new_content_area.height.max(1),
                &self.socket_name,
                &self.environment,
                id,
            )?
        };
        self.begin_pane_animation();
        self.multiplexer
            .as_mut()
            .and_then(|multiplexer| multiplexer.split_active(pane, axis))
            .context("split active pane")?;
        if self.space.visible {
            self.cancel_space_camera();
            self.space.pending_split = Some((active_id, id));
            for item in &mut self.space.items {
                item.moved = true;
            }
        }
        if let Some(launch) = component {
            self.api.record(active_id, "Component opened", launch.name);
        } else {
            self.api.record(id, "Terminal opened", "Split pane");
        }
        self.finish_pane_animation();
        self.set_app_focus(None);
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    /// Starts a shell in a new tab and selects the tab.
    pub(super) fn create_tab(&mut self) -> Result<()> {
        self.create_named_tab(None)
    }

    fn create_named_tab(&mut self, number: Option<usize>) -> Result<()> {
        self.spawn_tab(number, None)
    }

    pub(super) fn spawn_tab(
        &mut self,
        number: Option<usize>,
        spec: Option<&crate::terminal::pty::CommandSpec>,
    ) -> Result<()> {
        let previous_number = self
            .multiplexer
            .as_ref()
            .and_then(|mux| {
                mux.tabs()
                    .find(|(index, _)| *index == mux.active_tab_index())
            })
            .and_then(|(_, name)| name.parse::<usize>().ok())
            .unwrap_or(1);
        let (cols, rows) = self.terminal_size();
        let area = Rect::new(0, 0, cols, rows);
        let content_area = self.pane_style.inner_area(area);
        if content_area.width == 0 || content_area.height == 0 {
            return Ok(());
        }
        let pane = Pane::spawn(
            content_area.width,
            content_area.height,
            &self.socket_name,
            &self.environment,
            self.multiplexer
                .as_ref()
                .context("multiplexer is not running")?
                .next_pane_id(),
            spec,
        )?;
        let idle = self.idle();
        if idle {
            self.dismiss_splash();
        } else {
            self.begin_pane_animation();
            self.capture_tab_transition();
        }
        let mux = self
            .multiplexer
            .as_mut()
            .context("multiplexer is not running")?;
        if let Some(number) = number {
            mux.add_named_tab(pane, number);
        } else {
            mux.add_tab(pane);
        }
        self.api.record(
            mux.active_pane_id(),
            "Terminal opened",
            spec.and_then(|s| {
                s.label
                    .as_deref()
                    .or_else(|| s.argv.first().map(String::as_str))
            })
            .unwrap_or("New tab"),
        );
        let new_number = mux
            .tabs()
            .find(|(index, _)| *index == mux.active_tab_index())
            .and_then(|(_, name)| name.parse::<usize>().ok())
            .unwrap_or(previous_number);
        self.finish_tab_animation(if new_number < previous_number { -1 } else { 1 });
        self.set_app_focus(None);
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn select_numbered_tab(&mut self, number: usize) -> Result<bool> {
        let name = number.to_string();
        let index = self.multiplexer.as_ref().and_then(|mux| {
            mux.tabs()
                .find_map(|(index, tab_name)| (tab_name == name).then_some(index))
        });
        if let Some(index) = index {
            if self
                .multiplexer
                .as_ref()
                .is_some_and(|mux| mux.active_tab_index() == index)
            {
                return Ok(false);
            }
            self.select_tab(index)?;
        } else {
            self.create_named_tab(Some(number))?;
        }
        Ok(true)
    }

    /// Selects an adjacent tab and focuses its active pane's app, if any.
    pub(super) fn switch_tab(&mut self, direction: isize) -> Result<()> {
        if self.multiplexer.as_ref().is_none_or(|mux| {
            let count = mux.tabs().count() as isize;
            count < 2 || direction.rem_euclid(count) == 0
        }) {
            return Ok(());
        }
        self.begin_pane_animation();
        self.capture_tab_transition();
        let changed = self
            .multiplexer
            .as_mut()
            .is_some_and(|mux| mux.switch_tab(direction));
        if changed {
            self.finish_tab_animation(direction);
            self.set_app_focus(self.focused_window_for_active_pane());
            self.resize_terminal()?;
            self.request_redraw();
        } else {
            self.pending_pane_geometry = None;
            self.tab_transition = None;
        }
        Ok(())
    }

    pub(super) fn select_tab(&mut self, index: usize) -> Result<()> {
        if self.select_tab_layout(index) {
            self.set_app_focus(self.focused_window_for_active_pane());
            self.resize_terminal()?;
            self.request_redraw();
        }
        Ok(())
    }

    /// Select a tab without sending keyboard focus to an intermediate pane.
    /// The caller sets the final focus and refreshes the new layout.
    pub(super) fn select_tab_layout(&mut self, index: usize) -> bool {
        let old = self
            .multiplexer
            .as_ref()
            .map_or(index, Multiplexer::active_tab_index);
        if index == old
            || self
                .multiplexer
                .as_ref()
                .is_none_or(|mux| index >= mux.tabs().count())
        {
            return false;
        }
        self.begin_pane_animation();
        self.capture_tab_transition();
        let changed = self
            .multiplexer
            .as_mut()
            .is_some_and(|mux| mux.select_tab(index));
        if changed {
            self.finish_tab_animation(if index < old { -1 } else { 1 });
        } else {
            self.pending_pane_geometry = None;
            self.tab_transition = None;
        }
        changed
    }

    pub(super) fn cycle_layout(&mut self) -> Result<()> {
        self.begin_pane_animation();
        if let Some(multiplexer) = &mut self.multiplexer {
            multiplexer.cycle_layout();
            self.notice = Some((std::time::Instant::now(), multiplexer.layout_mode().label()));
        }
        self.finish_pane_animation();
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn toggle_floating_pane(&mut self) -> Result<()> {
        self.begin_pane_animation();
        if let Some(multiplexer) = &mut self.multiplexer {
            multiplexer.toggle_active_floating();
        }
        self.finish_pane_animation();
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn focused_window_for_active_pane(
        &self,
    ) -> Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
        let active = self.multiplexer.as_ref()?.active_pane_id();
        if self.terminal_visible_panes.contains(&active) {
            return None;
        }
        self.window_panes
            .iter()
            .rev()
            .find_map(|(surface, pane)| (*pane == active).then(|| surface.clone()))
    }
}
