//! Entering, leaving, and animating the space overview.

use anyhow::{Context, Result};
use std::time::Instant;

use super::super::{Animation, State};
use super::{SpaceItem, Target, spaced_tabs, tab_grid_position};

impl State {
    pub(in crate::compositor::state) fn toggle_space(&mut self, fit_tab: bool) -> Result<()> {
        if self.space.transition.is_some() {
            return Ok(());
        }
        self.exit_fullscreen()?;
        self.resize_drag = None;
        self.floating_exit = None;
        self.tab_transition = None;
        self.space.drag = None;
        self.space.handle = None;
        self.space.wire = None;
        self.space.snapshots = None;
        self.space.exits.clear();
        self.space.terminal_entrances.clear();
        self.space.last_entrance_frame = None;
        let entering = !self.space.visible;
        if entering {
            self.space.resize_anchor = None;
            let (mux_cols, mux_rows) = self.terminal_size();
            self.space.layout_size = (mux_cols, mux_rows);
            let mux = self
                .multiplexer
                .as_ref()
                .context("multiplexer unavailable")?;
            let tabs = spaced_tabs(mux, ratatui::layout::Rect::new(0, 0, mux_cols, mux_rows));
            // Saved space geometry is valid only while its tab layout is unchanged.
            for (tab, panes) in &tabs {
                if !self
                    .space
                    .saved_layout
                    .iter()
                    .any(|(old_tab, old_panes)| old_tab == tab && old_panes == panes)
                {
                    for (id, _) in panes {
                        self.space.saved.remove(id);
                    }
                }
            }
            let group_width = tabs
                .iter()
                .flat_map(|(_, panes)| panes.iter())
                .map(|(_, rect)| rect.x.saturating_add(rect.width))
                .max()
                .unwrap_or(mux_cols)
                .max(mux_cols);
            let group_height = tabs
                .iter()
                .flat_map(|(_, panes)| panes.iter())
                .map(|(_, rect)| rect.y.saturating_add(rect.height))
                .max()
                .unwrap_or(mux_rows)
                .max(mux_rows);
            let tab_count = tabs.len().max(1);
            let grid_columns = (tab_count as f64).sqrt().ceil() as usize;
            let stride_x = f64::from(group_width) + 16.0;
            let stride_y = f64::from(group_height) + 8.0;
            let visible = mux
                .active_tab_pane_ids()
                .into_iter()
                .collect::<rustc_hash::FxHashSet<_>>();
            let active_pane = mux.active_pane_id();
            let empty = mux.active_tab_empty();
            let mut active_bounds = None;
            let mut tab_bounds: Option<(f64, f64, f64, f64)> = None;
            for (tab, panes) in &tabs {
                let (base, base_y) =
                    tab_grid_position(*tab, tab_count, grid_columns, stride_x, stride_y);
                for (id, rect) in panes {
                    if !visible.contains(id) {
                        continue;
                    }
                    let (x, y, width, height) = self.space.saved.get(id).copied().unwrap_or((
                        base + f64::from(rect.x),
                        base_y + f64::from(rect.y),
                        rect.width.max(1),
                        rect.height.max(1),
                    ));
                    let bounds = (x, y, x + f64::from(width), y + f64::from(height));
                    tab_bounds = Some(tab_bounds.map_or(bounds, |old| {
                        (
                            old.0.min(bounds.0),
                            old.1.min(bounds.1),
                            old.2.max(bounds.2),
                            old.3.max(bounds.3),
                        )
                    }));
                    if *id == active_pane {
                        active_bounds = Some((x, y, x + f64::from(width), y + f64::from(height)));
                    }
                }
            }
            let bounds = tab_bounds.unwrap_or((0.0, 0.0, f64::from(mux_cols), f64::from(mux_rows)));
            let initial = self.pane_arrangement();
            let font = self
                .terminal_renderer
                .as_ref()
                .context("renderer unavailable")?
                .font_size();
            self.space.mux_font_size = font;
            self.space.entry_font_size = font;
            let view_bounds = active_bounds.unwrap_or(bounds);
            let (mut center, size) = if fit_tab {
                (
                    ((bounds.0 + bounds.2) / 2., (bounds.1 + bounds.3) / 2.),
                    self.fit_space_bounds(bounds, font)?,
                )
            } else if let Some(saved) = self.space.saved_camera {
                saved
            } else {
                (
                    (
                        (view_bounds.0 + view_bounds.2) / 2.0,
                        (view_bounds.1 + view_bounds.3) / 2.0,
                    ),
                    self.space_default_font(bounds, view_bounds, font)?,
                )
            };
            self.terminal_renderer
                .as_mut()
                .unwrap()
                .set_space_font_size(size)?;
            let (space_cols, space_rows) = self.terminal_size();
            // A saved camera can now point at an empty patch after a split,
            // closed tab, output resize or a long pan away from all panes.
            if !fit_tab && self.space.saved_camera.is_some() {
                let (x, y, r, b) = view_bounds;
                let visible_w = (r.min(center.0 + f64::from(space_cols) / 2.)
                    - x.max(center.0 - f64::from(space_cols) / 2.))
                .max(0.);
                let visible_h = (b.min(center.1 + f64::from(space_rows) / 2.)
                    - y.max(center.1 - f64::from(space_rows) / 2.))
                .max(0.);
                if visible_w < (r - x).min(8.) || visible_h < (b - y).min(4.) {
                    center = ((x + r) * 0.5, (y + b) * 0.5);
                }
            }
            let sx = f64::from(space_cols) / f64::from(mux_cols.max(1));
            let sy = f64::from(space_rows) / f64::from(mux_rows.max(1));
            self.space.items.clear();
            self.space.x = center.0 - f64::from(space_cols) / 2.0;
            self.space.y = center.1 - f64::from(space_rows) / 2.0;
            for (tab, panes) in tabs {
                let (base, base_y) =
                    tab_grid_position(tab, tab_count, grid_columns, stride_x, stride_y);
                for (id, rect) in panes {
                    let target = Target::Terminal(id);
                    let from = if visible.contains(&id) {
                        initial.iter().find(|(p, _)| *p == id).map(|(_, r)| {
                            (
                                self.space.x + f64::from(r.x) * sx,
                                self.space.y + f64::from(r.y) * sy,
                                (f64::from(r.width) * sx) as u16,
                                (f64::from(r.height) * sy) as u16,
                            )
                        })
                    } else {
                        None
                    }
                    .unwrap_or((
                        self.space.x + f64::from(space_cols) / 2.0,
                        self.space.y + f64::from(space_rows) / 2.0,
                        1,
                        1,
                    ));
                    let (x, y, width, height) = self.space.saved.get(&id).copied().unwrap_or((
                        base + f64::from(rect.x),
                        base_y + f64::from(rect.y),
                        rect.width.max(1),
                        rect.height.max(1),
                    ));
                    let item = SpaceItem {
                        target: target.clone(),
                        x,
                        y,
                        width,
                        height,
                        from,
                        moved: self.space.saved.contains_key(&id),
                    };
                    for (surface, pane) in &self.window_panes {
                        if *pane == id {
                            let target = Target::App(surface.clone());
                            let (x, y, width, height) = (item.x, item.y, item.width, item.height);
                            let moved = item.moved;
                            self.space.items.push(SpaceItem {
                                target,
                                x,
                                y,
                                width,
                                height,
                                from,
                                moved,
                            });
                        }
                    }
                    self.space.items.push(item);
                }
            }
            self.space.visible = true;
            let target = self
                .app_focus
                .as_ref()
                .map(|surface| self.app_root_surface(surface))
                .filter(|surface| {
                    self.window_pane_id(surface) == Some(active_pane)
                        && self.space.item(&Target::App(surface.clone())).is_some()
                })
                .or_else(|| self.focused_window_for_active_pane())
                .map(Target::App)
                .unwrap_or(Target::Terminal(active_pane));
            let target = (!empty).then_some(target);
            self.space.selected = target.clone();
            self.space_focus(target);
            if empty {
                (self.space.x, self.space.y) = self.empty_tab_origin();
            }
            self.space.transition =
                Some((Animation::new(Instant::now(), self.animations.space), false));
        } else {
            let (cols, rows) = self.terminal_size();
            let font = self
                .terminal_renderer
                .as_ref()
                .context("renderer unavailable")?
                .font_size();
            self.space.saved_camera = Some((
                (
                    self.space.x + f64::from(cols) / 2.0,
                    self.space.y + f64::from(rows) / 2.0,
                ),
                font,
            ));
            self.space.camera_animation = None;
            self.space.saved = self
                .space
                .items
                .iter()
                .filter_map(|item| {
                    let Target::Terminal(id) = item.target else {
                        return None;
                    };
                    Some((id, (item.x, item.y, item.width, item.height)))
                })
                .collect();
            let (layout_cols, layout_rows) = self.space.layout_size;
            self.space.saved_layout = spaced_tabs(
                self.multiplexer.as_ref().unwrap(),
                ratatui::layout::Rect::new(0, 0, layout_cols, layout_rows),
            );
            self.space.pending_zoom = 0.0;
            self.space.wheel_zoom_remainder = 0.0;
            self.space.exit_focus = self.space.focus.clone();
            let (cols, rows) = self.terminal_size();
            let target = self
                .multiplexer
                .as_ref()
                .unwrap()
                .arrange(ratatui::layout::Rect::new(0, 0, cols, rows));
            for item in &mut self.space.items {
                item.from = (item.x, item.y, item.width, item.height);
                let pane = match &item.target {
                    Target::Terminal(id) => Some(*id),
                    Target::App(surface) => self
                        .window_panes
                        .iter()
                        .find_map(|(s, id)| (s == surface).then_some(*id)),
                };
                if let Some((_, rect)) = target.iter().find(|(id, _)| Some(*id) == pane) {
                    item.x = self.space.x + f64::from(rect.x);
                    item.y = self.space.y + f64::from(rect.y);
                    item.width = rect.width.max(1);
                    item.height = rect.height.max(1);
                } else {
                    item.x = self.space.x + f64::from(cols) / 2.0;
                    item.y = self.space.y + f64::from(rows) / 2.0;
                    item.width = 1;
                    item.height = 1;
                }
            }
            self.space.transition =
                Some((Animation::new(Instant::now(), self.animations.space), true));
            self.space_focus(None);
        }
        if self.detached() {
            return self.animate_space();
        }
        self.notice = Some((
            Instant::now(),
            if entering { "Space" } else { "Multiplexer" },
        ));
        if self.animations.space.is_zero() {
            return self.animate_space();
        }
        self.redraw_terminal()?;
        self.request_redraw();
        Ok(())
    }

