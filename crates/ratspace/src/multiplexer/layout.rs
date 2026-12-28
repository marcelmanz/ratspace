use ratatui::layout::Rect;

use super::PaneId;

/// Axis along which a pane is divided.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum SplitAxis {
    /// Place panes beside each other.
    LeftRight,
    /// Place panes one above the other.
    TopBottom,
}

impl SplitAxis {
    /// Chooses a split axis from the pane's physical pixel aspect ratio.
    pub(crate) fn for_pane(area: Rect, output_size: (i32, i32), grid_size: (u16, u16)) -> Self {
        let is_tall = u128::from(area.height)
            * u128::from(output_size.1.max(1) as u32)
            * u128::from(grid_size.0.max(1))
            > u128::from(area.width)
                * u128::from(output_size.0.max(1) as u32)
                * u128::from(grid_size.1.max(1));

        if is_tall {
            Self::TopBottom
        } else {
            Self::LeftRight
        }
    }

    /// Divides a cell rectangle evenly without overlapping pane borders.
    pub(crate) fn divide(self, area: Rect) -> (Rect, Rect) {
        self.divide_ratio(area, 0.5)
    }

    fn divide_ratio(self, area: Rect, ratio: f64) -> (Rect, Rect) {
        match self {
            Self::LeftRight => {
                let first_width = (f64::from(area.width) * ratio + 1e-9) as u16;
                let second_width = area.width - first_width;
                let second_x = area.x.saturating_add(first_width);
                (
                    Rect::new(area.x, area.y, first_width, area.height),
                    Rect::new(second_x, area.y, second_width, area.height),
                )
            }
            Self::TopBottom => {
                let first_height = (f64::from(area.height) * ratio + 1e-9) as u16;
                let second_height = area.height - first_height;
                let second_y = area.y.saturating_add(first_height);
                (
                    Rect::new(area.x, area.y, area.width, first_height),
                    Rect::new(area.x, second_y, area.width, second_height),
                )
            }
        }
    }
}

/// Stores the recursive arrangement of panes.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct PaneLayout {
    root: Option<Node>,
}

