//! The registry only holds live runtime data. Never signal a PID from disk.
use std::{
    fs::{self, DirBuilder, File, TryLockError},
    io::ErrorKind,
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    },
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use smithay::reexports::rustix::process::geteuid;

use super::{Info, Name};
use crate::output::headless::VirtualSize;

// Keep the same cutoff as previous releases so running desktops stay
// discoverable after an upgrade. Check each socket's full length in reserve.
fn runtime_root() -> PathBuf {
    const MAX_ROOT_BYTES: usize = 45;
    dirs::runtime_dir()
        .filter(|path| {
            path.is_absolute()
                && path.is_dir()
                && path.to_str().is_some()
                && path.as_os_str().as_bytes().len() <= MAX_ROOT_BYTES
        })
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// A short registry lock serializes lookup, stale cleanup and reservation.
/// The compositor keeps only the individual directory locked while running.
struct Registry {
    path: PathBuf,
    _lock: File,
}

impl Registry {
    fn open() -> Result<Self> {
        Self::at(runtime_root().join(format!("ratspace.{}", geteuid().as_raw())))
    }

    fn at(path: PathBuf) -> Result<Self> {
        private_dir(&path)?;
        let file = File::open(&path)?;
        file.lock().context("lock session registry")?;
        Ok(Self { path, _lock: file })
    }

    fn reserve(&self, name: Name, size: VirtualSize) -> Result<Lease> {
        let path = self.path.join(name.as_str());
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        private_dir(&path)?;
        let file = File::open(&path)?;
        match file.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => bail!("session '{name}' is already running"),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        clean(&path)?;
        let endpoints = socket_dir(&path)?;
        let socket = endpoints.join(format!("api-{nonce:x}"));
        ensure!(
            socket.as_os_str().len() < 108,
            "session path too long, use a shorter runtime directory"
        );
        private_dir(&endpoints)?;
        // Use distinct sockets on restart. A pending wait or an inherited
        // RATSPACE_SOCKET must never follow a name into a different desktop.
        let info = Info {
            name,
            pid: std::process::id(),
            socket,
            wayland_display: endpoints.join(format!("wl-{nonce:x}")),
            width: size.width,
            height: size.height,
            attached: false,
            app_names: Vec::new(),
        };
        Ok(Lease {
            path,
            info,
            lock: file,
        })
    }

    fn get(&self, name: &Name) -> Result<Option<Info>> {
        let path = self.path.join(name.as_str());
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            meta => check_private(&meta?, &path)?,
        }
        let file = File::open(&path)?;
        match file.try_lock() {
            Ok(()) => {
                // A crash releases the lock, even if the kernel reuses the PID.
                clean(&path)?;
                fs::remove_dir(path)?;
                Ok(None)
            }
            Err(TryLockError::WouldBlock) => match fs::read(path.join("ready")) {
                Ok(data) => {
                    let info: Info = serde_json::from_slice(&data)?;
                    ensure!(info.name == *name, "incorrect session record for '{name}'");
                    Ok(Some(info))
                }
                // The owner is still initializing its shell and Wayland output.
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            },
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

pub(super) fn private_dir(path: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            check_private(&fs::symlink_metadata(path)?, path)
        }
        Err(e) => Err(e.into()),
    }
}

fn check_private(meta: &fs::Metadata, path: &Path) -> Result<()> {
    ensure!(
        meta.is_dir() && meta.uid() == geteuid().as_raw() && meta.mode() & 0o777 == 0o700,
        "expected a private directory owned by this user at {}",
        path.display()
    );
    Ok(())
}

// Renaming a locked directory preserves its inode. Keep sockets at a stable
// sibling path so existing shells can still use WAYLAND_DISPLAY and RATSPACE_SOCKET.
fn socket_dir(path: &Path) -> Result<PathBuf> {
    Ok(path.with_file_name(format!(".io-{:x}", fs::metadata(path)?.ino())))
}

fn clean(path: &Path) -> Result<()> {
    let endpoints = socket_dir(path)?;
    if endpoints.try_exists()? {
        check_private(&fs::symlink_metadata(&endpoints)?, &endpoints)?;
        clean_files(&endpoints)?;
        fs::remove_dir(endpoints)?;
    }
    clean_files(path)
}

fn clean_files(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kind = entry.file_type()?;
        if (kind.is_socket()
            && (name.starts_with("api-") || name.starts_with("wl-") || name.starts_with("ui-")))
            || (kind.is_file()
                && (matches!(&*name, "ready" | "pending")
                    || (name.starts_with("wl-") && name.ends_with(".lock"))
                    || name.starts_with("x11-")))
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(crate) struct Lease {
    path: PathBuf,
    pub info: Info,
    lock: File,
}

impl Lease {
    pub fn acquire(name: Option<Name>, size: VirtualSize) -> Result<Self> {
        let registry = Registry::open()?;
        let name = match name {
            Some(name) => name,
            None => {
                let saved = super::store::directory()?;
                // Keep the registry locked through reservation. An unpublished
                // host already owns its directory, even before it has a socket.
                super::names::generate(|name| {
                    Ok(!registry.path.join(name.as_str()).try_exists()?
                        && !saved.join(format!("{name}.json")).try_exists()?)
                })?
            }
        };
        registry.reserve(name, size)
    }

    // A login manager can remove and recreate the runtime directory
    // while an old process is exiting. Only touch the directory we locked.
    fn still_owned(&self) -> Result<bool> {
        let locked = self.lock.metadata()?;
        let current = fs::symlink_metadata(&self.path)?;
        Ok((current.dev(), current.ino()) == (locked.dev(), locked.ino()))
    }

    /// Serialize the name change with lookup and startup. If the checkpoint
    /// cannot move, restore the old record before releasing the registry lock.
    pub(super) fn rename(
        &mut self,
        name: Name,
        checkpoint: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let registry = Registry::at(self.path.parent().unwrap().to_owned())?;
        ensure!(self.still_owned()?, "session directory was replaced");
        let target = registry.path.join(name.as_str());
        ensure!(
            registry.get(&name)?.is_none() && !target.try_exists()?,
            "session '{name}' is already running"
        );
        fs::rename(&self.path, &target)?;
        let old_path = std::mem::replace(&mut self.path, target);
        let old_name = std::mem::replace(&mut self.info.name, name);
        if let Err(error) = self.publish().and_then(|()| checkpoint()) {
            fs::rename(&self.path, &old_path).context("restore session directory")?;
            self.path = old_path;
            self.info.name = old_name;
            self.publish().context("restore session name")?;
            return Err(error);
        }
        Ok(())
    }

    pub fn publish(&self) -> Result<()> {
        ensure!(self.still_owned()?, "session directory was replaced");
        let pending = self.path.join("pending");
        fs::write(&pending, serde_json::to_vec(&self.info)?)?;
        fs::rename(pending, self.path.join("ready")).context("publish session")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Remove the endpoints before another host can reuse this name.
        if let Ok(_registry) = Registry::at(self.path.parent().unwrap().to_owned())
            && self.still_owned().unwrap_or(false)
        {
            let _ = clean(&self.path);
            let _ = fs::remove_dir(&self.path);
        }
    }
}

pub(crate) fn lookup(name: &Name) -> Result<Option<Info>> {
    Registry::open()?.get(name)
}

/// Wait only for an owner that already holds the lease but hasn't published yet.
pub(super) fn wait_ready(name: &Name, deadline: std::time::Instant) -> Result<Option<Info>> {
    loop {
        {
            let registry = Registry::open()?;
            let info = registry.get(name)?;
            if info.is_some() || !registry.path.join(name.as_str()).try_exists()? {
                return Ok(info);
            }
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "session '{name}' is still starting"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub(crate) fn list() -> Result<Vec<Info>> {
    let registry = Registry::open()?;
    let mut sessions = Vec::new();
    for entry in fs::read_dir(&registry.path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && let Some(name) = entry.file_name().to_str().and_then(|s| s.parse().ok())
            && let Some(info) = registry.get(&name)?
        {
            sessions.push(info);
        }
    }
    sessions.sort_unstable_by(|a, b| a.name.as_str().cmp(b.name.as_str()));
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{fs::symlink, net::UnixListener};

    #[test]
    fn failed_checkpoint_move_restores_the_original_registration() {
        let home = tempfile::tempdir().unwrap();
        let registry = || Registry::at(home.path().join("registry")).unwrap();
        let old = "work".parse::<Name>().unwrap();
        let new = "orbit".parse::<Name>().unwrap();
        let mut lease = registry()
            .reserve(old.clone(), VirtualSize::default())
            .unwrap();
        lease.publish().unwrap();
        let original = lease.info.clone();
        let _listener = UnixListener::bind(&original.socket).unwrap();
        assert!(lease.rename(new.clone(), || bail!("disk full")).is_err());
        assert_eq!(registry().get(&old).unwrap(), Some(original.clone()));
        assert!(registry().get(&new).unwrap().is_none());
        assert!(original.socket.exists());
    }

    #[test]
    fn exclusive_until_drop_and_only_visible_when_ready() {
        let home = tempfile::tempdir().unwrap();
        let registry = || Registry::at(home.path().join("registry")).unwrap();
        let name: Name = "work".parse().unwrap();
        let lease = registry()
            .reserve(name.clone(), VirtualSize::default())
            .unwrap();
        assert!(registry().get(&name).unwrap().is_none());
        assert!(
            registry()
                .reserve(name.clone(), VirtualSize::default())
                .is_err()
        );
        lease.publish().unwrap();
        let first = registry().get(&name).unwrap().unwrap();
        assert_eq!(first.socket, lease.info.socket);
        drop(lease);
        assert!(registry().get(&name).unwrap().is_none());
        let next = registry().reserve(name, VirtualSize::default()).unwrap();
        assert_ne!(first.socket, next.info.socket);
    }

    #[test]
    fn previous_owner_cannot_overwrite_or_clean_a_recreated_session() {
        let home = tempfile::tempdir().unwrap();
        let registry = || Registry::at(home.path().join("registry")).unwrap();
        let name: Name = "work".parse().unwrap();
        let original = registry()
            .reserve(name.clone(), VirtualSize::default())
            .unwrap();
        fs::remove_dir(&original.path).unwrap();
        let replacement = registry()
            .reserve(name.clone(), VirtualSize::default())
            .unwrap();
        replacement.publish().unwrap();
        assert!(original.publish().is_err());
        drop(original);
        assert_eq!(
            registry().get(&name).unwrap().unwrap().socket,
            replacement.info.socket
        );
    }

    #[test]
    fn unlocked_crash_debris_is_reclaimed_without_following_symlinks() {
        let home = tempfile::tempdir().unwrap();
        let registry = Registry::at(home.path().join("registry")).unwrap();
        let name: Name = "work".parse().unwrap();
        let path = registry.path.join(name.as_str());
        private_dir(&path).unwrap();
        fs::write(path.join("ready"), b"broken").unwrap();
        fs::write(path.join("wl-a.lock"), b"").unwrap();
        drop(UnixListener::bind(path.join("api-a")).unwrap());
        assert!(registry.get(&name).unwrap().is_none());
        assert!(!path.exists());
        symlink(home.path(), &path).unwrap();
        assert!(registry.get(&name).is_err());
        assert!(registry.reserve(name, VirtualSize::default()).is_err());
    }
}
