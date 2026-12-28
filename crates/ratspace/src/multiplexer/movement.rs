//! Keyboard movement uses the final layout, even during a pane animation.

use ratatui::layout::Rect;

use super::{LayoutMode, Multiplexer, PaneId, SplitAxis, Tab};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PaneMove {
    Swap(PaneId),
    Float { x: u16, y: u16 },
}

impl Multiplexer {
    pub(crate) fn tab_split(
        &self,
        index: usize,
        grid: (u16, u16),
        output: (i32, i32),
    ) -> (PaneId, SplitAxis) {
        let tab = &self.tabs[index];
        let target = tab.active_pane;
        let area = Rect::new(0, 0, grid.0, grid.1);
        let bounds = tab
            .arrange(area)
            .into_iter()
            .find_map(|(id, rect)| (id == target).then_some(rect))
            .unwrap_or(area);
        let axis = SplitAxis::for_pane(bounds, output, grid);
        (target, axis)
    }

    /// Follow the focused pane to a numbered tab without spawning a new shell.
    pub(crate) fn move_active_to_tab(
        &mut self,
        number: usize,
        grid: (u16, u16),
        output: (i32, i32),
    ) -> bool {
        self.move_to_tab(self.active_pane_id(), number, grid, output)
    }

    /// Keep focus on the original pane when a background program opens a window.
    pub(crate) fn move_to_tab(
        &mut self,
        pane: PaneId,
        number: usize,
        grid: (u16, u16),
        output: (i32, i32),
    ) -> bool {
        let Some(source) = self.tab_for_pane(pane) else {
            return false;
        };
        if self.pinned(pane) {
            return self.set_membership(pane, &super::Membership::Tabs(vec![number]), grid, output);
        }
        let focused = self.active_pane_id();
        let empty = self.active_tab_empty().then(|| self.active_tab().id);
        if let Some(index) = self.numbered_tab(number) {
            if index == source {
                return false;
            }
            let (target, axis) = self.tab_split(index, grid, output);
            if !self.tabs[index].split(target, pane, axis) {
                return false;
            }
            self.active_tab = index;
            self.finish_transfer(pane, source);
        } else {
            // The pane may have founded another tab that still exists. Reserve
            // a fresh API ID for this tab, independently of its first member.
            let mut tab = Tab::new(pane, number);
            tab.id = self.next_id;
            self.next_id.0 += 1;
            self.insert_tab(tab, number);
            self.finish_transfer(pane, source + usize::from(self.active_tab <= source));
        }
        if let Some(id) = empty {
            // A background app can move while the user is on an empty tab.
            // Its reserved ID has no pane to focus.
            self.active_tab = self.tabs.iter().position(|tab| tab.id == id).unwrap();
        } else if focused != pane {
            self.select_pane_anywhere(focused);
        }
        true
    }

    /// Space drops and numbered shortcuts share the same transfer path.
    pub(super) fn move_beside(&mut self, pane: PaneId, target: PaneId, axis: SplitAxis) -> bool {
        let (Some(source), Some(dest)) = (self.tab_for_pane(pane), self.tab_for_pane(target))
        else {
            return false;
        };
        if source == dest || !self.tabs[dest].split(target, pane, axis) {
            return false;
        }
        self.active_tab = dest;
        self.finish_transfer(pane, source);
        true
    }

    fn finish_transfer(&mut self, pane: PaneId, source: usize) {
        let tab = &mut self.tabs[source];
        let floating = tab.floating.contains(&pane);
        let position = tab.floating_positions.remove(&pane);
        let size = tab.floating_sizes.remove(&pane);
        self.detach_pane(pane, source);
        let dest = self.active_tab_mut();
        if floating {
            dest.floating.insert(pane);
        }
        if let Some(position) = position {
            dest.floating_positions.insert(pane, position);
        }
        if let Some(size) = size {
            dest.floating_sizes.insert(pane, size);
        }
    }

    pub(crate) fn pane_move(&self, area: Rect, axis: SplitAxis, delta: i16) -> Option<PaneMove> {
        if area.is_empty() || delta == 0 {
            return None;
        }
        let tab = self.active_tab();
        let active = tab.active_pane;
        let panes = tab.arrange(area);
        let (_, source) = panes.iter().find(|(id, _)| *id == active)?;
        if source.is_empty() {
            return None;
        }
        if tab.floating.contains(&active) {
            let (mut x, mut y) = (source.x, source.y);
            match axis {
                SplitAxis::LeftRight => {
                    x = x
                        .saturating_add_signed(delta)
                        .clamp(area.x, area.right() - source.width);
                }
                SplitAxis::TopBottom => {
                    y = y
                        .saturating_add_signed(delta)
                        .clamp(area.y, area.bottom() - source.height);
                }
            }
            return ((x, y) != (source.x, source.y)).then_some(PaneMove::Float { x, y });
        }

        tab.edge_neighbor(&panes, active, source, axis, delta, |_| false)
            .map(PaneMove::Swap)
    }

