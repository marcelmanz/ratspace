//! Present a session through the usual winit or DRM backend. No local PTY,
//! terminal renderer, API listener or public Wayland display is created.
use super::State;
use crate::{
    output::shared::Frame,
    session::{
        Info,
        wire::{self, Pointer, Reply, Request},
    },
};
use anyhow::{Context, Result, anyhow, bail};
use smithay::{
    backend::input::{InputBackend, InputEvent, KeyState, Keycode},
    input::{keyboard::FilterResult, pointer::CursorImageStatus},
    reexports::calloop::{EventLoop, Interest, Mode, PostAction, generic::Generic},
    utils::SERIAL_COUNTER,
};
use std::{
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
};

pub(in crate::compositor) struct Viewer {
    socket: UnixStream,
    pub(in crate::compositor::state) frame: Option<Frame>,
}

impl Viewer {
    pub(in crate::compositor) fn connect(
        event_loop: &EventLoop<'static, State>,
        info: &Info,
    ) -> Result<Self> {
        let socket = wire::connect(info)?;
        event_loop
            .handle()
            .insert_source(
                Generic::new(socket.try_clone()?, Interest::READ, Mode::Level),
                |_, socket, state| {
                    match wire::receive(socket) {
                        Ok((reply, fd)) => {
                            if let Err(error) = state.receive_view(reply, fd) {
                                state.stop_with_error(error);
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset
                            ) =>
                        {
                            state.stop()
                        }
                        Err(e) => state.stop_with_error(e.into()),
                    }
                    Ok(if state.stopped {
                        PostAction::Remove
                    } else {
                        PostAction::Continue
                    })
                },
            )
            .map_err(|e| anyhow!("watch session output: {e:?}"))?;
        Ok(Self {
            socket,
            frame: None,
        })
    }

    pub(in crate::compositor::state) fn resize(
        &self,
        (width, height): (i32, i32),
        scale: f64,
    ) -> Result<()> {
        // Keep a very large or minimized viewer usable by fitting the session
        // inside the virtual output budget. Pointer coordinates are normalized.
        let factor = (f64::from(4096 * 2160) / (f64::from(width) * f64::from(height)))
            .sqrt()
            .min(8192. / f64::from(width.max(height)))
            .min(1.);
        let width = (f64::from(width) * factor).floor().max(320.) as i32;
        let height = (f64::from(height) * factor).floor().max(200.) as i32;
        wire::send(
            &self.socket,
            &Request::Resize {
                width,
                height,
                scale,
            },
            None,
        )?;
        Ok(())
    }
}

impl State {
    fn receive_view(&mut self, reply: Reply, fd: Option<OwnedFd>) -> Result<()> {
        let viewer = self.viewer.as_mut().unwrap();
        match reply {
            Reply::Frame {
                width,
                height,
                damage,
            } => {
                let resized = fd.is_some();
                if let Some(fd) = fd {
                    viewer.frame = Some(Frame::new(fd, width, height)?);
                }
                viewer
                    .frame
                    .as_mut()
                    .context("missing initial shared frame")?
                    .update((width, height), damage)?;
                wire::send(&viewer.socket, &Request::Ready, None)?;
                // A stationary pointer sends no motion when a viewer opens
                // or resizes. Seed hit testing before the next button press.
                if resized
                    && let Some((x, y)) = self.pointer_location
                    && let Some(size) = self
                        .output
                        .as_ref()
                        .and_then(|output| self.output_geometry_size(output))
                {
                    self.forward(Request::Pointer(Pointer::position(
                        x / f64::from(size.w.max(1)),
                        y / f64::from(size.h.max(1)),
                    )));
                }
                self.request_redraw();
            }
            Reply::Cursor(icon) => {
                self.cursor_image = match icon {
                    Some(icon) => CursorImageStatus::Named(icon.parse().unwrap_or_default()),
                    None => CursorImageStatus::Hidden,
                };
                self.request_redraw();
            }
            Reply::ReadClipboard | Reply::WriteClipboard => self.transfer_viewer_clipboard(
                fd.context("missing clipboard stream")?,
                matches!(reply, Reply::ReadClipboard),
            ),
            _ => bail!("unexpected viewer packet"),
        }
        Ok(())
    }

    pub(in crate::compositor::state) fn forward(&mut self, request: Request) {
        if let Some(viewer) = &self.viewer
            && let Err(e) = wire::send(&viewer.socket, &request, None)
        {
            if matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) {
                self.stop();
            } else {
                self.stop_with_error(e.into());
            }
        }
    }

    pub(in crate::compositor::state) fn forward_pointer<I: InputBackend>(
        &mut self,
        event: InputEvent<I>,
    ) {
        let Some(size) = self
            .output
            .as_ref()
            .and_then(|output| self.output_geometry_size(output))
        else {
            return;
        };
        let extent = (f64::from(size.w.max(1)), f64::from(size.h.max(1)));
        if let Some(pointer) =
            Pointer::capture(event, self.pointer_location.unwrap_or_default(), extent)
        {
            if let Pointer::Motion(ref event) = pointer {
                self.set_pointer_location((event.data[0] * extent.0, event.data[1] * extent.1));
            }
            self.forward(Request::Pointer(pointer));
        }
    }

    pub(in crate::compositor::state) fn forward_key(
        &mut self,
        key: Keycode,
        state: KeyState,
        time: u32,
        allow_vt_switch: bool,
    ) -> Option<u8> {
        let keyboard = self.seat.get_keyboard().expect("keyboard was created");
        let mut vt = None;
        keyboard.input::<(), _>(
            self,
            key,
            state,
            SERIAL_COUNTER.next_serial(),
            time,
            |_, mods, sym| {
                if allow_vt_switch && state == KeyState::Pressed {
                    vt = crate::compositor::input::vt_switch_target(
                        sym.raw_latin_sym_or_raw_current_sym(),
                        mods.ctrl,
                        mods.alt,
                    );
                }
                FilterResult::Intercept(())
            },
        );
        if vt.is_none() {
            self.forward(Request::Key {
                code: key.raw(),
                pressed: state == KeyState::Pressed,
                time,
            });
        }
        vt
    }
}
