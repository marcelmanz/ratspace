//! Pointer interaction with the space.

use smithay::backend::input::{
    AbsolutePositionEvent, Axis, ButtonState, Event, GesturePinchUpdateEvent, InputBackend,
    InputEvent, MouseButton, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
};

use super::State;

impl State {
    /// Keep the corner easy to grab even when the space is zoomed out.
    pub(super) fn space_resize_hit(
        &self,
        target: &super::space::Target,
        world: (f64, f64),
    ) -> Option<(u16, u16)> {
        let item = self.space.item(target)?;
        let (x, y, width, height) = self.space.geometry(item);
        let (cell_width, cell_height) = self.space_cell_size().unwrap_or((1.0, 1.0));
        let hit_width = (12.0 / cell_width).max(1.0).min(f64::from(width) / 4.0);
        let hit_height = (12.0 / cell_height).max(1.0).min(f64::from(height) / 4.0);
        (world.0 >= x.floor() + f64::from(width) - hit_width
            && world.1 >= y.floor() + f64::from(height) - hit_height)
            .then_some((width, height))
    }

    pub(super) fn process_space_pointer<I: InputBackend>(
        &mut self,
        event: InputEvent<I>,
    ) -> Option<InputEvent<I>> {
        let camera_locked = matches!(
            self.space.drag,
            Some(super::space::Drag::Resize { .. } | super::space::Drag::Snapshot { .. })
        );
        match event {
            InputEvent::PointerMotionAbsolute { event } => {
                if let Some(output) = self.output.as_ref()
                    && let Some(geometry) = self.desktop.output_geometry(output)
                {
                    let point = event.position_transformed(geometry.size);
                    self.space_motion((point.x, point.y), Event::time(&event) as u32);
                }
                None
            }
            InputEvent::PointerMotion { event } => {
                let (x, y) = self.pointer_location.unwrap_or((0.0, 0.0));
                let delta = event.delta();
                let (width, height) = self
                    .output
                    .as_ref()
                    .and_then(|output| self.desktop.output_geometry(output))
                    .map(|g| (f64::from(g.size.w), f64::from(g.size.h)))
                    .unwrap_or((f64::from(self.output_size.0), f64::from(self.output_size.1)));
                self.space_motion(
                    (
                        (x + delta.x).clamp(0.0, width),
                        (y + delta.y).clamp(0.0, height),
                    ),
                    Event::time(&event) as u32,
                );
                None
            }
            InputEvent::PointerButton { event } => {
                let location = self.pointer_location.unwrap_or((0.0, 0.0));
                let time = Event::time(&event) as u32;
                if self.space.snapshots.is_some() {
                    if event.button() == Some(MouseButton::Left) {
                        self.snapshot_button(location, event.state() == ButtonState::Pressed);
                    } else if event.state() == ButtonState::Pressed {
                        self.snapshot_key(crossterm::event::KeyCode::Esc);
                    }
                    return None;
                }
                if self.space.drag.is_none()
                    && self.space.pointer_to_app.is_empty()
                    && self.link_button(
                        location,
                        event.button() == Some(MouseButton::Left),
                        event.state() == ButtonState::Pressed,
                    )
                {
                    return None;
                }
                if event.state() == ButtonState::Released {
                    let ends_drag = match &self.space.drag {
                        Some(
                            super::space::Drag::Pan { button }
                            | super::space::Drag::Resize { button, .. },
                        ) => *button == event.button_code(),
                        Some(
                            super::space::Drag::Item { .. } | super::space::Drag::Snapshot { .. },
                        ) => event.button() == Some(MouseButton::Left),
                        None => false,
                    };
                    if ends_drag {
                        match self.space.drag.take() {
                            Some(super::space::Drag::Snapshot { panes, offset, .. }) => {
                                if offset == (0., 0.) {
                                    if let Err(error) = self.focus_snapshot(&panes) {
                                        eprintln!("ratspace: focus snapshot: {error}");
                                    }
                                } else {
                                    self.schedule_save();
                                }
                            }
                            Some(super::space::Drag::Item {
                                target,
                                changed: true,
                            }) => self.reorder_space_pane(&target),
                            Some(super::space::Drag::Resize {
                                target, original, ..
                            }) => {
                                if let Some(item) = self.space.item(&target) {
                                    self.sync_space_resize(
                                        &target,
                                        original,
                                        (item.width, item.height),
                                    );
                                }
                                if let Err(error) = self.update_space_placements(true) {
                                    self.stop_with_error(error.context("resize space pane"));
                                }
                            }
                            _ => {}
                        }
                    }
                    if self.space.pointer_to_app.remove(&event.button_code()) {
                        self.send_pointer_button(event.button_code(), event.state(), time);
                    }
                    return None;
                }
                if self.space.transition.is_some() || self.space.drag.is_some() {
                    return None;
                }
                if event.button() == Some(MouseButton::Middle) {
                    self.cancel_space_camera();
                    self.space.drag = Some(super::space::Drag::Pan {
                        button: event.button_code(),
                    });
                    return None;
                }
                let right_resize =
                    event.button() == Some(MouseButton::Right) && self.drag_leader_down();
                if event.button() != Some(MouseButton::Left) && !right_resize {
                    if matches!(self.space.focus, Some(super::space::Target::App(_))) {
                        self.send_pointer_motion(location.into(), time);
                        self.send_pointer_button(event.button_code(), event.state(), time);
                        self.space.pointer_to_app.insert(event.button_code());
                    }
                    return None;
                }
                let world = self.space_point(location);
                let target = self.space.at(
                    world.0,
                    world.1,
                    &self.window_panes,
                    &self.terminal_visible_panes,
                );
                if right_resize && target.is_none() {
                    return None;
                }
                self.cancel_space_camera();
                if let Some(target) = target {
                    self.raise_space_pane(&target);
                    self.space.last_blank_click = None;
                    let is_header = matches!(target, super::space::Target::Terminal(_))
                        && self.space.item(&target).is_some_and(|item| {
                            world.1 < self.space.geometry(item).1.floor() + 1.0
                        });
                    self.space.selected = Some(target.clone());
                    self.space_focus(Some(target.clone()));
                    let resize = right_resize || self.space_resize_hit(&target, world).is_some();
                    if let super::space::Target::Terminal(id) = &target {
                        self.space.terminal_entrances.remove(id);
                    }
                    if resize
                        && let Some((width, height)) = self
                            .space
                            .item(&target)
                            .map(|item| (item.width, item.height))
                    {
                        // Keep the camera and cell dimensions fixed under the grab.
                        self.space.handle = None;
                        self.space.pending_zoom = 0.0;
                        self.space.wheel_zoom_remainder = 0.0;
                        self.space.drag = Some(super::space::Drag::Resize {
                            button: event.button_code(),
                            target,
                            start: world,
                            original: (width, height),
                        });
                    } else if is_header || self.drag_leader_down() {
                        self.space.handle = None;
                        self.space.drag = Some(super::space::Drag::Item {
                            target,
                            changed: false,
                        });
                    } else {
                        self.send_pointer_motion(location.into(), time);
                        self.send_pointer_button(event.button_code(), event.state(), time);
                        self.space.pointer_to_app.insert(event.button_code());
                    }
                } else if let Some(panes) = self.space.snapshot_header(world) {
                    self.space.drag = Some(super::space::Drag::Snapshot {
                        panes: panes.to_vec(),
                        start: world,
                        offset: (0., 0.),
                    });
                    self.space.pending_zoom = 0.;
                    self.space.last_blank_click = None;
                } else {
                    self.space_focus(None);
                    self.space.selected = None;
                    let double = self.space.last_blank_click.is_some_and(|(when, point)| {
                        when.elapsed() < std::time::Duration::from_millis(400)
                            && (point.0 - location.0).abs() < 6.0
                            && (point.1 - location.1).abs() < 6.0
                    });
                    if double {
                        self.space.last_blank_click = None;
                        if let Err(error) = self.space_create_terminal(world.0, world.1) {
                            self.stop_with_error(error.context("create terminal"));
                        }
                    } else {
                        self.space.last_blank_click = Some((std::time::Instant::now(), location));
                        self.space.drag = Some(super::space::Drag::Pan {
                            button: event.button_code(),
                        });
                    }
                }
                let _ = self.redraw_terminal();
                self.request_redraw();
                None
            }
            InputEvent::GesturePinchBegin { .. }
            | InputEvent::GesturePinchUpdate { .. }
            | InputEvent::PointerAxis { .. }
                if camera_locked || self.space.snapshots.is_some() =>
            {
                None
            }
            InputEvent::GesturePinchBegin { .. } => {
                self.space.pinch_scale = Some(1.0);
                self.space.pinch_remainder = 0.0;
                self.cancel_space_camera();
                None
            }
            InputEvent::GesturePinchUpdate { event } => {
                let scale = event.scale();
                if scale.is_finite() && scale > 0.0 {
                    let previous = self.space.pinch_scale.replace(scale).unwrap_or(scale);
                    self.space.pinch_remainder += (scale / previous).ln() * 18.0;
                    // Reuse font sizes while retaining sub-step gesture movement.
                    let step = (self.space.pinch_remainder / 0.5).trunc() * 0.5;
                    self.space.pinch_remainder -= step;
                    self.space.pending_zoom += step as f32;
                    self.space.zoom_anchor = self.pointer_location.unwrap_or((0.0, 0.0));
                }
                None
            }
            InputEvent::GesturePinchEnd { .. } => {
                self.space.pinch_scale = None;
                self.space.pinch_remainder = 0.0;
                None
            }
            InputEvent::PointerAxis { event } => {
                let vertical = event
                    .amount(Axis::Vertical)
                    .or_else(|| event.amount_v120(Axis::Vertical).map(|v| v / 8.0))
                    .unwrap_or(0.0);
                let horizontal = event
                    .amount(Axis::Horizontal)
                    .or_else(|| event.amount_v120(Axis::Horizontal).map(|v| v / 8.0))
                    .unwrap_or(0.0);
                let modifiers = self
                    .seat
                    .get_keyboard()
                    .expect("keyboard was created")
                    .modifier_state();
                let location = self.pointer_location.unwrap_or((0.0, 0.0));
                let point = self.space_point(location);
                let over_terminal = matches!(
                    self.space.at(
                        point.0,
                        point.1,
                        &self.window_panes,
                        &self.terminal_visible_panes
                    ),
                    Some(super::space::Target::Terminal(_))
                );
                let can_swipe = over_terminal
                    && self.space.transition.is_none()
                    && !modifiers.ctrl
                    && !modifiers.alt
                    && !modifiers.logo
                    && !modifiers.shift
                    && self
                        .multiplexer
                        .as_ref()
                        .is_some_and(|mux| mux.tabs().count() > 1);
                if self.handle_tab_swipe(
                    event.source(),
                    event.amount(Axis::Horizontal),
                    event.amount(Axis::Vertical),
                    can_swipe,
                ) {
                    return None;
                }
                if modifiers.ctrl && vertical != 0.0 {
                    self.cancel_space_camera();
                    self.space.zoom_anchor = self.pointer_location.unwrap_or((0.0, 0.0));
                    let zoom = event
                        .amount_v120(Axis::Vertical)
                        .map(|value| -value / 120.0)
                        .unwrap_or(-vertical / 24.0);
                    // Reuse half-point font sizes instead of rasterizing a new font
                    // for every fractional touchpad scroll event.
                    self.space.wheel_zoom_remainder += zoom * 1.5;
                    let step = (self.space.wheel_zoom_remainder / 0.5).trunc() * 0.5;
                    self.space.wheel_zoom_remainder -= step;
                    self.space.pending_zoom += step as f32;
                    return None;
                } else if matches!(self.space.focus, Some(super::space::Target::Terminal(_)))
                    && vertical != 0.0
                    && self.scroll_terminal::<I>(location, &event)
                {
                    return None;
                } else if matches!(self.space.focus, Some(super::space::Target::App(_)))
                    && self
                        .surface_at_pointer(self.pointer_location.unwrap_or((0.0, 0.0)))
                        .is_some()
                {
                    self.forward_scroll::<I>(&event);
                    return None;
                } else {
                    self.cancel_space_camera();
                    let before = (self.space.x.floor(), self.space.y.floor());
                    let (cw, ch) = self.space_cell_size().unwrap_or((10.0, 10.0));
                    let speed = if super::touchpad::continuous(event.source()) {
                        1.8 * self.touchpad_scroll_speed
                    } else {
                        1.0
                    };
                    self.space.x += horizontal * speed / cw;
                    self.space.y += vertical * speed / ch;
                    if before == (self.space.x.floor(), self.space.y.floor()) {
                        return None;
                    }
                }
                if let Err(error) = self.update_space_placements(false) {
                    self.stop_with_error(error.context("move space"));
                }
                self.request_redraw();
                None
            }
            event => Some(event),
        }
    }

