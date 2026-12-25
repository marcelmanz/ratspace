//! Versioned, per-user desktop checkpoints. The live registry remains in XDG_RUNTIME_DIR.
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::mpsc::{self, SyncSender, TrySendError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use smithay::reexports::rustix::process::geteuid;

use super::{Name, registry::private_dir};
use crate::{
    multiplexer::{PaneId, snapshot::Layout},
    output::headless::VirtualSize,
};

const LIMIT: u64 = 4 * 1024 * 1024;
pub(crate) const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
pub(crate) struct Desktop {
    pub version: u32,
    pub size: (i32, i32),
    pub font: f32,
    pub layout: Option<Layout>,
    pub space: Space,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Space {
    pub visible: bool,
    /// Space keeps its world grid fixed when all pane fonts change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_font: Option<f32>,
    pub camera: Option<((f64, f64), f32)>,
    pub panes: Vec<Placement>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Placement {
    pub id: PaneId,
    pub position: (f64, f64),
    pub size: (u16, u16),
}

impl Desktop {
    pub fn size(&self) -> VirtualSize {
        VirtualSize {
            width: self.size.0,
            height: self.size.1,
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.version == VERSION,
            "unsupported checkpoint version {}",
            self.version
        );
        let (w, h) = self.size;
        ensure!(
            format!("{w}x{h}").parse::<VirtualSize>().is_ok(),
            "invalid saved resolution"
        );
        ensure!((1.0..=256.).contains(&self.font), "invalid font size");
        if let Some(layout) = &self.layout {
            layout.validate()?;
        }
        let bounded = |(x, y): (f64, f64)| x.abs() < 1e10 && y.abs() < 1e10;
        if let Some(font) = self.space.grid_font {
            ensure!(
                self.space.visible && (1.0..=256.).contains(&font),
                "invalid Space grid font"
            );
        }
        if let Some((position, zoom)) = self.space.camera {
            ensure!(
                bounded(position) && (0.01..=256.).contains(&zoom),
                "invalid Space camera"
            );
        }
        for item in &self.space.panes {
            let (w, h) = item.size;
            ensure!(
                bounded(item.position)
                    && w > 0
                    && h > 0
                    && u32::from(w) * u32::from(h) <= 1_000_000,
                "invalid Space pane"
            );
        }
        Ok(())
    }
}

fn directory() -> Result<PathBuf> {
    let root = dirs::state_dir()
        .context("missing user state directory")?
        .join("ratspace");
    fs::create_dir_all(&root)?;
    let dir = root.join("sessions");
    private_dir(&dir)?;
    Ok(dir)
}

// The runtime directory can change across logins. A stable lock beside the
// checkpoint also excludes a second writer using another XDG_RUNTIME_DIR.
fn lock(name: &Name) -> Result<(File, PathBuf)> {
    let dir = directory()?;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(dir.join(format!(".{name}.lock")))?;
    file.try_lock()
        .with_context(|| format!("session '{name}' is already running"))?;
    Ok((file, dir.join(format!("{name}.json"))))
}

fn read(path: &Path) -> Result<Option<Desktop>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o077 == 0,
        "expected a private checkpoint file"
    );
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "checkpoint too large");
    let desktop: Desktop = serde_json::from_slice(&bytes)?;
    desktop.validate()?;
    Ok(Some(desktop))
}

pub(crate) fn saved() -> Result<Vec<Name>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(directory()?)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Some(s) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
            && let Ok(name) = s.parse::<Name>()
        {
            names.push(name);
        }
    }
    names.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    Ok(names)
}

pub(crate) fn forget(name: Name) -> Result<()> {
    remove(&name, None)
}

/// Pin the saved file while asking for confirmation, without holding a lock
/// that would prevent a different client from restoring the session.
pub(super) fn identify(name: &Name) -> Result<fs::Metadata> {
    let (_lock, path) = lock(name)?;
    Ok(fs::symlink_metadata(path)?)
}

pub(super) fn remove(name: &Name, expected: Option<&fs::Metadata>) -> Result<()> {
    let (_lock, path) = lock(name)?;
    if let Some(expected) = expected {
        ensure!(
            unchanged(&path, expected),
            "saved session changed, try again"
        );
    }
    fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))
}

struct Previous {
    bytes: Vec<u8>,
    file: fs::Metadata,
}

