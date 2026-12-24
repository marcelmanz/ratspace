mod api;
mod components;
mod compositor;
mod config;
mod multiplexer;
mod output;
mod runtime;
mod session;
mod terminal;
mod ui;

use clap::Parser;
use compositor::Compositor;
use config::Config;

fn main() -> anyhow::Result<()> {
    let cli = api::cli::Cli::parse();
    if cli.command.is_some() {
        if cli.tty || cli.headless {
            anyhow::bail!("output options cannot be used with a command");
        }
        return api::cli::run(cli);
    }
    if cli.socket.is_some() {
        anyhow::bail!("--socket requires a command");
    }
    if cli.headless {
        return Compositor::run_headless(
            &Config::load()?,
            cli.size.unwrap_or_default(),
            cli.session,
            cli.json,
        );
    }
    if cli.session.is_some() {
        anyhow::bail!(
            "use ratspace open NAME to start a session, or --session NAME with a command"
        );
    }
    if cli.json {
        anyhow::bail!("--json requires a command or --headless");
    }
    println!("🐀🌌");

    let config = Config::load()?;
    let compositor = if cli.tty || output::detect_tty() {
        create_tty_compositor(&config)?
    } else {
        Compositor::new(&config)?
    };
    compositor.run()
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