    fn space_motion(&mut self, location: (f64, f64), time: u32) {
        let old = self.pointer_location.unwrap_or(location);
        self.set_pointer_location(location);
        self.update_hover_focus();
        if self.space.snapshots.is_some() {
            self.snapshot_motion(location);
            return;
        }
        if self.space.drag.is_none()
            && self.space.pointer_to_app.is_empty()
            && self.link_motion(location)
        {
            return;
        }
        if let Some(drag) = self.space.drag.take() {
            let before = self.space_point(old);
            let after = self.space_point(location);
            let delta = (after.0 - before.0, after.1 - before.1);
            if (location.0 - old.0).abs() + (location.1 - old.1).abs() > 1.0 {
                self.space.last_blank_click = None;
            }
            let changed;
            self.space.drag = Some(match drag {
                super::space::Drag::Snapshot {
                    panes,
                    start,
                    offset,
                } => {
                    // Translate every member by the same whole cells, even if
                    // their initial positions have different fractional parts.
                    let next = ((after.0 - start.0).round(), (after.1 - start.1).round());
                    changed = next != offset
                        && self.move_space_panes(&panes, (next.0 - offset.0, next.1 - offset.1));
                    super::space::Drag::Snapshot {
                        panes,
                        start,
                        offset: next,
                    }
                }
                super::space::Drag::Pan { button } => {
                    let before = (self.space.x.floor(), self.space.y.floor());
                    self.space.x -= delta.0;
                    self.space.y -= delta.1;
                    changed = before != (self.space.x.floor(), self.space.y.floor());
                    super::space::Drag::Pan { button }
                }
                super::space::Drag::Item {
                    target,
                    changed: was_changed,
                } => {
                    changed = self.move_space_item(&target, delta);
                    super::space::Drag::Item {
                        target,
                        changed: was_changed || changed,
                    }
                }
                super::space::Drag::Resize {
                    button,
                    target,
                    start,
                    original,
                } => {
                    // Measure from the initial grab so reversing at minimum size
                    // doesn't detach the bottom-right corner from the pointer.
                    let width = f64::from(original.0) + (after.0 - start.0);
                    let height = f64::from(original.1) + (after.1 - start.1);
                    changed = self.resize_space_item(
                        &target,
                        width.round().max(8.0) as u16,
                        height.round().max(4.0) as u16,
                    );
                    super::space::Drag::Resize {
                        button,
                        target,
                        start,
                        original,
                    }
                }
            });
            if changed {
                if let Some(surface) = self.space.resizing_app() {
                    // This drag only changes the app's extent. The terminal behind
                    // it stays hidden and the other windows haven't moved.
                    if let Some(size) = self.space_app_size(surface) {
                        super::xdg_shell::resize_interactive(&self.desktop, surface, size);
                    }
                } else if let Err(error) = self.update_space_placements(false) {
                    self.stop_with_error(error.context("move space object"));
                }
                self.request_redraw();
            }
        } else {
            self.send_pointer_motion(location.into(), time);
        }
    }
}
