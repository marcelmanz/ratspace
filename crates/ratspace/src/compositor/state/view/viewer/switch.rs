//! Hand the same output between live sessions and restore a borrowed desktop.
use super::{State, Viewer};
use crate::session::wire::{self, Request};
use anyhow::{Context, Result};
use smithay::{
    backend::input::KeyState, input::keyboard::FilterResult, reexports::calloop::LoopHandle,
    utils::SERIAL_COUNTER,
};
use std::{io, net::Shutdown, os::unix::net::UnixStream};

impl State {
    pub(crate) fn viewing_session(&self) -> bool {
        self.viewer.is_some()
    }

    pub(in crate::compositor::state::view) fn adopt_viewer(
        &mut self,
        handle: &LoopHandle<'static, State>,
        socket: UnixStream,
    ) -> Result<()> {
        let next = Viewer::new(socket);
        let output = self.output.as_ref().context("no active display")?;
        next.resize(self.output_size, output.current_scale().fractional_scale())?;
        let focus = self.host_clipboard_focus();
        if let Some(focused) = focus {
            wire::send(&next.socket, &Request::Clipboard, None)?;
            wire::send(&next.socket, &Request::Focus(focused), None)?;
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            wire::send(
                &next.socket,
                &Request::CapsLock(keyboard.modifier_state().caps_lock),
                None,
            )?;
        }
        let next = next.watch(handle)?;
        if self.viewer.is_none() {
            // A plain desktop can lend its output to a session. Release its
            // shortcuts before routing input to the guest.
            self.host_focus(false);
        }
        self.viewer = Some(next);
        if let Some(focused) = focus {
            self.clipboard_focus(focused);
        }
        self.request_redraw();
        Ok(())
    }

    pub(super) fn viewer_disconnected(&mut self, e: io::Error) {
        let closed = matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
        );
        self.leave_viewer((!closed).then(|| e.into()));
    }

    pub(crate) fn close_output(&mut self) {
        if self.viewing_session() {
            self.leave_viewer(None);
        } else {
            self.stop();
        }
    }

    pub(super) fn leave_viewer(&mut self, error: Option<anyhow::Error>) {
        if let Some(viewer) = self.viewer.take() {
            let _ = viewer.socket.shutdown(Shutdown::Both);
        }
        if self.terminal_renderer.is_none() {
            return match error {
                Some(e) => self.stop_with_error(e),
                None => self.stop(),
            };
        }
        if let Some(error) = error {
            eprintln!("ratspace: viewer disconnected: {error:#}");
        }
        // Do not leak a held leader or type a release into the local pane.
        if let Some(keyboard) = self.seat.get_keyboard() {
            for code in keyboard.pressed_keys() {
                keyboard.input::<(), _>(
                    self,
                    code,
                    KeyState::Released,
                    SERIAL_COUNTER.next_serial(),
                    0,
                    |_, _, _| FilterResult::Intercept(()),
                );
            }
        }
        if let Err(error) = self.redraw_terminal() {
            self.stop_with_error(error);
        }
        self.request_redraw();
    }
}
