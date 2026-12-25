//! Pointer input for the leader overlay and external layer surfaces.

use smithay::{
    backend::input::{
        Axis, ButtonState, Event, InputBackend, InputEvent, MouseButton, PointerAxisEvent,
        PointerButtonEvent,
    },
    input::pointer::AxisFrame,
};

use super::State;

impl State {
    fn status_hit(&self, point: (f64, f64)) -> Option<(usize, f64, f64, f64, f64)> {
        let (_, (width, height), _, opacity) = self.status_overlay()?;
        let scale = self.output.as_ref()?.current_scale().fractional_scale();
        let left = f64::from(self.output_size.0) - width as f64;
        let top = self.animated_bar_y(height, opacity);
        let x = point.0 * scale;
        let y = point.1 * scale;
        if x < left
            || x >= f64::from(self.output_size.0)
            || y < top
            || y >= (top + height as f64).min(f64::from(self.output_size.1))
        {
            return None;
        }
        let renderer = self.terminal_renderer.as_ref()?;
        let cell = renderer.tab_cell_width() as f64;
        let (index, start, cols) = renderer.status_hit(((x - left) / cell).floor() as u16)?;
        Some((
            index,
            (left + f64::from(start) * cell) / scale,
            top / scale,
            f64::from(cols) * cell / scale,
            height as f64 / scale,
        ))
    }

    fn status_click(&mut self, point: (f64, f64), button: u32) -> bool {
        let Some((index, left, top, width, height)) = self.status_hit(point) else {
            return false;
        };
        let Some(block) = self.status_blocks.get(index) else {
            return false;
        };
        let modifiers = self
            .seat
            .get_keyboard()
            .expect("keyboard was created")
            .modifier_state();
        let mut keys = Vec::new();
        if modifiers.shift {
            keys.push("Shift");
        }
        if modifiers.ctrl {
            keys.push("Control");
        }
        if modifiers.alt {
            keys.push("Mod1");
        }
        if modifiers.logo {
            keys.push("Mod4");
        }
        let mut event = serde_json::json!({
            "button": button,
            "x": point.0 as i32, "y": point.1 as i32,
            "output_x": point.0 as i32, "output_y": point.1 as i32,
            "relative_x": (point.0 - left) as i32, "relative_y": (point.1 - top) as i32,
            "width": width.ceil() as i32, "height": height.ceil() as i32, "modifiers": keys,
        });
        if let Some(name) = &block.name {
            event["name"] = serde_json::json!(name);
        }
        if let Some(instance) = &block.instance {
            event["instance"] = serde_json::json!(instance);
        }
        if let Some(source) = &mut self.status_provider {
            source.provider.click(&event);
        }
        true
    }

    pub(super) fn process_overlay_pointer<I: InputBackend>(
        &mut self,
        event: InputEvent<I>,
    ) -> Option<InputEvent<I>> {
        match event {
            InputEvent::PointerButton { event } => {
                let code = event.button_code();
                if event.state() == ButtonState::Released
                    && self.overlay_pointer_buttons.remove(&code)
                {
                    return None;
                }
                let point = self.pointer_location.unwrap_or((0.0, 0.0));
                if event.state() == ButtonState::Pressed && self.leader_pressed_at.is_some() {
                    let button = match event.button() {
                        Some(MouseButton::Left) => 1,
                        Some(MouseButton::Middle) => 2,
                        Some(MouseButton::Right) => 3,
                        _ => 0,
                    };
                    if button != 0 && self.status_click(point, button) {
                        self.overlay_pointer_buttons.insert(code);
                        return None;
                    }
                    if button == 1
                        && let Some(tab) = self.tab_at_pointer(point)
                    {
                        self.overlay_pointer_buttons.insert(code);
                        if let Err(error) = self.select_tab(tab) {
                            self.stop_with_error(error.context("select workspace"));
                        }
                        if self.space.visible {
                            self.sync_space_layout();
                            let target = self
                                .app_focus
                                .clone()
                                .map(super::space::Target::App)
                                .or_else(|| {
                                    self.multiplexer.as_ref().map(|mux| {
                                        super::space::Target::Terminal(mux.active_pane_id())
                                    })
                                });
                            self.space.selected = target.clone();
                            self.space_focus(target);
                            if let Err(error) = self.update_space_placements(true) {
                                self.stop_with_error(error.context("refresh space"));
                            }
                            self.pan_space_tab();
                        }
                        return None;
                    }
                }
                Some(InputEvent::PointerButton { event })
            }
            InputEvent::PointerAxis { event } => {
                let point = self.pointer_location.unwrap_or((0.0, 0.0));
                if self.leader_pressed_at.is_some() && self.status_hit(point).is_some() {
                    let amount = event
                        .amount_v120(Axis::Vertical)
                        .or_else(|| event.amount(Axis::Vertical))
                        .unwrap_or(0.0);
                    if amount != 0.0 {
                        self.status_click(point, if amount < 0.0 { 4 } else { 5 });
                    }
                    return None;
                }
                Some(InputEvent::PointerAxis { event })
            }
            event => Some(event),
        }
    }

    pub(super) fn process_layer_pointer<I: InputBackend>(
        &mut self,
        event: InputEvent<I>,
    ) -> Option<InputEvent<I>> {
        match event {
            InputEvent::PointerButton { event } => {
                let code = event.button_code();
                let point = self.pointer_location.unwrap_or((0.0, 0.0));
                if event.state() == ButtonState::Released
                    && self.layer_pointer_buttons.remove(&code)
                {
                    self.send_layer_button(code, event.state(), Event::time(&event) as u32);
                    return None;
                }
                if event.state() == ButtonState::Pressed {
                    if let Some((_, _, keyboard)) = self.layer_at_pointer(point) {
                        if let Some(surface) = keyboard
                            && self.exclusive_layer().is_none()
                        {
                            self.focus_layer(surface);
                        }
                        self.send_pointer_motion(point.into(), Event::time(&event) as u32);
                        self.send_layer_button(code, event.state(), Event::time(&event) as u32);
                        self.layer_pointer_buttons.insert(code);
                        return None;
                    }
                    if self.exclusive_layer().is_none() {
                        self.restore_layer_focus();
                    }
                }
                Some(InputEvent::PointerButton { event })
            }
            InputEvent::PointerAxis { event } => {
                let point = self.pointer_location.unwrap_or((0.0, 0.0));
                if self.layer_at_pointer(point).is_none() {
                    return Some(InputEvent::PointerAxis { event });
                }
                self.send_pointer_motion(point.into(), Event::time(&event) as u32);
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
                    if let Some(value) = event.amount_v120(axis) {
                        frame = frame.v120(axis, value as i32);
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

    fn send_layer_button(&mut self, button: u32, state: ButtonState, time: u32) {
        let pointer = self.seat.get_pointer().expect("pointer was created");
        pointer.button(
            self,
            &smithay::input::pointer::ButtonEvent {
                button,
                state,
                time,
                serial: smithay::utils::SERIAL_COUNTER.next_serial(),
            },
        );
        pointer.frame(self);
    }
}
