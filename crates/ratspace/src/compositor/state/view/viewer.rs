//! Present a session through the current winit window or DRM output.
mod input;
mod switch;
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
    reexports::calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, generic::Generic},
    utils::SERIAL_COUNTER,
};
use std::{
    collections::VecDeque,
    io,
    os::{fd::OwnedFd, unix::net::UnixStream},
    rc::Rc,
};

pub(in crate::compositor) struct Viewer {
    socket: Rc<UnixStream>,
    handle: LoopHandle<'static, State>,
    pending: VecDeque<Request>,
    pub(in crate::compositor::state) cursor: CursorImageStatus,
    pub(in crate::compositor::state) frame: Option<Frame>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        // Wake and retire any watcher that still holds a duplicate descriptor.
        let _ = self.socket.shutdown(std::net::Shutdown::Both);
    }
}

impl Viewer {
    pub(in crate::compositor) fn connect(
        event_loop: &EventLoop<'static, State>,
        info: &Info,
    ) -> Result<Self> {
        Self::new(wire::connect(info)?, &event_loop.handle()).watch()
    }

    fn new(socket: UnixStream, handle: &LoopHandle<'static, State>) -> Self {
        Self {
            socket: Rc::new(socket),
            handle: handle.clone(),
            pending: VecDeque::new(),
            cursor: CursorImageStatus::default_named(),
            frame: None,
        }
    }

    fn watch(self) -> Result<Self> {
        let handle = &self.handle;
        let weak = handle.downgrade();
        let active = Rc::downgrade(&self.socket);
        handle
            .insert_source(
                Generic::new(self.socket.try_clone()?, Interest::READ, Mode::Level),
                move |_, socket, state| {
                    // The state drops its socket on detach or replacement.
                    if active.strong_count() == 0 {
                        return Ok(PostAction::Remove);
                    }
                    match wire::receive(socket) {
                        Ok((Reply::Switch, Some(fd))) => {
                            let Some(handle) = weak.upgrade() else {
                                return Ok(PostAction::Remove);
                            };
                            if let Err(error) = state.adopt_viewer(&handle, UnixStream::from(fd)) {
                                eprintln!("ratspace: switch viewer: {error:#}");
                                state.forward(Request::SwitchFailed);
                            }
                        }
                        Ok((reply, fd)) => {
                            if let Err(error) = state.receive_view(reply, fd) {
                                state.leave_viewer(Some(error));
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(e) => state.viewer_disconnected(e),
                    }
                    Ok(if active.strong_count() > 0 {
                        PostAction::Continue
                    } else {
                        PostAction::Remove
                    })
                },
            )
            .map_err(|e| anyhow!("watch session output: {e:?}"))?;
        Ok(self)
    }

    pub(in crate::compositor::state) fn resize(
        &mut self,
        (width, height): (i32, i32),
        scale: f64,
        tty: bool,
    ) -> Result<()> {
        // Keep a very large or minimized viewer usable by fitting the session
        // inside the virtual output budget. Pointer coordinates are normalized.
        let factor = (f64::from(4096 * 2160) / (f64::from(width) * f64::from(height)))
            .sqrt()
            .min(8192. / f64::from(width.max(height)))
            .min(1.);
        let width = (f64::from(width) * factor).floor().max(320.) as i32;
        let height = (f64::from(height) * factor).floor().max(200.) as i32;
        self.send(Request::Resize {
            width,
            height,
            scale,
            tty,
        })?;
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
                viewer.send(Request::Ready)?;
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
            Reply::ReloadPointer => {
                if let Some(reload) = &self.tty_pointer {
                    match crate::Config::load().and_then(|config| reload(&config.pointer)) {
                        Ok(()) => self.request_redraw(),
                        Err(error) => eprintln!("ratspace: reload pointer: {error:#}"),
                    }
                }
            }
            Reply::Cursor(icon) => {
                viewer.cursor = match icon {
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
        if let Some(viewer) = &mut self.viewer
            && let Err(e) = viewer.send(request)
        {
            self.viewer_disconnected(e);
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
