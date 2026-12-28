//! Human and script friendly client for the local workspace API.
mod component;
mod help;
mod lists;
mod picker;
mod remotes;
mod session;
mod snapshots;
mod table;
use session::SessionCommand;

use component::ComponentCommand;
use ratspace_component::workspace::request;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{BufRead, IsTerminal, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
};

/// Your terminals and apps, together in one space 🐀🌌
#[derive(Parser)]
#[command(
    version,
    styles = help::STYLES,
    defer(help::grouped),
    after_help = "Run 'ratspace help <COMMAND>' for details."
)]
pub(crate) struct Cli {
    /// Use the current virtual console (TTY).
    #[arg(long)]
    pub tty: bool,
    /// Start a desktop without a display or GPU.
    #[arg(long, conflicts_with = "tty")]
    pub headless: bool,
    /// Set the headless resolution (default 1920x1080).
    #[arg(long, requires = "headless", value_name = "WIDTHxHEIGHT")]
    pub size: Option<crate::output::headless::VirtualSize>,
    /// Select a session or name a headless desktop.
    #[arg(
        long,
        short = 's',
        global = true,
        value_name = "NAME",
        conflicts_with = "socket"
    )]
    pub session: Option<crate::session::Name>,
    /// Connect to a specific Ratspace API socket.
    #[arg(long, global = true, value_name = "PATH")]
    pub socket: Option<PathBuf>,
    /// Print results or headless startup info as JSON.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    #[command(hide = true)]
    PortalPicker,
    /// List paired devices and SSH hosts, or sessions on HOST.
    Remotes { host: Option<String> },
    /// Make a one-use P2P invitation and QR code.
    #[cfg(feature = "p2p")]
    Pair,
    /// Trust a device using its invitation.
    #[cfg(feature = "p2p")]
    Join { invitation: String },
    /// List paired devices or revoke a machine's access.
    #[cfg(feature = "p2p")]
    Devices {
        #[arg(long)]
        revoke: Option<String>,
    },
    #[cfg(feature = "p2p")]
    #[command(hide = true)]
    PeerHost,
    /// Share a local port with a paired device.
    ///
    /// Access lasts until the P2P service stops or you revoke it with --remove.
    #[cfg(feature = "p2p")]
    AllowPort {
        device: String,
        port: u16,
        #[arg(long)]
        remove: bool,
    },
    /// Save, restore and share Space workflows.
    Snapshot {
        #[command(subcommand)]
        action: snapshots::Action,
    },
    #[command(hide = true)]
    Builtin { name: crate::components::Builtin },
    #[command(hide = true)]
    ResumeComponent { name: String },
    #[command(hide = true)]
    ResumePane {
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    #[command(hide = true)]
    Host(crate::session::Host),
    /// Create or resume a session.
    Open(session::Open),
    /// Restricted stdio endpoint for remote session clients.
    #[command(hide = true)]
    Bridge { name: crate::session::Name },
    /// Connect to a local or remote session.
    Attach {
        /// Local NAME or remote HOST:NAME.
        name: Option<String>,
        /// Show the desktop inside this terminal.
        #[arg(long, conflicts_with = "tty")]
        tui: bool,
        /// Display the session on the current virtual console.
        #[arg(long)]
        tty: bool,
    },
    /// Switch to another running session.
    Switch { name: crate::session::Name },
    /// Disconnect and keep programs running.
    Detach { name: Option<crate::session::Name> },
    /// Manage running sessions and saved layouts.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Open a terminal in the active tab, even if the session is empty.
    Spawn {
        /// Use this numbered tab, creating it if needed.
        #[arg(long)]
        tab: Option<std::num::NonZeroUsize>,
        /// Start here instead of inheriting the focused pane's directory.
        #[arg(long)]
        cwd: Option<PathBuf>,
    },
    /// Run a command in a new pane.
    Run {
        /// Group the pane with this tab, creating the tab if needed.
        #[arg(long)]
        tab: Option<std::num::NonZeroUsize>,
        /// Save this command's arguments and ask before rerunning it after a restart.
        #[arg(long)]
        resume: bool,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Command and arguments to run after --.
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// Save a window or terminal as a PNG and print its path.
    Screenshot { target: String },
    /// Read the visible screen of a pane or labeled command.
    Capture {
        #[arg(short = 'b', long)]
        pane: String,
    },
    /// Send text or a keystroke to a pane.
    Send {
        #[arg(short = 'b', long)]
        pane: String,
        #[arg(long)]
        submit: bool,
        #[arg(long,conflicts_with_all=["text","submit"])]
        key: Option<String>,
        #[arg(value_name = "TEXT")]
        text: Option<String>,
    },
    /// Wait for a command or pane and return its exit code.
    Wait {
        id: String,
        #[arg(long)]
        timeout: Option<u64>,
    },
    /// Move a pane or an app and its shell to a numbered tab.
    Move {
        /// Pane ID, command label or app ID.
        id: String,
        #[arg(long)]
        tab: std::num::NonZeroUsize,
    },
    /// Show a pane on selected tabs or all tabs.
    Pin {
        id: String,
        #[arg(
            long,
            value_delimiter = ',',
            required_unless_present = "all",
            conflicts_with = "all"
        )]
        tabs: Vec<std::num::NonZeroUsize>,
        #[arg(long)]
        all: bool,
    },
    /// Keep a shared pane only in the current tab.
    Unpin { id: String },
    /// Close a pane by ID or label.
    Close { id: String },
    /// Switch between tiled panes and Space.
    Mode {
        #[arg(value_parser=["space","multiplexer"])]
        mode: String,
        /// Center the active tab and fit all of its panes in Space.
        #[arg(long)]
        fit: bool,
    },
    /// Create, launch or inspect a component.
    #[command(
        after_help = "Try `ratspace component new my-panel`, edit my-panel/src/main.rs, then run `ratspace component run my-panel --json`. Use the returned pane ID with `ratspace component inspect ID`."
    )]
    Component {
        #[command(subcommand)]
        command: ComponentCommand,
    },
    /// List, inspect or focus tabs.
    Tab {
        #[command(subcommand)]
        command: EntityCommand,
    },
    /// List, inspect or focus panes.
    Pane {
        #[command(subcommand)]
        command: EntityCommand,
    },
    /// List, inspect or focus graphical apps.
    App {
        #[command(subcommand)]
        command: EntityCommand,
    },
    /// Read or report cumulative session costs.
    Cost {
        #[command(subcommand)]
        command: super::cost::Command,
    },
    /// List recent workspace events, newest first.
    Timeline {
        #[arg(long)]
        pane: Option<String>,
    },
    /// Request approval in Notifications.
    ///
    /// Wait for a decision and return success only on approval.
    Ask {
        #[arg(long)]
        pane: Option<String>,
        question: String,
    },
    /// Approve or deny a pending request.
    Answer {
        pane: String,
        request: u64,
        #[arg(value_parser=["approve","deny"])]
        decision: String,
    },
    /// Report program status in the calling terminal.
    Status {
        /// Target a specific pane instead of RATSPACE_PANE.
        #[arg(long)]
        pane: Option<String>,
        #[command(flatten)]
        report: crate::terminal::status::Report,
        /// Command and arguments to offer on restore. Put this option last.
        #[arg(long, num_args=1.., allow_hyphen_values=true)]
        resume: Vec<String>,
    },
    /// Inspect the desktop or import remote panes.
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    /// Discover API methods.
    Api {
        #[command(subcommand)]
        command: ApiCommand,
    },
    /// Stream workspace events.
    Events,
    /// Reload settings without restarting programs.
    Reload,
    /// Check that Ratspace is responding.
    Ping,
}

