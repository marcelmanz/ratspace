//! Space camera positioning, zoom, and overview controls.

use anyhow::{Context, Result};
use std::time::{Duration, Instant};

use super::super::{Animation, State};
use super::{CameraAnimation, Target};

impl State {
    pub(in crate::compositor::state) fn control_space_camera(
        &mut self,
        action: crate::multiplexer::MultiplexerAction,
    ) -> Result<()> {
        use crate::multiplexer::MultiplexerAction::*;
        self.cancel_space_camera();
        match action {
            PanLeft => self.space.x -= 8.0,
            PanRight => self.space.x += 8.0,
            PanUp => self.space.y -= 4.0,
            PanDown => self.space.y += 4.0,
            ZoomIn | ZoomOut => {
                let size = self
                    .output
                    .as_ref()
                    .and_then(|output| self.desktop.output_geometry(output))
                    .map(|geometry| geometry.size);
                self.space.zoom_anchor = size.map_or(
                    (
                        f64::from(self.output_size.0) / 2.0,
                        f64::from(self.output_size.1) / 2.0,
                    ),
                    |size| (f64::from(size.w) / 2.0, f64::from(size.h) / 2.0),
                );
                self.space.pending_zoom += if action == ZoomIn { 1.5 } else { -1.5 };
                self.space.last_zoom_input = Some(Instant::now());
                return Ok(());
            }
            _ => return Ok(()),
        }
        self.update_space_placements(false)?;
        self.request_redraw();
        Ok(())
    }
    /// Choose a modest zoom around the active pane and its tab.
    pub(super) fn space_default_font(
        &mut self,
        bounds: (f64, f64, f64, f64),
        pane: (f64, f64, f64, f64),
        font: f32,
    ) -> Result<f32> {
        let x = (pane.0 + pane.2) / 2.0;
        let y = (pane.1 + pane.3) / 2.0;
        let width = (x - bounds.0).max(bounds.2 - x);
        let height = (y - bounds.1).max(bounds.3 - y);
        Ok(self
            .fit_space_bounds((x - width, y - height, x + width, y + height), font * 0.85)?
            .max(font * 0.75))
    }

    pub(in crate::compositor::state) fn reset_space_camera(&mut self, fit_tab: bool) -> Result<()> {
        if self.space.transition.is_some() {
            return Ok(());
        }
        self.space.before_fullscreen = None;
        let Some(mux) = self.multiplexer.as_ref() else {
            return Ok(());
        };
        let Some(bounds) = self.space_bounds(Some(mux.active_tab_index())) else {
            return Ok(());
        };
        let pane = self
            .space
            .item(&Target::Terminal(mux.active_pane_id()))
            .map_or(bounds, |item| {
                (
                    item.x,
                    item.y,
                    item.x + f64::from(item.width),
                    item.y + f64::from(item.height),
                )
            });
        let old_font = self
            .terminal_renderer
            .as_ref()
            .context("renderer unavailable")?
            .font_size();
        let (target, font) = if fit_tab {
            (
                bounds,
                self.fit_space_bounds(bounds, self.space.mux_font_size)?,
            )
        } else {
            (
                pane,
                self.space_default_font(bounds, pane, self.space.mux_font_size)?,
            )
        };
        self.terminal_renderer
            .as_mut()
            .unwrap()
            .set_space_font_size(old_font)?;
        self.space.pending_zoom = 0.0;
        self.space.app_resize_deferred = false;
        self.animate_space_camera(target, font, self.animations.camera);
        Ok(())
    }

    pub(in crate::compositor::state) fn toggle_space_fullscreen(&mut self) -> Result<()> {
        if self.space.transition.is_some() {
            return Ok(());
        }
        self.space.pending_zoom = 0.0;
        self.space.app_resize_deferred = false;
        if let Some((center, font)) = self.space.before_fullscreen.take() {
            self.animate_space_camera(
                (center.0, center.1, center.0, center.1),
                font,
                self.animations.camera,
            );
            return Ok(());
        }
        let Some(bounds) = self.space_bounds(None) else {
            return Ok(());
        };
        let (cols, rows) = self.terminal_size();
        let center = (
            self.space.x + f64::from(cols) / 2.0,
            self.space.y + f64::from(rows) / 2.0,
        );
        let current_font = self
            .terminal_renderer
            .as_ref()
            .context("renderer unavailable")?
            .font_size();
        let font = self.fit_space_bounds(bounds, self.space.mux_font_size)?;
        self.terminal_renderer
            .as_mut()
            .unwrap()
            .set_space_font_size(current_font)?;
        self.space.before_fullscreen = Some((center, current_font));
        self.animate_space_camera(bounds, font, self.animations.camera);
        Ok(())
    }

