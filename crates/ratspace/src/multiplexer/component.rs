//! Component processes exchange pane-local input and Ratatui cells over pipes.
//! Both pipes are serviced off the compositor thread with bounded queues.
mod inbox;
use anyhow::{Context, Result};
use crossterm::event::Event;
use inbox::Inbox;
use ratatui::buffer::Buffer;
use ratspace_component::protocol::{self, Request};
use std::{
    io::{BufReader, BufWriter, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread,
    time::Instant,
};

use super::{PaneHost, PaneId};
use crate::terminal::{pty::OutputPoll, status::Statuses};

const FRAME_QUEUE: usize = 2;

pub(super) struct Component {
    pub name: String,
    pub file: Option<String>,
    pub config: serde_json::Value,

    pub scope: ratspace_component::workspace::Scope,
    focused: bool,
    child: Child,
    input: SyncSender<Request>,
    inbox: Inbox,
    output: Receiver<protocol::Update>,
    pub frame: Option<Buffer>,
    pub revision: u64,
    pub image: Option<protocol::Image>,
    pub statuses: Statuses,
    pub size: (u16, u16),
    sent_size: Option<(u16, u16)>,
    next_tick: Instant,
    drain_pending: bool,
}

impl Component {
    pub fn spawn(
        launch: crate::components::Launch<'_>,
        cwd: &Path,
        host: &PaneHost,
        id: PaneId,
        source: Option<PaneId>,
    ) -> Result<Self> {
        let crate::components::Launch {
            name,
            scope,
            file,
            position,
            confirm,
        } = launch;
        let mut command = if confirm || crate::components::Builtin::recognizes(name) {
            // Use the host's running image. Its installation path can be
            // replaced or removed while a named desktop stays alive.
            let mut cmd = Command::new("/proc/self/exe");
            cmd.args([
                if confirm {
                    "resume-component"
                } else {
                    "builtin"
                },
                name,
            ]);
            cmd
        } else {
            Command::new(name)
        };
        host.set_pane_env(&mut command, id);
        command.env_remove("RATSPACE_PREVIEW_POSITION");
        if let Some(position) = position {
            command.env(
                "RATSPACE_PREVIEW_POSITION",
                serde_json::to_string(&position)?,
            );
        }
        command.env_remove("RATSPACE_PREVIEW_FILE");
        if let Some(file) = file {
            command.env("RATSPACE_PREVIEW_FILE", file);
        }
        command.env_remove("RATSPACE_SOURCE_PANE");
        if let Some(source) = source {
            command.env("RATSPACE_SOURCE_PANE", source.external());
        }
        let mut child = command
            .current_dir(cwd)
            .env("RATSPACE_COMPONENT_PROTOCOL", protocol::VERSION)
            .env("RATSPACE_COMPONENT_SNAPSHOTS", "1")
            .env(
                "RATSPACE_COMPONENT_SCOPE",
                match scope {
                    ratspace_component::workspace::Scope::Pane => "pane",
                    ratspace_component::workspace::Scope::Workspace => "workspace",
                },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .with_context(|| format!("start component {name}"))?;
        let mut stdin = BufWriter::new(child.stdin.take().unwrap());
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (input, requests) = mpsc::sync_channel(128);
        let (frames, output) = host.output_channel(FRAME_QUEUE);
        let inbox = Inbox::default();
        let component = Self {
            name: name.to_owned(),
            config: serde_json::Value::Null,
            file: file.map(str::to_owned),
            scope,
            focused: false,
            child,
            input,
            inbox: inbox.clone(),
            output,
            frame: None,
            revision: 0,
            image: None,
            statuses: Statuses::default(),
            size: (1, 1),
            sent_size: None,
            drain_pending: false,
            next_tick: Instant::now() + protocol::TICK_INTERVAL,
        };
        thread::Builder::new()
            .name("component-input".into())
            .spawn(move || {
                let mut write = |request: &Request| -> std::io::Result<()> {
                    serde_json::to_writer(&mut stdin, request)?;
                    stdin.write_all(b"\n")?;
                    stdin.flush()
                };
                for request in requests {
                    // An empty Updates request is a wakeup. Also drain after real
                    // input, so a full input queue cannot lose a wakeup.
                    if !matches!(request, Request::Updates(_)) && write(&request).is_err() {
                        break;
                    }
                    let batch = inbox.take();
                    if !batch.is_empty() && write(&Request::Updates(batch)).is_err() {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("component-output".into())
            .spawn(move || {
                let mut scratch = Vec::new();
                loop {
                    match protocol::read_frame(&mut stdout, &mut scratch) {
                        Ok(frame) => {
                            if frames.send(frame).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            if error.kind() != std::io::ErrorKind::UnexpectedEof {
                                eprintln!(
                                    "ratspace: invalid component frame in {}: {error}",
                                    id.external()
                                );
                            }
                            break;
                        }
                    }
                }
            })?;
        Ok(component)
    }

    pub fn restore_config(&mut self, config: serde_json::Value) -> Result<()> {
        if !config.is_null() {
            self.input
                .try_send(Request::Restore(config.clone()))
                .map_err(|_| anyhow::anyhow!("could not restore component settings"))?;
            self.config = config;
        }
        Ok(())
    }

    pub fn deliver(&self, update: ratspace_component::ports::Update) -> bool {
        match self.inbox.push(update) {
            None => false,
            Some(false) => true,
            Some(true) => !matches!(
                self.input.try_send(Request::Updates(Vec::new())),
                Err(mpsc::TrySendError::Disconnected(_))
            ),
        }
    }

    pub fn invalidate(&mut self) {
        self.next_tick = Instant::now();
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn send(&self, event: Event) -> bool {
        self.input.try_send(Request::Input(event)).is_ok()
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.size = (cols.max(1), rows.max(1));
        if self.sent_size != Some(self.size)
            && self
                .input
                .try_send(Request::Input(Event::Resize(self.size.0, self.size.1)))
                .is_ok()
        {
            self.sent_size = Some(self.size);
        }
    }

    pub fn next_poll(&self, focused: bool) -> Instant {
        if self.drain_pending {
            return Instant::now();
        }
        if self.sent_size != Some(self.size) || focused != self.focused {
            return Instant::now() + std::time::Duration::from_millis(10);
        }
        self.next_tick
    }

    pub fn poll(&mut self, visible: bool, focused: bool) -> OutputPoll {
        if self.sent_size != Some(self.size) {
            self.resize(self.size.0, self.size.1);
        }
        if focused != self.focused {
            let event = if focused {
                Event::FocusGained
            } else {
                Event::FocusLost
            };
            if self.input.try_send(Request::Input(event)).is_ok() {
                self.focused = focused;
            }
        }
        if visible && Instant::now() >= self.next_tick {
            let _ = self.input.try_send(Request::Tick);
            self.next_tick = Instant::now() + protocol::TICK_INTERVAL;
        }
        // Drain one queueful per poll. Apply all deltas in order but redraw only once.
        self.drain_pending = false;
        let mut output = OutputPoll::Empty;
        for _ in 0..FRAME_QUEUE {
            match self.output.try_recv() {
                Ok(mut update) => {
                    if let Some(config) = update.config.take() {
                        self.config = config;
                    }
                    if let Some(image) = update.image.take() {
                        self.image = image;
                    }
                    let visible_size = update.size() == self.size;
                    if update.apply(&mut self.frame).is_err() {
                        return OutputPoll::Closed;
                    }
                    if visible_size {
                        self.revision = self.revision.wrapping_add(1);
                        output = OutputPoll::Redraw;
                    }
                }
                Err(TryRecvError::Empty) => return output,
                Err(TryRecvError::Disconnected) => return OutputPoll::Closed,
            }
        }
        // A final frame and EOF can share one wakeup. Check the queue again
        // after yielding to other panes, even if this batch had an old size.
        self.drain_pending = true;
        output
    }
}

impl Drop for Component {
    fn drop(&mut self) {
        // Give Runner EOF so it can reap its command group. Pane cleanup runs off-thread.
        if self.name == "runner" {
            self.input = mpsc::sync_channel(0).0;
            self.output = mpsc::channel().1;
            for _ in 0..30 {
                if matches!(self.child.try_wait(), Ok(Some(_))) {
                    return;
                }
                thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