#[derive(Subcommand)]
pub(crate) enum EntityCommand {
    /// List available items.
    List,
    /// Inspect an item by ID, or use the current context.
    Inspect { id: Option<String> },
    /// Focus by ID or, for tabs, by number.
    Focus { id: String },
}

#[derive(Subcommand)]
pub(crate) enum WorkspaceCommand {
    /// Retry an offline workspace immediately.
    Reconnect { target: String },
    /// Forward a remote loopback port to this device.
    Forward {
        target: String,
        port: u16,
        #[arg(long)]
        local: Option<u16>,
        #[arg(long)]
        stop: bool,
    },
    /// Share new clipboard text. Enable on both the host and the import.
    Clipboard {
        #[arg(value_parser=["on","off"])]
        mode: String,
        #[arg(long)]
        target: Option<String>,
    },
    /// List the remote tabs and panes without importing them.
    Browse { target: String },
    /// Import a session, one tab or a single pane into the current tab.
    Import {
        target: String,
        #[arg(long, conflicts_with = "pane")]
        tab: Option<String>,
        #[arg(long)]
        pane: Option<String>,
    },
    /// Disconnect locally, leaving remote processes running.
    Disconnect { target: String },
    /// List connected or offline workspaces.
    Imports,
    /// Show rendering counters for the current attachment.
    Stats,
    /// Show the current workspace state.
    Snapshot {
        /// Limit the snapshot to this pane and its graphical apps.
        #[arg(long)]
        pane: Option<String>,
    },
}

