//! Interactive connections. Hit-test the endpoints from the last rendered frame.
use super::{PaneId, State, Target};
use crate::notifications::appearance::Kind;

type Point = (i64, i64);
type Link = (PaneId, PaneId);

#[derive(Clone, Copy, PartialEq)]
pub(in crate::compositor) struct Handle {
    pub(in crate::compositor) pane: PaneId,
    pub(in crate::compositor) point: Point,
}

impl Handle {
    fn hit(self, x: f64, y: f64) -> bool {
        (self.point.0 as f64 + 0.5 - x).abs() <= 1.5
            && (self.point.1 as f64 + 0.5 - y).abs() <= 0.95
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::compositor) struct Connection {
    source: Handle,
    target: Handle,
    direction: Point,
}

impl Connection {
    pub(in crate::compositor) fn new(
        (source, a): (PaneId, Point),
        (target, b): (PaneId, Point),
        vertical: bool,
    ) -> Self {
        let (dx, dy) = if vertical {
            (0, (b.1 - a.1).signum())
        } else {
            ((b.0 - a.0).signum(), 0)
        };
        Self {
            source: Handle {
                pane: source,
                point: (a.0 + dx, a.1 + dy),
            },
            target: Handle {
                pane: target,
                point: (b.0 - dx, b.1 - dy),
            },
            direction: (dx, dy),
        }
    }

    fn link(self) -> Link {
        (self.source.pane, self.target.pane)
    }