/// A leaf identifies a pane and each branch splits its area into two parts.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
enum Node {
    Pane(PaneId),
    Split {
        axis: SplitAxis,
        ratio: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

impl PaneLayout {
    pub(super) fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub(super) fn valid_ratios(&self) -> bool {
        fn valid(node: &Node) -> bool {
            match node {
                Node::Pane(_) => true,
                Node::Split {
                    ratio,
                    first,
                    second,
                    ..
                } => (0.0..=1.0).contains(ratio) && valid(first) && valid(second),
            }
        }

        self.root.as_ref().is_some_and(valid)
    }

    /// Reconstruct a split tree from the currently displayed tiled rectangles.
    pub(crate) fn from_rectangles(rectangles: &[(PaneId, Rect)], area: Rect) -> Option<Self> {
        fn build(rectangles: &[(PaneId, Rect)], area: Rect) -> Option<Node> {
            if rectangles.len() == 1 {
                return Some(Node::Pane(rectangles[0].0));
            }
            if rectangles.is_empty() {
                return None;
            }
            for axis in [SplitAxis::LeftRight, SplitAxis::TopBottom] {
                let (origin, length) = match axis {
                    SplitAxis::LeftRight => (area.x, area.width),
                    SplitAxis::TopBottom => (area.y, area.height),
                };
                let mut cuts: Vec<u16> = rectangles
                    .iter()
                    .map(|(_, r)| match axis {
                        SplitAxis::LeftRight => r.x.saturating_add(r.width),
                        SplitAxis::TopBottom => r.y.saturating_add(r.height),
                    })
                    .filter(|cut| *cut > origin && *cut < origin.saturating_add(length))
                    .collect();
                cuts.sort_unstable();
                cuts.dedup();
                cuts.sort_by_key(|cut| {
                    i32::from(*cut).abs_diff(i32::from(origin) + i32::from(length / 2))
                });
                for cut in cuts {
                    let mut first = Vec::new();
                    let mut second = Vec::new();
                    let mut valid = true;
                    for &(id, rect) in rectangles {
                        let (start, end) = match axis {
                            SplitAxis::LeftRight => (rect.x, rect.x.saturating_add(rect.width)),
                            SplitAxis::TopBottom => (rect.y, rect.y.saturating_add(rect.height)),
                        };
                        if end <= cut {
                            first.push((id, rect));
                        } else if start >= cut {
                            second.push((id, rect));
                        } else {
                            valid = false;
                            break;
                        }
                    }
                    if !valid || first.is_empty() || second.is_empty() {
                        continue;
                    }
                    let ratio = f64::from(cut - origin) / f64::from(length.max(1));
                    let (first_area, second_area) = axis.divide_ratio(area, ratio);
                    if let (Some(first), Some(second)) =
                        (build(&first, first_area), build(&second, second_area))
                    {
                        return Some(Node::Split {
                            axis,
                            ratio,
                            first: Box::new(first),
                            second: Box::new(second),
                        });
                    }
                }
            }
            None
        }

        let layout = Self {
            root: Some(build(rectangles, area)?),
        };
        let rebuilt = layout.arrange_excluding(area, |_| false);
        rectangles
            .iter()
            .all(|entry| rebuilt.contains(entry))
            .then_some(layout)
    }

    /// Move the split bordering a pane, in cells, while preserving both sides.
    pub(crate) fn resize(
        &mut self,
        pane: PaneId,
        axis: SplitAxis,
        edge: i8,
        delta: i16,
        area: Rect,
        excluded: &impl Fn(PaneId) -> bool,
    ) -> bool {
        fn minimum(node: &Node, axis: SplitAxis, excluded: &impl Fn(PaneId) -> bool) -> u16 {
            match node {
                Node::Pane(id) => {
                    if excluded(*id) {
                        0
                    } else {
                        3
                    }
                }
                Node::Split {
                    axis: split_axis,
                    first,
                    second,
                    ..
                } => {
                    let a = minimum(first, axis, excluded);
                    let b = minimum(second, axis, excluded);
                    if *split_axis == axis {
                        a.saturating_add(b)
                    } else {
                        a.max(b)
                    }
                }
            }
        }

        fn adjust(
            node: &mut Node,
            pane: PaneId,
            axis: SplitAxis,
            edge: i8,
            delta: i16,
            area: Rect,
            excluded: &impl Fn(PaneId) -> bool,
        ) -> bool {
            let Node::Split {
                axis: split_axis,
                ratio,
                first,
                second,
            } = node
            else {
                return false;
            };
            let in_first = PaneLayout::contains_node(first, pane);
            let first_visible = PaneLayout::has_visible_pane(first, excluded);
            let second_visible = PaneLayout::has_visible_pane(second, excluded);
            if !first_visible || !second_visible {
                return adjust(
                    if in_first { first } else { second },
                    pane,
                    axis,
                    edge,
                    delta,
                    area,
                    excluded,
                );
            }
            let (first_area, second_area) = split_axis.divide_ratio(area, *ratio);
            let child = if in_first {
                &mut **first
            } else {
                &mut **second
            };
            let child_area = if in_first { first_area } else { second_area };
            if adjust(child, pane, axis, edge, delta, child_area, excluded) {
                return true;
            }
            if *split_axis != axis || in_first != (edge > 0) {
                return false;
            }
            let length = match axis {
                SplitAxis::LeftRight => area.width,
                SplitAxis::TopBottom => area.height,
            };
            let min_first = minimum(first, axis, excluded);
            let min_second = minimum(second, axis, excluded);
            if length < min_first.saturating_add(min_second) {
                return false;
            }
            let current = (f64::from(length) * *ratio + 1e-9) as i32;
            let next = (current + i32::from(delta)).clamp(
                i32::from(min_first),
                i32::from(length.saturating_sub(min_second)),
            );
            if current == next {
                return false;
            }
            *ratio = f64::from(next) / f64::from(length);
            true
        }

        self.root
            .as_mut()
            .is_some_and(|root| adjust(root, pane, axis, edge, delta, area, excluded))
    }

    /// Build a split tree from space centers in physical coordinates.
    pub(crate) fn from_positions(positions: &[(PaneId, f64, f64)]) -> Option<Self> {
        fn build(mut positions: Vec<(PaneId, f64, f64)>) -> Option<Node> {
            if positions.len() == 1 {
                return Some(Node::Pane(positions[0].0));
            }
            if positions.is_empty() {
                return None;
            }
            let span = |axis: usize| {
                let values = positions.iter().map(|p| if axis == 0 { p.1 } else { p.2 });
                let (min, max) = values
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(min, max), v| {
                        (min.min(v), max.max(v))
                    });
                max - min
            };
            let horizontal = span(0) >= span(1);
            positions.sort_by(|a, b| {
                if horizontal {
                    a.1.total_cmp(&b.1)
                } else {
                    a.2.total_cmp(&b.2)
                }
            });
            let split = positions
                .windows(2)
                .enumerate()
                .max_by(|(_, a), (_, b)| {
                    let gap = |p: &[(PaneId, f64, f64)]| {
                        if horizontal {
                            p[1].1 - p[0].1
                        } else {
                            p[1].2 - p[0].2
                        }
                    };
                    gap(a).total_cmp(&gap(b))
                })
                .map(|(index, _)| index + 1)?;
            let second = positions.split_off(split);
            Some(Node::Split {
                axis: if horizontal {
                    SplitAxis::LeftRight
                } else {
                    SplitAxis::TopBottom
                },
                ratio: 0.5,
                first: Box::new(build(positions)?),
                second: Box::new(build(second)?),
            })
        }

        Some(Self {
            root: Some(build(positions.to_vec())?),
        })
    }

    /// Creates a layout containing one pane.
    pub(crate) fn new(pane: PaneId) -> Self {
        Self {
            root: Some(Node::Pane(pane)),
        }
    }

    /// Splits the selected pane along the requested axis.
    pub(crate) fn split(&mut self, pane: PaneId, new_pane: PaneId, axis: SplitAxis) -> bool {
        self.root
            .as_mut()
            .is_some_and(|root| Self::split_node(root, pane, new_pane, axis))
    }

    /// Removes a pane and collapses any split that no longer has two children.
    pub(crate) fn remove(&mut self, pane: PaneId) -> bool {
        let Some(root) = self.root.take() else {
            return false;
        };
        let (root, removed) = Self::remove_node(root, pane);
        self.root = root;
        removed
    }

    /// Returns a non-overlapping rectangle for each pane.
    #[cfg(test)]
    pub(crate) fn arrange(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        let mut panes = Vec::new();
        if let Some(root) = &self.root {
            Self::arrange_node(root, area, &mut panes);
        }
        panes
    }

    /// Arranges the remaining panes after excluding detached floating panes.
    pub(crate) fn arrange_excluding(
        &self,
        area: Rect,
        excluded: impl Fn(PaneId) -> bool,
    ) -> Vec<(PaneId, Rect)> {
        let mut panes = Vec::new();
        if let Some(root) = &self.root {
            Self::arrange_node_excluding(root, area, &excluded, &mut panes);
        }
        panes
    }

    /// Returns pane IDs in stable depth-first order.
    pub(crate) fn pane_ids(&self) -> Vec<PaneId> {
        let mut panes = Vec::new();
        self.for_each_pane(|id| panes.push(id));
        panes
    }

    /// Visit pane IDs without allocating a list for each rendered tab.
    pub(super) fn for_each_pane(&self, mut visit: impl FnMut(PaneId)) {
        if let Some(root) = &self.root {
            Self::visit_node(root, &mut visit);
        }
    }

    /// Checks whether a pane belongs to this tree.
    pub(crate) fn contains(&self, pane: PaneId) -> bool {
        self.root
            .as_ref()
            .is_some_and(|root| Self::contains_node(root, pane))
    }

    /// Swaps two pane identities while keeping their layout positions.
    pub(crate) fn swap(&mut self, first: PaneId, second: PaneId) -> bool {
        if first == second || !self.contains(first) || !self.contains(second) {
            return false;
        }
        self.exchange_ids(first, second);
        true
    }

    /// Also handles panes on different tabs, where only one ID is present.
    pub(super) fn exchange_ids(&mut self, first: PaneId, second: PaneId) {
        if let Some(root) = self.root.as_mut() {
            Self::swap_nodes(root, first, second);
        }
    }

    fn visit_node(node: &Node, visit: &mut impl FnMut(PaneId)) {
        match node {
            Node::Pane(id) => visit(*id),
            Node::Split { first, second, .. } => {
                Self::visit_node(first, visit);
                Self::visit_node(second, visit);
            }
        }
    }

    fn contains_node(node: &Node, pane: PaneId) -> bool {
        match node {
            Node::Pane(id) => *id == pane,
            Node::Split { first, second, .. } => {
                Self::contains_node(first, pane) || Self::contains_node(second, pane)
            }
        }
    }

    fn swap_nodes(node: &mut Node, first: PaneId, second: PaneId) {
        match node {
            Node::Pane(id) if *id == first => *id = second,
            Node::Pane(id) if *id == second => *id = first,
            Node::Pane(_) => {}
            Node::Split {
                first: left,
                second: right,
                ..
            } => {
                Self::swap_nodes(left, first, second);
                Self::swap_nodes(right, first, second);
            }
        }
    }

    /// Replaces the matching leaf with a pair of leaves.
    fn split_node(node: &mut Node, pane: PaneId, new_pane: PaneId, axis: SplitAxis) -> bool {
        match node {
            Node::Pane(id) if *id == pane => {
                *node = Node::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(Node::Pane(pane)),
                    second: Box::new(Node::Pane(new_pane)),
                };
                true
            }
            Node::Pane(_) => false,
            Node::Split { first, second, .. } => {
                Self::split_node(first, pane, new_pane, axis)
                    || Self::split_node(second, pane, new_pane, axis)
            }
        }
    }

