//! Terminal rendering and pane geometry.

use anyhow::{Context, Result};
use ratatui::layout::Rect;
use smithay::utils::{Logical, Size};

use crate::{
    components::Launch,
    multiplexer::{Multiplexer, MultiplexerAction, Pane, PaneId, SplitAxis},
    terminal::pty::CommandSpec,
};

use super::State;

pub(super) enum Split<'a> {
    Shell(Option<&'a CommandSpec>),
    Component(Launch<'a>),
}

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

    pub(super) fn app_covers_terminal(&self, pane: PaneId) -> bool {
        !self.terminal_visible_panes.contains(&pane)
            && self
                .window_fade
                .as_ref()
                .is_none_or(|fade| fade.pane != pane)
            && self.window_panes.iter().any(|(_, id)| *id == pane)
    }

    /// Coalesce input and PTY updates until the backend can actually present.
    pub(super) fn queue_terminal_redraw(&mut self) {
        self.terminal_dirty = true;
        self.request_redraw();
    }

    pub(crate) fn prepare_frame(&mut self) -> Result<()> {
        if self.terminal_dirty {
            self.redraw_terminal()?;
        }
        Ok(())
    }

    /// Composes all pane screens into the output-sized terminal pixel buffer.
    pub(super) fn redraw_terminal(&mut self) -> Result<()> {
        self.terminal_dirty = false;
        if self.fullscreen_lost_focus() {
            return self.exit_fullscreen();
        }
        if self.detached() || self.viewing_session() {
            return Ok(());
        }
        if self.hovered_terminal.is_some() {
            self.refresh_link_hover();
        }
        let Some(multiplexer) = &self.multiplexer else {
            return Ok(());
        };
        let notice = self
            .space
            .snapshots
            .as_ref()
            .map(|_| "Snapshot")
            .or_else(|| self.link_hint())
            .or_else(|| self.notice.map(|(_, label)| label));
        if self.leader_pressed_at.is_some() || notice.is_some() || self.tab_notice.is_some() {
            let show_status = self.bar_status_requested()
                || self.bar_opacities_at(std::time::Instant::now()).1 > 0.0;
            self.terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?
                .draw_tabs(
                    multiplexer,
                    self.output_size.0,
                    notice,
                    if show_status {
                        &self.status_blocks
                    } else {
                        &[]
                    },
                )?;
        }
        if let Some(full) = &self.fullscreen {
            let scale = self.fullscreen_scale();
            let renderer = self
                .terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?;
            if full.app.is_some() {
                return renderer.draw_empty_tab(None);
            }
            if let Some(pane) = multiplexer.pane(full.pane) {
                return renderer.draw_fullscreen(full.pane, pane, scale);
            }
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
        if multiplexer.active_tab_empty() {
            let stars = self
                .wallpaper
                .image
                .is_none()
                .then_some(self.space.star_tick);
            return self
                .terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?
                .draw_empty_tab(stars);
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
        if self.fullscreen_lost_focus() {
            return self.exit_fullscreen();
        }
        if self.fullscreen.is_some() {
            return self.fit_fullscreen();
        }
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
        self.flush_clients()
            .context("flush Wayland clients after pane resize")?;
        Ok(())
    }

    /// Converts a pane's full cell area into Wayland logical coordinates.
    pub(super) fn pane_bounds(&self, pane_id: PaneId) -> Option<((i32, i32), Size<i32, Logical>)> {
        let pane_area = self
            .pane_arrangement()
            .into_iter()
            .find_map(|(id, area)| (id == pane_id).then_some(area))?;
        self.pane_area_bounds(pane_area)
    }

    pub(super) fn pane_area_bounds(
        &self,
        pane_area: Rect,
    ) -> Option<((i32, i32), Size<i32, Logical>)> {
        let output = self.output.as_ref()?;
        let output_size = self.desktop.output_geometry(output)?.size;
        let (cols, rows) = self.terminal_size();
        if cols == 0 || rows == 0 || output_size.w <= 0 || output_size.h <= 0 {
            return None;
        }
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
        if let Some(full) = &self.fullscreen {
            return Some(PaneHit {
                id: full.pane,
                offset: (col, row),
                part: PanePart::Content,
            });
        }
        let point = (col, row).into();
        let (id, area) = multiplexer
            .arrange(Rect::new(0, 0, cols, rows))
            .into_iter()
            .rev()
            .find(|(_, area)| area.contains(point))?;
        let inner = self.pane_style.inner_area(area);
        // Dialog buttons can extend into the cells reserved for terminal borders.
        let part = if inner.contains(point) || multiplexer.pane(id).is_some_and(Pane::is_dialog) {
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

    /// Give Sessions a temporary tab, even when the last shell has exited.
    /// The picker needs no source pane and is excluded from saved layouts.
    pub(super) fn open_splash_picker(&mut self) -> Result<()> {
        let mux = self.multiplexer.as_mut().context("missing workspace")?;
        let launch = Launch {
            name: "sessions",
            scope: ratspace_component::workspace::Scope::Workspace,
            confirm: false,
            file: None,
            position: None,
        };
        let cwd = launch.directory(std::env::current_dir().ok())?;
        let pane = Pane::component(launch, &cwd, &self.host, mux.next_pane_id(), None)?;
        self.splash_picker = Some(mux.add_tab(pane));
        self.dismiss_splash();
        self.set_app_focus(None);
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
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
        self.split_active_pane(
            Split::Component(Launch {
                name,
                scope: Default::default(),
                confirm: false,
                file: None,
                position: None,
            }),
            None,
        )
    }

    /// Inherit only the directory, never the active command or its resume policy.
    pub(super) fn shell_in_active_directory(&self) -> Option<CommandSpec> {
        let mux = self.multiplexer.as_ref()?;
        let mut pane = mux.active_pane()?;
        while pane.is_window_only() {
            pane = mux.pane(pane.source()?)?;
        }
        Some(CommandSpec::shell(pane.working_directory()?))
    }

    /// Splits the active pane: side by side or stacked as `axis` says, or along its longer
    /// pixel dimension.
    pub(super) fn split_active_pane(
        &mut self,
        split: Split<'_>,
        axis: Option<SplitAxis>,
    ) -> Result<()> {
        if self.space.visible
            && self
                .multiplexer
                .as_ref()
                .is_some_and(Multiplexer::active_tab_empty)
        {
            self.finish_space_animations()?;
        }
        let (cols, rows) = self.terminal_size();
        let area = Rect::new(0, 0, cols, rows);
        let Some(multiplexer) = &self.multiplexer else {
            return Ok(());
        };
        let active_id = multiplexer.active_pane_id();
        let empty = multiplexer.active_tab_empty();
        let active_area = if empty {
            area
        } else if let Some((_, rect)) = multiplexer
            .arrange(area)
            .into_iter()
            .find(|(id, _)| *id == active_id)
        {
            rect
        } else {
            return Ok(());
        };
        let axis = axis
            .unwrap_or_else(|| SplitAxis::for_pane(active_area, self.output_size, (cols, rows)));
        let dimension = match axis {
            SplitAxis::LeftRight => active_area.width,
            SplitAxis::TopBottom => active_area.height,
        };
        if !empty && !self.space.visible && dimension < 2 {
            return Ok(());
        }

        let (existing_pane_area, new_pane_area) = if empty {
            (area, area)
        } else {
            axis.divide(active_area)
        };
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
        let pane = match split {
            Split::Component(launch) => {
                let cwd = launch
                    .directory(multiplexer.active_pane().and_then(Pane::working_directory))?;
                Pane::component(launch, &cwd, &self.host, id, (!empty).then_some(active_id))?
            }
            Split::Shell(spec) => Pane::spawn(
                new_content_area.width.max(1),
                new_content_area.height.max(1),
                &self.host,
                id,
                spec,
            )?,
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
        if let Split::Component(launch) = split {
            crate::components::remember(launch.name);
            self.api.record(
                if empty { id } else { active_id },
                "Component opened",
                launch.name,
            );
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
    pub(super) fn spawn_tab(
        &mut self,
        number: Option<usize>,
        spec: Option<&CommandSpec>,
    ) -> Result<()> {
        let previous_number = self
            .multiplexer
            .as_ref()
            .map_or(1, Multiplexer::active_tab_number);
        let (cols, rows) = self.terminal_size();
        let area = Rect::new(0, 0, cols, rows);
        let content_area = self.pane_style.inner_area(area);
        if content_area.width == 0 || content_area.height == 0 {
            return Ok(());
        }
        let mut pane = Pane::spawn(
            content_area.width,
            content_area.height,
            &self.host,
            self.multiplexer
                .as_ref()
                .context("multiplexer is not running")?
                .next_pane_id(),
            spec,
        )?;
        pane.explicit_tab = number.is_some() && spec.is_some();
        let idle = self.idle();
        let existing = number
            .and_then(|n| self.multiplexer.as_ref()?.numbered_tab(n))
            .filter(|_| !idle);
        let same_tab = existing.is_some() && number == Some(previous_number);
        if idle {
            self.dismiss_splash();
        } else if same_tab {
            self.begin_pane_animation();
        } else {
            self.capture_tab_transition();
        }
        let mux = self
            .multiplexer
            .as_mut()
            .context("multiplexer is not running")?;
        if let Some(index) = existing {
            let grid = if self.space.visible {
                self.space.layout_size
            } else {
                (cols, rows)
            };
            let (_, axis) = mux.tab_split(index, grid, self.output_size);
            mux.split_tab(index, pane, axis)
                .context("split destination tab")?;
            mux.select_tab(index);
        } else if let Some(number) = number {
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
        let new_number = mux.active_tab_number();
        if same_tab {
            self.finish_pane_animation();
        } else {
            self.finish_tab_animation(if new_number < previous_number { -1 } else { 1 });
        }
        self.set_app_focus(None);
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn select_numbered_tab(&mut self, number: usize) -> Result<bool> {
        let Some(mux) = &self.multiplexer else {
            return Ok(false);
        };
        if let Some(index) = mux.numbered_tab(number) {
            if mux.active_tab_index() == index {
                return Ok(false);
            }
            self.select_tab(index)?;
        } else {
            let previous = mux.active_tab_number();
            self.capture_tab_transition();
            self.multiplexer.as_mut().unwrap().add_empty_tab(number);
            self.finish_tab_animation(if number < previous { -1 } else { 1 });
            self.set_app_focus(self.focused_window_for_active_pane());
            self.resize_terminal()?;
            self.request_redraw();
        }
        Ok(true)
    }

    pub(super) fn refresh_membership(&mut self) -> Result<()> {
        self.schedule_save();
        self.sync_space_layout();
        self.set_app_focus(self.focused_window_for_active_pane());
        if self.space.visible {
            self.sync_space_focus();
        }
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
    }

    pub(super) fn pin_pane(
        &mut self,
        id: PaneId,
        rule: Option<crate::multiplexer::Membership>,
    ) -> Result<()> {
        use crate::multiplexer::Membership;
        let grid = if self.space.visible {
            self.space.layout_size
        } else {
            self.terminal_size()
        };
        let mux = self.multiplexer.as_mut().context("no workspace")?;
        let i = mux.tab_for_pane(id).context("no such pane")?;
        let previous = mux.membership(id);
        let unpin = rule.is_none();
        let rule = rule.unwrap_or_else(|| {
            Membership::Tabs(vec![mux.tabs().nth(i).unwrap().1.parse().unwrap()])
        });
        anyhow::ensure!(
            mux.set_membership(id, &rule, grid, self.output_size),
            "cannot pin a dialog"
        );
        mux.pane_mut(id).unwrap().explicit_tab = true;
        let current = mux.membership(id);
        self.refresh_membership()?;
        if current != previous {
            self.notify_membership(id, (!unpin).then_some(&current));
        }
        Ok(())
    }

    pub(super) fn move_pane_to_tab(&mut self, number: usize) -> Result<()> {
        if self.space.transition.is_some() {
            self.finish_space_animations()?;
        }
        let Some(mux) = &self.multiplexer else {
            return Ok(());
        };
        let previous = mux.active_tab_number();
        if previous == number
            || mux.active_pane().is_none()
            || (self.space.visible && self.space.selected.is_none())
        {
            return Ok(());
        }
        let grid = if self.space.visible {
            self.space.layout_size
        } else {
            self.terminal_size()
        };
        let pane = mux.active_pane_id();
        self.capture_tab_transition();
        if !self
            .multiplexer
            .as_mut()
            .is_some_and(|mux| mux.move_active_to_tab(number, grid, self.output_size))
        {
            self.tab_transition = None;
            return Ok(());
        }
        self.pane_repeat = None;
        self.resize_drag = None;
        self.finish_tab_animation(if number < previous { -1 } else { 1 });
        if self.space.visible {
            self.relocate_space_pane(pane);
        }
        self.resize_terminal()?;
        self.request_redraw();
        Ok(())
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

    /// Open an ExecPopup binding's command in a floating pane over the tab, or close the one it
    /// opened if that's still running here. Its directory is the active pane's. Space places
    /// panes on its own canvas, so popups open outside it.
    pub(super) fn toggle_popup(
        &mut self,
        argv: &[String],
        popup: crate::compositor::input::PopupSize,
    ) -> Result<()> {
        if self.space.visible {
            return Ok(());
        }
        let Some(mux) = &self.multiplexer else {
            return Ok(());
        };
        self.command_popups
            .retain(|(_, id)| mux.pane(*id).is_some_and(|pane| pane.is_open()));
        let tab = mux.active_tab_pane_ids();
        if let Some(&(_, id)) = self
            .command_popups
            .iter()
            .find(|(command, id)| command == argv && tab.contains(id))
        {
            return self.request_close_pane(id);
        }
        let Some(cwd) = self
            .shell_in_active_directory()
            .map(|spec| spec.cwd)
            .or_else(dirs::home_dir)
        else {
            return Ok(());
        };
        let spec = CommandSpec {
            argv: argv.to_vec(),
            cwd,
            label: None,
            resume: false,
            confirm: false,
        };
        let (cols, rows) = self.terminal_size();
        let percent = |cells: u16, percent: u8| {
            (u32::from(cells) * u32::from(percent) / 100).clamp(1, u32::from(cells.max(1))) as u16
        };
        let size = (percent(cols, popup.width), percent(rows, popup.height));
        let content = self.pane_style.inner_area(Rect::new(0, 0, size.0, size.1));
        let id = mux.next_pane_id();
        let pane = Pane::spawn(
            content.width.max(1),
            content.height.max(1),
            &self.host,
            id,
            Some(&spec),
        )?;
        self.begin_pane_animation();
        self.multiplexer
            .as_mut()
            .and_then(|mux| mux.open_floating(pane, size))
            .context("open popup")?;
        self.command_popups.push((spec.argv, id));
        self.api.record(id, "Terminal opened", &argv[0]);
        self.finish_pane_animation();
        self.set_app_focus(None);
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
        self.focused_window_for_pane(self.multiplexer.as_ref()?.active_pane_id())
    }

    pub(super) fn focused_window_for_pane(
        &self,
        active: PaneId,
    ) -> Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
        if self.terminal_visible_panes.contains(&active) {
            return None;
        }
        self.window_panes
            .iter()
            .rev()
            .find_map(|(surface, pane)| (*pane == active).then(|| surface.clone()))
    }
}
