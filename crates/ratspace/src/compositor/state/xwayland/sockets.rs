//! Reserve a display without taking over another server's files in shared /tmp.
use std::{
    fs::{self, DirBuilder, Metadata, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
            net::{SocketAddr, UnixListener},
        },
    },
    path::{Path, PathBuf},
    rc::Rc,
};

use rustix::{
    io::Errno,
    net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, connect, socket_with},
    process::{Pid, geteuid, test_kill_process},
};

const SOCKET_DIR: &str = "/tmp/.X11-unix";
const MAX_DISPLAY: u32 = 127;

pub(super) struct Sockets {
    pub display: u32,
    pub listeners: [Rc<UnixListener>; 2],
    // Drop the socket path before releasing the display number.
    _socket: OwnedPath,
    _lock: OwnedPath,
}

impl Sockets {
    pub fn bind() -> io::Result<Self> {
        let dir = Path::new(SOCKET_DIR);
        if let Err(error) = DirBuilder::new().mode(0o1777).create(dir)
            && error.kind() != ErrorKind::AlreadyExists
        {
            return Err(error);
        }
        let meta = dir.symlink_metadata()?;
        if !meta.is_dir()
            || (meta.uid() != 0 && meta.uid() != geteuid().as_raw())
            || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
        {
            return Err(io::Error::other("unsafe X11 socket directory"));
        }
        for display in 0..=MAX_DISPLAY {
            let path = dir.join(format!("X{display}"));
            let lock = PathBuf::from(format!("/tmp/.X{display}-lock"));
            if let Some(sockets) = Self::reserve(display, path, lock)? {
                return Ok(sockets);
            }
        }
        Err(io::Error::new(
            ErrorKind::AddrInUse,
            "no free X11 display number available",
        ))
    }

    // A failed helper leaves the same connection at the front of the queue.
    // Close waiting clients so they get an error instead of triggering a
    // restart forever. Bound the work in this event-loop callback.
    pub fn reject_pending(&self) {
        for listener in &self.listeners {
            if listener.set_nonblocking(true).is_ok() {
                for _ in 0..32 {
                    if listener.accept().is_err() {
                        break;
                    }
                }
            }
        }
    }

    fn reserve(display: u32, path: PathBuf, lock: PathBuf) -> io::Result<Option<Self>> {
        let Some(lock) = claim_lock(lock)? else {
            return Ok(None);
        };
        // Claim the abstract address first. Never touch another live server's socket.
        let address = SocketAddr::from_abstract_name(path.as_os_str().as_encoded_bytes())?;
        let abstract_listener = match UnixListener::bind_addr(&address) {
            Ok(listener) => listener,
            Err(error) if error.kind() == ErrorKind::AddrInUse => return Ok(None),
            Err(error) => return Err(error),
        };
        if let Ok(meta) = path.symlink_metadata() {
            if !meta.file_type().is_socket()
                || meta.uid() != geteuid().as_raw()
                || !stale_socket(&path)
            {
                return Ok(None);
            }
            OwnedPath::new(path.clone(), &meta).remove();
        }
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) if error.kind() == ErrorKind::AddrInUse => return Ok(None),
            Err(error) => return Err(error),
        };
        let meta = path.symlink_metadata()?;
        let socket = OwnedPath::new(path, &meta);
        listener.set_nonblocking(true)?;
        abstract_listener.set_nonblocking(true)?;
        Ok(Some(Self {
            display,
            listeners: [Rc::new(listener), Rc::new(abstract_listener)],
            _socket: socket,
            _lock: lock,
        }))
    }
}

fn stale_socket(path: &Path) -> bool {
    // A live listener with a full queue must not block session startup.
    let Ok(fd) = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    ) else {
        return false;
    };
    let Ok(address) = SocketAddrUnix::new(path) else {
        return false;
    };
    matches!(connect(fd, &address), Err(Errno::CONNREFUSED))
}

