//! Private, versioned local viewer protocol. Each packet and its optional file
//! descriptor arrive together. Pixels and clipboard text never go through JSON.
mod pointer;
pub(crate) use pointer::Pointer;

use super::Info;
use anyhow::{Context, Result, bail};
use rustix::net::{
    self, AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::unix::fs::PermissionsExt,
    os::{
        fd::{BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    time::Duration,
};

pub const VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub enum Request {
    Resize {
        width: i32,
        height: i32,
        scale: f64,
        #[serde(default)]
        tty: bool,
        #[serde(default)]
        refresh_mhz: u32,
        #[serde(default)]
        clipboard_offers: bool,
        /// Only a viewer advertising its DRM render node can receive GPU frames.
        #[serde(default)]
        render_node: Option<u64>,
    },
    Ready,
    /// Reject the pending buffer and use shared memory for this attachment.
    RejectGpu,
    SwitchFailed,
    /// Explicit window close. A lost connection alone must never stop the host.
    Close,
    Focus(bool),
    Clipboard,
    HostSelection {
        png: bool,
        text: bool,
    },
    CapsLock(bool),
    Key {
        code: u32,
        pressed: bool,
        time: u32,
    },
    Pointer(Pointer),
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Reply {
    Hello(u32),
    Busy,
    Quit,
    /// The attached descriptor is a connected, handshaken viewer socket.
    Switch,
    /// Like Switch, but detach should return to the current viewer socket.
    Visit,
    Frame {
        width: i32,
        height: i32,
        damage: [i32; 4],
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        regions: Vec<[i32; 4]>,
    },
    /// Two alternating linear ABGR8888 buffers. Only the first use of each
    /// slot carries a descriptor and stride. Ready releases the previous slot.
    GpuFrame {
        width: i32,
        height: i32,
        damage: [i32; 4],
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        regions: Vec<[i32; 4]>,
        slot: usize,
        stride: Option<u32>,
    },
    Cursor(Option<String>),
    /// Ask a TTY viewer to re-read its own local pointer settings.
    ReloadPointer,
    ClipboardOffers,
    ReadHostPng,
    ReadClipboard,
    WriteClipboard,
}

fn socket() -> io::Result<OwnedFd> {
    Ok(net::socket_with(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?)
}

fn path(info: &Info) -> io::Result<PathBuf> {
    let id = info
        .socket
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("api-"))
        .ok_or(io::ErrorKind::InvalidData)?;
    Ok(info.socket.with_file_name(format!("ui-{id}")))
}

pub fn listen(info: &Info) -> Result<OwnedFd> {
    let listener = socket()?;
    let path = path(info)?;
    net::bind(&listener, &SocketAddrUnix::new(&path)?)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    rustix::io::ioctl_fionbio(&listener, true)?;
    net::listen(&listener, 8)?;
    Ok(listener)
}

pub fn connect(info: &Info) -> Result<UnixStream> {
    connect_path(&path(info)?, Some(info.name.as_str()))
}

pub(crate) fn connect_path(path: &std::path::Path, name: Option<&str>) -> Result<UnixStream> {
    let fd = socket()?;
    net::connect(&fd, &SocketAddrUnix::new(path)?).context("connect to session viewer socket")?;
    let socket = UnixStream::from(fd);
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    match receive(&socket)?.0 {
        Reply::Hello(VERSION) => {}
        Reply::Busy => match name {
            Some(name) => bail!("session '{name}' already has a viewer"),
            None => bail!("another viewer is already attached"),
        },
        _ => bail!("incompatible session viewer protocol"),
    }
    socket.set_nonblocking(true)?;
    Ok(socket)
}

pub fn send(
    socket: &UnixStream,
    packet: &impl Serialize,
    fd: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(packet)?;
    let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = SendAncillaryBuffer::new(&mut storage);
    if fd.is_some() {
        ancillary.push(SendAncillaryMessage::ScmRights(fd.as_slice()));
    }
    net::sendmsg(
        socket,
        &[IoSlice::new(&bytes)],
        &mut ancillary,
        SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
    )?;
    Ok(())
}

pub fn receive<T: DeserializeOwned>(socket: &UnixStream) -> io::Result<(T, Option<OwnedFd>)> {
    let mut bytes = [0; 1024];
    let mut storage = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut storage);
    let msg = net::recvmsg(
        socket,
        &mut [IoSliceMut::new(&mut bytes)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    if msg.bytes == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if !msg
        .flags
        .intersection(net::ReturnFlags::TRUNC | net::ReturnFlags::CTRUNC)
        .is_empty()
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let fd = ancillary.drain().find_map(|msg| match msg {
        RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
        _ => None,
    });
    Ok((serde_json::from_slice(&bytes[..msg.bytes])?, fd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs::File, os::fd::AsFd};

    #[test]
    fn descriptors_belong_to_one_packet() {
        let [a, b] = net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .map(|(a, b)| [UnixStream::from(a), UnixStream::from(b)])
        .unwrap();
        let file = tempfile::tempfile().unwrap();
        file.set_len(27).unwrap();
        send(&a, &Reply::Hello(VERSION), None).unwrap();
        send(&a, &Reply::ReadClipboard, Some(file.as_fd())).unwrap();
        assert!(matches!(
            receive::<Reply>(&b).unwrap(),
            (Reply::Hello(VERSION), None)
        ));
        let (Reply::ReadClipboard, Some(fd)) = receive(&b).unwrap() else {
            panic!("missing descriptor")
        };
        assert_eq!(File::from(fd).metadata().unwrap().len(), 27);
        drop(a);
        assert_eq!(
            receive::<Reply>(&b).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