#[derive(Subcommand)]
pub(crate) enum ApiCommand {
    /// List available API methods.
    List,
}

impl EntityCommand {
    fn request(self, kind: &str, context: Option<String>) -> (String, Option<String>) {
        match self {
            Self::List => (format!("{kind}.list"), None),
            Self::Inspect { id } => (format!("{kind}.get"), id.or(context)),
            Self::Focus { id } => (format!("{kind}.focus"), Some(id)),
        }
    }
}

pub(crate) fn run(cli: Cli) -> Result<()> {
    let Cli {
        mut socket,
        mut session,
        json: json_output,
        command,
        ..
    } = cli;
    let command = command.context("API command is required")?;
    // Clap checks conflicts within a subcommand, but global flags may be
    // supplied on opposite sides of the command name.
    if session.is_some() && socket.is_some() {
        bail!("choose either --session or --socket");
    }
    let explicit_target = session.is_some() || socket.is_some();
    let inherited_socket = std::env::var_os("RATSPACE_SOCKET").map(PathBuf::from);
    // Pane IDs are local to the instance that spawned the shell. Discovery
    // can connect to a different instance with the same pane number.
    let pane_context = if !explicit_target && inherited_socket.is_some() {
        std::env::var("RATSPACE_PANE").ok()
    } else {
        None
    };
    let pane_socket = pane_context.as_ref().and(inherited_socket.as_deref());
    let mut params = json!({});
    let mut wait_timeout = None;
    let (method, target) = match command {
        Command::PortalPicker => return crate::compositor::state::cast::choose(),
        Command::Remotes { host } => return remotes::list(host.as_deref(), json_output),
        #[cfg(feature = "p2p")]
        Command::AllowPort {
            device,
            port,
            remove,
        } => {
            return crate::p2p::manage(
                json!({"cmd":"allow","host":device,"port":port,"remove":remove}),
                json_output,
            );
        }
        #[cfg(feature = "p2p")]
        Command::PeerHost => return crate::p2p::serve(),
        #[cfg(feature = "p2p")]
        Command::Pair => return crate::p2p::manage(json!({"cmd":"pair"}), json_output),
        #[cfg(feature = "p2p")]
        Command::Join { invitation } => {
            return crate::p2p::manage(json!({"cmd":"join","ticket":invitation}), json_output);
        }
        #[cfg(feature = "p2p")]
        Command::Devices { revoke: None } => return remotes::devices(json_output),
        #[cfg(feature = "p2p")]
        Command::Devices { revoke: Some(host) } => {
            return crate::p2p::manage(json!({"cmd":"revoke","host":host}), json_output);
        }
        Command::Snapshot { action } => match action {
            snapshots::Action::Save { name, panes } => {
                params["panes"] = json!(panes);
                if let Some(name) = name {
                    params["name"] = json!(name);
                }
                ("snapshot.save".into(), None)
            }
            snapshots::Action::Restore { name } => {
                params = json!({"name":name});
                ("snapshot.restore".into(), None)
            }
            other => return other.manage(json_output, session, socket.or(inherited_socket)),
        },
        Command::ResumeComponent { name } => return crate::session::resume::component(name),
        Command::ResumePane { argv } => return crate::session::resume::confirm(argv),
        Command::Host(host) => {
            #[cfg(feature = "p2p")]
            crate::p2p::resume();
            return host.run();
        }
        Command::Open(start) => {
            if explicit_target {
                bail!("pass the session name directly to open");
            }
            return session::open(start, json_output, pane_socket);
        }
        Command::Bridge { name } => return session::bridge(name),
        Command::Attach { name, tty, tui } => {
            if explicit_target || json_output {
                bail!("use ratspace attach [NAME] [--tty]");
            }
            let terminal = tui
                || (!tty
                    && pane_socket.is_none()
                    && std::io::stdin().is_terminal()
                    && (std::env::var_os("SSH_TTY").is_some()
                        || (!crate::output::has_display() && !crate::output::detect_tty())));
            if let Some(target) = name.as_deref().filter(|s| s.contains(':')) {
                if terminal {
                    let client = crate::session::remote::connect(target)?;
                    return ratspace_tui::run(client, &crate::Config::load()?.keyboard.tui_leader);
                }
                return session::remote_view(target, tty, pane_socket);
            }
            return session::attach(
                name.map(|n| n.parse().map_err(anyhow::Error::msg))
                    .transpose()?,
                tty,
                terminal,
                pane_socket,
            );
        }
        Command::Switch { name } => {
            if !explicit_target && inherited_socket.is_none() {
                bail!("use ratspace -s CURRENT switch NAME outside a session");
            }
            params = json!({"name": name});
            ("session.switch".into(), None)
        }
        Command::Detach { name } => {
            if let Some(name) = name {
                if explicit_target {
                    bail!("choose a single session to detach");
                }
                session = Some(name);
            } else if !explicit_target && inherited_socket.is_none() {
                let mut attached = crate::session::list()?
                    .into_iter()
                    .filter(|info| info.attached);
                let current = attached.next().context("no attached Ratspace session")?;
                if attached.next().is_some() {
                    bail!("multiple attached sessions, use ratspace detach NAME");
                }
                socket = Some(current.socket);
            }
            ("session.detach".into(), None)
        }
        Command::Session { command } => {
            if explicit_target {
                bail!("pass the session name directly to the session command");
            }
            return session::run(command, json_output);
        }
        Command::Builtin { name } => return name.run(),
        Command::Spawn { tab, cwd } => {
            if let Some(tab) = tab {
                params["tab"] = json!(tab);
            }
            if let Some(cwd) = cwd {
                let cwd = cwd.canonicalize().context("resolve terminal directory")?;
                anyhow::ensure!(cwd.is_dir(), "expected a terminal directory");
                params["cwd"] = json!(cwd);
            }
            ("pane.spawn".into(), None)
        }
        Command::Run {
            tab,
            argv,
            label,
            cwd,
            resume,
        } => {
            let cwd = cwd
                .unwrap_or(std::env::current_dir()?)
                .canonicalize()
                .context("resolve command directory")?;
            params = json!({"argv":argv,"label":label,"cwd":cwd,"resume":resume});
            if let Some(tab) = tab {
                params["tab"] = json!(tab);
            }
            ("pane.run".into(), None)
        }
        Command::Screenshot { target } => (
            if target.starts_with("pane-") {
                "pane.screenshot"
            } else {
                "app.capture"
            }
            .into(),
            Some(target),
        ),
        Command::Capture { pane } => ("pane.capture".into(), Some(pane)),
        Command::Send {
            pane,
            text,
            submit,
            key,
        } => {
            params = json!({"text":text,"submit":submit,"key":key});
            ("pane.send".into(), Some(pane))
        }
        Command::Wait { id, timeout } => {
            wait_timeout = timeout;
            ("pane.wait".into(), Some(id))
        }
        Command::Move { id, tab } => {
            params["tab"] = json!(tab);
            let method = if id
                .strip_prefix("app-")
                .is_some_and(|n| n.parse::<u64>().is_ok())
            {
                "app.move"
            } else {
                "pane.move"
            };
            (method.into(), Some(id))
        }
        Command::Pin { id, tabs, all } => {
            params["tabs"] = if all { json!("*") } else { json!(tabs) };
            ("pane.pin".into(), Some(id))
        }
        Command::Unpin { id } => ("pane.unpin".into(), Some(id)),
        Command::Close { id } => ("pane.close".into(), Some(id)),
        Command::Mode { mode, fit } => {
            params = json!({"mode":mode,"fit":fit});
            ("workspace.mode".into(), None)
        }

        Command::Component {
            command:
                ComponentCommand::Connect {
                    source,
                    destination,
                },
        } => {
            params["source"] = json!(source);
            ("component.connect".into(), Some(destination))
        }
        Command::Component {
            command:
                ComponentCommand::Disconnect {
                    source,
                    destination,
                },
        } => {
            params["source"] = json!(source);
            ("component.disconnect".into(), Some(destination))
        }
        Command::Component {
            command: ComponentCommand::Inputs { component },
        } => ("component.inputs".into(), Some(component)),
        Command::Component {
            command: ComponentCommand::Ports { pane },
        } => ("component.ports".into(), Some(pane)),
        Command::Component {
            command: ComponentCommand::Watch { pane, name },
        } => {
            params["name"] = json!(name);
            ("component.watch".into(), Some(pane))
        }
        Command::Component {
            command: ComponentCommand::State(emit),
        } => {
            params = emit.params("state", false)?;
            ("component.emit".into(), Some(emit.pane))
        }
        Command::Component {
            command: ComponentCommand::Signal(emit),
        } => {
            params = emit.params("signal", false)?;
            ("component.emit".into(), Some(emit.pane))
        }
        Command::Component {
            command: ComponentCommand::Stream { emit, batch },
        } => {
            params = emit.params("stream", batch)?;
            ("component.emit".into(), Some(emit.pane))
        }
        Command::Component {
            command: ComponentCommand::List,
        } => ("component.list".into(), None),
        Command::Component {
            command: ComponentCommand::Pick { pane },
        } => {
            params = json!({"component":"picker"});
            ("component.open".into(), pane.or(pane_context))
        }
        Command::Component {
            command: ComponentCommand::New { path, sdk },
        } => {
            return component::new(path, sdk, json_output);
        }
        Command::Component {
            command:
                ComponentCommand::Run {
                    path,
                    bin,
                    file,
                    pane,
                    scope,
                },
        } => {
            if let Some(file) = file {
                params["file"] = json!(
                    std::path::absolute(file)?
                        .to_str()
                        .context("preview path must be UTF-8")?
                );
            }
            let name = component::executable(&path, bin.as_deref())?;
            let default_scope =
                if name == "snapshots" || (name == "notifications" && pane.is_none()) {
                    "workspace"
                } else {
                    "pane"
                };
            params["scope"] = json!(scope.as_deref().unwrap_or(default_scope));
            params["component"] = json!(name);
            ("component.open".into(), pane.or(pane_context))
        }
        Command::Component {
            command: ComponentCommand::Inspect { id },
        } => {
            params["text"] = json!(true);
            ("component.get".into(), Some(id))
        }
        Command::Tab { command } => command.request("tab", None),
        Command::Pane { command } => command.request("pane", pane_context),
        Command::App { command } => command.request("app", None),
        Command::Cost { command } => match command {
            super::cost::Command::List { pane } => ("cost.list".into(), pane),
            super::cost::Command::Report { pane, usage } => {
                let pane = pane
                    .or(pane_context)
                    .context("use --pane outside Ratspace")?;
                params = serde_json::to_value(usage)?;
                ("cost.report".into(), Some(pane))
            }
        },
        Command::Timeline { pane } => ("timeline.list".into(), pane),
        Command::Ask { pane, question } => {
            params["question"] = json!(question);
            (
                "approval.request".into(),
                Some(
                    pane.or(pane_context)
                        .context("use --pane outside Ratspace")?,
                ),
            )
        }
        Command::Answer {
            pane,
            request,
            decision,
        } => {
            params = json!({"request":request,"approved":decision=="approve"});
            ("approval.respond".into(), Some(pane))
        }
        Command::Status {
            pane,
            mut report,
            resume,
        } => {
            let pane = pane
                .or(pane_context)
                .context("use --pane pane-N when reporting outside a Ratspace shell")?;
            report.resume = resume;
            report.validate().map_err(anyhow::Error::msg)?;
            if !report.resume.is_empty() {
                params["resume"] = json!(report.resume);
            }
            params["status"] = json!(report);
            ("pane.status".into(), Some(pane))
        }
        Command::Workspace {
            command:
                WorkspaceCommand::Forward {
                    target,
                    port,
                    local,
                    stop,
                },
        } => {
            params = json!({"target":target,"port":port,"local":local.unwrap_or(port),"stop":stop});
            ("workspace.forward".into(), None)
        }
        Command::Workspace {
            command: WorkspaceCommand::Clipboard { mode, target },
        } => {
            params = json!({"target":target,"enabled":mode=="on"});
            ("workspace.clipboard".into(), None)
        }
        Command::Workspace {
            command: WorkspaceCommand::Reconnect { target },
        } => {
            params = json!({"target":target});
            ("workspace.reconnect".into(), None)
        }
        Command::Workspace {
            command: WorkspaceCommand::Browse { target },
        } => {
            params = json!({"target":target});
            ("workspace.browse".into(), None)
        }
        Command::Workspace {
            command: WorkspaceCommand::Import { target, tab, pane },
        } => {
            params = json!({"target":target});
            if let Some(id) = tab {
                params["tab"] = json!(id);
            }
            if let Some(id) = pane {
                params["pane"] = json!(id);
            }
            ("workspace.import".into(), None)
        }
        Command::Workspace {
            command: WorkspaceCommand::Disconnect { target },
        } => {
            params = json!({"target":target});
            ("workspace.disconnect".into(), None)
        }
        Command::Workspace {
            command: WorkspaceCommand::Imports,
        } => ("workspace.imports".into(), None),
        Command::Workspace {
            command: WorkspaceCommand::Stats,
        } => ("workspace.stats".into(), None),
        Command::Workspace {
            command: WorkspaceCommand::Snapshot { pane },
        } => ("workspace.snapshot".into(), pane),
        Command::Api {
            command: ApiCommand::List,
        } => ("api.list".into(), None),
        Command::Reload => ("config.reload".into(), None),
        Command::Ping => ("ping".into(), None),
        Command::Events => ("events.subscribe".into(), None),
    };
    let stream = connect(session, socket.or(inherited_socket))?;
    if let Some(id) = target {
        params["id"] = Value::String(id);
    }
    let (mut result, mut reader) = if method == "pane.spawn" {
        session::spawn(stream, &params)?
    } else {
        request(stream, &method, &params)?
    };
    // Printing a terminal's own output back to it creates an unbounded feedback loop.
    if method == "component.watch"
        && params["name"] == "terminal.output"
        && std::io::stdout().is_terminal()
        && std::env::var("RATSPACE_PANE").is_ok_and(|pane| result["id"] == pane)
        && std::env::var_os("RATSPACE_SOCKET").is_some_and(|path| {
            reader
                .get_ref()
                .peer_addr()
                .ok()
                .and_then(|addr| addr.as_pathname().map(PathBuf::from))
                == Some(path.into())
        })
    {
        bail!("watch terminal.output from a different pane or redirect it to a file");
    }
    if method == "approval.request" {
        reader.get_ref().set_read_timeout(None)?;
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            bail!("approval cancelled")
        }
        let event: Value = serde_json::from_str(&line)?;
        let decision = &event["params"];
        if event["method"] != "approval.decision"
            || decision["request"] != result["request"]
            || decision["id"] != result["id"]
        {
            bail!("unexpected approval response");
        }
        let approved = decision["approved"] == true;
        if json_output {
            println!("{decision}")
        } else {
            println!("{}", if approved { "Approved" } else { "Denied" })
        }
        if !approved {
            std::process::exit(1)
        }
        return Ok(());
    }
    if method == "pane.wait" {
        let start = std::time::Instant::now();
        let addr = reader.get_ref().peer_addr()?;
        params["id"] = result["id"].clone();
        while result["done"] != true {
            if wait_timeout.is_some_and(|s| start.elapsed().as_secs() >= s) {
                bail!("command still running")
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
            result = request(UnixStream::connect_addr(&addr)?, &method, &params)?.0;
        }
        let code = result["exit_code"].as_u64().context("missing exit code")?;
        if json_output {
            println!("{result}");
        }
        std::process::exit(code.min(255) as i32);
    }
    if !json_output {
        match method.as_str() {
            "workspace.import" => {
                println!("{}", import_summary(&result)?);
                return Ok(());
            }
            "config.reload" => {
                println!("Config reloaded");
                return Ok(());
            }
            "pane.screenshot" | "app.capture" => {
                println!("{}", result["path"].as_str().unwrap_or_default());
                return Ok(());
            }
            "pane.capture" => {
                println!("{}", result["text"].as_str().unwrap_or_default());
                return Ok(());
            }
            "pane.run" | "pane.spawn" => {
                println!("{}", result["id"].as_str().unwrap_or_default());
                return Ok(());
            }
            "pane.pin" | "pane.unpin" | "app.move" | "pane.move" | "pane.send" | "pane.close"
            | "workspace.mode" | "session.detach" | "session.switch" => {
                return Ok(());
            }
            _ => {}
        }
    }
    if method == "component.open" {
        let addr = reader.get_ref().peer_addr()?;
        result = component::wait_for_frame(&result, |params| {
            let stream = UnixStream::connect_addr(&addr)?;
            Ok(request(stream, "component.get", params)?.0)
        })?;
        if !json_output {
            println!(
                "{} {}",
                if result["reloaded"] == true {
                    "Reloaded"
                } else {
                    "Opened"
                },
                result["id"].as_str().unwrap_or_default()
            );
            return Ok(());
        }
    }
    if matches!(method.as_str(), "events.subscribe" | "component.watch") {
        let mut output = std::io::stdout().lock();
        writeln!(output, "{result}")?;
        output.flush()?;
        reader.get_ref().set_read_timeout(None)?;
        // A pipe may buffer a short event indefinitely when the workspace
        // goes quiet. Flush each received chunk, including the final newline.
        loop {
            let bytes = reader.fill_buf()?;
            if bytes.is_empty() {
                break;
            }
            if let Err(error) = output.write_all(bytes).and_then(|_| output.flush()) {
                if error.kind() == std::io::ErrorKind::BrokenPipe {
                    break;
                }
                return Err(error.into());
            }
            let consumed = bytes.len();
            reader.consume(consumed);
        }
        return Ok(());
    }
    if method == "component.get" && !json_output {
        writeln!(
            std::io::stdout().lock(),
            "{}",
            result["text"].as_str().unwrap_or("Waiting for first frame")
        )?;
        return Ok(());
    }
    if matches!(method.as_str(), "pane.status" | "cost.report") && !json_output {
        return Ok(());
    }
    if json_output {
        writeln!(std::io::stdout().lock(), "{result:#}")?;
        return Ok(());
    }
    lists::print(&method, &result)
}

