//! Local session management also works before the first workspace exists.
use std::{os::unix::net::UnixStream, time::Instant};

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use ratspace_component::workspace::{REQUEST_TIMEOUT, request};

use crate::{
    output::headless::VirtualSize,
    session::{self, Info, Name},
};

#[derive(Args)]
pub(crate) struct Start {
    name: Name,
    /// Virtual output resolution for a new session (default 1920x1080).
    #[arg(long, value_name = "WIDTHxHEIGHT")]
    size: Option<VirtualSize>,
    /// Run without a display (currently the default).
    #[arg(long)]
    headless: bool,
}

#[derive(Subcommand)]
pub(crate) enum SessionCommand {
    /// Start a new named desktop in the background.
    Create(Start),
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

pub(super) fn start(start: Start, reuse: bool, json: bool) -> Result<()> {
    let info = session::launch(&start.name, start.size.unwrap_or_default(), reuse)?;
    describe(&info, json)
}

fn summary(info: &Info) {
    println!(
        "{}  {}x{}  pid {}",
        info.name, info.width, info.height, info.pid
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
        SessionCommand::Create(options) => start(options, false, json),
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
