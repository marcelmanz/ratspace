//! D-Bus starts file choosers outside the requesting app's process tree.
//! Publish the active TTY's Wayland socket, even for an already running host.
mod capture;

use std::{
    env, fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
};

use super::State;

impl State {
    pub(crate) fn activate_tty_portals(&self) {
        if self.tty_pointer.is_none() {
            return;
        }
        let Some(peer) = self.viewer.as_ref().and_then(|v| v.socket.peer_addr().ok()) else {
            return;
        };
        let Some(display) = peer.as_pathname().and_then(display_path) else {
            return;
        };
        let x11 = peer
            .as_pathname()
            .and_then(x11_display)
            .or_else(|| self.host.environment.get("DISPLAY").cloned());

        // Service activation can take seconds. Serialize rapid session switches
        // off the render thread and skip any that have already been superseded.
        static LATEST: AtomicU64 = AtomicU64::new(0);
        static UPDATE: Mutex<()> = Mutex::new(());
        let ticket = LATEST.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = thread::Builder::new()
            .name("ratspace-portals".into())
            .spawn(move || {
                let _guard = UPDATE.lock().unwrap_or_else(|e| e.into_inner());
                if LATEST.load(Ordering::Relaxed) == ticket {
                    publish(&display, x11.as_deref());
                }
            });
    }
}

// The viewer socket follows session handoffs, including ones received by FD.
// The UI and Wayland sockets share the session's unique launch nonce.
fn display_path(peer: &Path) -> Option<PathBuf> {
    let nonce = peer.file_name()?.to_str()?.strip_prefix("ui-")?;
    Some(peer.with_file_name(format!("wl-{nonce}")))
}

fn x11_display(peer: &Path) -> Option<String> {
    let nonce = peer.file_name()?.to_str()?.strip_prefix("ui-")?;
    let raw = fs::read_to_string(peer.with_file_name(format!("x11-{nonce}"))).ok()?;
    let display = raw.trim();
    (!display.is_empty()).then(|| display.to_owned())
}

fn publish(display: &Path, x11: Option<&str>) {
    let runtime = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    let systemd = runtime
        .as_ref()
        .is_some_and(|p| p.join("systemd/private").exists());
    let mut command = Command::new("dbus-update-activation-environment");
    if env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
        let Some(bus) = runtime.map(|p| p.join("bus")).filter(|p| p.exists()) else {
            return;
        };
        command.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={}", bus.display()),
        );
    }
    if systemd {
        command.arg("--systemd");
    }
    let capture = capture::configure();
    if let Some(exe) = &capture {
        command.env("RATSPACE_PICKER", exe).arg("RATSPACE_PICKER");
    }
    publish_x11(&mut command, x11);
    let status = command
        .env("WAYLAND_DISPLAY", display)
        .env("XDG_CURRENT_DESKTOP", "ratspace")
        .env("XDG_SESSION_TYPE", "wayland")
        .args(["WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"])
        .status();
    if !status.is_ok_and(|s| s.success()) {
        eprintln!("ratspace: could not publish the TTY display to D-Bus");
    } else if systemd {
        refresh_backend(display, GTK);
        if capture.is_some() {
            refresh_backend(display, "xdg-desktop-portal-wlr.service");
            refresh_backend(display, FRONTEND);
        }
    }
}

fn publish_x11(command: &mut Command, display: Option<&str>) {
    // D-Bus activation has no unset operation. An empty value prevents new
    // clients from connecting to the previous session's X server.
    command
        .env("DISPLAY", display.unwrap_or_default())
        .arg("DISPLAY");
}

const FRONTEND: &str = "xdg-desktop-portal.service";
const GTK: &str = "xdg-desktop-portal-gtk.service";

