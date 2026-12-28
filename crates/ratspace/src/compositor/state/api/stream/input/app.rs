//! Translate viewer events directly to the target window without changing
//! the active workspace, camera or multiplexer selection.
use super::State;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState, Keycode},
    desktop::WindowSurfaceType,
    input::{
        keyboard::{FilterResult, Keysym},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Point, SERIAL_COUNTER},
};

impl State {
    pub(super) fn stream_app(&mut self, surface: WlSurface, event: Event) {
        if self.layer_focus.is_some() {
            return;
        }
        let time = self.start_time.elapsed().as_millis() as u32;
        let Some(kbd) = self.seat.get_keyboard() else {
            return;
        };
        if kbd.is_grabbed()
            && kbd
                .current_focus()
                .is_none_or(|s| self.app_root_surface(&s) != surface)
        {
            return;
        }
        let old = kbd.current_focus();
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let Some(keys) = self.stream_keys(key) else {
                    return;
                };
                kbd.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
                for (key, state) in keys
                    .iter()
                    .map(|k| (*k, KeyState::Pressed))
                    .chain(keys.iter().rev().map(|k| (*k, KeyState::Released)))
                {
                    kbd.input::<(), _>(
                        self,
                        key,
                        state,
                        SERIAL_COUNTER.next_serial(),
                        time,
                        |_, _, _| FilterResult::Forward,
                    );
                }
            }
            Event::Mouse(mouse) => {
                let Some(ptr) = self.seat.get_pointer() else {
                    return;
                };
                if ptr.is_grabbed()
                    && ptr
                        .current_focus()
                        .is_none_or(|s| self.app_root_surface(&s) != surface)
                {
                    return;
                }
                let Some(window) = self
                    .desktop
                    .elements()
                    .find(|win| win.toplevel().is_some_and(|t| t.wl_surface() == &surface))
                    .cloned()
                else {
                    return;
                };
                let geometry = window.geometry();
                let location = geometry.loc.to_f64()
                    + Point::from((
                        f64::from(mouse.column) * f64::from(geometry.size.w) / 65536.,
                        f64::from(mouse.row) * f64::from(geometry.size.h) / 65536.,
                    ));
                let under = window
                    .surface_under(location, WindowSurfaceType::ALL)
                    .map(|(s, offset)| (s, offset.to_f64()));
                ptr.motion(
                    self,
                    under,
                    &MotionEvent {
                        location,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );
                match mouse.kind {
                    MouseEventKind::Down(b) | MouseEventKind::Up(b) => {
                        let down = matches!(mouse.kind, MouseEventKind::Down(_));
                        if down {
                            kbd.set_focus(self, Some(surface), SERIAL_COUNTER.next_serial());
                        }
                        let button = match b {
                            MouseButton::Left => 0x110,
                            MouseButton::Right => 0x111,
                            MouseButton::Middle => 0x112,
                        };
                        ptr.button(
                            self,
                            &ButtonEvent {
                                button,
                                state: if down {
                                    ButtonState::Pressed
                                } else {
                                    ButtonState::Released
                                },
                                serial: SERIAL_COUNTER.next_serial(),
                                time,
                            },
                        );
                    }
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                        let sign = if mouse.kind == MouseEventKind::ScrollUp {
                            -1
                        } else {
                            1
                        };
                        ptr.axis(
                            self,
                            AxisFrame::new(time)
                                .source(AxisSource::Wheel)
                                .value(Axis::Vertical, f64::from(sign * 15))
                                .v120(Axis::Vertical, sign * 120),
                        );
                    }
                    _ => {}
                }
                ptr.frame(self);
            }
            _ => return,
        }
        if !self.detached() && kbd.current_focus() != old {
            kbd.set_focus(self, old, SERIAL_COUNTER.next_serial());
        }
        let _ = self.display_handle.flush_clients();
    }

    fn stream_keys(&mut self, key: KeyEvent) -> Option<Vec<Keycode>> {
        let keyboard = self.seat.get_keyboard()?;
        let mut mods = key.modifiers;
        let wanted = match key.code {
            KeyCode::Char(c) => {
                let unshifted = "1234567890-=[]\\;',./`";
                let shift = "!@#$%^&*()_+{}|:\"<>?~";
                let c = if let Some(i) = shift.find(c) {
                    mods.insert(KeyModifiers::SHIFT);
                    unshifted.as_bytes()[i] as char
                } else if c.is_ascii_uppercase() {
                    mods.insert(KeyModifiers::SHIFT);
                    c.to_ascii_lowercase()
                } else {
                    c
                };
                KeyCode::Char(c)
            }
            code => code,
        };
        keyboard.with_xkb_state(self, |ctx| {
            let xkb = ctx.xkb().lock().unwrap();
            let layout = xkb.active_layout();
            let find = |test: &dyn Fn(Keysym) -> bool| {
                (8..=255u32).map(Keycode::from).find(|code| {
                    xkb.raw_syms_for_key_in_layout(*code, layout)
                        .first()
                        .is_some_and(|s| test(*s))
                })
            };
            let mut keys = Vec::with_capacity(4);
            for (modifier, sym) in [
                (KeyModifiers::CONTROL, Keysym::Control_L),
                (KeyModifiers::ALT, Keysym::Alt_L),
                (KeyModifiers::SHIFT, Keysym::Shift_L),
            ] {
                if mods.contains(modifier) {
                    keys.push(find(&|s| s == sym)?);
                }
            }
            keys.push(find(&|s| {
                crate::compositor::input::crossterm_key(s) == Some(wanted)
            })?);
            Some(keys)
        })
    }
}
