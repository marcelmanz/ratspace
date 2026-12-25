//! Pointer routing for multiplexer panes and Wayland surfaces.

use super::{State, panes::PanePart};
use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, ButtonState, Event, InputBackend, InputEvent, MouseButton,
        PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
    },
    desktop::WindowSurfaceType,
    input::pointer::{AxisFrame, ButtonEvent as WaylandButtonEvent, MotionEvent},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, SERIAL_COUNTER},
};

impl State {
    pub(super) fn drag_leader_down(&self) -> bool {
        let leader = if self.space.visible {
            self.bindings.space.leader
        } else {
            self.bindings.multiplexer.leader
        };
        let keyboard = self.seat.get_keyboard().expect("keyboard was created");
        super::compositor_input::held_modifiers(&keyboard.modifier_state()).contains(leader)
    }

    fn resize_pointer(&mut self, location: (f64, f64)) {
        use crate::multiplexer::SplitAxis;
        let Some((pane, axis, edge, old)) = self.resize_drag else {
            return;
        };
        let Some(output) = self.output.as_ref() else {
            return;
        };
        let Some(geometry) = self.desktop.output_geometry(output) else {
            return;
        };
        let (cols, rows) = self.terminal_size();
        let delta = match axis {
            SplitAxis::LeftRight => {
                (location.0 - old.0) * f64::from(cols) / f64::from(geometry.size.w.max(1))
            }
            SplitAxis::TopBottom => {
                (location.1 - old.1) * f64::from(rows) / f64::from(geometry.size.h.max(1))
            }
        }
        .trunc() as i16;
        if delta == 0 {
            return;
        }
        let changed = self.multiplexer.as_mut().is_some_and(|mux| {
            mux.resize_pane(
                pane,
                axis,
                edge,
                delta,
                ratatui::layout::Rect::new(0, 0, cols, rows),
            )
        });
        let next_origin = if changed {
            match axis {
                SplitAxis::LeftRight => (
                    old.0 + f64::from(delta) * f64::from(geometry.size.w) / f64::from(cols.max(1)),
                    location.1,
                ),
                SplitAxis::TopBottom => (
                    location.0,
                    old.1 + f64::from(delta) * f64::from(geometry.size.h) / f64::from(rows.max(1)),
                ),
            }
        } else {
            location
        };
        self.resize_drag = Some((pane, axis, edge, next_origin));
        if changed {
            self.pane_animations.clear();
            if let Err(error) = self.resize_terminal() {
                self.stop_with_error(error.context("resize pane"));
            }
            self.request_redraw();
        }
    }