    /// Removes a pane leaf and returns the simplified subtree.
    fn remove_node(node: Node, pane: PaneId) -> (Option<Node>, bool) {
        match node {
            Node::Pane(id) if id == pane => (None, true),
            Node::Pane(id) => (Some(Node::Pane(id)), false),
            Node::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (first, removed) = Self::remove_node(*first, pane);
                if removed {
                    return match first {
                        Some(first) => (
                            Some(Node::Split {
                                axis,
                                ratio,
                                first: Box::new(first),
                                second,
                            }),
                            true,
                        ),
                        None => (Some(*second), true),
                    };
                }

                let first = first.expect("unmatched pane leaves the first subtree intact");
                let (second, removed) = Self::remove_node(*second, pane);
                if removed {
                    return match second {
                        Some(second) => (
                            Some(Node::Split {
                                axis,
                                ratio,
                                first: Box::new(first),
                                second: Box::new(second),
                            }),
                            true,
                        ),
                        None => (Some(first), true),
                    };
                }

                let second = second.expect("unmatched pane leaves the second subtree intact");
                (
                    Some(Node::Split {
                        axis,
                        ratio,
                        first: Box::new(first),
                        second: Box::new(second),
                    }),
                    false,
                )
            }
        }
    }

    /// Recursively assigns a rectangle to every pane leaf.
    #[cfg(test)]
    fn arrange_node(node: &Node, area: Rect, panes: &mut Vec<(PaneId, Rect)>) {
        match node {
            Node::Pane(id) => panes.push((*id, area)),
            Node::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let (first_area, second_area) = axis.divide_ratio(area, *ratio);
                Self::arrange_node(first, first_area, panes);
                Self::arrange_node(second, second_area, panes);
            }
        }
    }

    fn arrange_node_excluding(
        node: &Node,
        area: Rect,
        excluded: &impl Fn(PaneId) -> bool,
        panes: &mut Vec<(PaneId, Rect)>,
    ) -> bool {
        match node {
            Node::Pane(id) if excluded(*id) => false,
            Node::Pane(id) => {
                panes.push((*id, area));
                true
            }
            Node::Split { first, second, .. } => {
                let first_visible = Self::has_visible_pane(first, excluded);
                let second_visible = Self::has_visible_pane(second, excluded);
                match (first_visible, second_visible) {
                    (false, false) => false,
                    (true, false) => Self::arrange_node_excluding(first, area, excluded, panes),
                    (false, true) => Self::arrange_node_excluding(second, area, excluded, panes),
                    (true, true) => {
                        let (first_area, second_area) = match node {
                            Node::Split { axis, ratio, .. } => axis.divide_ratio(area, *ratio),
                            Node::Pane(_) => unreachable!(),
                        };
                        Self::arrange_node_excluding(first, first_area, excluded, panes);
                        Self::arrange_node_excluding(second, second_area, excluded, panes);
                        true
                    }
                }
            }
        }
    }

    fn has_visible_pane(node: &Node, excluded: &impl Fn(PaneId) -> bool) -> bool {
        match node {
            Node::Pane(id) => !excluded(*id),
            Node::Split { first, second, .. } => {
                Self::has_visible_pane(first, excluded) || Self::has_visible_pane(second, excluded)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::layout::Rect;

    use super::{super::PaneId, PaneLayout, SplitAxis};

    #[test]
    fn single_pane_uses_the_full_area() {
        let area = Rect::new(4, 2, 81, 24);
        let layout = PaneLayout::new(PaneId(0));

        assert_eq!(layout.arrange(area), vec![(PaneId(0), area)]);
    }

    #[test]
    fn split_partitions_odd_width_without_gaps_or_overlap() {
        let area = Rect::new(4, 2, 81, 24);
        let mut layout = PaneLayout::new(PaneId(0));

        assert!(layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));
        assert_eq!(
            layout.arrange(area),
            vec![
                (PaneId(0), Rect::new(4, 2, 40, 24)),
                (PaneId(1), Rect::new(44, 2, 41, 24)),
            ]
        );
    }

    #[test]
    fn split_finds_and_divides_a_nested_pane() {
        let area = Rect::new(0, 0, 80, 24);
        let mut layout = PaneLayout::new(PaneId(0));

        assert!(layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));
        assert!(layout.split(PaneId(1), PaneId(2), SplitAxis::LeftRight));
        assert_eq!(
            layout.arrange(area),
            vec![
                (PaneId(0), Rect::new(0, 0, 40, 24)),
                (PaneId(1), Rect::new(40, 0, 20, 24)),
                (PaneId(2), Rect::new(60, 0, 20, 24)),
            ]
        );
    }

    #[test]
    fn removing_either_pane_expands_the_other_to_fill_the_area() {
        let area = Rect::new(0, 0, 80, 24);

        for (removed, remaining) in [(PaneId(0), PaneId(1)), (PaneId(1), PaneId(0))] {
            let mut layout = PaneLayout::new(PaneId(0));
            assert!(layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));

            assert!(layout.remove(removed));
            assert_eq!(layout.arrange(area), vec![(remaining, area)]);
        }
    }

    #[test]
    fn removing_nested_pane_collapses_only_its_split() {
        let area = Rect::new(0, 0, 80, 24);
        let mut layout = PaneLayout::new(PaneId(0));
        assert!(layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));
        assert!(layout.split(PaneId(1), PaneId(2), SplitAxis::LeftRight));

        assert!(layout.remove(PaneId(1)));
        assert_eq!(
            layout.arrange(area),
            vec![
                (PaneId(0), Rect::new(0, 0, 40, 24)),
                (PaneId(2), Rect::new(40, 0, 40, 24)),
            ]
        );
    }

    #[test]
    fn removing_the_last_pane_leaves_an_empty_layout() {
        let area = Rect::new(0, 0, 80, 24);
        let mut layout = PaneLayout::new(PaneId(0));

        assert!(layout.remove(PaneId(0)));
        assert!(layout.arrange(area).is_empty());
    }

    #[test]
    fn resize_clamps_both_sides_to_the_minimum() {
        let area = Rect::new(0, 0, 30, 12);
        let mut layout = PaneLayout::new(PaneId(0));
        assert!(layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));

        assert!(layout.resize(PaneId(0), SplitAxis::LeftRight, 1, -100, area, &|_| false));
        assert_eq!(
            layout.arrange(area),
            vec![
                (PaneId(0), Rect::new(0, 0, 3, 12)),
                (PaneId(1), Rect::new(3, 0, 27, 12))
            ]
        );
        assert!(!layout.resize(PaneId(0), SplitAxis::LeftRight, 1, -1, area, &|_| false));
    }

    #[test]
    fn resize_uses_the_nearest_matching_split() {
        let area = Rect::new(0, 0, 90, 12);
        let mut layout = PaneLayout::new(PaneId(0));
        assert!(layout.split(PaneId(0), PaneId(1), SplitAxis::LeftRight));
        assert!(layout.split(PaneId(1), PaneId(2), SplitAxis::LeftRight));

        assert!(layout.resize(PaneId(1), SplitAxis::LeftRight, 1, 3, area, &|_| false));
        assert_eq!(
            layout.arrange(area),
            vec![
                (PaneId(0), Rect::new(0, 0, 45, 12)),
                (PaneId(1), Rect::new(45, 0, 25, 12)),
                (PaneId(2), Rect::new(70, 0, 20, 12)),
            ]
        );
    }

    #[test]
    fn reconstructs_uneven_tiled_rectangles_before_resizing() {
        let area = Rect::new(0, 0, 11, 9);
        let rectangles = vec![
            (PaneId(0), Rect::new(0, 0, 5, 9)),
            (PaneId(1), Rect::new(5, 0, 6, 4)),
            (PaneId(2), Rect::new(5, 4, 6, 5)),
        ];
        let layout = PaneLayout::from_rectangles(&rectangles, area).unwrap();
        assert_eq!(layout.arrange(area), rectangles);
    }
}