struct OwnedPath {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl OwnedPath {
    fn new(path: PathBuf, meta: &Metadata) -> Self {
        Self {
            path,
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    fn remove(self) {
        drop(self);
    }
}

impl Drop for OwnedPath {
    fn drop(&mut self) {
        if let Ok(meta) = self.path.symlink_metadata()
            && meta.dev() == self.dev
            && meta.ino() == self.ino
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn claim_lock(path: PathBuf) -> io::Result<Option<OwnedPath>> {
    for attempt in 0..2 {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                let lock = OwnedPath::new(path, &file.metadata()?);
                writeln!(file, "{:>10}", std::process::id())?;
                return Ok(Some(lock));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                if attempt == 0
                    && let Some(lock) = stale_lock(&path)
                {
                    lock.remove();
                    continue;
                }
                return Ok(None);
            }
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn stale_lock(path: &Path) -> Option<OwnedPath> {
    use rustix::fs::OFlags;
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.uid() != geteuid().as_raw() || meta.len() > 32 {
        return None;
    }
    let mut raw = String::new();
    file.take(33).read_to_string(&mut raw).ok()?;
    let pid = raw.trim().parse::<i32>().ok().filter(|pid| *pid > 0)?;
    matches!(test_kill_process(Pid::from_raw(pid)?), Err(Errno::SRCH))
        .then(|| OwnedPath::new(path.to_owned(), &meta))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_lock_reclaims_dead_pid_and_preserves_live_pid() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("live-lock");
        fs::write(&live, format!("{:>10}\n", std::process::id())).unwrap();
        assert!(stale_lock(&live).is_none());

        let dead = dir.path().join("dead-lock");
        // PID 4_000_000 is above typical pid_max and absent; skip only if somehow live.
        let probe = 4_000_000;
        if matches!(
            test_kill_process(Pid::from_raw(probe).unwrap()),
            Err(Errno::SRCH)
        ) {
            fs::write(&dead, format!("{probe:>10}\n")).unwrap();
            assert!(stale_lock(&dead).is_some());
            let _lock = claim_lock(dead.clone()).unwrap().unwrap();
            assert_eq!(
                fs::read_to_string(&dead).unwrap(),
                format!("{:>10}\n", std::process::id())
            );
        }
    }

    #[test]
    fn only_reclaim_stale_sockets_and_leave_replacements_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("X0");
        let lock = dir.path().join("lock");
        let reserve = || Sockets::reserve(0, path.clone(), lock.clone()).unwrap();
        fs::write(&path, "unrelated").unwrap();
        assert!(reserve().is_none());
        assert_eq!(fs::read_to_string(&path).unwrap(), "unrelated");
        assert!(!lock.exists());
        fs::remove_file(&path).unwrap();
        let live = UnixListener::bind(&path).unwrap();
        assert!(reserve().is_none());
        drop(live);
        let sockets = reserve().unwrap();
        assert_eq!(
            fs::read_to_string(&lock).unwrap().trim(),
            std::process::id().to_string()
        );
        fs::rename(&path, dir.path().join("old")).unwrap();
        fs::write(&path, "replacement").unwrap();
        drop(sockets);
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        assert!(!lock.exists());
    }

    #[test]
    fn failed_activation_releases_clients_and_allows_another_attempt() {
        use std::os::unix::net::UnixStream;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("X0");
        let sockets = Sockets::reserve(0, path.clone(), dir.path().join("lock"))
            .unwrap()
            .unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        client.set_nonblocking(true).unwrap();
        sockets.reject_pending();
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
        let _retry = UnixStream::connect(path).unwrap();
        assert!(sockets.listeners[0].accept().is_ok());
    }

    #[test]
    fn invalid_locks_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        for text in ["-1", "0", "broken", ""] {
            fs::write(&path, text).unwrap();
            assert!(claim_lock(path.clone()).unwrap().is_none());
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }
}
