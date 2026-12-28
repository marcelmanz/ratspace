//! Local session management also works before the first workspace exists.
use std::{os::unix::net::UnixStream, path::Path, time::Instant};

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use ratspace_component::workspace::{REQUEST_TIMEOUT, request};

use crate::{
    output::headless::VirtualSize,
    session::{self, Info, Name, picker::Mode},
};

#[derive(Args)]
pub(crate) struct Start {
    /// Leave blank to generate a fresh session name.
    name: Option<Name>,
    /// Virtual output resolution for a new session (default 1920x1080).
    #[arg(long, value_name = "WIDTHxHEIGHT")]
    size: Option<VirtualSize>,
    /// Create in the background (the default for session create).
    #[arg(long)]
    headless: bool,
}

#[derive(Args)]
pub(crate) struct Open {
    /// Omit to open the picker or get an automatic name with --headless or --json.
    name: Option<Name>,
    /// Initial resolution before a viewer connects.
    #[arg(long, value_name = "WIDTHxHEIGHT")]
    size: Option<VirtualSize>,
    /// Leave the desktop running in the background.
    #[arg(long, conflicts_with = "tty")]
    headless: bool,
    /// Display the session on the current virtual console.
    #[arg(long)]
    tty: bool,
}

#[derive(Subcommand)]
pub(crate) enum SessionCommand {
    /// Start a new named desktop in the background.
    Create(Start),
    /// Flush this running desktop's checkpoint to disk.
    Save { name: Name },
    /// List checkpoints, including desktops that are currently stopped.
    Saved,
    /// Rename a running or saved desktop without restarting its programs.
    Rename { name: Name, new_name: Name },
    /// Delete the checkpoint for a stopped desktop.
    Forget { name: Name },
    /// List running named desktops.
    List,
    /// Print the API socket, Wayland display and virtual output size.
    Inspect { name: Name },
    /// End the named session and close its panes and apps.
    Stop { name: Name },
}

pub(super) fn existing(name: &Name) -> Result<Info> {
    session::lookup(name)?.with_context(|| format!("no running session named '{name}'"))
}

pub(super) fn open(options: Open, json: bool, current: Option<&Path>) -> Result<()> {
    ensure!(!(json && options.tty), "choose either --json or --tty");
    let info = if options.name.is_none() && !json && !options.headless {
        let Some(info) = super::picker::pick(Mode::Open, options.size, current)? else {
            return Ok(());
        };
        info
    } else {
        session::Host {
            name: options.name,
            size: options.size,
            ..Default::default()
        }
        .launch()?
    };
    let tty = options.tty || crate::output::detect_tty();
    if options.headless || json || (current.is_none() && !tty && !crate::output::has_display()) {
        return describe(&info, json);
    }
    view(info, tty, current)
}

pub(super) fn attach(
    name: Option<Name>,
    tty: bool,
    tui: bool,
    current: Option<&Path>,
) -> Result<()> {
    let info = match name {
        Some(name) => existing(&name)?,
        None => {
            let Some(info) = super::picker::pick(Mode::Attach, None, current)? else {
                return Ok(());
            };
            info
        }
    };
    if tui {
        let socket = ratspace_client::local(&info.socket)?;
        return ratspace_tui::run(
            ratspace_client::Client::connect(socket)?,
            &crate::Config::load()?.keyboard.tui_leader,
        );
    }
    view(info, tty || crate::output::detect_tty(), current)
}

fn switch(socket: &Path, info: &Info, return_on_detach: bool) -> Result<()> {
    // The viewer already owns the window or VT. Its host socket survives renames.
    if socket != info.socket {
        request(
            UnixStream::connect(socket).context("connect to current session")?,
            "session.switch",
            &serde_json::json!({"name": info.name, "return_on_detach": return_on_detach}),
        )?;
    }
    Ok(())
}

fn view(info: Info, tty: bool, current: Option<&Path>) -> Result<()> {
    if let Some(socket) = current {
        return switch(socket, &info, false);
    }
    ensure!(
        tty || crate::output::has_display(),
        "attach from a graphical desktop or a Linux virtual console"
    );
    ensure!(
        std::env::var_os("WAYLAND_DISPLAY").as_deref() != Some(info.wayland_display.as_os_str()),
        "cannot display a session inside itself"
    );
    crate::Compositor::attach(&crate::Config::load()?, Some(&info), tty)
}

fn summary(info: &Info) {
    println!(
        "{}  {}x{}  pid {}  {}",
        info.name,
        info.width,
        info.height,
        info.pid,
        if info.attached {
            "attached"
        } else {
            "detached"
        }
    );
}

fn describe(info: &Info, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(info)?);
    } else {
        summary(info);
        println!("RATSPACE_SOCKET={}", info.socket.display());
        println!("WAYLAND_DISPLAY={}", info.wayland_display.display());
    }
    Ok(())
}

