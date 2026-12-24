mod api;
mod components;
mod compositor;
mod config;
mod multiplexer;
mod output;
mod terminal;

use clap::Parser;
use compositor::Compositor;
use config::Config;
use multiplexer::{Multiplexer, Pane, PaneId};

fn main() -> anyhow::Result<()> {
    let cli = api::cli::Cli::parse();
    if cli.command.is_some() {
        if cli.tty {
            anyhow::bail!("--tty cannot be used with a command");
        }
        return api::cli::run(cli);
    }
    if cli.socket.is_some() || cli.json {
        anyhow::bail!("--socket and --json require a command");
    }
    println!("🐀🌌");

    let config = Config::load()?;
    let compositor = if cli.tty || output::detect_tty() {
        create_tty_compositor(&config)?
    } else {
        Compositor::new(&config)?
    };
    let (cols, rows) = compositor.terminal_size();
    let pane = Pane::new(
        cols,
        rows,
        compositor.wayland_display(),
        compositor.environment(),
        PaneId::first(),
    )?;

    compositor.run(Multiplexer::new(pane))
}

fn create_tty_compositor(config: &Config) -> anyhow::Result<Compositor> {
    #[cfg(feature = "tty")]
    {
        Compositor::new_tty(config)
    }
    #[cfg(not(feature = "tty"))]
    {
        let _ = config;
        anyhow::bail!("TTY output is disabled; rebuild Ratspace with --features tty")
    }
}