    /// The pane to focus from the active one in a direction: across a shared edge of the tiled
    /// layout, like [`Self::pane_move`]'s swap target, or from a floating pane the nearest pane
    /// whose center lies that way. `skip` leaves out panes that can't take focus (closing,
    /// exited). None at the edge of the layout: focus doesn't wrap around.
    pub(crate) fn pane_in_direction(
        &self,
        area: Rect,
        axis: SplitAxis,
        delta: i16,
        skip: impl Fn(PaneId) -> bool,
    ) -> Option<PaneId> {
        if area.is_empty() || delta == 0 {
            return None;
        }
        let tab = self.active_tab();
        let active = tab.active_pane;
        let panes = tab.arrange(area);
        let (_, source) = panes.iter().find(|(id, _)| *id == active)?;
        if source.is_empty() {
            return None;
        }
        if !tab.floating.contains(&active) {
            return tab.edge_neighbor(&panes, active, source, axis, delta, skip);
        }
        // Along the axis, the closest center that way wins; across it, the best aligned one.
        let center = |r: &Rect| {
            (
                i32::from(r.x) * 2 + i32::from(r.width),
                i32::from(r.y) * 2 + i32::from(r.height),
            )
        };
        let (sx, sy) = center(source);
        panes
            .iter()
            .filter(|(id, rect)| *id != active && !rect.is_empty() && !skip(*id))
            .filter_map(|(id, rect)| {
                let (x, y) = center(rect);
                let (along, across) = match axis {
                    SplitAxis::LeftRight => (x - sx, y - sy),
                    SplitAxis::TopBottom => (y - sy, x - sx),
                };
                let along = along * i32::from(delta.signum());
                (along > 0).then_some((*id, along, across.abs()))
            })
            .min_by_key(|&(_, along, across)| (along, across))
            .map(|(id, _, _)| id)
    }
}

