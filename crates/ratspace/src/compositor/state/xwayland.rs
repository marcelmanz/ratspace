//! On-demand X11 compatibility via socket-activated `xwayland-satellite`.
mod activation;
mod sockets;
use sockets::Sockets;

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::{
        fd::{AsRawFd, BorrowedFd, RawFd},
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use rustix::{
    io::{FdFlags, fcntl_setfd},
    process::{Pid, Signal, kill_process},
};
use smithay::reexports::calloop::{
    EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken, channel,
    generic::Generic,
    timer::{TimeoutAction, Timer},
};

use super::State;

const RESPAWN_BACKOFF: Duration = Duration::from_secs(2);

pub(super) struct XWayland {
    sockets: Sockets,
    marker_path: Option<PathBuf>,
    tokens: [Option<RegistrationToken>; 2],
    child_pid: Option<u32>,
    runtime: Option<tempfile::TempDir>,
    exited: channel::Sender<io::Result<std::process::ExitStatus>>,
    loop_handle: LoopHandle<'static, State>,
}

impl XWayland {
    fn probe_satellite() -> bool {
        Command::new("xwayland-satellite")
            .arg("--test-listenfd-support")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    fn arm(&mut self) {
        if self.child_pid.is_some() {
            return;
        }
        let listeners = self.sockets.listeners.clone();
        for (index, listener) in listeners.into_iter().enumerate() {
            if self.tokens[index].is_some() {
                continue;
            }
            match self.loop_handle.insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                move |_, _, state| {
                    state.activate_xwayland(index);
                    Ok(PostAction::Remove)
                },
            ) {
                Ok(token) => self.tokens[index] = Some(token),
                Err(error) => eprintln!("ratspace: watch X11 socket: {error:?}"),
            }
        }
    }

    fn disarm(&mut self, firing: usize) {
        self.tokens[firing] = None;
        let other = 1 - firing;
        if let Some(token) = self.tokens[other].take() {
            self.loop_handle.remove(token);
        }
    }
}

impl Drop for XWayland {
    fn drop(&mut self) {
        if let Some(pid) = self.child_pid.take().and_then(|p| Pid::from_raw(p as i32)) {
            let _ = kill_process(pid, Signal::TERM);
        }
        for token in self.tokens.iter_mut().filter_map(Option::take) {
            self.loop_handle.remove(token);
        }
        if let Some(marker) = &self.marker_path {
            let _ = fs::remove_file(marker);
        }
    }
}

impl State {
    pub(in crate::compositor) fn start_xwayland(&mut self, event_loop: &EventLoop<'static, Self>) {
        if self.host.environment.contains_key("DISPLAY") || self.xwayland.is_some() {
            return;
        }
        if !XWayland::probe_satellite() {
            return;
        }
        let sockets = match Sockets::bind() {
            Ok(bound) => bound,
            Err(error) => {
                eprintln!("ratspace: bind XWayland sockets: {error}");
                return;
            }
        };
        let display_name = format!(":{}", sockets.display);
        let marker_path = x11_marker_path(Path::new(&self.host.display)).and_then(|path| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .ok()?;
            writeln!(file, "{display_name}").ok()?;
            Some(path)
        });
        let (exited, exit_rx) = channel::channel();
        if let Err(error) = event_loop
            .handle()
            .insert_source(exit_rx, |event, _, state| {
                if let channel::Event::Msg(result) = event {
                    state.handle_xwayland_exit(result);
                }
            })
        {
            eprintln!("ratspace: register XWayland watcher: {error:?}");
            if let Some(marker) = &marker_path {
                let _ = fs::remove_file(marker);
            }
            return;
        }

        self.host.x11_display = Some(display_name);
        self.enable_x11_placement();
        let mut xw = XWayland {
            sockets,
            marker_path,
            tokens: [None, None],
            child_pid: None,
            runtime: None,
            exited,
            loop_handle: event_loop.handle(),
        };
        xw.arm();
        self.xwayland = Some(xw);
    }

    pub(super) fn is_xwayland_pid(&self, pid: u32) -> bool {
        self.xwayland.as_ref().and_then(|xw| xw.child_pid) == Some(pid)
    }

    fn activate_xwayland(&mut self, firing: usize) {
        let Some(xw) = self.xwayland.as_mut() else {
            return;
        };
        xw.disarm(firing);
        if xw.child_pid.is_some() || self.stopped {
            return;
        }
        let unix_fd = xw.sockets.listeners[0].as_raw_fd();
        let abstract_fd = xw.sockets.listeners[1].as_raw_fd();
        let mut command = Command::new("xwayland-satellite");
        command
            .arg(format!(":{}", xw.sockets.display))
            .args(["-listenfd", &unix_fd.to_string()])
            .args(["-listenfd", &abstract_fd.to_string()])
            .env("WAYLAND_DISPLAY", &self.host.display)
            .env_remove("WAYLAND_SOCKET")
            .env_remove("DISPLAY")
            .env_remove("NOTIFY_SOCKET")
            .env_remove("RATSPACE_PANE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        // The satellite binds its own Wayland socket. Standalone headless hosts
        // may have no login runtime directory, even with an absolute display.
        xw.runtime = if !std::env::var_os("XDG_RUNTIME_DIR")
            .is_some_and(|dir| Path::new(&dir).is_absolute() && Path::new(&dir).is_dir())
        {
            match tempfile::tempdir_in("/tmp") {
                Ok(dir) => {
                    command.env("XDG_RUNTIME_DIR", dir.path());
                    Some(dir)
                }
                Err(error) => {
                    eprintln!("ratspace: create XWayland runtime: {error}");
                    xw.sockets.reject_pending();
                    self.rearm_xwayland(RESPAWN_BACKOFF);
                    return;
                }
            }
        } else {
            None
        };
        // SAFETY: only async-signal-safe fcntl syscalls run between fork and exec,
        // and both FDs belong to UnixListeners kept open by the parent.
        unsafe {
            command.pre_exec(move || {
                clear_cloexec(unix_fd)?;
                clear_cloexec(abstract_fd)?;
                Ok(())
            });
        }
        match command.spawn() {
            Ok(mut child) => {
                xw.child_pid = Some(child.id());
                let exited = xw.exited.clone();
                if let Err(error) = std::thread::Builder::new()
                    .name("ratspace-xwayland".into())
                    .spawn(move || {
                        let _ = exited.send(child.wait());
                    })
                {
                    eprintln!("ratspace: watch xwayland-satellite: {error}");
                }
            }
            Err(error) => {
                self.handle_xwayland_exit(Err(error));
            }
        }
    }

    fn handle_xwayland_exit(&mut self, result: io::Result<std::process::ExitStatus>) {
        let Some(xw) = self.xwayland.as_mut() else {
            return;
        };
        xw.child_pid = None;
        xw.runtime = None;
        if self.stopped {
            return;
        }
        match result {
            Ok(status) if status.success() => {}
            failure => {
                match failure {
                    Ok(status) => eprintln!("ratspace: xwayland-satellite exited with {status}"),
                    Err(error) => eprintln!("ratspace: xwayland-satellite: {error}"),
                }
                xw.sockets.reject_pending();
            }
        }
        self.rearm_xwayland(RESPAWN_BACKOFF);
    }

    fn rearm_xwayland(&mut self, delay: Duration) {
        let Some(xw) = self.xwayland.as_ref() else {
            return;
        };
        let _ = xw
            .loop_handle
            .insert_source(Timer::from_duration(delay), |_, _, state| {
                if !state.stopped
                    && let Some(xw) = state.xwayland.as_mut()
                {
                    xw.arm();
                }
                TimeoutAction::Drop
            });
    }
}

fn clear_cloexec(fd: RawFd) -> io::Result<()> {
    // SAFETY: caller ensures fd is valid and stays open across fork/exec.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    fcntl_setfd(borrowed, FdFlags::empty())
        .map_err(|e| io::Error::from_raw_os_error(e.raw_os_error()))
}

fn x11_marker_path(wl_path: &Path) -> Option<PathBuf> {
    let nonce = wl_path.file_name()?.to_str()?.strip_prefix("wl-")?;
    Some(wl_path.with_file_name(format!("x11-{nonce}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_path_matches_wayland_socket_nonce() {
        assert_eq!(
            x11_marker_path(Path::new("/run/user/1000/ratspace/.io-1/wl-abc")),
            Some(PathBuf::from("/run/user/1000/ratspace/.io-1/x11-abc"))
        );
        assert_eq!(x11_marker_path(Path::new("/run/wayland-0")), None);
    }
}
