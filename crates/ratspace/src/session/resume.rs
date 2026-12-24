//! An interactive gate inside the restored PTY. No shell is evaluating the saved arguments.
use std::{
    io::{self, IsTerminal, Write},
    os::unix::process::CommandExt,
    process::Command,
};

use anyhow::{Context, Result, ensure};
use portable_pty::CommandBuilder;

pub(crate) fn confirm(argv: Vec<String>) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "resume requires a terminal"
    );
    let (program, args) = argv.split_first().context("missing command")?;
    let cwd = std::env::current_dir()?;
    println!("\x1b[33mResume in {cwd:?}\x1b[0m");
    // Debug quoting escapes terminal control characters and preserves argument boundaries.
    for arg in &argv {
        if !arg.is_empty()
            && arg
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_./:@+".contains(&c))
        {
            print!("{arg} ");
        } else {
            print!("{arg:?} ");
        }
    }
    println!();
    print!("Run again? [y/N] ");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    if matches!(input.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        let error = Command::new(program).args(args).exec();
        eprintln!("Could not start {program:?}: {error}");
    }
    // A declined recipe must not be offered again on the next restart.
    let id = std::env::var("RATSPACE_PANE")?;
    if let Err(e) =
        ratspace_component::workspace::call("pane.dismiss", &serde_json::json!({"id":id}))
    {
        eprintln!("Could not clear the saved command: {e}");
    }
    let shell = CommandBuilder::new_default_prog().get_shell();
    Err(Command::new(shell).exec().into())
}
