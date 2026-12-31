//! The scratchpad's world coordinates and interaction state.

use super::{Animation, State};
use crate::multiplexer::{Multiplexer, PaneId};
use anyhow::{Context, Result};
use ratatui::layout::Rect;
use rustc_hash::FxHashMap;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use std::time::Instant;

mod camera;
mod layout;
pub(in crate::compositor) mod links;
mod snapshot;
mod view;

/// Add space at each split without changing the size of the terminal screens.
fn spaced_tabs(mux: &Multiplexer, area: Rect) -> Vec<(usize, Vec<(PaneId, Rect)>)> {
    mux.space_tabs(area)
        .into_iter()
        .map(|(tab, mut panes)| {
            if imported_layout(mux, &mut panes) {
                return (tab, panes);
            }
            let mut xs: Vec<_> = panes
                .iter()
                .map(|(_, rect)| rect.x)
                .filter(|x| *x > 0)
                .collect();
            let mut ys: Vec<_> = panes
                .iter()
                .map(|(_, rect)| rect.y)
                .filter(|y| *y > 0)
                .collect();
            xs.sort_unstable();
            xs.dedup();
            ys.sort_unstable();
            ys.dedup();
            let panes = panes
                .into_iter()
                .map(|(id, mut rect)| {
                    rect.x = rect.x.saturating_add(
                        (xs.partition_point(|x| *x <= rect.x) as u16).saturating_mul(6),
                    );
                    rect.y = rect.y.saturating_add(
                        (ys.partition_point(|y| *y <= rect.y) as u16).saturating_mul(3),
                    );
                    (id, rect)
                })
                .collect();
            (tab, panes)
        })
        .collect()
}

/// Keep relative positions inside a remote tab. Mixed tabs use local tiling,
/// and manually moved items still override this initial placement.
fn imported_layout(mux: &Multiplexer, panes: &mut [(PaneId, Rect)]) -> bool {
    let Some(source) = panes.first().and_then(|(id, _)| mux.pane(*id)?.remote()) else {
        return false;
    };
    let mut origin = (i32::MAX, i32::MAX);
    let mut positions = Vec::with_capacity(panes.len());
    for &(id, _) in panes.iter() {
        let Some(a) = mux
            .pane(id)
            .and_then(|p| p.remote())
            .filter(|r| r.key == source.key)
            .and_then(|r| r.space)
        else {
            return false;
        };
        if a.width == 0
            || a.height == 0
            || u32::from(a.width) * u32::from(a.height) > ratspace_component::protocol::MAX_CELLS
        {
            return false;
        }
        positions.push(a);
        origin.0 = origin.0.min(a.x);
        origin.1 = origin.1.min(a.y);
    }
    for ((_, rect), a) in panes.iter_mut().zip(positions) {
        *rect = Rect::new(
            a.x.saturating_sub(origin.0).min(65535) as u16,
            a.y.saturating_sub(origin.1).min(65535) as u16,
            a.width,
            a.height,
        );
    }
    true
}

/// Place equally sized tab groups in a compact grid, centering the last row.
fn tab_grid_position(
    index: usize,
    count: usize,
    columns: usize,
    stride_x: f64,
    stride_y: f64,
) -> (f64, f64) {
    let row = index / columns;
    let column = index % columns;
    let row_count = (count - row * columns).min(columns);
    let inset = (columns - row_count) as f64 * stride_x / 2.0;
    (inset + column as f64 * stride_x, row as f64 * stride_y)
}

pub(in crate::compositor) const WIDTH: u16 = 64;
pub(in crate::compositor) const HEIGHT: u16 = 20;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::compositor) enum Target {
    Terminal(PaneId),
    App(WlSurface),
}

pub(in crate::compositor) struct SpaceItem {
    pub(in crate::compositor) target: Target,
    pub(in crate::compositor) x: f64,
    pub(in crate::compositor) y: f64,
    pub(in crate::compositor) width: u16,
    pub(in crate::compositor) height: u16,
    pub(in crate::compositor) from: (f64, f64, u16, u16),
    pub(in crate::compositor) moved: bool,
}