    pub(super) fn process_pointer<I: InputBackend>(
        &mut self,
        event: InputEvent<I>,
    ) -> Option<InputEvent<I>> {
        match event {
            InputEvent::PointerMotionAbsolute { event } => {
                if let Some(output) = self.output.as_ref()
                    && let Some(geometry) = self.desktop.output_geometry(output)
                {
                    let point = event.position_transformed(geometry.size);
                    self.set_pointer_location((point.x, point.y));
                    if self.resize_drag.is_some() {
                        self.resize_pointer((point.x, point.y));
                    } else if self.dragged_pane.is_some() {
                        self.update_drag_target((point.x, point.y));
                    } else {
                        self.send_pointer_motion(point, Event::time(&event) as u32);
                    }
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
                    .map(|geometry| (f64::from(geometry.size.w), f64::from(geometry.size.h)))
                    .unwrap_or((f64::from(self.output_size.0), f64::from(self.output_size.1)));
                let point = Point::<f64, Logical>::from((
                    (x + delta.x).clamp(0.0, width),
                    (y + delta.y).clamp(0.0, height),
                ));
                self.set_pointer_location((point.x, point.y));
                if self.resize_drag.is_some() {
                    self.resize_pointer((point.x, point.y));
                } else if self.dragged_pane.is_some() {
                    self.update_drag_target((point.x, point.y));
                } else {
                    self.send_pointer_motion(point, Event::time(&event) as u32);
                }
                None
            }
            InputEvent::PointerButton { event } => {
                if event.button() == Some(MouseButton::Left) {
                    let location = self.pointer_location.unwrap_or((0.0, 0.0));
                    let leader_down = self.drag_leader_down();
                    if event.state() == ButtonState::Released && self.resize_drag.take().is_some() {
                        return None;
                    }
                    match event.state() {
                        ButtonState::Pressed => {
                            if let Some(hit) = self.pane_at_pointer(location) {
                                let pane = hit.id;
                                if !leader_down && let PanePart::Resize(axis, edge) = hit.part {
                                    self.resize_drag = Some((pane, axis, edge, location));
                                    return None;
                                }
                                let border = !matches!(hit.part, PanePart::Content);
                                let surface = self
                                    .surface_at_pointer(location)
                                    .map(|(surface, _)| surface);
                                let changed = self
                                    .multiplexer
                                    .as_mut()
                                    .is_some_and(|mux| mux.focus_pane(pane));
                                let dragging = leader_down
                                    || (surface.is_none() && matches!(hit.part, PanePart::Header));
                                self.dragged_pane = dragging.then_some(pane);
                                self.drag_offset = hit.offset;
                                self.drag_target_pane = None;
                                self.drag_preview_area = None;
                                if changed || dragging || !border || surface.is_some() {
                                    let focused = surface
                                        .clone()
                                        .or_else(|| self.focused_window_for_active_pane());
                                    self.set_app_focus(focused);
                                    let _ = self.redraw_terminal();
                                    self.request_redraw();
                                }
                                if !dragging && (!border || surface.is_some()) {
                                    let point = Point::<f64, Logical>::from(location);
                                    self.send_pointer_motion(point, Event::time(&event) as u32);
                                    self.send_pointer_button(
                                        event.button_code(),
                                        event.state(),
                                        Event::time(&event) as u32,
                                    );
                                }
                            }
                        }
                        ButtonState::Released => {
                            let was_dragging = self.dragged_pane.is_some();
                            let had_target = self.drag_target_pane.is_some();
                            let had_preview = self.drag_preview_area.is_some();
                            if let Some(source) = self.dragged_pane {
                                let is_floating = self
                                    .multiplexer
                                    .as_ref()
                                    .is_some_and(|mux| mux.pane_is_floating(source));
                                let target = self
                                    .pane_at_pointer(location)
                                    .map(|hit| hit.id)
                                    .filter(|pane| *pane != source);
                                let cancel_preview =
                                    !is_floating && target.is_none() && (had_target || had_preview);
                                if cancel_preview {
                                    // Capture the still-visible candidate layout before clearing
                                    // the drag state so cancellation animates back to the source.
                                    self.begin_pane_animation();
                                }
                                let changed = if is_floating {
                                    self.drag_preview_area.is_some_and(|area| {
                                        self.begin_pane_animation();
                                        self.multiplexer.as_mut().is_some_and(|mux| {
                                            mux.move_floating_pane(source, area.x, area.y)
                                        })
                                    })
                                } else if let Some(target) = target {
                                    self.begin_pane_animation();
                                    self.multiplexer
                                        .as_mut()
                                        .is_some_and(|mux| mux.swap_panes(source, target))
                                } else {
                                    false
                                };
                                self.dragged_pane = None;
                                self.drag_target_pane = None;
                                self.drag_preview_area = None;
                                if changed {
                                    self.finish_pane_animation();
                                    if let Err(error) = self.resize_terminal() {
                                        self.stop_with_error(error.context("move pane"));
                                    }
                                    self.request_redraw();
                                } else if cancel_preview {
                                    self.finish_pane_animation();
                                }
                            }
                            if !was_dragging {
                                let point = Point::<f64, Logical>::from(location);
                                self.send_pointer_motion(point, Event::time(&event) as u32);
                                self.send_pointer_button(
                                    event.button_code(),
                                    event.state(),
                                    Event::time(&event) as u32,
                                );
                            }
                            if was_dragging || had_target || had_preview {
                                let _ = self.redraw_terminal();
                                self.request_redraw();
                            }
                        }
                    }
                } else {
                    let point =
                        Point::<f64, Logical>::from(self.pointer_location.unwrap_or((0.0, 0.0)));
                    self.send_pointer_motion(point, Event::time(&event) as u32);
                    self.send_pointer_button(
                        event.button_code(),
                        event.state(),
                        Event::time(&event) as u32,
                    );
                }
                None
            }
            InputEvent::PointerAxis { event } => {
                if event.source() == smithay::backend::input::AxisSource::Finger
                    && event.amount(Axis::Vertical) == Some(0.0)
                {
                    self.terminal_scroll = (None, 0.0);
                }
                let point =
                    Point::<f64, Logical>::from(self.pointer_location.unwrap_or((0.0, 0.0)));
                let modifiers = self
                    .seat
                    .get_keyboard()
                    .expect("keyboard was created")
                    .modifier_state();
                let can_swipe = !modifiers.ctrl
                    && !modifiers.alt
                    && !modifiers.logo
                    && !modifiers.shift
                    && self.surface_at_pointer((point.x, point.y)).is_none()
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
                let vertical = event
                    .amount_v120(Axis::Vertical)
                    .map(|value| value / 120.0)
                    .or_else(|| event.amount(Axis::Vertical).map(|value| value / 24.0))
                    .unwrap_or(0.0);
                if vertical != 0.0 && self.scroll_terminal((point.x, point.y), vertical) {
                    return None;
                }
                self.send_pointer_motion(point, Event::time(&event) as u32);
                let mut frame = AxisFrame::new(Event::time(&event) as u32).source(event.source());
                for axis in [Axis::Horizontal, Axis::Vertical] {
                    if let Some(value) = event.amount(axis) {
                        if value == 0.0
                            && event.source() == smithay::backend::input::AxisSource::Finger
                        {
                            frame = frame.stop(axis);
                        } else if value != 0.0 {
                            frame = frame.value(axis, value);
                        }
                    }
                    if let Some(steps) = event.amount_v120(axis) {
                        frame = frame.v120(axis, steps as i32);
                    }
                    frame = frame.relative_direction(axis, event.relative_direction(axis));
                }
                let pointer = self.seat.get_pointer().expect("pointer was created");
                pointer.axis(self, frame);
                pointer.frame(self);
                None
            }
            event => Some(event),
        }
    }

    pub(super) fn surface_at_pointer(
        &self,
        location: (f64, f64),
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        if let Some((surface, origin, _)) = self.layer_at_pointer(location) {
            return Some((surface, origin));
        }
        if self.space.visible {
            if !matches!(self.space.focus, Some(super::space::Target::App(_))) {
                return None;
            }
            let point = Point::<f64, Logical>::from(location);
            return self.desktop.elements().rev().find_map(|window| {
                let surface = window.toplevel()?.wl_surface();
                if self.space.focus.as_ref() != Some(&super::space::Target::App(surface.clone())) {
                    return None;
                }
                let mapping = self.window_mapping(window)?;
                if !mapping.contains(point) {
                    return None;
                }
                let local = mapping.window_point(point);
                let (surface, offset) = window.surface_under(local, WindowSurfaceType::ALL)?;
                Some((surface, offset.to_f64()))
            });
        }
        let point = Point::<f64, Logical>::from(location);
        let mut windows: Vec<_> = self.desktop.elements().rev().cloned().collect();
        windows.sort_by_key(|window| {
            let is_floating = window
                .toplevel()
                .and_then(|toplevel| self.window_pane_id(toplevel.wl_surface()))
                .is_some_and(|pane| {
                    self.multiplexer
                        .as_ref()
                        .is_some_and(|multiplexer| multiplexer.pane_is_floating(pane))
                });
            !is_floating
        });
        windows.into_iter().find_map(|window| {
            let surface = window.toplevel()?.wl_surface();
            if !self.multiplexer.as_ref().is_some_and(|multiplexer| {
                self.window_pane_id(surface)
                    .is_some_and(|pane| multiplexer.pane_is_visible(pane))
            }) {
                return None;
            }
            if self
                .window_pane_id(surface)
                .is_some_and(|pane| self.terminal_visible_panes.contains(&pane))
            {
                return None;
            }
            let mapping = self.window_mapping(&window)?;
            if !mapping.contains(point) {
                return None;
            }
            let local = mapping.window_point(point);
            let (surface, offset) = window.surface_under(local, WindowSurfaceType::ALL)?;
            Some((surface, offset.to_f64()))
        })
    }

    pub(super) fn send_pointer_motion(&mut self, location: Point<f64, Logical>, time: u32) {
        let focus = self.surface_at_pointer((location.x, location.y));
        let pointer = self.seat.get_pointer().expect("pointer was created");
        if (focus.is_none() && !pointer.is_grabbed()) || self.terminal_grabbed() {
            self.terminal_pointer_motion((location.x, location.y));
        }
        let focus = if self.terminal_grabbed() { None } else { focus };
        // A click grab keeps sending motion to its original surface even when
        // the cursor leaves it. Continue using that window's coordinate system.
        let target = if pointer.is_grabbed() {
            pointer.current_focus()
        } else {
            focus.as_ref().map(|(surface, _)| surface.clone())
        };
        let location = target
            .and_then(|surface| {
                let root = self.app_root_surface(&surface);
                let window = self
                    .desktop
                    .elements()
                    .find(|window| window.toplevel().is_some_and(|t| t.wl_surface() == &root))?;
                Some(self.window_mapping(window)?.window_point(location))
            })
            .unwrap_or(location);
        pointer.motion(
            self,
            focus,
            &MotionEvent {
                location,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
    }

    pub(super) fn send_pointer_button(
        &mut self,
        button: u32,
        state: smithay::backend::input::ButtonState,
        time: u32,
    ) {
        let pointer = self.seat.get_pointer().expect("pointer was created");
        let is_terminal = !pointer.is_grabbed()
            && self
                .pointer_location
                .is_some_and(|location| self.surface_at_pointer(location).is_none());
        if (is_terminal || self.terminal_grabbed())
            && self.terminal_pointer_button(
                button,
                state == smithay::backend::input::ButtonState::Pressed,
            )
        {
            return;
        }
        pointer.button(
            self,
            &WaylandButtonEvent {
                button,
                state,
                serial: SERIAL_COUNTER.next_serial(),
                time,
            },
        );
        pointer.frame(self);
    }

    fn update_drag_target(&mut self, location: (f64, f64)) {
        let source = self.dragged_pane;
        let floating = source.is_some_and(|source| {
            self.multiplexer
                .as_ref()
                .is_some_and(|multiplexer| multiplexer.pane_is_floating(source))
        });
        let target = (!floating)
            .then(|| self.pane_at_pointer(location).map(|hit| hit.id))
            .flatten()
            .filter(|pane| Some(*pane) != source);
        let preview = floating.then(|| self.drag_preview_at(location)).flatten();
        if self.drag_target_pane != target || self.drag_preview_area != preview {
            self.begin_pane_animation();
            self.drag_target_pane = target;
            self.drag_preview_area = preview;
            self.finish_pane_animation();
        }
    }

    fn drag_preview_at(&self, location: (f64, f64)) -> Option<ratatui::layout::Rect> {
        let source = self.dragged_pane?;
        let (_, source_area) = self
            .pane_arrangement()
            .into_iter()
            .find(|(pane, _)| *pane == source)?;
        let (cols, rows) = self.terminal_size();
        let output = self.output.as_ref()?;
        let output_size = self.desktop.output_geometry(output)?.size;
        if cols == 0 || rows == 0 || output_size.w <= 0 || output_size.h <= 0 {
            return None;
        }
        let col = (location.0 / f64::from(output_size.w) * f64::from(cols)).floor() as u16;
        let row = (location.1 / f64::from(output_size.h) * f64::from(rows)).floor() as u16;
        let width = source_area.width.min(cols).max(1);
        let height = source_area.height.min(rows).max(1);
        let x = col
            .saturating_sub(self.drag_offset.0)
            .min(cols.saturating_sub(width));
        let y = row
            .saturating_sub(self.drag_offset.1)
            .min(rows.saturating_sub(height));
        Some(ratatui::layout::Rect::new(x, y, width, height))
    }
}
