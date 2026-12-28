//! Pane arrangement and transitions between layouts.

use anyhow::{Context, Result};
use ratatui::layout::Rect;
use smithay::backend::renderer::{
    ImportMem,
    element::{Kind, memory::MemoryRenderBufferRenderElement},
};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;

use super::{Animation, PaneTransition, State};
use crate::multiplexer::PaneId;
use std::time::Instant;

fn tab_offsets(width: i32, direction: isize, progress: f64) -> (i32, i32) {
    let t = progress.clamp(0.0, 1.0);
    let eased = t * t * (3.0 - 2.0 * t);
    let distance = width.max(0) * direction.signum() as i32;
    let outgoing = (-f64::from(distance) * eased).round() as i32;
    (outgoing, outgoing.saturating_add(distance))
}

impl State {
    pub(super) fn begin_window_fade(&mut self, surface: WlSurface, pane: PaneId, to: f32) {
        if self.detached() || self.animations.window.is_zero() {
            return;
        }
        let from = self
            .window_fade
            .as_ref()
            .filter(|animation| {
                animation.surface == surface && animation.space == self.space.visible
            })
            .map_or(1.0 - to, |animation| animation.amount());
        self.window_fade = Some(super::WindowFade {
            surface,
            pane,
            space: self.space.visible,
            clock: Animation::new(Instant::now(), self.animations.window),
            from,
            to,
        });
    }

    /// Captures current pane rectangles before a split, tab, or layout change.
    pub(super) fn begin_pane_animation(&mut self) {
        if self.detached() || self.space.visible || self.animations.pane.is_zero() {
            return;
        }
        self.pending_pane_geometry = Some(self.pane_arrangement().into_iter().collect());
    }

    /// Builds short eased rectangle transitions from the captured to target layout.
    pub(super) fn finish_pane_animation(&mut self) {
        if self.detached() || self.multiplexer.is_none() {
            return;
        }
        if self.space.visible || self.animations.pane.is_zero() {
            self.pending_pane_geometry = None;
            self.pane_animations.clear();
            return;
        }
        let (cols, rows) = self.terminal_size();
        let target = self.target_pane_arrangement();
        let old = self.pending_pane_geometry.take().unwrap_or_default();
        let center = Rect::new(cols / 2, rows / 2, 0, 0);
        let now = Instant::now();
        if self.last_pane_animation_frame.is_none() {
            self.last_pane_animation_frame = Some(now);
        }
        self.pane_animations = target
            .into_iter()
            .filter(|(id, to)| old.get(id) != Some(to))
            .map(|(id, to)| {
                (
                    id,
                    PaneTransition {
                        from: old.get(&id).copied().unwrap_or(center),
                        to,
                        clock: Animation::new(now, self.animations.pane),
                    },
                )
            })
            .collect();
    }

    /// Capture the outgoing workspace before changing tabs.
    pub(super) fn capture_tab_transition(&mut self) {
        self.floating_exit = None;
        self.tab_transition =
            if self.detached() || self.space.visible || self.animations.tab.is_zero() {
                None
            } else {
                self.terminal_renderer
                    .as_ref()
                    .map(|renderer| super::TabTransition {
                        clock: Animation::new(Instant::now(), self.animations.tab),
                        direction: 1,
                        pixels: renderer.snapshot(),
                        font_layers: renderer.font_layers().to_vec(),
                        cell_pixels: renderer.cell_pixel_size(),
                        source_size: self.terminal_source_size(),
                        windows: self
                            .window_panes
                            .iter()
                            .filter(|(_, id)| !self.terminal_visible_panes.contains(id))
                            .filter_map(|(surface, id)| {
                                self.pane_bounds(*id).map(|bounds| {
                                    let floating = self
                                        .multiplexer
                                        .as_ref()
                                        .is_some_and(|mux| mux.pane_is_floating(*id));
                                    (surface.clone(), bounds, floating)
                                })
                            })
                            .collect(),
                    })
            };
    }

    /// Slide both workspaces together without changing their pane geometry.
    pub(super) fn finish_tab_animation(&mut self, direction: isize) {
        self.pending_pane_geometry = None;
        self.pane_animations.clear();
        let now = Instant::now();
        if let Some(transition) = &mut self.tab_transition {
            transition.clock = Animation::new(now, self.animations.tab);
            transition.direction = direction.signum();
            self.last_pane_animation_frame = Some(now);
        }
    }

