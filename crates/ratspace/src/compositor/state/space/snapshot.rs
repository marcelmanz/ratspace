//! Only world coordinates survive a restart. Wayland surfaces and animations are transient.
use super::{State, Target, spaced_tabs};
use crate::session::store::{Placement, Space};
use anyhow::Result;
use ratatui::layout::Rect;
use rustc_hash::{FxHashMap, FxHashSet};

impl State {
    pub(in crate::compositor::state) fn save_space(&self, font: f32) -> Space {
        let space = &self.space;
        if !space.visible || matches!(space.transition, Some((_, true))) {
            // Apply the same invalidation as entering Space. Otherwise a split
            // made while tiled can overlap the last saved full-width terminal.
            let (cols, rows) = if space.visible {
                space.layout_size
            } else {
                self.terminal_size()
            };
            let mut valid = FxHashSet::default();
            if !space.saved.is_empty()
                && let Some(mux) = &self.multiplexer
            {
                for (index, panes) in spaced_tabs(mux.space_tabs(Rect::new(0, 0, cols, rows))) {
                    if space
                        .saved_layout
                        .get(index)
                        .is_some_and(|(tab, old)| *tab == index && *old == panes)
                    {
                        valid.extend(panes.into_iter().map(|(id, _)| id));
                    }
                }
            }
            let mut panes = space
                .saved
                .iter()
                .filter(|(id, _)| valid.contains(*id))
                .map(|(&id, &(x, y, w, h))| Placement {
                    id,
                    position: (x, y),
                    size: (w, h),
                })
                .collect::<Vec<_>>();
            panes.sort_unstable_by_key(|p| p.id);
            return Space {
                visible: false,
                grid_font: None,
                camera: space.saved_camera,
                panes,
            };
        }
        let (cols, rows) = self.terminal_size();
        let center = (
            space.x + f64::from(cols) / 2.,
            space.y + f64::from(rows) / 2.,
        );
        let panes = space
            .items
            .iter()
            .filter_map(|item| {
                let Target::Terminal(id) = item.target else {
                    return None;
                };
                Some(Placement {
                    id,
                    position: (item.x, item.y),
                    size: (item.width, item.height),
                })
            })
            .collect();
        Space {
            visible: true,
            grid_font: (space.entry_font_size != space.mux_font_size)
                .then_some(space.entry_font_size),
            camera: Some((center, font)),
            panes,
        }
    }

    pub(in crate::compositor::state) fn restore_space(
        &mut self,
        saved: Space,
        mux_font: f32,
    ) -> Result<()> {
        let (cols, rows) = self.terminal_size();
        let Some(mux) = &self.multiplexer else {
            return Ok(());
        };
        self.space.saved_layout = spaced_tabs(mux.space_tabs(Rect::new(0, 0, cols, rows)));
        self.space.saved_camera = saved.camera;
        let mut order = FxHashMap::default();
        for (i, pane) in saved.panes.into_iter().enumerate() {
            if mux.pane(pane.id).is_some() {
                let (x, y) = pane.position;
                let (w, h) = pane.size;
                self.space.saved.insert(pane.id, (x, y, w, h));
                order.insert(pane.id, i);
            }
        }
        if saved.visible {
            self.toggle_space(false)?;
            self.space.mux_font_size = mux_font;
            self.space.items.sort_by_key(|item| match &item.target {
                Target::Terminal(id) => order.get(id).copied(),
                Target::App(_) => None,
            });
            self.update_space_placements(true)?;
        }
        Ok(())
    }
}
