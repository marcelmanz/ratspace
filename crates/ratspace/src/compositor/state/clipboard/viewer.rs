//! Clipboard text travels on a short-lived stream between the two clipboard
//! workers. A viewer can only read or replace the host clipboard while focused.
use super::{
    State,
    transfer::{self, Destination, Input},
};
use crate::session::wire::{self, Reply};
use std::{
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::Weak,
};

struct Bridge(Weak<UnixStream>);

impl Bridge {
    fn request(&self, reply: Reply) -> io::Result<UnixStream> {
        let socket = self.0.upgrade().ok_or(io::ErrorKind::NotConnected)?;
        let (local, remote) = UnixStream::pair()?;
        wire::send(&socket, &reply, Some(remote.as_fd()))?;
        Ok(local)
    }
}

type ClipboardResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

impl copypasta::ClipboardProvider for Bridge {
    fn get_contents(&mut self) -> ClipboardResult<String> {
        Ok(transfer::read_client(self.request(Reply::ReadClipboard)?)?)
    }

    fn set_contents(&mut self, text: String) -> ClipboardResult<()> {
        Ok(transfer::write_client(
            self.request(Reply::WriteClipboard)?.into(),
            text.as_bytes(),
        )?)
    }
}

impl State {
    pub(in crate::compositor::state) fn install_viewer_clipboard(
        &mut self,
        peer: Weak<UnixStream>,
    ) {
        self.clipboard.worker.install(Box::new(Bridge(peer)));
        self.clipboard.viewer = true;
    }

    pub(in crate::compositor::state) fn remove_viewer_clipboard(&mut self) {
        self.clipboard.viewer = false;
    }

    pub(in crate::compositor::state) fn transfer_viewer_clipboard(&self, fd: OwnedFd, read: bool) {
        if !self.clipboard.host_focused {
            return;
        }
        if read {
            self.clipboard
                .worker
                .transfer(Input::Host, Destination::Client(fd));
        } else {
            self.clipboard
                .worker
                .transfer(Input::Client(UnixStream::from(fd)), Destination::Host);
        }
    }
}
