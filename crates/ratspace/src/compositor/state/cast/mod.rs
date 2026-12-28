//! Screen sharing is bound to the approving portal connection and
//! discarded on detach. No capture clock, frame queue or idle render target.
mod copy;
mod cursor;
mod picker;
mod portal;
mod protocol;
mod source;
pub(crate) use portal::choose;
pub(super) use protocol::register;

use super::State;
use picker::Picker;
use protocol::{Frame, Session};
use smithay::{
    reexports::wayland_server::{Resource, backend::ClientId, protocol::wl_buffer::WlBuffer},
    utils::{Physical, Rectangle},
};
use source::Source;
use std::time::Instant;

struct Grant {
    client: ClientId,
    source: Source,
    expires: Instant,
    preview: bool,
}

type Rect = Rectangle<i32, Physical>;

#[derive(Default)]
pub(super) struct Capture {
    #[cfg(feature = "tty")]
    cursors: cursor::Theme,
    managers: Vec<(i32, protocol::Manager)>,
    picker: Option<Box<Picker>>,
    grant: Option<Grant>,
    streams: Vec<Stream>,
    release: Option<u32>,
    release_button: bool,
}

struct Stream {
    session: Session,
    source: Source,
    cursor: bool,
    preview: bool,
    captured: bool,
    size: (i32, i32),
    dirty: bool,
    buffer: Option<WlBuffer>,
    // Crop of the last undelivered front slot. No retained image or queue.
    available: Option<Rect>,
    frame: Option<Frame>,
}

impl Capture {
    pub(super) fn active(&self) -> bool {
        !self.streams.is_empty()
    }

    pub(super) fn cursor_moved(&mut self) -> bool {
        let mut waiting = false;
        for stream in &mut self.streams {
            if stream.cursor {
                stream.dirty = true;
                waiting |= stream.captured && stream.buffer.is_some();
            }
        }
        waiting
    }

    pub(super) fn stop(&mut self) {
        #[cfg(feature = "tty")]
        self.cursors.clear();
        for s in self.streams.drain(..) {
            if s.session.is_alive() {
                s.session.stopped();
            }
        }
        self.picker = None;
        self.grant = None;
        self.release = None;
        self.release_button = false;
    }
}

impl State {
    // Called after presentation, never while a new scene is being composed.
    pub(super) fn present_cast(&mut self, changed: bool) {
        let mut streams = std::mem::take(&mut self.cast.streams);
        streams.retain_mut(|s| {
            if !s.session.is_alive() {
                return false;
            }
            s.dirty |= changed;
            if !s.dirty {
                return true;
            }
            s.available = None;
            if self.cast.picker.is_some() {
                return true;
            }
            match s.source.bounds(self) {
                source::Bounds::Gone => {
                    s.session.stopped();
                    false
                }
                source::Bounds::Hidden => true,
                source::Bounds::Visible(rect) => {
                    let size = (rect.size.w, rect.size.h);
                    if size != s.size {
                        s.size = size;
                        self.cast_constraints(&s.session, size);
                        s.reject_size();
                    } else if s.captured
                        && let Some(buffer) = s.buffer.take()
                    {
                        let frame = s.frame.as_ref().expect("pending capture has a frame");
                        s.dirty = !self.copy_cast(frame, &buffer, rect, s.cursor);
                    } else {
                        s.available = Some(rect);
                        s.dirty = false;
                    }
                    true
                }
            }
        });
        #[cfg(feature = "tty")]
        if streams.is_empty() {
            self.cast.cursors.clear();
        }
        self.cast.streams = streams;
    }
}
