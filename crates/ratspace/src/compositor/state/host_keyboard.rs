//! Synchronize keys and locks across focus changes in a nested window.
mod selection;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

use super::State;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use smithay::{
    backend::{
        input::{KeyState, Keycode},
        renderer::gles::GlesRenderer,
        winit::WinitGraphicsBackend,
    },
    input::keyboard::Keysym,
    utils::{Clock, Monotonic, SERIAL_COUNTER},
};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
    backend::Backend,
    protocol::{wl_keyboard, wl_registry, wl_seat},
};

impl State {
    pub(crate) fn host_focus(&mut self, focused: bool) {
        self.clipboard_focus(focused);
        let keyboard = self.seat.get_keyboard().expect("keyboard was created");
        let time = Clock::<Monotonic>::new().now().as_micros() as u32;
        if focused {
            // Wayland reports keys already held on entry without a key press.
            // Restore modifiers only. Never type text or toggle a lock here.
            if let Some(keys) = self.host_locks.as_mut().and_then(HostLocks::enter_keys)
                && !keys.is_empty()
            {
                let modifiers = keyboard.with_xkb_state(self, |ctx| {
                    let xkb = ctx.xkb().lock().unwrap();
                    let layout = xkb.active_layout();
                    held_modifiers(&keys, |code| {
                        xkb.raw_syms_for_key_in_layout(code, layout)
                            .first()
                            .copied()
                    })
                });
                for code in modifiers {
                    self.process_key(code, KeyState::Pressed, time, false);
                }
            }
        } else {
            self.pending_hover = None;
            self.compose.reset();
            if self.selecting.take().is_some() {
                self.space.pointer_to_app.remove(&0x110);
            }
            // The host sends subsequent releases to the new window. Use the
            // normal route to update XKB, Wayland clients and held shortcuts.
            for code in keyboard.pressed_keys() {
                self.process_key(code, KeyState::Released, time, false);
            }
            self.shell_key_repeat = None;
            self.pane_repeat = None;
            self.forwarded_keys.clear();
        }
        self.forward(crate::session::wire::Request::Focus(focused));
        let _ = self.display_handle.flush_clients();
    }

    pub(crate) fn install_host_keyboard(
        &mut self,
        backend: Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>,
    ) {
        self.host_locks = HostLocks::new(backend);
    }

    /// Apply a host lock change before resolving the next key for either client.
    pub(super) fn sync_host_caps_lock(&mut self) {
        let Some(caps) = self.host_locks.as_mut().and_then(HostLocks::before_press) else {
            return;
        };
        self.forward(crate::session::wire::Request::CapsLock(caps));
        self.apply_caps_lock(caps);
    }

    pub(super) fn apply_caps_lock(&mut self, caps: bool) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let mut mods = keyboard.modifier_state();
        if mods.caps_lock == caps {
            return;
        }
        mods.caps_lock = caps;
        keyboard.set_modifier_state(mods);
        self.sync_client_modifiers();
    }

    pub(super) fn sync_client_modifiers(&mut self) {
        use smithay::input::keyboard::KeyboardTarget;
        if let Some(keyboard) = self.seat.get_keyboard()
            && let Some(surface) = keyboard.current_focus()
        {
            surface.modifiers(
                &self.seat.clone(),
                self,
                keyboard.modifier_state(),
                SERIAL_COUNTER.next_serial(),
            );
        }
    }
}

fn held_modifiers(keys: &[u8], symbol: impl Fn(Keycode) -> Option<Keysym>) -> Vec<Keycode> {
    // wl_keyboard.enter contains native-endian evdev codes. XKB adds 8.
    keys.as_chunks::<4>()
        .0
        .iter()
        .filter_map(|bytes| u32::from_ne_bytes(*bytes).checked_add(8).map(Keycode::from))
        .filter(|&code| {
            matches!(
                symbol(code),
                Some(
                    Keysym::Shift_L
                        | Keysym::Shift_R
                        | Keysym::Control_L
                        | Keysym::Control_R
                        | Keysym::Alt_L
                        | Keysym::Alt_R
                        | Keysym::Super_L
                        | Keysym::Super_R
                        | Keysym::Meta_L
                        | Keysym::Meta_R
                        | Keysym::ISO_Level3_Shift
                        | Keysym::ISO_Level5_Shift
                )
            )
        })
        .collect()
}

pub(super) struct HostLocks {
    queue: EventQueue<Locks>,
    locks: Locks,
    // Drop the guest Wayland connection before the window owning the display.
    _owner: Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>,
}

