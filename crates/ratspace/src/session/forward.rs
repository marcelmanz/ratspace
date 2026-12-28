//! Loopback only. A mapping lives as long as its importing workspace.
//! Wait on the listener and cancellation fd without an idle polling timer.
use anyhow::{Result, ensure};
use smithay::reexports::rustix::event::{PollFd, PollFlags, poll};
use std::{
    io,
    net::{Shutdown, TcpListener, TcpStream},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::Command,
    sync::{Arc, Mutex},
    thread,
};

pub(crate) struct Forward {
    pub remote: u16,
    _cancel: UnixStream,
}

impl Forward {
    pub fn start(host: String, paired: bool, port: u16, local: u16) -> Result<Self> {
        ensure!(
            port > 0 && local > 0 && host != "local",
            "choose a remote host and nonzero ports"
        );
        let listener = TcpListener::bind(("127.0.0.1", local))?;
        listener.set_nonblocking(true)?;
        let (cancel, wait) = UnixStream::pair()?;
        thread::Builder::new()
            .name("port-forward".into())
            .spawn(move || {
                let active: Arc<Mutex<Vec<std::sync::Weak<TcpStream>>>> = Arc::default();
                let mut fds = [
                    PollFd::new(&listener, PollFlags::IN),
                    PollFd::new(&wait, PollFlags::IN),
                ];
                while poll(&mut fds, None).is_ok() && fds[1].revents().is_empty() {
                    let Ok((client, _)) = listener.accept() else {
                        continue;
                    };
                    let mut connections = active.lock().unwrap();
                    connections.retain(|c| c.strong_count() > 0);
                    if connections.len() >= 32 {
                        continue;
                    }
                    let socket = Arc::new(client);
                    connections.push(Arc::downgrade(&socket));
                    let alias = host.clone();
                    thread::spawn(move || {
                        if let Ok(remote) = dial(&alias, paired, port) {
                            let other = socket.clone();
                            let Ok(mut writer) = remote.try_clone() else {
                                return;
                            };
                            thread::spawn(move || {
                                let _ = io::copy(&mut &*other, &mut writer);
                                let _ = writer.shutdown(Shutdown::Write);
                            });
                            let _ = io::copy(&mut &remote, &mut &*socket);
                            let _ = socket.shutdown(Shutdown::Both);
                        }
                    });
                }
                for socket in active.lock().unwrap().iter().filter_map(|s| s.upgrade()) {
                    let _ = socket.shutdown(Shutdown::Both);
                }
            })?;
        Ok(Self {
            remote: port,
            _cancel: cancel,
        })
    }
}

fn dial(host: &str, paired: bool, port: u16) -> Result<UnixStream> {
    if paired {
        #[cfg(feature = "p2p")]
        return Ok(crate::p2p::call(serde_json::json!({"cmd":"tcp","host":host,"port":port}))?.1);
        #[cfg(not(feature = "p2p"))]
        anyhow::bail!("P2P unavailable");
    }
    let (a, b) = UnixStream::pair()?;
    let mut child = Command::new("ssh")
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-W",
            &format!("127.0.0.1:{port}"),
            "--",
            host,
        ])
        .stdin(OwnedFd::from(b.try_clone()?))
        .stdout(OwnedFd::from(b))
        .spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(a)
}