fn unchanged(path: &Path, file: &fs::Metadata) -> bool {
    let stamp = |m: &fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mode(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    fs::symlink_metadata(path).is_ok_and(|now| stamp(&now) == stamp(file))
}

fn write(path: &Path, mut desktop: Desktop, previous: &mut Option<Previous>) -> Result<()> {
    if let Some(layout) = &mut desktop.layout {
        layout.resolve();
    }
    let bytes = serde_json::to_vec(&desktop)?;
    ensure!(bytes.len() as u64 <= LIMIT, "checkpoint too large");
    if previous
        .as_ref()
        .is_some_and(|last| last.bytes == bytes && unchanged(path, &last.file))
    {
        return Ok(());
    }
    // Never replace a good checkpoint with one our reader cannot decode (e.g.
    // a deeply nested layout beyond the JSON reader's recursion limit).
    serde_json::from_slice::<Desktop>(&bytes)?.validate()?;
    let dir = path.parent().context("missing checkpoint directory")?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    let file = temp.persist(path)?.metadata()?;
    File::open(dir)?.sync_all()?;
    *previous = Some(Previous { bytes, file });
    Ok(())
}

pub(crate) enum Save {
    Automatic,
    Requested(SyncSender<Result<()>>),
    Shutdown,
}

enum Operation {
    Save(Desktop),
    Shutdown(Desktop),
    Delete,
}

struct Job {
    operation: Operation,
    reply: Option<SyncSender<Result<()>>>,
}

/// One bounded queue serializes automatic saves and explicit flushes. No idle polling.
pub(crate) struct Writer {
    _lock: File,
    tx: SyncSender<Job>,
    pub due: Option<Instant>,
}

impl Writer {
    pub fn open(name: &Name, create: bool) -> Result<(Self, Option<Desktop>)> {
        let (lock, path) = lock(name)?;
        let saved = read(&path).with_context(|| {
            format!(
                "read {} (use 'ratspace session forget {name}' to discard it)",
                path.display()
            )
        })?;
        ensure!(
            !create || saved.is_none(),
            "session '{name}' has a checkpoint, use 'ratspace open {name}' or 'ratspace session forget {name}'"
        );
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        std::thread::Builder::new()
            .name("session-save".into())
            .spawn(move || {
                let mut previous = None;
                // Keep the lock and drain any racing saves until the host exits.
                // Nothing may recreate the checkpoint after a successful delete.
                let mut deleted = false;
                for job in rx {
                    let result = match job.operation {
                        Operation::Shutdown(_) if deleted => Ok(()),
                        _ if deleted => Err(anyhow::anyhow!("session was deleted")),
                        Operation::Save(desktop) | Operation::Shutdown(desktop) => {
                            write(&path, desktop, &mut previous)
                        }
                        Operation::Delete => {
                            let result = match fs::remove_file(&path) {
                                Ok(()) => Ok(()),
                                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                                Err(e) => Err(e).context("delete checkpoint"),
                            };
                            deleted = result.is_ok();
                            result
                        }
                    };
                    if let Some(reply) = job.reply {
                        let _ = reply.send(result);
                    } else if let Err(e) = result {
                        eprintln!("ratspace: save {}: {e:#}", path.display());
                    }
                }
            })?;
        Ok((
            Self {
                _lock: lock,
                tx,
                due: Some(Instant::now()),
            },
            saved,
        ))
    }

    pub fn schedule(&mut self) {
        self.due
            .get_or_insert_with(|| Instant::now() + Duration::from_secs(2));
    }

    pub fn submit(&mut self, desktop: Desktop, save: Save) -> Result<()> {
        // Only final shutdown can wait on storage on the compositor thread.
        if matches!(save, Save::Shutdown) {
            let (reply, result) = mpsc::sync_channel(1);
            self.tx
                .send(Job {
                    operation: Operation::Shutdown(desktop),
                    reply: Some(reply),
                })
                .context("checkpoint writer stopped")?;
            return result.recv()?;
        }
        let reply = match save {
            Save::Requested(reply) => Some(reply),
            _ => None,
        };
        self.enqueue(Operation::Save(desktop), reply)
    }

    pub fn delete(&mut self, reply: SyncSender<Result<()>>) -> Result<()> {
        self.enqueue(Operation::Delete, Some(reply))
    }

    fn enqueue(
        &mut self,
        operation: Operation,
        reply: Option<SyncSender<Result<()>>>,
    ) -> Result<()> {
        let saving = matches!(operation, Operation::Save(_));
        match self.tx.try_send(Job { operation, reply }) {
            Ok(()) if saving => self.due = None,
            Ok(()) => (),
            Err(TrySendError::Full(job)) => {
                self.due = None;
                self.schedule();
                ensure!(job.reply.is_none(), "checkpoint queue busy, try again");
            }
            Err(TrySendError::Disconnected(_)) => anyhow::bail!("checkpoint writer stopped"),
        }
        Ok(())
    }
}