impl HostLocks {
    fn new(owner: Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>) -> Option<Self> {
        let backend = owner.borrow();
        let RawDisplayHandle::Wayland(display) = backend.window().display_handle().ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: _owner retains the window and State drops this queue before
        // the compositor drops the event loop owning winit's Wayland connection.
        let guest = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let conn = Connection::from_backend(guest);
        let mut queue = conn.new_event_queue();
        let mut locks = Locks::default();
        conn.display().get_registry(&queue.handle(), ());
        // Discover the seat and its capabilities before the first keystroke.
        queue.roundtrip(&mut locks).ok()?;
        queue.roundtrip(&mut locks).ok()?;
        queue.flush().ok()?;
        drop(backend);
        Some(Self {
            queue,
            locks,
            _owner: owner,
        })
    }

    fn enter_keys(&mut self) -> Option<Vec<u8>> {
        if self.locks.enters.is_empty() {
            self.queue.dispatch_pending(&mut self.locks).ok()?;
        }
        self.locks.enters.pop_front()
    }

    fn before_press(&mut self) -> Option<bool> {
        // Winit reads the socket. Never block or read a second time during input.
        if self.locks.presses.is_empty() {
            self.queue.dispatch_pending(&mut self.locks).ok()?;
        }
        self.locks.presses.pop_front().flatten()
    }
}

#[derive(Default)]
struct Locks {
    selection: selection::Selection,
    keyboard: Option<(u32, wl_keyboard::WlKeyboard)>,
    // Keep rapid leave/enter pairs in the same order as winit's focus events.
    enters: VecDeque<Vec<u8>>,
    caps: Option<bool>,
    pending: Option<bool>,
    // One dispatch may include multiple presses separated by lock changes.
    presses: VecDeque<Option<bool>>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Locks {
    fn event(
        this: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_seat" && version >= 3 => {
                registry.bind::<wl_seat::WlSeat, _, _>(name, 3, qh, name);
            }
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_data_device_manager" && version >= 2 => {
                this.selection.manager = Some(registry.bind(name, 2, qh, ()));
            }
            wl_registry::Event::GlobalRemove { name } => this.remove_keyboard(name),
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, u32> for Locks {
    fn event(
        this: &mut Self,
        seat: &wl_seat::WlSeat,
        event: wl_seat::Event,
        name: &u32,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = event
        {
            if !caps.contains(wl_seat::Capability::Keyboard) {
                this.remove_keyboard(*name);
            } else if this.keyboard.is_none() {
                if let Some(manager) = &this.selection.manager {
                    this.selection.device = Some(manager.get_data_device(seat, qh, ()));
                }
                this.keyboard = Some((*name, seat.get_keyboard(qh, ())));
            }
        }
    }
}

impl Locks {
    fn remove_keyboard(&mut self, name: u32) {
        if let Some((_, keyboard)) = self.keyboard.take_if(|(id, _)| *id == name) {
            keyboard.release();
            self.selection.clear();
            if let Some(device) = self.selection.device.take() {
                device.release();
            }
            self.enters.clear();
            self.presses.clear();
            self.caps = None;
            self.pending = None;
        }
    }

    fn set_locked(&mut self, mask: u32) {
        // Lock is the second core XKB modifier, between Shift and Control.
        let caps = mask & (1 << 1) != 0;
        if self.caps.replace(caps) != Some(caps) {
            self.pending = Some(caps);
        }
    }

    fn press(&mut self) {
        self.presses.push_back(self.pending.take());
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Locks {
    fn event(
        this: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Enter { .. } | wl_keyboard::Event::Leave { .. } => {
                if let wl_keyboard::Event::Enter { keys, .. } = event {
                    this.enters.push_back(keys);
                }
                this.caps = None;
                this.pending = None;
            }
            wl_keyboard::Event::Modifiers { mods_locked, .. } => this.set_locked(mods_locked),
            wl_keyboard::Event::Key {
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => this.press(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Keycode, Keysym, Locks, held_modifiers};

    #[test]
    fn focus_return_restores_both_shifts_without_replaying_text_or_locks() {
        let keys = [42_u32, 54, 30, 58, 69, 29]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect::<Vec<_>>();
        let restored = held_modifiers(&keys, |code| match code.raw() {
            50 => Some(Keysym::Shift_L),
            62 => Some(Keysym::Shift_R),
            38 => Some(Keysym::a),
            66 => Some(Keysym::Caps_Lock),
            77 => Some(Keysym::Num_Lock),
            37 => Some(Keysym::Control_L),
            _ => None,
        });
        assert_eq!(restored, [50_u32, 62, 37].map(Keycode::from));
        assert!(held_modifiers(&[], |_| unreachable!()).is_empty());
    }

    #[test]
    fn host_lock_changes_apply_to_the_next_press_in_event_order() {
        let mut locks = Locks::default();
        locks.set_locked(2);
        locks.press();
        locks.set_locked(2 | 16); // Only Num Lock changed.
        locks.press();
        locks.set_locked(16);
        locks.press();
        locks.press();
        assert_eq!(locks.presses, [Some(true), None, Some(false), None]);
    }
}