fn import_summary(result: &Value) -> Result<String> {
    let target = result["target"].as_str().context("missing import target")?;
    let count = result["panes"].as_u64().context("missing pane count")?;
    if count == 0 {
        return Ok(format!("Connected to {target}. No panes to import yet."));
    }
    let noun = if count == 1 { "pane" } else { "panes" };
    let tabs: Vec<_> = result["local_tabs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let destination = match tabs.as_slice() {
        [] => String::new(), // Older hosts only report counts.
        [tab] => format!(" into local tab {tab}"),
        [others @ .., last] => format!(" into local tabs {} and {last}", others.join(", ")),
    };
    Ok(format!(
        "Imported {count} {noun} from {target}{destination}."
    ))
}

fn connect(session: Option<crate::session::Name>, socket: Option<PathBuf>) -> Result<UnixStream> {
    Ok(match session {
        Some(name) => {
            let info = session::existing(&name)?;
            UnixStream::connect(&info.socket)
                .with_context(|| format!("connect to session '{name}'"))?
        }
        None => match socket {
            Some(path) => UnixStream::connect(&path)
                .with_context(|| format!("connect to Ratspace at {}", path.display()))?,
            None => discover_socket()?,
        },
    })
}

fn discover_socket() -> Result<UnixStream> {
    let mut socket = None;
    for info in crate::session::list()? {
        if let Ok(stream) = UnixStream::connect(info.socket) {
            if socket.is_some() {
                bail!("multiple Ratspace instances found; use --session NAME or --socket PATH");
            }
            socket = Some(stream);
        }
    }
    socket.context("no running Ratspace found; set RATSPACE_SOCKET or use --socket")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_size_only_applies_to_headless_output() {
        let options =
            Cli::try_parse_from(["ratspace", "--headless", "--size", "1280x720", "--json"])
                .unwrap();
        assert!(options.headless && options.json);
        assert_eq!(options.size.unwrap().width, 1280);
        assert!(Cli::try_parse_from(["ratspace", "--size", "1280x720"]).is_err());
        assert!(Cli::try_parse_from(["ratspace", "--tty", "--headless"]).is_err());
    }
}
