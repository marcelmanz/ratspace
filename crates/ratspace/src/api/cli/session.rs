//! Local session management also works before the first workspace exists.
use anyhow::{Context, Result};
use clap::{Args, Subcommand};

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
    }
}
