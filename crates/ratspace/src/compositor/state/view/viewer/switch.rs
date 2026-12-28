//! Hand the same output between live sessions.
use super::{ReturnPoint, State, Viewer, wire};
use crate::session::wire::Request;
use anyhow::{Context, Result};
use smithay::reexports::calloop::{
    LoopHandle, channel,
    timer::{TimeoutAction, Timer},
};
use std::{io, os::unix::net::UnixStream, sync::Arc};

impl Viewer {
    pub(super) fn return_point(&self) -> Option<Arc<ReturnPoint>> {
        Some(Arc::new(ReturnPoint {
            path: self.socket.peer_addr().ok()?.as_pathname()?.to_owned(),
            previous: self.previous.clone(),
        }))
    }
}

impl State {
    pub(crate) fn viewing_session(&self) -> bool {
        self.viewer.is_some()
    }

    pub(super) fn adopt_viewer(
        &mut self,
        handle: &LoopHandle<'static, State>,
        socket: UnixStream,
        previous: Option<Arc<ReturnPoint>>,
    ) -> Result<()> {
        let mut next = Viewer::new(socket, handle);
        next.previous = previous;
        let output = self.output.as_ref().context("no active display")?;
        next.resize(
            self.output_size,
            output.current_scale().fractional_scale(),
            self.tty_pointer.is_some(),
            self.render_node,
            output.current_mode(),
        )?;
        let focus = self.host_clipboard_focus();
        if let Some(focused) = focus {
            next.send(Request::Clipboard)?;
            next.send(Request::Focus(focused))?;
        }
        if let Some(keyboard) = self.seat.get_keyboard() {
            next.send(Request::CapsLock(keyboard.modifier_state().caps_lock))?;
        }
        next.switching = true;
        let next = next.watch()?;
        self.viewer = Some(next);
        #[cfg(feature = "tty")]
        self.activate_tty_portals();
        if let Some(focused) = focus {
            self.clipboard_focus(focused);
        }
        self.request_redraw();
        Ok(())
    }

    pub(super) fn fade_in_session(&mut self) {
        let Some(viewer) = self.viewer.as_mut() else {
            return;
        };
        if !std::mem::take(&mut viewer.switching) || self.animations.tab.is_zero() {
            return;
        }
        viewer.fade = Some(crate::compositor::animation::Animation::new(
            std::time::Instant::now(),
            self.animations.tab,
        ));
        if viewer
            .handle
            .insert_source(Timer::immediate(), |_, _, state| {
                let Some(alpha) = state.session_opacity() else {
                    return TimeoutAction::Drop;
                };
                state.request_redraw();
                if alpha >= 1. {
                    if let Some(viewer) = state.viewer.as_mut() {
                        viewer.fade = None;
                    }
                    TimeoutAction::Drop
                } else {
                    TimeoutAction::ToDuration(std::time::Duration::from_millis(16))
                }
            })
            .is_err()
        {
            viewer.fade = None;
        }
    }

    pub(crate) fn session_opacity(&self) -> Option<f32> {
        let t = self
            .viewer
            .as_ref()?
            .fade?
            .progress(std::time::Instant::now()) as f32;
        Some(1. - (1. - t).powi(3))
    }

    // The local handshake can wait for a busy host. Keep presenting the last
    // frame without forwarding input to a dead socket or blocking the VT.
    fn return_from_visit(&mut self) -> bool {
        let Some(viewer) = &mut self.viewer else {
            return false;
        };
        if viewer.returning {
            return true;
        }
        if viewer.closing || viewer.previous.is_none() {
            return false;
        }
        let (tx, rx) = channel::channel();
        let handle = viewer.handle.downgrade();
        let active = std::rc::Rc::downgrade(&viewer.socket);
        if viewer
            .handle
            .insert_source(rx, move |event, _, state| {
                let channel::Event::Msg(result) = event else {
                    return;
                };
                if active.strong_count() == 0 {
                    return;
                }
                let Some(handle) = handle.upgrade() else {
                    return;
                };
                match result {
                    Some((socket, previous)) => {
                        if let Err(e) = state.adopt_viewer(&handle, socket, previous) {
                            state.leave_viewer(Some(e));
                        }
                    }
                    None => state.leave_viewer(None),
                }
            })
            .is_err()
        {
            return false;
        }
        let mut previous = viewer.previous.take();
        if std::thread::Builder::new()
            .name("session-return".into())
            .spawn(move || {
                while let Some(point) = previous {
                    previous = point.previous.clone();
                    match wire::connect_path(&point.path, None) {
                        Ok(socket) => {
                            let _ = tx.send(Some((socket, previous)));
                            return;
                        }
                        Err(e) => eprintln!("ratspace: return to previous session: {e:#}"),
                    }
                }
                let _ = tx.send(None);
            })
            .is_err()
        {
            return false;
        }
        viewer.pending.clear();
        viewer.closing = true;
        viewer.returning = true;
        true
    }

    pub(super) fn viewer_disconnected(&mut self, e: io::Error) {
        let closed = matches!(
            e.kind(),
            io::ErrorKind::UnexpectedEof
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::ConnectionReset
        );
        if closed && self.return_from_visit() {
            return;
        }
        // The host has already released its output. Animate the last local
        // frame without delaying another viewer or sending any more input.
        if closed
            && !self.animations.close.is_zero()
            && let Some(viewer) = &mut self.viewer
            && viewer.frame.is_some()
        {
            viewer.collapse = Some(crate::compositor::animation::Animation::new(
                std::time::Instant::now(),
                self.animations.close,
            ));
            viewer.cursor = smithay::input::pointer::CursorImageStatus::Hidden;
            // Standalone viewers block indefinitely on Wayland or DRM events
            // while idle. Wake only for the lifetime of this transition.
            if viewer
                .handle
                .insert_source(Timer::immediate(), |_, _, state| {
                    match state.detach_progress() {
                        Some(t) if t < 1. => {
                            state.request_redraw();
                            TimeoutAction::ToDuration(std::time::Duration::from_millis(8))
                        }
                        Some(_) => {
                            state.leave_viewer(None);
                            TimeoutAction::Drop
                        }
                        None => TimeoutAction::Drop,
                    }
                })
                .is_ok()
            {
                return;
            }
        }
        self.leave_viewer((!closed).then(|| e.into()));
    }

    pub(crate) fn detach_progress(&self) -> Option<f64> {
        Some(
            self.viewer
                .as_ref()?
                .collapse?
                .progress(std::time::Instant::now()),
        )
    }

    pub(crate) fn close_output(&mut self) {
        // A second close can still exit if the host is unresponsive.
        if self
            .viewer
            .as_ref()
            .is_none_or(|v| v.closing || v.collapse.is_some())
        {
            self.leave_viewer(None);
            return;
        }
        // Keep the socket alive until the host receives the close, even if
        // earlier input is queued behind a full socket.
        self.forward(Request::Close);
    }

    pub(super) fn leave_viewer(&mut self, error: Option<anyhow::Error>) {
        self.viewer = None;
        match error {
            Some(e) => self.stop_with_error(e),
            None => self.stop(),
        }
    }
}
