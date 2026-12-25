//! The registry only holds live runtime data. Never signal a PID from disk.
use std::{
    fs::{self, DirBuilder, File, TryLockError},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use smithay::reexports::rustix::process::geteuid;

use super::{Info, Name};
use crate::output::headless::VirtualSize;

/// A short registry lock serializes lookup, stale cleanup and reservation.
/// The compositor keeps only the individual directory locked while running.
struct Registry {
    path: PathBuf,
    _lock: File,
}

impl Registry {
    fn open() -> Result<Self> {
        Self::at(crate::runtime::root().join(format!("ratspace.{}", geteuid().as_raw())))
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
        let socket = path.join(format!("api-{nonce:x}"));
        ensure!(
            socket.as_os_str().len() < 108,
            "session path too long, use a shorter name or runtime directory"
        );
        private_dir(&path)?;
        let file = File::open(&path)?;
        match file.try_lock() {
            Ok(()) => (),
            Err(TryLockError::WouldBlock) => bail!("session '{name}' is already running"),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        clean(&path)?;
        // Use distinct sockets on restart. A pending wait or an inherited
        // RATSPACE_SOCKET must never follow a name into a different desktop.
        let info = Info {
            name,
            pid: std::process::id(),
            socket,
            wayland_display: path.join(format!("wl-{nonce:x}")),
            width: size.width,
            height: size.height,
            attached: false,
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

fn clean(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kind = entry.file_type()?;
        if (kind.is_socket()
            && (name.starts_with("api-") || name.starts_with("wl-") || name.starts_with("ui-")))
            || (kind.is_file()
                && (matches!(&*name, "ready" | "pending")
                    || (name.starts_with("wl-") && name.ends_with(".lock"))))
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
    pub fn acquire(name: Name, size: VirtualSize) -> Result<Self> {
        Registry::open()?.reserve(name, size)
    }

    // A login manager can remove and recreate the runtime directory
    // while an old process is exiting. Only touch the directory we locked.
    fn still_owned(&self) -> Result<bool> {
        let locked = self.lock.metadata()?;
        let current = fs::symlink_metadata(&self.path)?;
        Ok((current.dev(), current.ino()) == (locked.dev(), locked.ino()))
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
        // Keep the reservation until the compositor has released both listeners.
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
