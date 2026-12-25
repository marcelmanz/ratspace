//! Human and script friendly client for the local workspace API.
mod component;
mod picker;
mod session;
use session::SessionCommand;

use component::ComponentCommand;
use ratspace_component::workspace::request;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    os::unix::{fs::MetadataExt, net::UnixStream},
    path::PathBuf,
};

/// Your terminals and apps, together in one space.
#[derive(Parser)]
#[command(
    version,
    after_help = "IDs are stable for this Ratspace run. Tab focus also accepts its number."
)]
pub(crate) struct Cli {
    /// Force direct TTY output even when a graphical display is set.
    #[arg(long)]
    pub tty: bool,
    /// Run a local Wayland workspace without a host display or GPU.
    #[arg(long, conflicts_with = "tty")]
    pub headless: bool,
    /// Set the virtual output size in pixels (default 1920x1080).
    #[arg(long, requires = "headless", value_name = "WIDTHxHEIGHT")]
    pub size: Option<crate::output::headless::VirtualSize>,
    /// Target a named session, or name a foreground --headless workspace.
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
    /// Print command results or headless startup information as JSON.
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub(crate) enum Command {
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
    Host {
        name: crate::session::Name,
        size: Option<crate::output::headless::VirtualSize>,
        #[arg(long)]
        create: bool,
    },
    /// Create or resume a local desktop. Omit NAME to pick a session.
    Open(session::Open),
    /// View a running session without creating one.
    Attach {
        name: Option<crate::session::Name>,
        /// Display the session on the current virtual console.
        #[arg(long)]
        tty: bool,
    },
    /// Switch the current window or console to another running session.
    Switch { name: crate::session::Name },
    /// Disconnect a viewer and leave the session running.
    Detach { name: Option<crate::session::Name> },
    /// Manage local persistent desktops.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Run a command in a new pane. Pass argv after --.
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
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// Read the visible screen of a pane or labeled command.
    Capture {
        #[arg(short = 'b', long)]
        pane: String,
    },
    /// Type a single line, submit it or send a key such as Ctrl+C.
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
    /// Wait for a labeled command or pane ID and return its exit code.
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
    /// Close a pane by ID or label.
    Close { id: String },
    /// Change the desktop view.
    Mode {
        #[arg(value_parser=["space","multiplexer"])]
        mode: String,
        /// Center the active tab and fit all of its panes in Space.
        #[arg(long)]
        fit: bool,
    },
    /// Create, launch and inspect native Ratatui panes.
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
    /// Report program status in the calling terminal.
    Status {
        /// Target a specific pane instead of RATSPACE_PANE.
        #[arg(long)]
        pane: Option<String>,
        #[command(flatten)]
        report: crate::terminal::status::Report,
    },
    /// Inspect the whole workspace.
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
    /// Reload the running desktop's configuration without restarting programs.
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
    /// Focus an item by ID.
    Focus { id: String },
}

#[derive(Subcommand)]
pub(crate) enum WorkspaceCommand {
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
        socket,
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
    let mut params = json!({});
    let mut wait_timeout = None;
    let (method, target) = match command {
        Command::ResumeComponent { name } => return crate::session::resume::component(name),
        Command::ResumePane { argv } => return crate::session::resume::confirm(argv),
        Command::Host { name, size, create } => return crate::session::host(name, size, create),
        Command::Open(start) => {
            if explicit_target {
                bail!("pass the session name directly to open");
            }
            return session::open(start, json_output);
        }
        Command::Attach { name, tty } => {
            if explicit_target || json_output {
                bail!("use ratspace attach [NAME] [--tty]");
            }
            return session::attach(name, tty);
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
                bail!("use ratspace detach NAME outside a session");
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
        Command::Close { id } => ("pane.close".into(), Some(id)),
        Command::Mode { mode, fit } => {
            params = json!({"mode":mode,"fit":fit});
            ("workspace.mode".into(), None)
        }

        Command::Component {
            command: ComponentCommand::Connect { source, component },
        } => {
            params["source"] = json!(source);
            ("component.connect".into(), Some(component))
        }
        Command::Component {
            command: ComponentCommand::Disconnect { source, component },
        } => {
            params["source"] = json!(source);
            ("component.disconnect".into(), Some(component))
        }
        Command::Component {
            command: ComponentCommand::Inputs { component },
        } => ("component.inputs".into(), Some(component)),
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
            params["scope"] = json!(scope);
            params["component"] = json!(component::executable(&path, bin.as_deref())?);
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
        Command::Status { pane, report } => {
            let pane = pane
                .or(pane_context)
                .context("use --pane pane-N when reporting outside a Ratspace shell")?;
            report.validate().map_err(anyhow::Error::msg)?;
            params["status"] = json!(report);
            ("pane.status".into(), Some(pane))
        }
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
    let stream = match session {
        Some(name) => {
            let info = session::existing(&name)?;
            UnixStream::connect(&info.socket)
                .with_context(|| format!("connect to session '{name}'"))?
        }
        None => match socket.or(inherited_socket) {
            Some(path) => UnixStream::connect(&path)
                .with_context(|| format!("connect to Ratspace at {}", path.display()))?,
            None => discover_socket()?,
        },
    };
    if let Some(id) = target {
        params["id"] = Value::String(id);
    }
    let (mut result, mut reader) = request(stream, &method, &params)?;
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
            "config.reload" => {
                println!("Config reloaded");
                return Ok(());
            }
            "pane.capture" => {
                println!("{}", result["text"].as_str().unwrap_or_default());
                return Ok(());
            }
            "pane.run" => {
                println!("{}", result["id"].as_str().unwrap_or_default());
                return Ok(());
            }
            "app.move" | "pane.move" | "pane.send" | "pane.close" | "workspace.mode"
            | "session.detach" | "session.switch" => {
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
    let mut output = std::io::stdout().lock();
    if method == "events.subscribe" {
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
            output,
            "{}",
            result["text"].as_str().unwrap_or("Waiting for first frame")
        )?;
        return Ok(());
    }
    if matches!(method.as_str(), "pane.status" | "cost.report") && !json_output {
        return Ok(());
    }
    if json_output || method == "component.inputs" || !result.is_array() {
        writeln!(output, "{result:#}")?;
    } else if let Some(items) = result.as_array() {
        for item in items {
            if method == "timeline.list" {
                writeln!(
                    output,
                    "{}  {}  {}  {}",
                    item["time"],
                    item["pane"].as_str().unwrap_or(""),
                    item["label"].as_str().unwrap_or(""),
                    item["detail"].as_str().unwrap_or("")
                )?;
                continue;
            }
            if let Some(method) = item["method"].as_str().or_else(|| item["name"].as_str()) {
                writeln!(
                    output,
                    "{method}  {}",
                    item["description"].as_str().unwrap_or("")
                )?;
                continue;
            }
            let id = item["id"].as_str().unwrap_or("?");
            let focus = if item["focused"] == true { "*" } else { " " };
            let description = item["label"]
                .as_str()
                .or_else(|| item["component"].as_str())
                .or_else(|| item["number"].as_str())
                .or_else(|| item["app_id"].as_str())
                .or_else(|| item["tab"].as_str())
                .unwrap_or("");
            // Wayland clients supply their own app IDs.
            writeln!(
                output,
                "{focus} {id} {}",
                description.replace(char::is_control, "")
            )?;
        }
    }
    Ok(())
}

fn discover_socket() -> Result<UnixStream> {
    let root = crate::runtime::root();
    let mut paths = crate::session::list()?
        .into_iter()
        .map(|s| s.socket)
        .collect::<Vec<_>>();
    for entry in std::fs::read_dir(&root).with_context(|| format!("read {}", root.display()))? {
        let Ok(entry) = entry else { continue };
        if !entry.file_name().to_string_lossy().starts_with("ratspace-") {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if !metadata.is_dir()
            || metadata.uid() != smithay::reexports::rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o777 != 0o700
        {
            continue;
        }
        paths.push(entry.path().join("api.sock"));
    }
    let mut socket = None;
    for path in paths {
        if let Ok(stream) = UnixStream::connect(&path) {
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
