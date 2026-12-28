//! ext-image-copy-capture v1. The portal owns the PipeWire buffer pool.
//! Keep at most one outstanding frame per session, including while idle.
use super::{Grant, State, Stream, source::Bounds};
use smithay::reexports::wayland_protocols::ext::image_capture_source::v1::server::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1 as Image,
    ext_output_image_capture_source_manager_v1::{
        self as output, ExtOutputImageCaptureSourceManagerV1 as Outputs,
    },
};
use smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_cursor_session_v1::{
        self as cursor, ExtImageCopyCaptureCursorSessionV1 as Cursor,
    },
    ext_image_copy_capture_frame_v1::{self as frame, FailureReason},
    ext_image_copy_capture_manager_v1 as manager, ext_image_copy_capture_session_v1 as session,
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
    backend::ClientId, protocol::wl_shm,
};
use std::time::{Duration, Instant};

pub(super) type Manager = manager::ExtImageCopyCaptureManagerV1;
pub(super) type Session = session::ExtImageCopyCaptureSessionV1;
pub(super) type Frame = frame::ExtImageCopyCaptureFrameV1;

pub(in crate::compositor::state) fn register(dh: &DisplayHandle) {
    dh.create_global::<State, Outputs, _>(1, ());
    dh.create_global::<State, Manager, _>(1, ());
}

impl GlobalDispatch<Outputs, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<Outputs>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<Outputs, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Outputs,
        request: output::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let output::Request::CreateSource { source, .. } = request {
            // Each session owns exactly one virtual output.
            init.init(source, ());
        }
    }
}

impl Dispatch<Image, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Image,
        _: <Image as Resource>::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<Manager, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<Manager>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let manager = init.init(resource, ());
        if let Ok(creds) = client.get_credentials(dh) {
            state.cast.managers.push((creds.pid, manager));
        }
    }
}

impl Dispatch<Manager, ()> for State {
    fn destroyed(state: &mut Self, _: ClientId, manager: &Manager, _: &()) {
        state.cast.managers.retain(|(_, m)| m != manager);
    }

    fn request(
        state: &mut Self,
        client: &Client,
        manager: &Manager,
        request: manager::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        match request {
            manager::Request::CreateSession {
                session, options, ..
            } => {
                let session = init.init(session, ());
                let WEnum::Value(options) = options else {
                    manager.post_error(manager::Error::InvalidOption, "invalid capture options");
                    return;
                };
                let Some(Grant {
                    source, preview, ..
                }) = state.take_grant(client)
                else {
                    session.stopped();
                    return;
                };
                let Bounds::Visible(rect) = source.bounds(state) else {
                    session.stopped();
                    return;
                };
                let size = (rect.size.w, rect.size.h);
                state.cast_constraints(&session, size);
                state.cast.streams.push(Stream {
                    session,
                    size,
                    source,
                    preview,
                    captured: false,
                    cursor: options.contains(manager::Options::PaintCursors),
                    dirty: true,
                    frame: None,
                    available: None,
                    buffer: None,
                });
            }
            manager::Request::CreatePointerCursorSession { session, .. } => {
                init.init(session, ());
            }
            _ => {}
        }
    }
}

impl Dispatch<Cursor, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &Cursor,
        request: cursor::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let cursor::Request::GetCaptureSession { session } = request {
            init.init(session, ()).stopped();
        }
    }
}

impl State {
    fn take_grant(&mut self, client: &Client) -> Option<Grant> {
        let grant = self.cast.grant.as_ref()?;
        if grant.client != client.id()
            || Instant::now() >= grant.expires
            || self.detached()
            || self.cast.streams.len() >= 4
        {
            return None;
        }
        self.cast.grant.take()
    }

    pub(super) fn cast_constraints(&self, session: &Session, (w, h): (i32, i32)) {
        session.buffer_size(w as u32, h as u32);
        session.shm_format(wl_shm::Format::Abgr8888);
        if let Some(node) = self.capture_device() {
            use smithay::backend::allocator::{Fourcc, Modifier};
            session.dmabuf_device(node.to_ne_bytes().to_vec());
            session.dmabuf_format(
                Fourcc::Abgr8888 as u32,
                u64::from(Modifier::Linear).to_ne_bytes().to_vec(),
            );
        }
        session.done();
    }
}