pub(in crate::compositor) enum Drag {
    Snapshot {
        panes: Vec<PaneId>,
        start: (f64, f64),
        offset: (f64, f64),
    },
    Pan {
        button: u32,
    },
    Item {
        target: Target,
        changed: bool,
    },
    Resize {
        button: u32,
        target: Target,
        start: (f64, f64),
        original: (u16, u16),
    },
}

pub(super) struct CameraAnimation {
    clock: Animation,
    from_center: (f64, f64),
    to_center: (f64, f64),
    from_font: f32,
    to_font: f32,
}

#[derive(Default)]
pub(in crate::compositor) struct Space {
    pub(super) snapshots: Option<super::workflows::selection::Selection>,
    pub(in crate::compositor) frames: Vec<crate::session::store::SnapshotFrame>,
    pub(in crate::compositor) handle: Option<links::Hover>,
    pub(in crate::compositor) wire: Option<links::Wire>,
    pub(in crate::compositor) items: Vec<SpaceItem>,
    saved: FxHashMap<PaneId, (f64, f64, u16, u16)>,
    saved_layout: Vec<(usize, Vec<(PaneId, ratatui::layout::Rect)>)>,
    pub(in crate::compositor) visible: bool,
    pub(in crate::compositor) transition: Option<(Animation, bool)>,
    pub(super) layout_dirty: bool,
    pub(super) pending_split: Option<(PaneId, PaneId)>,
    pub(super) camera_animation: Option<CameraAnimation>,
    pub(in crate::compositor) exits: Vec<super::super::renderer::PaneExit>,
    pub(super) terminal_entrances: FxHashMap<PaneId, Animation>,
    pub(super) last_entrance_frame: Option<Instant>,
    pub(in crate::compositor) star_tick: u8,
    pub(super) last_star_update: Option<Instant>,
    resize_anchor: Option<camera::ResizeAnchor>,
    saved_camera: Option<((f64, f64), f32)>,
    before_fullscreen: Option<((f64, f64), f32)>,
    pub(in crate::compositor) mux_font_size: f32,
    /// The world grid stays fixed even when changing all fonts in Space.
    entry_font_size: f32,
    pub(in crate::compositor) exit_focus: Option<Target>,
    pub(in crate::compositor) layout_size: (u16, u16),
    pub(in crate::compositor) x: f64,
    pub(in crate::compositor) y: f64,
    pub(in crate::compositor) focus: Option<Target>,
    pub(in crate::compositor) selected: Option<Target>,
    pub(in crate::compositor) drag: Option<Drag>,
    pub(in crate::compositor) last_blank_click: Option<(Instant, (f64, f64))>,
    pub(in crate::compositor) pointer_to_app: rustc_hash::FxHashSet<u32>,
    pub(super) pending_zoom: f32,
    pub(super) pinch_scale: Option<f64>,
    pub(super) pinch_remainder: f64,
    pub(super) wheel_zoom_remainder: f64,
    pub(super) zoom_anchor: (f64, f64),
    pub(super) last_zoom_frame: Option<Instant>,
}

impl Space {
    pub(in crate::compositor) fn text_scale(&self) -> f32 {
        if self.visible && self.entry_font_size > 0.0 {
            self.mux_font_size / self.entry_font_size
        } else {
            1.0
        }
    }

    pub(super) fn resizing_app(&self) -> Option<&WlSurface> {
        match &self.drag {
            Some(Drag::Resize {
                target: Target::App(surface),
                ..
            }) => Some(surface),
            _ => None,
        }
    }

    pub(super) fn inherit_window(&mut self, shell: PaneId, child: PaneId) {
        self.forget(&Target::Terminal(shell));
        if let Some(item) = self
            .items
            .iter_mut()
            .find(|i| i.target == Target::Terminal(child))
        {
            item.target = Target::Terminal(shell);
            item.moved = true;
        }
        if let Some(position) = self.saved.remove(&child) {
            self.saved.insert(shell, position);
        }
        for frame in &mut self.frames {
            for id in &mut frame.panes {
                if *id == child {
                    *id = shell;
                }
            }
        }
    }

