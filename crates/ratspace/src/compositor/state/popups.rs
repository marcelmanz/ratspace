//! XDG menus, tooltips and extension panels stay in the app's coordinate system.

use smithay::{
    desktop::{
        PopupKeyboardGrab, PopupKind, PopupPointerGrab, PopupUngrabStrategy,
        find_popup_root_surface, get_popup_toplevel_coords,
    },
    input::{Seat, pointer::Focus},
    reexports::wayland_server::protocol::{wl_seat::WlSeat, wl_surface::WlSurface},
    utils::{Rectangle, SERIAL_COUNTER, Serial},
    wayland::shell::xdg::{PopupSurface, PositionerState},
};

use super::State;

impl State {
    pub(super) fn position_popup(&self, popup: &PopupSurface, positioner: PositionerState) {
        let kind = PopupKind::Xdg(popup.clone());
        let size = find_popup_root_surface(&kind).ok().and_then(|root| {
            self.desktop
                .elements()
                .find(|window| window.toplevel().is_some_and(|t| t.wl_surface() == &root))
                .map(|window| window.geometry().size)
                .filter(|size| size.w > 0 && size.h > 0)
        });
        let geometry = if let Some(size) = size {
            // Nested positioners are relative to the parent menu's geometry.
            let offset = get_popup_toplevel_coords(&kind);
            let area = Rectangle::new((-offset.x, -offset.y).into(), size);
            positioner.get_unconstrained_geometry(area)
        } else {
            positioner.get_geometry()
        };
        popup.with_pending_state(|state| {
            state.geometry = geometry;
            state.positioner = positioner;
        });
    }

    pub(super) fn grab_popup(&mut self, popup: PopupSurface, seat: WlSeat, serial: Serial) {
        let Some(seat) = Seat::<Self>::from_resource(&seat) else {
            return;
        };
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = find_popup_root_surface(&kind) else {
            return;
        };
        let Some(keyboard) = seat.get_keyboard() else {
            return;
        };
        if keyboard
            .current_focus()
            .is_none_or(|focus| self.app_root_surface(&focus) != root)
        {
            popup.send_popup_done();
            return;
        }
        let Ok(mut grab) = self.popups.grab_popup(root, kind, &seat, serial) else {
            return;
        };
        let previous = grab.previous_serial().unwrap_or(serial);
        let pointer = seat.get_pointer();
        if (keyboard.is_grabbed() && !keyboard.has_grab(serial) && !keyboard.has_grab(previous))
            || pointer
                .as_ref()
                .is_some_and(|p| p.is_grabbed() && !p.has_grab(serial) && !p.has_grab(previous))
        {
            grab.ungrab(PopupUngrabStrategy::All);
            return;
        }
        keyboard.set_focus(self, grab.current_grab(), serial);
        keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
        if let Some(pointer) = pointer {
            pointer.set_grab(self, PopupPointerGrab::new(&grab), serial, Focus::Keep);
        }
        self.popup_grab = Some(grab);
    }

    /// A compositor shortcut can change panes without generating an outside click.
    pub(super) fn release_popup_grab(&mut self, next: Option<&WlSurface>) {
        let Some(grab) = &self.popup_grab else { return };
        if !grab.has_ended()
            && next.is_some_and(|surface| {
                grab.current_grab().is_some_and(|current| {
                    self.app_root_surface(&current) == self.app_root_surface(surface)
                })
            })
        {
            return;
        }
        let mut grab = self.popup_grab.take().unwrap();
        if !grab.has_ended() {
            grab.ungrab(PopupUngrabStrategy::All);
        }
        if let Some(keyboard) = self.seat.get_keyboard()
            && keyboard.has_grab(grab.serial())
        {
            keyboard.unset_grab(self);
        }
        if let Some(pointer) = self.seat.get_pointer()
            && pointer.has_grab(grab.serial())
        {
            pointer.unset_grab(
                self,
                SERIAL_COUNTER.next_serial(),
                self.start_time.elapsed().as_millis() as u32,
            );
        }
    }
}