    /// Returns the outgoing image and horizontal physical-pixel offsets.
    pub(crate) fn tab_transition(
        &self,
    ) -> Option<(
        &smithay::backend::renderer::element::memory::MemoryRenderBuffer,
        (f64, f64),
        i32,
        i32,
    )> {
        let animation = self.tab_transition.as_ref()?;
        let progress = animation.clock.progress(Instant::now());
        let (outgoing, incoming) = tab_offsets(self.output_size.0, animation.direction, progress);
        Some((&animation.pixels, animation.source_size, outgoing, incoming))
    }

    /// Project local grids through the same transform as the shared desktop image.
    pub(crate) fn render_font_layers<R: ImportMem>(
        &self,
        renderer: &mut R,
        offset: i32,
        previous: bool,
    ) -> Result<Vec<MemoryRenderBufferRenderElement<R>>>
    where
        R::TextureId: Clone + Send + 'static,
        R::Error: std::error::Error + Send + Sync + 'static,
    {
        let Some(grid) = &self.terminal_renderer else {
            return Ok(Vec::new());
        };
        let (layers, cell, source) = if previous && let Some(tab) = &self.tab_transition {
            (tab.font_layers.as_slice(), tab.cell_pixels, tab.source_size)
        } else {
            (
                grid.font_layers(),
                grid.cell_pixel_size(),
                self.terminal_source_size(),
            )
        };
        if layers.is_empty() {
            return Ok(Vec::new());
        }
        let output = self.output.as_ref().context("output unavailable")?;
        let size = self
            .output_geometry_size(output)
            .context("output not mapped")?;
        let scale = output.current_scale().fractional_scale();
        let x =
            |n: i32| (f64::from(n) * cell.0 as f64 * f64::from(size.w) / source.0).round() as i32;
        let y =
            |n: i32| (f64::from(n) * cell.1 as f64 * f64::from(size.h) / source.1).round() as i32;
        let mut elements = Vec::with_capacity(layers.len());
        for layer in layers {
            let rect = layer.bounds;
            let left = x(rect.loc.x);
            let top = y(rect.loc.y);
            let width = x(rect.loc.x + rect.size.w) - left;
            let height = y(rect.loc.y + rect.size.h) - top;
            if width <= 0 || height <= 0 {
                continue;
            }
            elements.push(
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    (
                        f64::from(left) * scale + f64::from(offset),
                        f64::from(top) * scale,
                    ),
                    &layer.pixels,
                    None,
                    Some(layer.source),
                    Some((width, height).into()),
                    Kind::Unspecified,
                )
                .context("upload pane text")?,
            );
        }
        Ok(elements)
    }

    /// Advances pane animation frames and redraws while a transition is active.
    pub(in crate::compositor) fn animate_panes(&mut self) -> Result<()> {
        if self.pane_animations.is_empty()
            && self.floating_exit.is_none()
            && self.tab_transition.is_none()
            && self.window_fade.is_none()
        {
            self.last_pane_animation_frame = None;
            return Ok(());
        }
        let now = Instant::now();
        let frame_interval = std::time::Duration::from_millis(16);
        if self
            .last_pane_animation_frame
            .is_some_and(|last| now.duration_since(last) < frame_interval)
        {
            return Ok(());
        }
        self.last_pane_animation_frame = Some(now);
        if self
            .floating_exit
            .as_ref()
            .is_some_and(|exit| exit.clock.finished(now))
        {
            self.floating_exit = None;
        }
        let window_fade_finished = self.window_fade.as_ref().is_some_and(|animation| {
            animation.clock.finished(now)
                || animation.space != self.space.visible
                || if animation.space {
                    match &self.space.focus {
                        Some(super::space::Target::Terminal(pane)) => {
                            animation.to == 0.0 || *pane != animation.pane
                        }
                        Some(super::space::Target::App(surface)) => {
                            animation.to == 1.0 || *surface != animation.surface
                        }
                        None => true,
                    }
                } else if animation.to == 1.0 {
                    self.app_focus.is_some()
                        || !self.terminal_visible_panes.contains(&animation.pane)
                } else {
                    self.app_focus
                        .as_ref()
                        .is_none_or(|surface| self.app_root_surface(surface) != animation.surface)
                }
                || self
                    .multiplexer
                    .as_ref()
                    .is_none_or(|mux| mux.active_pane_id() != animation.pane)
                || !self
                    .window_panes
                    .iter()
                    .any(|(surface, _)| *surface == animation.surface)
        });
        if window_fade_finished {
            self.window_fade = None;
            self.redraw_terminal()?;
        }
        let had_pane_animation = !self.pane_animations.is_empty();
        if !self.pane_animations.is_empty()
            && self
                .pane_animations
                .values()
                .all(|animation| animation.clock.finished(now))
        {
            self.pane_animations.clear();
        }
        if self
            .tab_transition
            .as_ref()
            .is_some_and(|animation| animation.clock.finished(now))
        {
            self.tab_transition = None;
        }
        if had_pane_animation {
            self.redraw_terminal()?;
        }
        self.request_redraw();
        Ok(())
    }

    pub(super) fn floating_panes_above(&self, pane: PaneId) -> Vec<PaneId> {
        let Some(multiplexer) = &self.multiplexer else {
            return Vec::new();
        };
        self.pane_arrangement()
            .into_iter()
            .map(|(id, _)| id)
            .skip_while(|id| *id != pane)
            .skip(1)
            .filter(|id| multiplexer.pane_is_floating(*id))
            .collect()
    }

    pub(super) fn pane_arrangement(&self) -> Vec<(PaneId, Rect)> {
        if self.multiplexer.is_none() {
            return Vec::new();
        }
        let targets = self.target_pane_arrangement();
        if self.pane_animations.is_empty() {
            return targets;
        }
        let now = Instant::now();
        targets
            .into_iter()
            .map(|(id, target)| {
                let Some(animation) = self.pane_animations.get(&id) else {
                    return (id, target);
                };
                let t = animation.clock.progress(now) as f32;
                let eased = 1.0 - (1.0 - t).powi(3);
                let lerp = |from: u16, to: u16| {
                    (f32::from(from) + (f32::from(to) - f32::from(from)) * eased)
                        .round()
                        .max(0.0) as u16
                };
                (
                    id,
                    Rect::new(
                        lerp(animation.from.x, animation.to.x),
                        lerp(animation.from.y, animation.to.y),
                        lerp(animation.from.width, animation.to.width),
                        lerp(animation.from.height, animation.to.height),
                    ),
                )
            })
            .collect()
    }

    fn target_pane_arrangement(&self) -> Vec<(PaneId, Rect)> {
        let Some(multiplexer) = &self.multiplexer else {
            return Vec::new();
        };
        let (cols, rows) = self.terminal_size();
        let mut arrangement = multiplexer.arrange(Rect::new(0, 0, cols, rows));
        if let Some(source) = self.dragged_pane {
            if multiplexer.pane_is_floating(source) {
                if let Some(preview) = self.drag_preview_area
                    && let Some((_, area)) =
                        arrangement.iter_mut().find(|(pane, _)| *pane == source)
                {
                    area.x = preview.x;
                    area.y = preview.y;
                }
            } else if let Some(target) = self.drag_target_pane
                && source != target
            {
                let source_area = arrangement
                    .iter()
                    .find(|(pane, _)| *pane == source)
                    .map(|(_, area)| *area);
                let target_area = arrangement
                    .iter()
                    .find(|(pane, _)| *pane == target)
                    .map(|(_, area)| *area);
                if let (Some(source_area), Some(target_area)) = (source_area, target_area) {
                    if let Some((_, area)) =
                        arrangement.iter_mut().find(|(pane, _)| *pane == source)
                    {
                        *area = target_area;
                    }
                    if let Some((_, area)) =
                        arrangement.iter_mut().find(|(pane, _)| *pane == target)
                    {
                        *area = source_area;
                    }
                }
            }
        }
        arrangement
    }
}

#[cfg(test)]
mod tests {
    use super::tab_offsets;

    #[test]
    fn tab_slides_remain_adjacent_in_both_directions() {
        for direction in [-1, 1] {
            assert_eq!(
                tab_offsets(101, direction, 0.0),
                (0, 101 * direction as i32)
            );
            assert_eq!(
                tab_offsets(101, direction, 1.0),
                (-101 * direction as i32, 0)
            );
            for step in 0..=100 {
                let (outgoing, incoming) = tab_offsets(101, direction, f64::from(step) / 100.0);
                assert_eq!(incoming - outgoing, 101 * direction as i32);
            }
        }
    }
}
