//! Private, per-workspace directory for the local control and Wayland sockets.
use anyhow::{Context, Result};
use std::{
    fs::{self, DirBuilder},
    os::unix::{ffi::OsStrExt, fs::DirBuilderExt},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) struct RuntimeDir(PathBuf);

impl RuntimeDir {
    pub fn create() -> Result<Self> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let directory = root().join(format!("ratspace-{}-{nonce:x}", std::process::id()));
        DirBuilder::new()
            .mode(0o700)
            .create(&directory)
            .context("create workspace directory")?;
        Ok(Self(directory))
    }

    pub fn api_socket(&self) -> PathBuf {
        self.0.join("api.sock")
    }

    pub fn wayland_socket(&self) -> PathBuf {
        self.0.join("wayland")
    }
}

impl Drop for RuntimeDir {
    fn drop(&mut self) {
        // Wayland owns and removes its own socket and lockfile.
        let _ = fs::remove_file(self.api_socket());
        let _ = fs::remove_dir(&self.0);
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