    // Center on the seam between the stroke and the adjacent cell. For
    // one-cell gaps this distinguishes the two ends of the same line.
    fn hit(self, x: f64, y: f64, over: Option<PaneId>) -> Option<(f64, Hover)> {
        let (dx, dy) = self.direction;
        [(self.target, 1.), (self.source, -1.)]
            .into_iter()
            .filter_map(|(end, sign)| {
                if over.is_some_and(|id| id != end.pane) {
                    return None;
                }
                let u = (end.point.0 as f64 + 0.5 + sign * dx as f64 * 0.5 - x).abs();
                let v = (end.point.1 as f64 + 0.5 + sign * dy as f64 * 0.5 - y).abs();
                (u < 1.0 && v <= 0.65).then_some((
                    u * u + 4. * v * v,
                    Hover {
                        handle: end,
                        connection: Some(self),
                    },
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::compositor) struct Hover {
    pub(in crate::compositor) handle: Handle,
    pub(in crate::compositor) connection: Option<Connection>,
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::compositor) struct Wire {
    // When dragging the source, the fixed end is the receiving component.
    pub(in crate::compositor) from: Handle,
    pub(in crate::compositor) to: Point,
    pub(in crate::compositor) target: Option<PaneId>,
    // Keep the original connected until the user commits a valid replacement or deletes it.
    pub(in crate::compositor) original: Option<Link>,
    pressed_at: Option<(f64, f64)>,
}

impl Wire {
    fn start(hover: Hover, pressed_at: (f64, f64)) -> Self {
        let from = match hover.connection {
            Some(c) if c.source == hover.handle => c.target,
            Some(c) => c.source,
            None => hover.handle,
        };
        Self {
            pressed_at: Some(pressed_at),
            from,
            to: hover.handle.point,
            target: None,
            original: hover.connection.map(Connection::link),
        }
    }

    fn moving_source(self) -> bool {
        self.original
            .is_some_and(|(_, target)| self.from.pane == target)
    }

    fn pick_up(&mut self, location: (f64, f64), point: Point) -> bool {
        let Some((x, y)) = self.pressed_at else {
            return false;
        };
        // Use screen pixels so the click tolerance stays the same at every zoom.
        if (x - location.0).hypot(y - location.1) > 5.0 {
            return false;
        }
        self.pressed_at = None;
        self.target = None;
        self.to = point;
        true
    }

    fn picked_link(self) -> Option<Link> {
        self.original.filter(|_| self.pressed_at.is_none())
    }

    fn link(self, pane: PaneId) -> Link {
        if self.moving_source() {
            (pane, self.from.pane)
        } else {
            (self.from.pane, pane)
        }
    }
}

fn handles((left, top, w, h): (f64, f64, u16, u16)) -> [Point; 4] {
    let (l, t) = (left.floor() as i64, top.floor() as i64);
    let (r, b) = (l + i64::from(w), t + i64::from(h));
    let (cx, cy) = ((l + r - 1).div_euclid(2), (t + b - 1).div_euclid(2));
    [(l - 1, cy), (r, cy), (cx, t - 1), (cx, b)]
}

/// Place a wire-launched picker on the drop side with a gap so its connector renders.
fn wire_picker_position(
    (left, top, sw, sh): (f64, f64, u16, u16),
    (x, y): (f64, f64),
    (w, h): (u16, u16),
) -> (f64, f64) {
    let (sx, sy) = (left.floor(), top.floor());
    let (sw, sh) = (f64::from(sw), f64::from(sh));
    let (w, h) = (f64::from(w), f64::from(h));
    let (px, py) = if x >= sx + sw {
        (x.max(sx + sw + 2.0), y - h / 2.0)
    } else if x < sx {
        ((x - w).min(sx - w - 2.0), y - h / 2.0)
    } else if y >= sy + sh {
        (x - w / 2.0, y.max(sy + sh + 2.0))
    } else {
        (x - w / 2.0, (y - h).min(sy - h - 2.0))
    };
    (px.round(), py.round())
}

impl State {
    fn link_handle(&self, x: f64, y: f64) -> Option<Handle> {
        let mut nearest = None;
        let mut distance = 5.0;
        // An app shares the position and identity of the shell underneath it.
        for item in self.space.items.iter().rev() {
            let Target::Terminal(pane) = item.target else {
                continue;
            };
            for point in handles(self.space.geometry(item)) {
                let d = (point.0 as f64 + 0.5 - x)
                    .abs()
                    .max(2.0 * (point.1 as f64 + 0.5 - y).abs());
                if d < distance {
                    nearest = Some(Handle { pane, point });
                    distance = d;
                }
            }
        }
        nearest
    }

    fn link_hover(&self, x: f64, y: f64) -> Option<Hover> {
        let over = match self
            .space
            .at(x, y, &self.window_panes, &self.terminal_visible_panes)
        {
            Some(Target::Terminal(pane)) if self.pane_style.space_frame(false).is_some() => {
                Some(pane)
            }
            Some(_) => return None,
            None => None,
        };
        let connections = &self.terminal_renderer.as_ref()?.connections;
        if let Some((_, hover)) = connections
            .iter()
            .filter_map(|c| c.hit(x, y, over))
            .min_by(|a, b| a.0.total_cmp(&b.0))
        {
            return Some(hover);
        }
        if over.is_some() {
            return None;
        }
        Some(Hover {
            handle: self.link_handle(x, y)?,
            connection: None,
        })
    }

    fn link_destination(&self, wire: Wire, x: f64, y: f64) -> Option<Handle> {
        let from = wire.from;
        let pane = match self
            .space
            .at(x, y, &self.window_panes, &self.terminal_visible_panes)
        {
            Some(Target::Terminal(id)) => id,
            Some(Target::App(surface)) => self.window_pane_id(&surface)?,
            None => self.link_handle(x, y).filter(|h| h.hit(x, y))?.pane,
        };
        if pane == from.pane {
            return None;
        }
        let mux = self.multiplexer.as_ref()?;
        let (source, target) = wire.link(pane);
        let dest = mux.pane(target)?;
        if dest.data_scope().is_none() && (dest.is_dialog() || !mux.pane(source)?.can_paste()) {
            return None;
        }
        // Snap to the closest port facing the source, keeping the draft off the contents.
        let item = self.space.item(&Target::Terminal(pane))?;
        let point = handles(self.space.geometry(item))
            .into_iter()
            .min_by_key(|&(u, v)| u.abs_diff(from.point.0) + v.abs_diff(from.point.1) * 2)?;
        Some(Handle { pane, point })
    }

    pub(in crate::compositor::state) fn link_motion(&mut self, location: (f64, f64)) -> bool {
        let (x, y) = self.space_point(location);
        if let Some(mut wire) = self.space.wire {
            let dest = self.link_destination(wire, x, y);
            wire.target = dest.map(|h| h.pane);
            wire.to = dest.map_or((x.floor() as i64, y.floor() as i64), |h| h.point);
            if self.space.wire != Some(wire) {
                self.space.wire = Some(wire);
                self.queue_terminal_redraw();
            }
            return true;
        }
        let next = self.link_hover(x, y);
        if self.space.handle != next {
            self.space.handle = next;
            self.queue_terminal_redraw();
        }
        false
    }

    pub(in crate::compositor::state) fn link_button(
        &mut self,
        location: (f64, f64),
        left: bool,
        pressed: bool,
    ) -> bool {
        let (x, y) = self.space_point(location);
        if let Some(mut wire) = self.space.wire.take() {
            if left && !pressed && wire.pick_up(location, (x.floor() as i64, y.floor() as i64)) {
                self.space.wire = Some(wire);
            } else if left && let Some(dest) = self.link_destination(wire, x, y) {
                self.drop_wire(wire, dest.pane);
            } else if left
                && !pressed
                && wire.original.is_none()
                && self
                    .space
                    .at(x, y, &self.window_panes, &self.terminal_visible_panes)
                    .is_none()
                && self.can_launch_wire_picker(wire.from.pane)
            {
                self.launch_wire_picker(wire.from.pane, (x, y));
            } else if left
                && pressed
                && let Some(old) = wire.picked_link()
                && self
                    .space
                    .at(x, y, &self.window_panes, &self.terminal_visible_panes)
                    .is_none()
                && self.link_hover(x, y).is_none()
            {
                self.edit_connection(old, None);
            }
            self.queue_terminal_redraw();
            return true;
        }
        if !left || !pressed || self.space.transition.is_some() {
            return false;
        }
        self.space.handle = None;
        let Some(hover) = self.link_hover(x, y) else {
            return false;
        };
        if hover.connection.is_none() && !hover.handle.hit(x, y) {
            return false;
        }
        // The extra hit area above a pane's top port can overlap the
        // dashed group handle. Keep the handle draggable along its full width.
        if hover.handle.point.1 != y.floor() as i64 && self.space.snapshot_header((x, y)).is_some()
        {
            return false;
        }
        self.cancel_space_camera();
        self.space.last_blank_click = None;
        self.space.wire = Some(Wire::start(hover, location));
        self.queue_terminal_redraw();
        true
    }

    fn can_launch_wire_picker(&self, source: PaneId) -> bool {
        let Some(mux) = &self.multiplexer else {
            return false;
        };
        let Some(origin) = mux.pane(source) else {
            return false;
        };
        if !origin.is_open()
            || self.closing_panes.contains(&source)
            || origin.is_dialog()
            || origin.remote().is_some()
            || origin.component_name().is_some()
        {
            return false;
        }
        !mux.panes().any(|(id, other)| {
            other.is_open()
                && !self.closing_panes.contains(&id)
                && other.component_name().is_some()
                && (other.sources.contains(&source)
                    || other.destination.is_some_and(|d| d.pane == source)
                    || origin.sources.contains(&id)
                    || origin.destination.is_some_and(|d| d.pane == id))
        })
    }

    fn launch_wire_picker(&mut self, source: PaneId, drop: (f64, f64)) {
        let source_bounds = self
            .space
            .item(&Target::Terminal(source))
            .map(|item| self.space.geometry(item));
        let launch = crate::components::Launch {
            name: "picker",
            confirm: false,
            scope: Default::default(),
            file: None,
            position: None,
        };
        let result = match self.open_component_for_pane(launch, source) {
            Ok(result) => result,
            Err(error) => {
                self.notify(
                    Kind::Warning,
                    "Could not open Components",
                    error.message,
                    None,
                );
                return;
            }
        };
        let Some(id) = result["id"]
            .as_str()
            .and_then(|s| s.strip_prefix("pane-"))
            .and_then(|n| n.parse().ok())
            .and_then(PaneId::from_external)
        else {
            return;
        };
        if let Some(bounds) = source_bounds
            && let Some((px, py, w, h)) = self
                .space
                .items
                .iter_mut()
                .find(|item| item.target == Target::Terminal(id))
                .map(|item| {
                    let (px, py) = wire_picker_position(bounds, drop, (item.width, item.height));
                    item.x = px;
                    item.y = py;
                    item.moved = true;
                    (px, py, item.width, item.height)
                })
        {
            let (cols, rows) = self.terminal_size();
            let in_view = px >= self.space.x.floor()
                && py >= self.space.y.floor()
                && px + f64::from(w) <= self.space.x.floor() + f64::from(cols)
                && py + f64::from(h) <= self.space.y.floor() + f64::from(rows);
            if !in_view {
                self.follow_space_pane();
            }
        }
        self.schedule_save();
        if let Err(error) = self.update_space_placements(true) {
            self.stop_with_error(error.context("open wire components picker"));
        }
    }

    fn drop_wire(&mut self, wire: Wire, dest: PaneId) {
        let (source, target) = wire.link(dest);
        if let Some(old) = wire.original {
            self.edit_connection(old, Some((source, target)));
        } else if let Err(error) = self.set_link(source, target, true) {
            self.notify(Kind::Warning, "Invalid connection", error.message, None);
        }
    }

    fn connected(&self, source: PaneId, target: PaneId) -> bool {
        self.multiplexer
            .as_ref()
            .and_then(|m| m.pane(target))
            .is_some_and(|p| p.sources.contains(&source))
            || self
                .multiplexer
                .as_ref()
                .and_then(|m| m.pane(source))
                .and_then(|p| p.destination)
                .is_some_and(|d| d.pane == target)
    }

    fn edit_connection(&mut self, old: Link, new: Option<Link>) {
        if !self.connected(old.0, old.1)
            || self.closing_panes.contains(&old.0)
            || self.closing_panes.contains(&old.1)
        {
            return;
        }
        // Validate and connect first. A rejected drop must leave the graph intact.
        if let Some((source, target)) = new {
            if (source, target) == old {
                return;
            }
            match self.update_link(source, target, true) {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    self.notify(Kind::Warning, "Invalid connection", error.message, None);
                    return;
                }
            }
        }
        // Replacing a single paste destination already removed its old edge.
        if let Some((source, target)) = new
            && !self.connected(old.0, old.1)
        {
            self.notify_connection("Reconnected", source, target);
            return;
        }
        match self.update_link(old.0, old.1, false) {
            Ok(true) => {
                let (source, target) = new.unwrap_or(old);
                let summary = if new.is_some() {
                    "Reconnected"
                } else {
                    "Disconnected"
                };
                self.notify_connection(summary, source, target);
            }
            Ok(false) => {}
            Err(error) => self.notify(Kind::Warning, "Connection changed", error.message, None),
        }
    }

    pub(in crate::compositor::state) fn link_hint(&self) -> Option<&'static str> {
        self.space.wire?.picked_link()?;
        Some("Click empty space or Del to disconnect · Esc cancel")
    }

    pub(in crate::compositor::state) fn delete_link(&mut self) -> bool {
        let Some(link) = self.space.wire.and_then(Wire::picked_link) else {
            return false;
        };
        self.cancel_link();
        self.edit_connection(link, None);
        true
    }

    pub(in crate::compositor::state) fn cancel_link(&mut self) -> bool {
        self.space.handle = None;
        if self.space.wire.take().is_none() {
            return false;
        }
        self.queue_terminal_redraw();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_either_end_preserves_the_direction_in_a_one_cell_gap() {
        let source = PaneId::first();
        let target = PaneId::from_external(2).unwrap();
        let other = PaneId::from_external(3).unwrap();
        let c = Connection::new((source, (-2, -3)), (target, (1, -1)), true);
        let drag = |x, y| Wire::start(c.hit(x, y, None).unwrap().1, (x, y));
        let input = drag(1.5, -1.1);
        assert_eq!(input.link(other), (source, other));
        let output = drag(-1.5, -2.0);
        assert_eq!(output.link(other), (other, target));
        assert!(c.hit(-1.5, -2., Some(other)).is_none());
        let c = Connection::new((source, (2, 1)), (target, (4, 1)), false);
        assert_eq!(c.hit(3.1, 1.5, None).unwrap().1.handle.pane, source);
        assert_eq!(c.hit(3.9, 1.5, None).unwrap().1.handle.pane, target);
    }

    #[test]
    fn clicking_an_endpoint_keeps_the_other_end_and_direction() {
        let a = PaneId::first();
        let b = PaneId::from_external(2).unwrap();
        let c = PaneId::from_external(3).unwrap();
        let link = Connection::new((a, (2, 1)), (b, (8, 1)), false);
        for (x, fixed, expected) in [(3.1, b, (c, b)), (7.9, a, (a, c))] {
            let hover = link.hit(x, 1.5, None).unwrap().1;
            let mut wire = Wire::start(hover, (x, 1.5));
            assert_eq!(wire.picked_link(), None);
            assert!(wire.pick_up((x, 1.5), (x.floor() as i64, 1)));
            assert_eq!(wire.picked_link(), Some((a, b)));
            assert!(!wire.pick_up((x, 1.5), (0, 0)));
            assert_eq!(wire.from.pane, fixed);
            assert_eq!(wire.link(c), expected);
            assert_eq!(wire.to, (x.floor() as i64, 1));
        }
    }

    #[test]
    fn handles_stay_outside_even_and_negative_cell_bounds() {
        assert_eq!(
            handles((-3.5, -1.2, 4, 3)),
            [(-5, -1), (0, -1), (-3, -3), (-3, 1)]
        );
    }

    #[test]
    fn wire_picker_position_stays_clear_of_source_on_every_side() {
        let source = (-10.4, 5.7, 20, 10); // floor => (-11, 5) .. (9, 15)
        let size = (16, 8);
        assert_eq!(
            wire_picker_position(source, (10.0, 10.0), size),
            (11.0, 6.0)
        );
        assert_eq!(
            wire_picker_position(source, (14.0, 10.0), size),
            (14.0, 6.0)
        );
        assert_eq!(
            wire_picker_position(source, (-12.0, 10.0), size),
            (-29.0, 6.0)
        );
        assert_eq!(
            wire_picker_position(source, (0.0, 16.0), size),
            (-8.0, 17.0)
        );
        assert_eq!(wire_picker_position(source, (0.0, 4.0), size), (-8.0, -5.0));
    }
}