    /// Choose a font size that fits the bounds, allowing for rounded cell metrics.
    pub(super) fn fit_space_bounds(
        &mut self,
        bounds: (f64, f64, f64, f64),
        size: f32,
    ) -> Result<f32> {
        let renderer = self
            .terminal_renderer
            .as_mut()
            .context("renderer unavailable")?;
        renderer.set_space_font_size(size)?;
        let (cols, rows) = renderer.cell_size();
        let width = (bounds.2 - bounds.0 + 4.0).max(1.0);
        let height = (bounds.3 - bounds.1 + 4.0).max(1.0);
        let scale = (f64::from(cols) / width)
            .min(f64::from(rows) / height)
            .min(1.0);
        let mut target = if scale < 1.0 {
            (size * scale as f32 - 0.5).max(3.0)
        } else {
            size
        };
        renderer.set_space_font_size(target)?;
        loop {
            let (cols, rows) = renderer.cell_size();
            if (f64::from(cols) >= width && f64::from(rows) >= height) || target <= 3.0 {
                break;
            }
            target = (target - 0.5).max(3.0);
            renderer.set_space_font_size(target)?;
        }
        Ok(target)
    }

    pub(in crate::compositor::state) fn cancel_space_camera(&mut self) {
        if self.space.camera_animation.take().is_some() {
            self.space.app_resize_deferred = true;
            self.space.last_zoom_input = Some(Instant::now());
        }
    }

    fn space_bounds(&self, tab: Option<usize>) -> Option<(f64, f64, f64, f64)> {
        let mux = self.multiplexer.as_ref()?;
        self.space
            .items
            .iter()
            .filter_map(|item| {
                let Target::Terminal(id) = item.target else {
                    return None;
                };
                if tab.is_some_and(|tab| mux.tab_for_pane(id) != Some(tab)) {
                    return None;
                }
                Some((
                    item.x,
                    item.y,
                    item.x + f64::from(item.width),
                    item.y + f64::from(item.height),
                ))
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
    }

    fn animate_space_camera(
        &mut self,
        bounds: (f64, f64, f64, f64),
        font: f32,
        duration: Duration,
    ) {
        let (cols, rows) = self.terminal_size();
        let from_center = (
            self.space.x + f64::from(cols) / 2.0,
            self.space.y + f64::from(rows) / 2.0,
        );
        let to_center = ((bounds.0 + bounds.2) / 2.0, (bounds.1 + bounds.3) / 2.0);
        let from_font = self.terminal_renderer.as_ref().unwrap().font_size();
        self.space.camera_animation = Some(CameraAnimation {
            clock: Animation::new(Instant::now(), duration),
            from_center,
            to_center,
            from_font,
            to_font: font,
        });
        self.request_redraw();
    }

    /// Follow keyboard pane navigation.
    pub(in crate::compositor::state) fn follow_space_pane(&mut self) {
        let size = self.space.camera_animation.as_ref().map_or_else(
            || self.terminal_renderer.as_ref().unwrap().font_size(),
            |animation| animation.to_font,
        );
        self.center_space_pane(size);
    }

    fn center_space_pane(&mut self, size: f32) {
        let selected = self.space.selected.as_ref().or(self.space.focus.as_ref());
        let item = selected
            .and_then(|target| self.space.item(target))
            .or_else(|| {
                self.multiplexer
                    .as_ref()
                    .and_then(|mux| self.space.item(&Target::Terminal(mux.active_pane_id())))
            });
        if let Some(item) = item {
            let bounds = (
                item.x,
                item.y,
                item.x + f64::from(item.width),
                item.y + f64::from(item.height),
            );
            self.animate_space_camera(bounds, size, self.animations.camera);
        }
    }

    pub(in crate::compositor::state) fn pan_space_tab(&mut self) {
        if let Some(bounds) =
            self.space_bounds(self.multiplexer.as_ref().map(|mux| mux.active_tab_index()))
        {
            let font = self.terminal_renderer.as_ref().unwrap().font_size();
            self.animate_space_camera(bounds, font, self.animations.tab);
        }
    }
}
