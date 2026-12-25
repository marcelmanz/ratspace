//! Keep the input path nonblocking when the host is busy presenting a frame.
use super::{Generic, Interest, Mode, Pointer, PostAction, Request, Viewer, io, wire};
use std::rc::Rc;

impl Viewer {
    pub(super) fn send(&mut self, request: Request) -> io::Result<()> {
        if self.pending.is_empty() {
            match wire::send(&self.socket, &request, None) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.watch_writable()?,
                result => return result,
            }
        }
        // Only adjacent absolute positions are interchangeable. Keep the
        // position preceding every click, key and frame acknowledgement.
        if let Some(last) = self.pending.back_mut()
            && matches!(
                (&*last, &request),
                (
                    Request::Pointer(Pointer::Motion(_)),
                    Request::Pointer(Pointer::Motion(_))
                ) | (Request::Resize { .. }, Request::Resize { .. })
            )
        {
            *last = request;
            return Ok(());
        }
        if self.pending.len() >= 512 {
            return Err(io::Error::other("session host stopped reading input"));
        }
        self.pending.push_back(request);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<PostAction> {
        while let Some(request) = self.pending.front() {
            match wire::send(&self.socket, request, None) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                result => result?,
            }
            self.pending.pop_front();
        }
        Ok(PostAction::Remove)
    }

    fn watch_writable(&self) -> io::Result<()> {
        // Only subscribe while the socket is blocked, otherwise it wakes the
        // viewer continuously. Never deliver queued input to a new session.
        let active = Rc::downgrade(&self.socket);
        self.handle
            .insert_source(
                Generic::new(self.socket.try_clone()?, Interest::WRITE, Mode::Level),
                move |_, _, state| {
                    let Some(viewer) = &mut state.viewer else {
                        return Ok(PostAction::Remove);
                    };
                    if !active.ptr_eq(&Rc::downgrade(&viewer.socket)) {
                        return Ok(PostAction::Remove);
                    }
                    match viewer.flush() {
                        Ok(action) => Ok(action),
                        Err(error) => {
                            state.viewer_disconnected(error);
                            Ok(PostAction::Remove)
                        }
                    }
                },
            )
            .map_err(|e| io::Error::other(format!("watch session input: {e:?}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::net::{self, AddressFamily, SocketFlags, SocketType};
    use smithay::reexports::calloop::EventLoop;
    use std::os::unix::net::UnixStream;

    #[test]
    fn slow_host_coalesces_motion_without_losing_clicks_or_ready() {
        let event_loop = EventLoop::try_new().unwrap();
        let (a, b) = net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let mut viewer = Viewer::new(UnixStream::from(a), &event_loop.handle());
        let host = UnixStream::from(b);
        while wire::send(&viewer.socket, &Request::Clipboard, None).is_ok() {}
        for n in 0..4096 {
            viewer
                .send(Request::Pointer(Pointer::position(n as f64 / 4096., 0.)))
                .unwrap();
        }
        viewer
            .send(Request::Pointer(Pointer::button(1, 0x110, true)))
            .unwrap();
        viewer
            .send(Request::Pointer(Pointer::position(0., 0.)))
            .unwrap();
        viewer.send(Request::Ready).unwrap();
        assert_eq!(viewer.pending.len(), 4);
        while wire::receive::<Request>(&host).is_ok() {}
        assert!(matches!(viewer.flush().unwrap(), PostAction::Remove));
        let next = || wire::receive::<Request>(&host).unwrap().0;
        assert!(
            matches!(next(), Request::Pointer(Pointer::Motion(p)) if p.data[0] == 4095. / 4096.)
        );
        assert!(matches!(next(), Request::Pointer(Pointer::Button(_))));
        assert!(matches!(next(), Request::Pointer(Pointer::Motion(p)) if p.data[0] == 0.));
        assert!(matches!(next(), Request::Ready));
    }
}
