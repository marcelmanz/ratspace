//! Resources shared by every process launched in a workspace.
use smithay::reexports::calloop::ping::Ping;
use smithay::wayland::xdg_activation::XdgActivationState;
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsString,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
};

pub(crate) struct PaneHost {
    pub headless: bool,
    pub display: OsString,
    pub x11_display: Option<String>,
    pub activation: Option<RefCell<XdgActivationState>>,
    pub environment: HashMap<String, String>,
    pub signal: Ping,
}

impl PaneHost {
    pub(super) fn set_pane_env(&self, command: &mut Command, id: super::PaneId) {
        self.set_workspace_env(command);
        command.env("RATSPACE_PANE", id.external());
        if let Some(token) = self.launch_token(id) {
            command.env("XDG_ACTIVATION_TOKEN", token);
        }
    }

    /// The satellite forwards the first X11 window's activation token from
    /// /proc. Reuse one opaque placement hint across a pane's child processes.
    pub(crate) fn launch_token(&self, id: super::PaneId) -> Option<String> {
        let activation = self.activation.as_ref()?;
        if self.environment.contains_key("DISPLAY")
            || self.environment.contains_key("XDG_ACTIVATION_TOKEN")
        {
            return None;
        }
        let mut state = activation.borrow_mut();
        if let Some((token, _)) = state
            .tokens()
            .find(|(_, data)| data.user_data.get::<super::PaneId>() == Some(&id))
        {
            return Some(token.to_string());
        }
        let (token, data) = state.create_external_token(None);
        data.user_data.insert_if_missing(|| id);
        Some(token.to_string())
    }

    fn set_workspace_env(&self, command: &mut Command) {
        command
            .envs(&self.environment)
            .env_remove("WAYLAND_SOCKET")
            .env("WAYLAND_DISPLAY", &self.display)
            .env_remove("RATSPACE_PANE");
        if !self.environment.contains_key("DISPLAY") {
            if let Some(x11) = &self.x11_display {
                command.env("DISPLAY", x11);
            } else if self.headless {
                command.env_remove("DISPLAY");
            }
        }
    }

    /// Open with the desktop's handler, outside the shell and the compositor loop.
    pub fn open_web_link(&self, id: super::PaneId, uri: &str) {
        let mut command = Command::new("xdg-open");
        command.arg(uri);
        self.run_background(Some(id), command);
    }

    /// Wait off the event loop so long-lived programs never block input or become zombies.
    pub(crate) fn run_background(&self, id: Option<super::PaneId>, mut command: Command) {
        match id {
            Some(id) => self.set_pane_env(&mut command, id),
            None => self.set_workspace_env(&mut command),
        }
        command.stdin(Stdio::null()).stdout(Stdio::null());
        if let Err(error) = std::thread::Builder::new()
            .name("ratspace-exec".into())
            .spawn(move || {
                let status = command.status();
                let program = command.get_program().to_string_lossy();
                match status {
                    Ok(status) if status.success() => {}
                    Ok(status) => eprintln!("ratspace: {program} exited with {status}"),
                    Err(error) => eprintln!("ratspace: run {program}: {error}"),
                }
            })
        {
            eprintln!("ratspace: launch command: {error}");
        }
    }

    pub fn output_channel<T>(&self, capacity: usize) -> (OutputSender<T>, Receiver<T>) {
        OutputSender::channel(capacity, Some(self.signal.clone()))
    }
}

/// Bounded output with a wakeup for both data and EOF. Drop order matters here.
/// The queue must be disconnected before the final wakeup reaches the compositor.
pub(crate) struct OutputSender<T> {
    queue: SyncSender<T>,
    wake: WakeOnDrop,
}

impl<T> OutputSender<T> {
    pub fn channel(capacity: usize, signal: Option<Ping>) -> (Self, Receiver<T>) {
        let (queue, receiver) = mpsc::sync_channel(capacity);
        (
            Self {
                queue,
                wake: WakeOnDrop(signal),
            },
            receiver,
        )
    }

    pub fn send(&self, value: T) -> Result<(), mpsc::SendError<T>> {
        self.queue.send(value)?;
        self.wake.notify();
        Ok(())
    }
}

struct WakeOnDrop(Option<Ping>);

impl WakeOnDrop {
    fn notify(&self) {
        if let Some(signal) = &self.0 {
            signal.ping();
        }
    }
}

impl Drop for WakeOnDrop {
    fn drop(&mut self) {
        self.notify();
    }
}
