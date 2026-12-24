//! Keyboard movement uses the final layout, even during a pane animation.

use ratatui::layout::Rect;

use super::{LayoutMode, Multiplexer, PaneId, SplitAxis};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PaneMove {
    Swap(PaneId),
    Float { x: u16, y: u16 },
}

impl Multiplexer {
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

        let mut neighbors = panes
            .iter()
            .filter(|(id, rect)| *id != active && !tab.floating.contains(id) && !rect.is_empty());
        // Scrolling puts the active pane first and wraps its predecessors to the right.
        if tab.mode == LayoutMode::Scrolling {
            if axis == SplitAxis::TopBottom {
                return None;
            }
            let neighbor = if delta < 0 {
                neighbors.next_back()
            } else {
                neighbors.next()
            };
            return neighbor.map(|(id, _)| PaneMove::Swap(*id));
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
            .map(|(id, _, _)| PaneMove::Swap(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiplexer::Tab;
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
}