    pub(super) fn forget(&mut self, target: &Target) {
        self.items.retain(|item| &item.target != target);
        if let Target::Terminal(id) = target {
            self.saved.remove(id);
            if let Some(super::workflows::selection::Selection::Name(editor)) = &self.snapshots
                && editor.workflow.pane_ids().any(|pane| pane == *id)
            {
                self.snapshots = None;
            }
            self.frames.retain_mut(|frame| {
                frame.panes.retain(|pane| pane != id);
                !frame.panes.is_empty()
            });
            self.terminal_entrances.remove(id);
        }
        if self.focus.as_ref() == Some(target) {
            self.focus = None;
        }
        if self.selected.as_ref() == Some(target) {
            self.selected = None;
        }
        if matches!(&self.drag, Some(Drag::Item { target: dragged, .. } | Drag::Resize { target: dragged, .. }) if dragged == target)
        {
            self.drag = None;
        }
        if self.exit_focus.as_ref() == Some(target) {
            self.exit_focus = None;
        }
    }

    pub(in crate::compositor) fn geometry(&self, item: &SpaceItem) -> (f64, f64, u16, u16) {
        self.geometry_at(item, Instant::now())
    }

    pub(in crate::compositor) fn geometry_at(
        &self,
        item: &SpaceItem,
        now: Instant,
    ) -> (f64, f64, u16, u16) {
        let Some((clock, _)) = self.transition else {
            if let Target::Terminal(id) = item.target
                && let Some(entrance) = self.terminal_entrances.get(&id)
            {
                let progress = entrance.progress(now);
                let eased = 1.0 - (1.0 - progress).powi(3);
                let scale = 0.1 + 0.9 * eased;
                let width = (f64::from(item.width) * scale).round().max(1.0) as u16;
                let height = (f64::from(item.height) * scale).round().max(1.0) as u16;
                return (item.x, item.y, width, height);
            }
            return (item.x, item.y, item.width, item.height);
        };
        let t = clock.progress(now);
        let t = t * t * (3.0 - 2.0 * t);
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        (
            lerp(item.from.0, item.x),
            lerp(item.from.1, item.y),
            lerp(f64::from(item.from.2), f64::from(item.width))
                .round()
                .max(1.0) as u16,
            lerp(f64::from(item.from.3), f64::from(item.height))
                .round()
                .max(1.0) as u16,
        )
    }

    pub(in crate::compositor) fn item(&self, target: &Target) -> Option<&SpaceItem> {
        self.items.iter().find(|item| &item.target == target)
    }

    pub(in crate::compositor) fn at(
        &self,
        x: f64,
        y: f64,
        windows: &[(WlSurface, PaneId)],
        terminal_visible_panes: &std::collections::HashSet<PaneId>,
    ) -> Option<Target> {
        self.items
            .iter()
            .rev()
            .find(|item| {
                if let Target::Terminal(id) = item.target
                    && !terminal_visible_panes.contains(&id)
                    && windows.iter().any(|(_, pane)| *pane == id)
                {
                    return false;
                }
                if let Target::App(surface) = &item.target
                    && windows
                        .iter()
                        .find(|(window, _)| window == surface)
                        .is_some_and(|(_, pane)| terminal_visible_panes.contains(pane))
                {
                    return false;
                }
                let (left, top, width, height) = self.geometry(item);
                x >= left.floor()
                    && y >= top.floor()
                    && x < left.floor() + f64::from(width)
                    && y < top.floor() + f64::from(height)
            })
            .map(|item| item.target.clone())
    }
}

impl State {
    pub(super) fn sync_space_resize(
        &mut self,
        target: &Target,
        original: (u16, u16),
        size: (u16, u16),
    ) {
        use crate::multiplexer::SplitAxis;
        let pane = match target {
            Target::Terminal(id) => Some(*id),
            Target::App(surface) => self.window_pane_id(surface),
        };
        let Some(pane) = pane else { return };
        let (cols, rows) = self.space.layout_size;
        let area = ratatui::layout::Rect::new(0, 0, cols, rows);
        if let Some(mux) = &mut self.multiplexer {
            for (axis, delta) in [
                (
                    SplitAxis::LeftRight,
                    i32::from(size.0) - i32::from(original.0),
                ),
                (
                    SplitAxis::TopBottom,
                    i32::from(size.1) - i32::from(original.1),
                ),
            ] {
                let delta = delta.clamp(i32::from(i16::MIN) + 1, i32::from(i16::MAX)) as i16;
                if delta != 0 && !mux.resize_pane(pane, axis, 1, delta, area) {
                    mux.resize_pane(pane, axis, -1, -delta, area);
                }
            }
        }
    }