impl Tab {
    /// The tiled pane across `source`'s edge in a direction (`delta`'s sign).
    fn edge_neighbor(
        &self,
        panes: &[(PaneId, Rect)],
        active: PaneId,
        source: &Rect,
        axis: SplitAxis,
        delta: i16,
        skip: impl Fn(PaneId) -> bool,
    ) -> Option<PaneId> {
        let mut neighbors = panes.iter().filter(|(id, rect)| {
            *id != active && !self.floating.contains(id) && !rect.is_empty() && !skip(*id)
        });
        // Scrolling puts the active pane first and wraps its predecessors to the right.
        if self.mode == LayoutMode::Scrolling {
            if axis == SplitAxis::TopBottom {
                return None;
            }
            let neighbor = if delta < 0 {
                neighbors.next_back()
            } else {
                neighbors.next()
            };
            return neighbor.map(|(id, _)| *id);
        }

        // Prefer the longest shared edge. On ties choose the closest center,
        // then the first pane in layout order.
        neighbors
            .filter_map(|(id, rect)| {
                let (a, b) = if delta < 0 {
                    (rect, source)
                } else {
                    (source, rect)
                };
                let (start, end, other_start, other_end) = match axis {
                    SplitAxis::LeftRight if a.right() == b.x => (a.y, a.bottom(), b.y, b.bottom()),
                    SplitAxis::TopBottom if a.bottom() == b.y => (a.x, a.right(), b.x, b.right()),
                    _ => return None,
                };
                let overlap = end.min(other_end).saturating_sub(start.max(other_start));
                let distance = (u32::from(start) + u32::from(end))
                    .abs_diff(u32::from(other_start) + u32::from(other_end));
                (overlap > 0).then_some((*id, std::cmp::Reverse(overlap), distance))
            })
            .min_by_key(|&(_, overlap, distance)| (overlap, distance))
            .map(|(id, _, _)| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SplitAxis::{LeftRight, TopBottom};

    const AREA: Rect = Rect::new(0, 0, 120, 40);

    fn three_panes() -> Multiplexer {
        let mut tab = Tab::new(PaneId(0), 1);
        assert!(tab.layout.split(PaneId(0), PaneId(1), LeftRight));
        assert!(tab.layout.split(PaneId(1), PaneId(2), TopBottom));
        Multiplexer {
            panes: Default::default(),
            next_id: PaneId(3),
            tabs: vec![tab],
            active_tab: 0,
        }
    }

    #[test]
    fn background_move_preserves_the_empty_tab_until_the_user_leaves() {
        let mut mux = three_panes();
        mux.add_empty_tab(2);
        assert!(mux.move_to_tab(PaneId(0), 3, (120, 40), (1200, 800)));
        assert_eq!(mux.active_tab_number(), 2);
        assert!(mux.active_tab_empty());
        assert!(mux.switch_tab(1));
        assert_eq!(mux.active_tab_number(), 3);
        assert_eq!(mux.tabs().collect::<Vec<_>>(), [(0, "1"), (1, "3")]);
    }

    #[test]
    fn numbered_transfers_keep_the_tab_order_and_floating_geometry() {
        let mut mux = three_panes();
        let pane = mux.active_pane_id();
        mux.toggle_active_floating();
        mux.move_floating_pane(pane, 10, 4);
        mux.active_tab_mut().floating_sizes.insert(pane, (42, 18));
        let transfer = |mux: &mut Multiplexer, n| mux.move_active_to_tab(n, (120, 40), (1200, 800));
        assert!(!transfer(&mut mux, 1));
        assert_eq!(mux.next_pane_id(), PaneId(3));
        assert!(transfer(&mut mux, 7));
        assert_eq!(mux.tabs[0].active_pane, PaneId(1));
        assert!(mux.tabs[0].floating.is_empty());
        assert!(mux.tabs[0].floating_positions.is_empty());
        assert!(transfer(&mut mux, 3));
        assert_eq!(mux.tabs().collect::<Vec<_>>(), [(0, "1"), (1, "3")]);
        assert_eq!(mux.active_pane_id(), pane);
        assert!(transfer(&mut mux, 1));
        assert_eq!(mux.tabs.len(), 1);
        assert_eq!(mux.active_pane_id(), pane);
        assert!(mux.pane_is_floating(pane));
        assert_eq!(mux.active_tab().floating_positions[&pane], (10, 4));
        assert_eq!(mux.active_tab().floating_sizes[&pane], (42, 18));
    }

    #[test]
    fn transferring_the_last_pane_to_a_later_tab_follows_its_new_index() {
        let mut mux = three_panes();
        let mut other = Tab::new(PaneId(3), 9);
        other.mode = LayoutMode::Grid;
        mux.tabs.push(other);
        mux.next_id = PaneId(4);
        for id in 0..3 {
            mux.active_tab = 0;
            assert_eq!(mux.active_pane_id(), PaneId(id));
            assert!(mux.move_active_to_tab(9, (120, 40), (1200, 800)));
            assert_eq!(mux.active_tab_number(), 9);
            assert_eq!(mux.active_pane_id(), PaneId(id));
        }
        assert_eq!(mux.tabs.len(), 1);
        assert_eq!(mux.layout_mode(), LayoutMode::Grid);
        assert_eq!(mux.arrange(AREA).len(), 4);
    }

    #[test]
    fn moves_across_a_shared_edge_without_changing_focus() {
        let mut mux = three_panes();
        let active = mux.active_pane_id();
        assert_eq!(mux.pane_move(AREA, LeftRight, -2), None);
        assert_eq!(mux.pane_move(AREA, TopBottom, 1), None);
        assert_eq!(
            mux.pane_move(AREA, LeftRight, 2),
            Some(PaneMove::Swap(PaneId(1)))
        );
        assert!(mux.swap_panes(active, PaneId(1)));
        assert_eq!(mux.active_pane_id(), active);
        assert_eq!(
            mux.pane_move(AREA, TopBottom, 1),
            Some(PaneMove::Swap(PaneId(2)))
        );
        assert_eq!(mux.pane_move(AREA, LeftRight, 2), None);
    }

    #[test]
    fn resized_grid_prefers_the_longest_edge_and_ignores_corner_contacts() {
        let mut mux = three_panes();
        mux.active_tab_mut().mode = LayoutMode::Grid;
        mux.active_tab_mut().active_pane = PaneId(2);
        assert!(mux.resize_pane(PaneId(0), LeftRight, 1, -8, AREA));
        assert_eq!(
            mux.pane_move(AREA, TopBottom, -1),
            Some(PaneMove::Swap(PaneId(1)))
        );
        assert!(mux.swap_panes(PaneId(2), PaneId(1)));
        assert_eq!(
            mux.pane_move(AREA, LeftRight, -2),
            Some(PaneMove::Swap(PaneId(0)))
        );
        assert_eq!(mux.pane_move(AREA, TopBottom, -1), None);
    }

    #[test]
    fn floats_are_clamped_and_never_used_as_swap_targets() {
        let mut mux = three_panes();
        mux.active_tab_mut().active_pane = PaneId(1);
        mux.toggle_active_floating();
        let area = Rect::new(2, 4, 120, 40);
        mux.move_floating_pane(PaneId(1), 3, 4);
        assert_eq!(
            mux.pane_move(area, LeftRight, -2),
            Some(PaneMove::Float { x: 2, y: 4 })
        );
        assert_eq!(mux.pane_move(area, TopBottom, -1), None);
        assert_eq!(mux.pane_move(Rect::default(), LeftRight, 2), None);
        mux.active_tab_mut().active_pane = PaneId(0);
        assert_eq!(
            mux.pane_move(area, LeftRight, 2),
            Some(PaneMove::Swap(PaneId(2)))
        );
    }

    #[test]
    fn dialogs_keep_the_scrolling_strip_in_place() {
        let mut mux = three_panes();
        mux.active_tab_mut().mode = LayoutMode::Scrolling;
        mux.active_tab_mut().active_pane = PaneId(1);
        let before = mux.arrange(AREA);
        let dialog = mux.open_dialog(PaneId(1)).unwrap();
        let mut during = mux.arrange(AREA);
        assert_eq!(during.pop().unwrap().0, dialog);
        assert_eq!(during, before);
        mux.remove_pane(dialog).unwrap();
        assert_eq!(mux.arrange(AREA), before);
    }

    #[test]
    fn scrolling_neighbors_follow_the_rotated_strip() {
        let mut mux = three_panes();
        mux.active_tab_mut().mode = LayoutMode::Scrolling;
        mux.active_tab_mut().active_pane = PaneId(1);
        assert_eq!(
            mux.pane_move(AREA, LeftRight, -2),
            Some(PaneMove::Swap(PaneId(0)))
        );
        assert_eq!(
            mux.pane_move(AREA, LeftRight, 2),
            Some(PaneMove::Swap(PaneId(2)))
        );
        assert_eq!(mux.pane_move(AREA, TopBottom, 1), None);
    }

    #[test]
    fn focus_follows_shared_edges_and_stops_at_the_layout_edge() {
        // 0 on the left, 1 above 2 on the right.
        let mut mux = three_panes();
        let focus =
            |mux: &Multiplexer, axis, delta| mux.pane_in_direction(AREA, axis, delta, |_| false);
        assert_eq!(focus(&mux, LeftRight, 1), Some(PaneId(1)));
        assert_eq!(focus(&mux, LeftRight, -1), None);
        assert_eq!(focus(&mux, TopBottom, 1), None);
        mux.active_tab_mut().active_pane = PaneId(1);
        assert_eq!(focus(&mux, TopBottom, 1), Some(PaneId(2)));
        assert_eq!(focus(&mux, LeftRight, 1), None);
        mux.active_tab_mut().active_pane = PaneId(2);
        assert_eq!(focus(&mux, TopBottom, -1), Some(PaneId(1)));
        assert_eq!(focus(&mux, LeftRight, -1), Some(PaneId(0)));
    }

    #[test]
    fn focus_skips_panes_that_cannot_take_it() {
        let mux = three_panes();
        let skip_one = |id| id == PaneId(1);
        assert_eq!(
            mux.pane_in_direction(AREA, LeftRight, 1, skip_one),
            Some(PaneId(2))
        );
        let skip_right = |id| id != PaneId(0);
        assert_eq!(mux.pane_in_direction(AREA, LeftRight, 1, skip_right), None);
    }

    #[test]
    fn focus_leaves_a_floating_pane_toward_the_nearest_center() {
        let mut mux = three_panes();
        mux.active_tab_mut().active_pane = PaneId(1);
        mux.toggle_active_floating();
        // Tiled: 0 left, 2 right; the float sits in the middle.
        let focus = |axis, delta| mux.pane_in_direction(AREA, axis, delta, |_| false);
        assert_eq!(focus(LeftRight, -1), Some(PaneId(0)));
        assert_eq!(focus(LeftRight, 1), Some(PaneId(2)));
        assert_eq!(focus(TopBottom, -1), None);
        // Tiled panes never focus a float by direction.
        mux.active_tab_mut().active_pane = PaneId(0);
        assert_eq!(
            mux.pane_in_direction(AREA, LeftRight, 1, |_| false),
            Some(PaneId(2))
        );
    }

    #[test]
    fn focus_in_scrolling_follows_the_strip() {
        let mut mux = three_panes();
        mux.active_tab_mut().mode = LayoutMode::Scrolling;
        mux.active_tab_mut().active_pane = PaneId(1);
        let focus = |axis, delta| mux.pane_in_direction(AREA, axis, delta, |_| false);
        assert_eq!(focus(LeftRight, -1), Some(PaneId(0)));
        assert_eq!(focus(LeftRight, 1), Some(PaneId(2)));
        assert_eq!(focus(TopBottom, 1), None);
    }
}
