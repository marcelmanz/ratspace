//! Group top-level commands while keeping their descriptions in the Clap definitions.
use clap::{
    Command,
    builder::{Styles, styling::RgbColor},
};
use std::fmt::Write;

// Use the default theme without loading a desktop config for --help.
pub(super) const YELLOW: RgbColor = RgbColor(0xf2, 0xd4, 0x9f);
pub(super) const BLUE: RgbColor = RgbColor(0xa3, 0xbc, 0xff);
const MAGENTA: RgbColor = RgbColor(0xc7, 0x92, 0xea);

pub(super) const STYLES: Styles = Styles::styled()
    .header(YELLOW.on_default().bold())
    .usage(YELLOW.on_default().bold())
    .literal(BLUE.on_default().bold())
    .placeholder(MAGENTA.on_default());

const GROUPS: &[(&str, &[&str])] = &[
    (
        "Sessions",
        &["open", "attach", "switch", "detach", "session"],
    ),
    (
        "Workspace",
        &[
            "tab",
            "pane",
            "app",
            "mode",
            "component",
            "snapshot",
            "workspace",
            "reload",
        ],
    ),
    (
        "Pane controls",
        &[
            "spawn",
            "run",
            "send",
            "wait",
            "capture",
            "screenshot",
            "move",
            "pin",
            "unpin",
            "close",
        ],
    ),
    (
        "Remote access",
        &["remotes", "pair", "join", "devices", "allow-port"],
    ),
    ("Status and approvals", &["status", "ask", "answer", "cost"]),
    ("API and events", &["api", "events", "timeline", "ping"]),
];

// Clap supports one heading for all subcommands. Supply just the grouped list
// and let Clap expand usage and options and handle terminal color detection.
pub(super) fn grouped(cmd: Command) -> Command {
    let header = STYLES.get_header();
    let literal = STYLES.get_literal();
    let mut template = String::from("{about}\n\n{usage-heading} {usage}\n");
    for (heading, names) in GROUPS {
        writeln!(template, "\n{header}{heading}:{header:#}").unwrap();
        for name in *names {
            // Some commands are compiled only with P2P support.
            if let Some(sub) = cmd.find_subcommand(name).filter(|sub| !sub.is_hide_set())
                && let Some(about) = sub.get_about()
            {
                writeln!(template, "  {literal}{name:<10}{literal:#}  {about}").unwrap();
            }
        }
    }
    writeln!(template, "\n{header}Options:{header:#}").unwrap();
    template.push_str("{options}{after-help}");
    cmd.help_template(template)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::cli::Cli;
    use clap::CommandFactory;

    #[test]
    fn each_public_command_appears_once_in_both_help_formats() {
        let mut cmd = Cli::command();
        let short = cmd.render_help().to_string();
        let long = cmd.render_long_help().to_string();
        for help in [short, long] {
            assert!(help.starts_with("Your terminals and apps, together in one space 🐀🌌"));
            for (heading, _) in GROUPS {
                assert!(help.contains(&format!("\n{heading}:\n")));
            }
            for sub in cmd.get_subcommands().filter(|sub| sub.get_name() != "help") {
                let name = sub.get_name();
                let count = help
                    .lines()
                    .filter(|line| line.split_whitespace().next() == Some(name))
                    .count();
                assert_eq!(count, usize::from(!sub.is_hide_set()), "{name}");
            }
            assert!(help.contains("--headless"));
            assert!(!help.contains('\x1b'));
        }
    }
}