    /// Keep a pane's shell and all its app surfaces together during a drag or nudge.
    pub(super) fn move_space_item(&mut self, target: &Target, (dx, dy): (f64, f64)) -> bool {
        let pane = match target {
            Target::Terminal(id) => Some(*id),
            Target::App(surface) => self.window_pane_id(surface),
        };
        let Some(pane) = pane else { return false };
        self.move_space_panes(&[pane], (dx, dy))
    }

    /// Snapshot membership is sorted. Move app surfaces along with their
    /// terminal without running the single-pane tab reassignment on drop.
    pub(super) fn move_space_panes(&mut self, panes: &[PaneId], (dx, dy): (f64, f64)) -> bool {
        let mut changed = false;
        for item in &mut self.space.items {
            let belongs = match &item.target {
                Target::Terminal(id) => panes.binary_search(id).is_ok(),
                Target::App(surface) => self
                    .window_panes
                    .iter()
                    .any(|(s, id)| s == surface && panes.binary_search(id).is_ok()),
            };
            if belongs {
                let before = (item.x.floor(), item.y.floor());
                item.x += dx;
                item.y += dy;
                item.moved = true;
                changed |= before != (item.x.floor(), item.y.floor());
            }
        }
        changed
    }

    pub(super) fn resize_space_item(&mut self, target: &Target, width: u16, height: u16) -> bool {
        let pane = match target {
            Target::Terminal(id) => Some(*id),
            Target::App(surface) => self.window_pane_id(surface),
        };
        let mut changed = false;
        for item in &mut self.space.items {
            let belongs = match &item.target {
                Target::Terminal(id) => Some(*id) == pane,
                Target::App(surface) => self
                    .window_panes
                    .iter()
                    .any(|(s, id)| s == surface && Some(*id) == pane),
            };
            if belongs {
                changed |= item.width != width || item.height != height;
                item.width = width;
                item.height = height;
                item.moved = true;
            }
        }
        changed
    }

    /// Whether a pane's terminal can affect the current space frame.
    pub(super) fn space_terminal_visible(&self, pane: PaneId) -> bool {
        if self.space.transition.is_some() {
            return true;
        }
        !self.app_covers_terminal(pane) && self.space_pane_in_view(pane)
    }

    pub(super) fn space_pane_in_view(&self, pane: PaneId) -> bool {
        let Some(item) = self.space.item(&Target::Terminal(pane)) else {
            return false;
        };
        let (x, y, width, height) = self.space.geometry(item);
        let (cols, rows) = self.terminal_size();
        let (left, top) = (self.space.x.floor(), self.space.y.floor());
        x.floor() < left + f64::from(cols)
            && y.floor() < top + f64::from(rows)
            && x.floor() + f64::from(width) > left
            && y.floor() + f64::from(height) > top
    }

    /// Ease accumulated zoom input in small steps without rendering every input event.
    pub(super) fn update_space_zoom(&mut self) -> Result<()> {
        let now = Instant::now();
        let ready = self
            .space
            .last_zoom_frame
            .is_none_or(|last| now.duration_since(last) >= std::time::Duration::from_millis(16));
        if ready && self.space.pending_zoom != 0.0 {
            let amount = self.space.pending_zoom.clamp(-1.5, 1.5);
            self.space.pending_zoom -= amount;
            let anchor = self.space.zoom_anchor;
            let before = self.space_point(anchor);
            let changed = self
                .terminal_renderer
                .as_mut()
                .context("terminal renderer not initialized")?
                .adjust_space_font_size(amount)?;
            if changed {
                self.space.resize_anchor = None;
                let after = self.space_point(anchor);
                self.space.x += before.0 - after.0;
                self.space.y += before.1 - after.1;
                self.update_space_placements(false)?;
                self.request_redraw();
            } else {
                // Stop consuming input once the renderer reaches a zoom limit.
                self.space.pending_zoom = 0.0;
            }
            self.space.last_zoom_frame = Some(now);
        }
        Ok(())
    }