impl Dispatch<Session, ()> for State {
    fn destroyed(state: &mut Self, client: ClientId, session: &Session, _: &()) {
        let cast = &mut state.cast;
        let Some(index) = cast.streams.iter().position(|s| s.session == *session) else {
            return;
        };
        let stream = cast.streams.swap_remove(index);
        #[cfg(feature = "tty")]
        if cast.streams.is_empty() {
            cast.cursors.clear();
        }
        // Chromium destroys its preview and immediately restores the portal
        // session for the call. Only this portal connection can continue the
        // same selection, once. Never infer a source from concurrent streams.
        if stream.preview
            && cast.streams.is_empty()
            && cast.picker.is_none()
            && cast.grant.is_none()
        {
            cast.grant = Some(Grant {
                client,
                source: stream.source,
                expires: Instant::now() + Duration::from_secs(1),
                preview: false,
            });
        }
    }

    fn request(
        state: &mut Self,
        _: &Client,
        session: &Session,
        request: session::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let session::Request::CreateFrame { frame } = request {
            let frame = init.init(frame, ());
            if let Some(s) = state
                .cast
                .streams
                .iter_mut()
                .find(|s| s.session == *session)
            {
                if s.frame.is_some() {
                    session.post_error(session::Error::DuplicateFrame, "frame already exists");
                } else {
                    s.frame = Some(frame);
                }
            }
        }
    }
}

impl Dispatch<Frame, ()> for State {
    fn destroyed(state: &mut Self, _: ClientId, frame: &Frame, _: &()) {
        if let Some(s) = state
            .cast
            .streams
            .iter_mut()
            .find(|s| s.frame.as_ref() == Some(frame))
        {
            s.captured = false;
            s.frame = None;
            s.buffer = None;
        }
    }

    fn request(
        state: &mut Self,
        _: &Client,
        frame: &Frame,
        request: frame::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if matches!(request, frame::Request::Destroy) {
            return;
        }
        let Some(s) = state
            .cast
            .streams
            .iter_mut()
            .find(|s| s.frame.as_ref() == Some(frame))
        else {
            if matches!(request, frame::Request::Capture) {
                frame.failed(FailureReason::Stopped);
            }
            return;
        };
        if s.captured {
            frame.post_error(frame::Error::AlreadyCaptured, "capture already requested");
            return;
        }
        match request {
            frame::Request::AttachBuffer { buffer } => s.buffer = Some(buffer),
            frame::Request::DamageBuffer {
                x,
                y,
                width,
                height,
            } if x < 0 || y < 0 || width <= 0 || height <= 0 => {
                frame.post_error(frame::Error::InvalidBufferDamage, "invalid buffer damage");
            }
            frame::Request::Capture => {
                let Some(buffer) = s.buffer.as_ref() else {
                    frame.post_error(frame::Error::NoBuffer, "capture requires a buffer");
                    return;
                };
                s.captured = true;
                if let Some(rect) = s.available.take()
                    && state.cast.picker.is_none()
                {
                    // A slower consumer can sample an already-presented frame
                    // directly. Do not schedule another desktop render.
                    let buffer = buffer.clone();
                    s.buffer = None;
                    let cursor = s.cursor;
                    s.dirty = false;
                    if !state.copy_cast(frame, &buffer, rect, cursor)
                        && let Some(s) = state
                            .cast
                            .streams
                            .iter_mut()
                            .find(|s| s.frame.as_ref() == Some(frame))
                    {
                        s.dirty = true;
                    }
                } else if s.dirty {
                    state.request_redraw();
                }
            }
            _ => {}
        }
    }
}

impl Stream {
    pub(super) fn reject_size(&mut self) {
        if self.captured
            && self.buffer.take().is_some()
            && let Some(frame) = &self.frame
        {
            frame.failed(FailureReason::BufferConstraints);
        }
    }
}
