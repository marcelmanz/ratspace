//! Native components bundled with Ratspace.
mod activity;
mod artifacts;
mod costs;
mod explorer;
mod monitor;
mod picker;
mod ports;
mod preview;
mod processes;
mod sessions;
mod worktrees;

use clap::ValueEnum;
use ratspace_component::workspace::Scope;

#[derive(Clone, Copy)]
pub(crate) struct Launch<'a> {
    pub name: &'a str,
    pub confirm: bool,
    pub scope: Scope,
    pub file: Option<&'a str>,
}

impl Launch<'_> {
    /// A pane can outlive its directory or lose access to /proc/<pid>/cwd.
    /// Only bundled components may fall back to another working directory.
    pub(crate) fn directory(
        &self,
        cwd: Option<std::path::PathBuf>,
    ) -> anyhow::Result<std::path::PathBuf> {
        if let Some(cwd) = cwd {
            return Ok(cwd);
        }
        if Builtin::recognizes(self.name)
            && let Some(home) = dirs::home_dir().filter(|path| path.is_dir())
        {
            return Ok(home);
        }
        anyhow::bail!("cannot determine source pane directory")
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Builtin {
    /// Browse files and Git changes
    Explorer,
    /// Follow progress, requests and errors
    Activity,
    /// Inspect sockets and local services
    Ports,
    /// Inspect running processes and memory use
    Processes,
    /// Watch a text, Markdown or JSON file
    Preview,
    /// Find recent files and open a preview
    Artifacts,
    /// Open a shell in a Git worktree
    Worktrees,
    /// Track agent spend and token usage
    Costs,
    /// Switch between local sessions or create one
    Sessions,
    /// Choose a component for this pane
    Picker,
}

impl Builtin {
    pub fn catalog() -> Vec<serde_json::Value> {
        Self::value_variants()
            .iter()
            .filter_map(|v| v.to_possible_value())
            .map(|value| {
                serde_json::json!({
                    "name": value.get_name(),
                    "description": value.get_help().map(ToString::to_string)
                })
            })
            .collect()
    }

    pub fn recognizes(name: &str) -> bool {
        Self::from_str(name, false).is_ok()
    }

    pub fn run(self) -> anyhow::Result<()> {
        match self {
            Self::Processes => monitor::run("No live processes", processes::rows),
            Self::Preview => preview::run(),
            Self::Artifacts => monitor::project("No recent files", artifacts::rows, preview::open),
            Self::Worktrees => monitor::project("No worktrees", worktrees::rows, worktrees::open),
            Self::Costs => monitor::costs(),
            Self::Sessions => sessions::run(),
            Self::Picker => picker::run(),
            Self::Explorer => explorer::run(),
            Self::Activity => monitor::run("No reported activity", activity::rows),
            Self::Ports => monitor::run("No open TCP or UDP sockets", ports::rows),
        }
    }
}
