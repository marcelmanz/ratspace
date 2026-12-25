//! Local session management also works before the first workspace exists.
use std::{os::unix::net::UnixStream, time::Instant};

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use ratspace_component::workspace::{REQUEST_TIMEOUT, request};

use crate::{
    output::headless::VirtualSize,
    session::{self, Info, Name, picker::Mode},
};

#[derive(Args)]
pub(crate) struct Start {
    name: Name,
    /// Virtual output resolution for a new session (default 1920x1080).
    #[arg(long, value_name = "WIDTHxHEIGHT")]
    size: Option<VirtualSize>,
    /// Create in the background (the default for session create).
    #[arg(long)]
    headless: bool,
}

#[derive(Args)]
pub(crate) struct Open {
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

pub(super) fn open(options: Open, json: bool) -> Result<()> {
    ensure!(!(json && options.tty), "choose either --json or --tty");
    let name = match options.name {
        Some(name) => name,
        None => {
            ensure!(!json && !options.headless, "specify a session name");
            let Some(name) = super::picker::pick(Mode::Open)? else {
                return Ok(());
            };
            name
        }
    };
    let info = session::launch(&name, options.size, true)?;
    let tty = options.tty || crate::output::detect_tty();
    if options.headless || json || (!tty && !crate::output::has_display()) {
        return describe(&info, json);
    }
    view(info, tty)
}

pub(super) fn attach(name: Option<Name>, tty: bool) -> Result<()> {
    let name = match name {
        Some(name) => name,
        None => {
            let Some(name) = super::picker::pick(Mode::Attach)? else {
                return Ok(());
            };
            name
        }
    };
    view(existing(&name)?, tty || crate::output::detect_tty())
}

fn view(info: Info, tty: bool) -> Result<()> {
    ensure!(
        tty || crate::output::has_display(),
        "attach from a graphical desktop or a Linux virtual console"
    );
    ensure!(
        std::env::var_os("WAYLAND_DISPLAY").as_deref() != Some(info.wayland_display.as_os_str()),
        "cannot display a session inside itself"
    );
    crate::Compositor::attach(&crate::Config::load()?, &info, tty)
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
            describe(&session::launch(&options.name, options.size, false)?, json)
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
                for info in sessions {
                    summary(&info);
                }
            }
            Ok(())
        }
        SessionCommand::Inspect { name } => describe(&existing(&name)?, json),
        SessionCommand::Stop { name } => stop(name, json),
    }
}
