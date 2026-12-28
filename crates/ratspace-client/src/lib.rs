//! One connection per workspace. The display never waits for a network write.
use anyhow::{Result, ensure};
use crossterm::event::Event;
pub use ratspace_component::protocol::{Image, Update};
pub use ratspace_protocol::model;
use ratspace_protocol::{self as wire, Kind, Packet, Subscription, model::Workspace};
use std::{
    io::{BufWriter, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    sync::mpsc,
    thread,
    time::Duration,
};

mod ssh;
pub use ssh::{SSH_RATSPACE, Target, ssh, ssh_command};

/// Upgrade only a local, owner-private socket. SSH and P2P use a restricted
/// session bridge, never an unrestricted proxy to the local JSON API.
pub fn local(path: &Path) -> Result<UnixStream> {
    let mut socket = UnixStream::connect(path)?;
    socket.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"session.stream\",\"id\":1}\n")?;
    Ok(socket)
}

#[derive(Clone)]
pub struct Sender(mpsc::SyncSender<Packet>);

impl Sender {
    pub fn packet(&self, packet: Packet) -> Result<()> {
        self.0
            .try_send(packet)
            .map_err(|_| anyhow::anyhow!("session disconnected or input queue full"))
    }

    pub fn send(
        &self,
        kind: Kind,
        id: u64,
        value: &(impl serde::Serialize + ?Sized),
    ) -> Result<()> {
        self.packet(Packet::new(kind, id, serde_json::to_vec(value)?))
    }

    pub fn input(&self, id: u64, event: &Event) -> Result<()> {
        self.send(Kind::Input, id, event)
    }

    pub fn subscribe(&self, panes: Vec<u64>, max_width: u16, max_height: u16) -> Result<()> {
        self.send(
            Kind::Subscribe,
            0,
            &Subscription {
                panes,
                max_width,
                max_height,
            },
        )
    }

    pub fn close(&self, id: u64) -> Result<()> {
        self.packet(Packet::new(Kind::Close, id, vec![]))
    }

    pub fn ack(&self, id: u64) -> Result<()> {
        self.packet(Packet::new(Kind::Ack, id, vec![]))
    }
}

pub struct Client {
    stream: UnixStream,
    scratch: Vec<u8>,
    pub sender: Sender,
    pub capabilities: u32,
}

pub enum Change {
    Workspace(Workspace),
    Grid(u64, Update),
    Other(Packet),
}

fn handshake_error(error: std::io::Error) -> std::io::Error {
    use std::io::ErrorKind::*;
    let message = match error.kind() {
        UnexpectedEof | BrokenPipe | ConnectionReset => {
            "the connection closed before the session handshake finished"
        }
        TimedOut | WouldBlock => "the session handshake timed out",
        _ => return error,
    };
    std::io::Error::new(error.kind(), message)
}

impl Client {
    pub fn connect(mut stream: UnixStream) -> Result<Self> {
        stream.set_read_timeout(Some(Duration::from_secs(20)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let capabilities =
            wire::negotiate(&mut stream, wire::CAPABILITIES).map_err(handshake_error)?;
        wire::hello(&mut stream, capabilities).map_err(handshake_error)?;
        stream.set_read_timeout(None)?;
        let (tx, rx) = mpsc::sync_channel::<Packet>(256);
        let mut writer = BufWriter::new(stream.try_clone()?);
        thread::Builder::new()
            .name("session-input".into())
            .spawn(move || {
                for packet in rx {
                    if packet.write(&mut writer).is_err() {
                        break;
                    }
                }
                let _ = writer.get_ref().shutdown(Shutdown::Both);
            })?;
        Ok(Self {
            stream,
            scratch: vec![],
            sender: Sender(tx),
            capabilities,
        })
    }

    pub fn socket(&self) -> &UnixStream {
        &self.stream
    }

    /// Acknowledge grids only after the UI consumes them.
    pub fn receive(&mut self) -> Result<Change> {
        let packet = Packet::read(&mut self.stream)?;
        Ok(match packet.kind {
            Kind::Workspace => {
                let workspace: Workspace = serde_json::from_slice(&packet.bytes)?;
                ensure!(
                    workspace.panes.len() <= 4096 && workspace.tabs.len() <= 4096,
                    "workspace too large"
                );
                Change::Workspace(workspace)
            }
            Kind::Grid => {
                let mut bytes = packet.bytes.as_slice();
                let update =
                    ratspace_component::protocol::read_frame(&mut bytes, &mut self.scratch)?;
                ensure!(bytes.is_empty(), "unexpected trailing cells");
                Change::Grid(packet.pane, update)
            }
            _ => Change::Other(packet),
        })
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[test]
fn partial_hello_reports_a_closed_handshake() {
    let (stream, mut peer) = UnixStream::pair().unwrap();
    peer.write_all(b"RSPC").unwrap();
    drop(peer);
    let error = Client::connect(stream).err().unwrap().to_string();
    assert!(
        error.contains("closed before the session handshake"),
        "{error}"
    );
}