fn stop(name: Name, json: bool) -> Result<()> {
    let info = existing(&name)?;
    let socket = UnixStream::connect(&info.socket).context("connect to session")?;
    request(socket, "session.stop", &serde_json::json!({"name": name}))?;
    // Allow immediate recreation. Don't wait for a replacement using the same name.
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    while session::lookup(&name)?.is_some_and(|s| s.socket == info.socket) {
        ensure!(
            Instant::now() < deadline,
            "session '{name}' is still stopping"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if json {
        println!("{}", serde_json::json!({"stopped":name}));
    } else {
        println!("Stopped {name}");
    }
    Ok(())
}

pub(super) fn run(command: SessionCommand, json: bool) -> Result<()> {
    match command {
        SessionCommand::Create(options) => {
            let info = session::Host {
                name: options.name,
                size: options.size,
                create: true,
                ..Default::default()
            }
            .launch()?;
            describe(&info, json)
        }
        SessionCommand::Save { name } => {
            let info = existing(&name)?;
            let (result, _) = request(
                UnixStream::connect(info.socket)?,
                "session.save",
                &serde_json::json!({}),
            )?;
            if json {
                println!("{result}");
            } else {
                println!("Saved {name}");
            }
            Ok(())
        }
        SessionCommand::Saved => {
            let saved = session::store::saved()?;
            if json {
                println!("{}", serde_json::to_string(&saved)?);
            } else {
                for name in saved {
                    println!("{name}");
                }
            }
            Ok(())
        }
        SessionCommand::Rename { name, new_name } => {
            session::Target::find(name.clone())?.rename(&new_name)?;
            if json {
                println!("{}", serde_json::json!({"name":new_name}));
            } else {
                println!("Renamed {name} to {new_name}");
            }
            Ok(())
        }
        SessionCommand::Forget { name } => {
            session::store::forget(name.clone())?;
            if json {
                println!("{}", serde_json::json!({"forgotten":name}));
            } else {
                println!("Forgot {name}");
            }
            Ok(())
        }
        SessionCommand::List => {
            let sessions = session::list()?;
            if json {
                println!("{}", serde_json::to_string(&sessions)?);
            } else {
                let mut list =
                    super::table::Listing::new(["Session", "Status", "Size", "PID", "Apps"]);
                list.hide_below(3, 54);
                if sessions.iter().any(|info| !info.app_names.is_empty()) {
                    list.hide_below(4, 44);
                } else {
                    list.hide(4);
                }
                for info in sessions {
                    list.row([
                        info.name.as_str(),
                        if info.attached {
                            "Attached"
                        } else {
                            "Detached"
                        },
                        &format!("{}x{}", info.width, info.height),
                        &info.pid.to_string(),
                        &info.app_names.join(", "),
                    ]);
                }
                return list.print("No running sessions.");
            }
            Ok(())
        }
        SessionCommand::Inspect { name } => describe(&existing(&name)?, json),
        SessionCommand::Stop { name } => stop(name, json),
    }
}

/// A live host may predate the installed CLI. Only retry an explicit
/// method-not-found response, never a timeout after a possible launch.
pub(super) fn spawn(
    stream: UnixStream,
    params: &serde_json::Value,
) -> Result<(serde_json::Value, std::io::BufReader<UnixStream>)> {
    let addr = stream.peer_addr()?;
    match request(stream, "pane.spawn", params) {
        Ok(response) => return Ok(response),
        Err(e) if e.to_string() == "method not found" => {}
        Err(e) => return Err(e.into()),
    }
    let mut params = params.clone();
    let shell = portable_pty::CommandBuilder::new_default_prog().get_shell();
    params["argv"] = serde_json::json!([shell]);
    if params.get("cwd").is_none() {
        params["cwd"] = serde_json::json!(dirs::home_dir().context("missing home directory")?);
    }
    if params.get("tab").is_none() {
        let (tabs, _) = request(
            UnixStream::connect_addr(&addr)?,
            "tab.list",
            &serde_json::json!({}),
        )?;
        if let Some(tab) = tabs
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["focused"] == true)
            && let Some(number) = tab["number"].as_str().and_then(|n| n.parse::<usize>().ok())
        {
            params["tab"] = serde_json::json!(number);
        }
    }
    Ok(request(
        UnixStream::connect_addr(&addr)?,
        "pane.run",
        &params,
    )?)
}

/// SSH runs this restricted stdio bridge as the authenticated Unix user.
pub(super) fn bridge(name: Name) -> Result<()> {
    use std::{io, net::Shutdown};
    let info = session::Host {
        name: Some(name),
        ..Default::default()
    }
    .launch()?;
    let mut socket = ratspace_client::local(&info.socket)?;
    let mut writer = socket.try_clone()?;
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut writer);
        let _ = writer.shutdown(Shutdown::Both);
    });
    let mut out = io::stdout().lock();
    let mut block = [0u8; 65536];
    loop {
        use io::{Read, Write};
        let n = socket.read(&mut block)?;
        if n == 0 {
            break;
        }
        out.write_all(&block[..n])?;
        out.flush()?;
    }
    Ok(())
}

/// A native viewer gets its own camera, focus and layout. The projection lives
/// in a regular local session so detaching never kills the remote programs.
pub(super) fn remote_view(target: &str, tty: bool, current: Option<&Path>) -> Result<()> {
    let _: ratspace_client::Target = target.parse()?;
    let tty = tty || crate::output::detect_tty();
    ensure!(
        current.is_some() || tty || crate::output::has_display(),
        "no display available. Use ratspace attach --tui HOST:SESSION"
    );
    let info = session::Host {
        create: true,
        ..Default::default()
    }
    .launch()?;
    let call =
        |method, params| request(UnixStream::connect(&info.socket)?, method, &params).map(|r| r.0);
    let project = || -> Result<()> {
        let start = call("workspace.snapshot", serde_json::json!({}))?;
        call(
            "workspace.import",
            serde_json::json!({"target":target,"desktop":true,"return_on_detach":current.is_some()}),
        )?;
        // Never present the temporary local shell as the remote desktop.
        if let Some(pane) = start["panes"].as_array().and_then(|a| a.first()) {
            call("pane.close", serde_json::json!({"id":pane["id"]}))?;
        }
        if let Some(socket) = current {
            switch(socket, &info, true)?;
        }
        Ok(())
    };
    if let Err(e) = project() {
        let _ = call("session.stop", serde_json::json!({"name":info.name}));
        return Err(e);
    }
    if current.is_some() {
        return Ok(());
    }
    view(info, tty, None)
}
