//! Local session management also works before the first workspace exists.
use anyhow::{Context, Result};
use clap::Subcommand;

use crate::session::{self, Info, Name};

#[derive(Subcommand)]
pub(crate) enum SessionCommand {
    /// List running named desktops.
    List,
    /// Print the API socket, Wayland display and virtual output size.
    Inspect { name: Name },
}

pub(super) fn existing(name: &Name) -> Result<Info> {
    session::lookup(name)?.with_context(|| format!("no running session named '{name}'"))
}

pub(super) fn run(command: SessionCommand, json: bool) -> Result<()> {
    match command {
        SessionCommand::List => {
            let sessions = session::list()?;
            if json {
                println!("{}", serde_json::to_string(&sessions)?);
            } else {
                for info in sessions {
                    println!(
                        "{}  {}x{}  pid {}",
                        info.name, info.width, info.height, info.pid
                    );
                }
            }
        }
        SessionCommand::Inspect { name } => {
            let info = existing(&name)?;
            if json {
                println!("{}", serde_json::to_string(&info)?);
            } else {
                println!(
                    "{}  {}x{}  pid {}",
                    info.name, info.width, info.height, info.pid
                );
                println!("RATSPACE_SOCKET={}", info.socket.display());
                println!("WAYLAND_DISPLAY={}", info.wayland_display.display());
            }
        }
    }
    Ok(())
}