fn refresh_backend(display: &Path, service: &str) {
    let Ok(result) = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "ActiveState",
            "-p",
            "MainPID",
            service,
        ])
        .output()
    else {
        return;
    };
    let properties = String::from_utf8_lossy(&result.stdout);
    if properties.lines().any(|line| line == "ActiveState=failed") {
        // A missing display can exhaust systemd's service start limit.
        let _ = Command::new("systemctl")
            .args(["--user", "reset-failed", service])
            .output();
        let _ = Command::new("systemctl")
            .args(["--user", "--no-block", "start", service])
            .output();
    } else if let Some(pid) = properties
        .lines()
        .find_map(|line| line.strip_prefix("MainPID=")?.parse::<u32>().ok())
        && pid != 0
        && let Ok(environ) = fs::read(format!("/proc/{pid}/environ"))
        && (if service == FRONTEND {
            needs_routes(&environ)
        } else {
            needs_rebind(&environ, display)
        })
    {
        // A detached Ratspace session still accepts Wayland connections.
        // Rebind its backends without interfering with other desktops.
        let _ = Command::new("systemctl")
            .args(["--user", "--no-block", "try-restart", service])
            .output();
    }
}

// A portal started before login may have no desktop or an older Ratspace
// configuration. Reload its routes once, never on a normal session switch.
fn needs_routes(environ: &[u8]) -> bool {
    let mut vars = environ.split(|b| *b == 0);
    if vars.clone().any(|v| v.starts_with(b"RATSPACE_PICKER=")) {
        return false;
    }
    if let Some(desktop) = vars
        .clone()
        .find_map(|v| v.strip_prefix(b"XDG_CURRENT_DESKTOP="))
    {
        return desktop == b"ratspace";
    }
    !vars.any(|v| v.starts_with(b"DISPLAY=") || v.starts_with(b"WAYLAND_DISPLAY="))
}

fn needs_rebind(environ: &[u8], display: &Path) -> bool {
    let mut vars = environ.split(|b| *b == 0);
    vars.clone().any(|v| v == b"XDG_CURRENT_DESKTOP=ratspace")
        && vars.any(|v| {
            v.strip_prefix(b"WAYLAND_DISPLAY=")
                .is_some_and(|old| old != display.as_os_str().as_bytes())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_to_a_wayland_only_session_clears_the_activation_display() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x11-a"), ":12\n").unwrap();
        for (peer, expected) in [("ui-a", ":12"), ("ui-b", "")] {
            let mut command = Command::new("dbus-update-activation-environment");
            let display = x11_display(&dir.path().join(peer));
            publish_x11(&mut command, display.as_deref());
            assert_eq!(command.get_args().next(), Some("DISPLAY".as_ref()));
            assert_eq!(
                command.get_envs().next(),
                Some(("DISPLAY".as_ref(), Some(expected.as_ref())))
            );
        }
    }

    #[test]
    fn only_reload_missing_desktop_routes() {
        assert!(needs_routes(b"HOME=/tmp"));
        assert!(needs_routes(b"XDG_CURRENT_DESKTOP=ratspace"));
        assert!(!needs_routes(
            b"XDG_CURRENT_DESKTOP=ratspace\0RATSPACE_PICKER=/usr/bin/ratspace"
        ));
        assert!(!needs_routes(b"XDG_CURRENT_DESKTOP=sway"));
        assert!(!needs_routes(b"WAYLAND_DISPLAY=wayland-0"));
    }

    #[test]
    fn only_rebind_a_chooser_from_another_ratspace_session() {
        let display = display_path(Path::new("/run/session/ui-123")).unwrap();
        assert_eq!(display, Path::new("/run/session/wl-123"));
        assert!(!needs_rebind(
            b"XDG_CURRENT_DESKTOP=ratspace\0WAYLAND_DISPLAY=/run/session/wl-123\0",
            &display
        ));
        assert!(needs_rebind(
            b"WAYLAND_DISPLAY=/run/other/wl-456\0XDG_CURRENT_DESKTOP=ratspace\0",
            &display
        ));
        assert!(!needs_rebind(
            b"XDG_CURRENT_DESKTOP=sway\0WAYLAND_DISPLAY=wayland-1\0",
            &display
        ));
    }
}
