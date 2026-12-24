//! Private, per-workspace directory for the local control and Wayland sockets.
use anyhow::{Context, Result};
use std::{
    fs::{self, DirBuilder},
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) enum RuntimeDir {
    Temporary(PathBuf),
    Named(crate::session::Lease),
}

impl RuntimeDir {
    pub fn create() -> Result<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = root().join(format!("ratspace-{}-{nonce:x}", std::process::id()));
        DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .context("create workspace directory")?;
        Ok(Self::Temporary(directory))
    }

    pub fn api_socket(&self) -> PathBuf {
        match self {
            Self::Temporary(path) => path.join("api.sock"),
            Self::Named(lease) => lease.info.socket.clone(),
        }
    }

    pub fn wayland_socket(&self) -> PathBuf {
        match self {
            Self::Temporary(path) => path.join("wayland"),
            Self::Named(lease) => lease.info.wayland_display.clone(),
        }
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        // Wayland owns and removes its own socket and lockfile.
        if let Self::Temporary(path) = self {
            let _ = fs::remove_file(path.join("api.sock"));
            let _ = fs::remove_dir(path);
        }
    }
}

pub(crate) fn root() -> PathBuf {
    let root = dirs::runtime_dir().filter(|path| path.is_dir());
    // Reserve enough space for the longest possible PID and timestamp as well
    // as the trailing NUL in Linux's 108-byte sockaddr_un path.
    root.filter(|path| {
        path.is_absolute()
            && path.to_str().is_some()
            && path
                .join("ratspace-4294967295-ffffffffffffffffffffffffffffffff/api.sock")
                .as_os_str()
                .as_bytes()
                .len()
                < 108
    })
    .unwrap_or_else(|| PathBuf::from("/tmp"))
}
