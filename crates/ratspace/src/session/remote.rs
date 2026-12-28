//! Own the network lifecycle off the compositor thread. Each received delta
//! waits for its consumer. Input never queues across a reconnect.
pub(crate) mod selection;
use crate::api::server::Dispatch;
use anyhow::{Context, Result, bail, ensure};
use ratspace_client::{Change, Client, Sender, Target, model::Workspace};
use smithay::reexports::calloop::channel;
use std::{
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

fn is_paired(key: &str) -> Result<bool> {
    let target: Target = key.parse()?;
    #[cfg(feature = "p2p")]
    return crate::p2p::paired(&target.host);
    #[cfg(not(feature = "p2p"))]
    {
        let _ = target;
        Ok(false)
    }
}

pub(crate) fn connect(key: &str) -> Result<Client> {
    dial(key, is_paired(key)?)
}

fn dial(key: &str, _paired: bool) -> Result<Client> {
    let target: Target = key.parse()?;
    #[cfg(feature = "p2p")]
    if _paired {
        return crate::p2p::connect(&target)
            .and_then(Client::connect)
            .with_context(|| format!("P2P connection to {key} failed"));
    }
    if target.host == "local" {
        let name = target.session.parse().map_err(anyhow::Error::msg)?;
        let socket = ratspace_client::local(
            &super::lookup(&name)?
                .context("local session not found")?
                .socket,
        )?;
        return Client::connect(socket);
    }
    Client::connect_ssh(&target).map_err(|error| {
        if !error
            .downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::NotConnected)
        {
            return error.context(format!("SSH connection to {key} failed"));
        }
        let reason = error.to_string();
        let reason = reason.trim_end_matches('.');
        if cfg!(feature = "p2p") {
            anyhow::anyhow!(
                "{host} isn't paired for P2P. SSH connection to {key} failed: {reason}. \
                 Run `ratspace pair` on {host} and paste the join command here, or set up passwordless SSH.",
                host = target.host
            )
        } else {
            anyhow::anyhow!(
                "SSH connection to {key} failed: {reason}. Check that SSH works without a password prompt."
            )
        }
    })
}

pub(crate) struct Opened {
    pub key: String,
    pub meta: Workspace,
    pub client: Client,
    paired: bool,
}

impl Opened {
    pub fn new(key: &str) -> Result<Self> {
        Self::with_transport(key, is_paired(key)?)
    }

    fn with_transport(key: &str, paired: bool) -> Result<Self> {
        let mut client = dial(key, paired)?;
        client
            .socket()
            .set_read_timeout(Some(Duration::from_secs(5)))?;
        let Change::Workspace(meta) = client.receive()? else {
            bail!("missing remote workspace")
        };
        client.socket().set_read_timeout(None)?;
        ensure!(
            !meta.generation.is_empty(),
            "missing remote session identity"
        );
        Ok(Self {
            key: key.into(),
            meta,
            client,
            paired,
        })
    }
}

#[derive(PartialEq)]
pub(crate) struct LayoutStamp {
    pub layout: String,
    pub tiles: Vec<Tile>,
}

#[derive(PartialEq)]
pub(crate) struct Tile {
    pub id: u64,
    pub area: ratspace_client::model::Area,
    pub floating: bool,
}

pub(crate) struct Launch {
    pub token: u64,
    pub name: String,
    pub request: serde_json::Value,
    pub source: crate::multiplexer::PaneId,
    pub picker: Option<crate::multiplexer::PaneId>,
    pub reply: mpsc::SyncSender<crate::api::Response>,
    pub deadline: std::time::Instant,
}