    /// Finish an in-flight mode change through its normal focus and layout path.
    pub(in crate::compositor::state) fn finish_space_animations(&mut self) -> Result<()> {
        self.space.terminal_entrances.clear();
        self.space.exits.clear();
        let instant = Animation::new(Instant::now(), std::time::Duration::ZERO);
        if let Some((clock, _)) = &mut self.space.transition {
            *clock = instant;
        }
        if let Some(camera) = &mut self.space.camera_animation {
            camera.clock = instant;
        }
        self.animate_space()
    }

    pub(in crate::compositor::state) fn animate_space(&mut self) -> Result<()> {
        if self.space.transition.is_none()
            && (!self.space.terminal_entrances.is_empty() || !self.space.exits.is_empty())
        {
            let now = Instant::now();
            if self
                .space
                .last_entrance_frame
                .is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_millis(16))
            {
                self.space.last_entrance_frame = Some(now);
                self.space.exits.retain(|exit| exit.scale(now) > 0.0);
                self.space
                    .terminal_entrances
                    .retain(|_, clock| !clock.finished(now));
                self.update_space_placements(false)?;
                self.request_redraw();
            }
        } else if self.space.terminal_entrances.is_empty() {
            self.space.last_entrance_frame = None;
        }
        if let Some(animation) = self.space.camera_animation.take() {
            let old_position = (self.space.x.floor(), self.space.y.floor());
            let progress = if self.detached() {
                1.0
            } else {
                animation.clock.progress(Instant::now())
            };
            let t = progress * progress * (3.0 - 2.0 * progress);
            let lerp = |a: f64, b: f64| a + (b - a) * t;
            let size = if progress >= 1.0 {
                animation.to_font
            } else if animation.from_font == animation.to_font {
                animation.from_font
            } else {
                // Limit font rasterization to a small set of reusable zoom levels.
                let zoom_t = (t * 8.0).round() / 8.0;
                if zoom_t == 0.0 {
                    animation.from_font
                } else if zoom_t == 1.0 {
                    animation.to_font
                } else {
                    let size = f64::from(animation.from_font)
                        + f64::from(animation.to_font - animation.from_font) * zoom_t;
                    (size * 2.0).round() as f32 / 2.0
                }
            };
            let font_changed = self
                .terminal_renderer
                .as_mut()
                .context("renderer unavailable")?
                .set_space_font_size(size)?;
            let (cols, rows) = self.terminal_size();
            self.space.x =
                lerp(animation.from_center.0, animation.to_center.0) - f64::from(cols) / 2.0;
            self.space.y =
                lerp(animation.from_center.1, animation.to_center.1) - f64::from(rows) / 2.0;
            let finished = progress >= 1.0;
            if !finished {
                self.space.camera_animation = Some(animation);
            }
            if finished
                || font_changed
                || old_position != (self.space.x.floor(), self.space.y.floor())
            {
                self.update_space_placements(false)?;
                self.request_redraw();
            }
        }
        if let Some((clock, exiting)) = self.space.transition {
            let finished = self.detached() || clock.finished(Instant::now());
            if finished {
                self.space.transition = None;
                if exiting {
                    self.space.layout_dirty = false;
                    self.space.visible = false;
                    self.terminal_renderer
                        .as_mut()
                        .unwrap()
                        .set_font_size(self.space.mux_font_size)?;
                    // A click on empty space clears selection. Restore the active
                    // pane's current window, respecting any shell reveal since entry.
                    let focus = match self.space.exit_focus.take() {
                        Some(Target::App(surface))
                            if self.window_pane_id(&surface).is_some_and(|id| {
                                !self.terminal_visible_panes.contains(&id)
                                    && self
                                        .multiplexer
                                        .as_ref()
                                        .is_some_and(|mux| mux.active_pane_id() == id)
                            }) =>
                        {
                            Some(surface)
                        }
                        _ => self.focused_window_for_active_pane(),
                    };
                    self.set_app_focus(focus);
                    self.resize_terminal()?;
                    self.request_redraw();
                    return Ok(());
                }
                if self.space.layout_dirty {
                    self.sync_space_layout();
                }
            }
            self.update_space_placements(finished)?;
            self.request_redraw();
        }
        Ok(())
    }
}