    /// Configure clients in the original workspace grid. Only pane and output
    /// resizes affect the viewport an app sees, regardless of camera zoom.
    pub(super) fn space_app_size(
        &self,
        surface: &WlSurface,
    ) -> Option<smithay::utils::Size<i32, smithay::utils::Logical>> {
        let item = self.space.item(&Target::App(surface.clone()))?;
        let output = self.desktop.output_geometry(self.output.as_ref()?)?.size;
        let (cols, rows) = self.space.layout_size;
        let extent = |cells: u16, total: u16, pixels: i32| {
            (f64::from(cells) * f64::from(pixels) / f64::from(total.max(1)))
                .round()
                .max(1.0) as i32
        };
        Some(
            (
                extent(item.width, cols, output.w),
                extent(item.height, rows, output.h),
            )
                .into(),
        )
    }

    /// Project the client surface into the current camera for drawing and hit testing.
    pub(super) fn space_app_bounds(
        &self,
        surface: &WlSurface,
    ) -> Option<(
        (i32, i32),
        smithay::utils::Size<i32, smithay::utils::Logical>,
    )> {
        let item = self.space.item(&Target::App(surface.clone()))?;
        let (item_x, item_y, item_width, item_height) = self.space.geometry(item);
        let (cw, ch) = self.space_cell_size()?;
        let x = (item_x.floor() - self.space.x.floor()) * cw;
        let y = (item_y.floor() - self.space.y.floor()) * ch;
        Some((
            (x.round() as i32, y.round() as i32),
            (
                (f64::from(item_width) * cw).round() as i32,
                (f64::from(item_height) * ch).round() as i32,
            )
                .into(),
        ))
    }

    /// Raise a pane and its associated app surfaces together.
    pub(super) fn raise_space_pane(&mut self, target: &Target) {
        let pane = match target {
            Target::Terminal(id) => Some(*id),
            Target::App(surface) => self.window_pane_id(surface),
        };
        let Some(pane) = pane else { return };
        let mut behind = Vec::with_capacity(self.space.items.len());
        let mut raised = Vec::new();
        for item in self.space.items.drain(..) {
            let belongs = match &item.target {
                Target::Terminal(id) => *id == pane,
                Target::App(surface) => self
                    .window_panes
                    .iter()
                    .any(|(s, id)| s == surface && *id == pane),
            };
            if belongs {
                raised.push(item);
            } else {
                behind.push(item);
            }
        }
        behind.extend(raised);
        self.space.items = behind;
    }

    pub(super) fn space_focus(&mut self, target: Option<Target>) {
        self.pending_hover = None;
        self.shell_key_repeat = None;
        self.space.focus = target.clone();
        match target {
            Some(Target::Terminal(id)) => {
                if let Some(mux) = &mut self.multiplexer {
                    mux.select_pane_anywhere(id);
                }
                self.set_app_focus(None);
            }
            Some(Target::App(surface)) => {
                if let Some(id) = self.window_pane_id(&surface)
                    && let Some(mux) = &mut self.multiplexer
                {
                    mux.select_pane_anywhere(id);
                }
                self.set_app_focus(Some(surface));
            }
            None => self.set_app_focus(None),
        }
    }

    /// Return cell dimensions in output logical coordinates.
    pub(super) fn space_cell_size(&self) -> Option<(f64, f64)> {
        let size = self.desktop.output_geometry(self.output.as_ref()?)?.size;
        let (width, height) = self.terminal_renderer.as_ref()?.cell_pixel_size();
        Some((
            width as f64 * f64::from(size.w.max(1)) / f64::from(self.output_size.0.max(1)),
            height as f64 * f64::from(size.h.max(1)) / f64::from(self.output_size.1.max(1)),
        ))
    }

    /// Convert logical pixels to space cells. Fractional pan is retained.
    pub(super) fn space_point(&self, location: (f64, f64)) -> (f64, f64) {
        let (width, height) = self.space_cell_size().unwrap_or((1.0, 1.0));
        (
            self.space.x.floor() + location.0 / width,
            self.space.y.floor() + location.1 / height,
        )
    }
}