pub(crate) struct Connection {
    pub capabilities: u32,
    pub launches: Vec<Launch>,
    socket: Arc<Mutex<Option<UnixStream>>>,
    pub sender: Option<Sender>,
    pub generation: String,
    pub visible: Vec<u64>,
    pub focus: Option<u64>,
    pub clipboard: bool,
    pub desktop: bool,
    pub follow_new: bool,
    pub layouts: rustc_hash::FxHashMap<String, LayoutStamp>,
    pub paired: bool,
    pub forwards: std::collections::BTreeMap<u16, super::forward::Forward>,
    pub ports: rustc_hash::FxHashMap<u64, Vec<String>>,
    pub check: std::time::Instant,
    pub selection: selection::Selection,
    pub latest: Arc<Workspace>,
    pub catalog_revision: u64,
    pub epoch: u64,
    stop: mpsc::SyncSender<bool>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.stop.try_send(false);
        self.interrupt();
    }
}

impl Connection {
    pub fn interrupt(&self) {
        if let Ok(socket) = self.socket.lock()
            && let Some(s) = socket.as_ref()
        {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
}

pub(crate) struct Event {
    pub key: String,
    pub epoch: u64,
    pub message: Message,
    pub done: mpsc::SyncSender<()>,
}

pub(crate) enum Message {
    Update(Change),
    Offline,
    Resumed(Sender, Workspace, u32),
    Replaced,
}

impl Connection {
    pub fn reconnect(&self) -> Result<()> {
        ensure!(self.sender.is_none(), "already connected");
        self.stop
            .try_send(true)
            .map_err(|_| anyhow::anyhow!("reconnect pending or session replaced"))
    }

    pub fn start(opened: Opened, tx: channel::Sender<Dispatch>) -> Result<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let epoch = NEXT.fetch_add(1, Ordering::Relaxed);
        let Opened {
            key,
            meta,
            mut client,
            paired,
        } = opened;
        let (stop, rx) = mpsc::sync_channel(1);
        let socket = Arc::new(Mutex::new(Some(client.socket().try_clone()?)));
        let generation = meta.generation.clone();
        let connection = Self {
            capabilities: client.capabilities,
            launches: Vec::new(),
            socket: socket.clone(),
            sender: Some(client.sender.clone()),
            generation: meta.generation.clone(),
            visible: vec![],
            focus: None,
            clipboard: false,
            desktop: false,
            follow_new: false,
            layouts: Default::default(),
            paired,
            forwards: Default::default(),
            ports: Default::default(),
            check: std::time::Instant::now(),
            selection: Default::default(),
            latest: Arc::new(meta),
            catalog_revision: 1,
            epoch,
            stop,
        };
        thread::Builder::new()
            .name("workspace-reader".into())
            .spawn(move || {
                let send = |message| {
                    let (done, wait) = mpsc::sync_channel(1);
                    tx.send(Dispatch::Import(Box::new(Event {
                        key: key.clone(),
                        epoch,
                        message,
                        done,
                    })))
                    .is_ok()
                        && wait.recv_timeout(Duration::from_secs(10)).is_ok()
                };
                loop {
                    while let Ok(change) = client.receive() {
                        if !send(Message::Update(change)) {
                            return;
                        }
                    }
                    drop(client);
                    if !send(Message::Offline) {
                        return;
                    }
                    let mut delay = 1;
                    loop {
                        if !matches!(
                            rx.recv_timeout(Duration::from_secs(delay)),
                            Ok(true) | Err(mpsc::RecvTimeoutError::Timeout)
                        ) {
                            return;
                        }
                        delay = (delay * 2).min(30);
                        let Ok(next) = Opened::with_transport(&key, paired) else {
                            continue;
                        };
                        if next.meta.generation != generation {
                            send(Message::Replaced);
                            return;
                        }
                        client = next.client;
                        let Ok(handle) = client.socket().try_clone() else {
                            return;
                        };
                        *socket.lock().unwrap() = Some(handle);
                        if !send(Message::Resumed(
                            client.sender.clone(),
                            next.meta,
                            client.capabilities,
                        )) {
                            return;
                        }
                        break;
                    }
                }
            })?;
        Ok(connection)
    }
}
