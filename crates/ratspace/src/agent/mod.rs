//! Attribute agent logs to processes in the requested panes, never a global history.
mod codex;

use std::{
    ffi::OsStr,
    fs,
    io::{BufRead, BufReader, Read},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Agent {
    Codex,
    Claude,
}

impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude Code",
        }
    }

    fn home(self, proc: &Path) -> Option<PathBuf> {
        let (key, default) = match self {
            Self::Codex => ("CODEX_HOME=", ".codex"),
            Self::Claude => ("CLAUDE_CONFIG_DIR=", ".claude"),
        };
        if let Ok(env) = fs::read(proc.join("environ")) {
            for pair in env.split(|c| *c == 0) {
                if let Some(value) = pair.strip_prefix(key.as_bytes()) {
                    let path = Path::new(OsStr::from_bytes(value));
                    if path.is_absolute() {
                        return Some(path.to_owned());
                    }
                }
            }
        }
        Some(dirs::home_dir()?.join(default))
    }
}

pub(super) struct SessionLog {
    pub agent: Agent,
    pub path: Result<PathBuf, &'static str>,
}

pub(super) fn find(pid: u32) -> Option<SessionLog> {
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let name = fs::read_to_string(proc.join("comm")).ok()?;
    let agent = match name.trim() {
        "codex" | "codex-x86_64-un" | "codex-aarch64-u" => Agent::Codex,
        "claude" | "claude-code" => Agent::Claude,
        version
            if version.starts_with(|c: char| c.is_ascii_digit())
                && fs::read_link(proc.join("exe"))
                    .is_ok_and(|p| p.to_string_lossy().contains("/claude/versions/")) =>
        {
            Agent::Claude
        }
        "node" | "bun" => {
            let cmd = fs::read(proc.join("cmdline")).ok()?;
            let script = cmd.split(|c| *c == 0).nth(1)?;
            let script = Path::new(OsStr::from_bytes(script)).to_str()?;
            if script.ends_with("/codex") || script.ends_with("/codex.js") {
                Agent::Codex
            } else if script.ends_with("/claude") || script.ends_with("/claude-code/cli.js") {
                Agent::Claude
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let home = agent.home(&proc)?;
    let result = if agent == Agent::Codex {
        let cmd = fs::read(proc.join("cmdline")).unwrap_or_default();
        let args = cmd
            .split(|c| *c == 0)
            .skip(1)
            .map(OsStr::from_bytes)
            .collect::<Vec<_>>();
        // The shared server may own many workspaces. It is not a pane's client.
        if args.first().is_some_and(|s| *s == "app-server") {
            return None;
        }
        codex::resolve(&proc, &home, &args)
    } else {
        claude(&proc, &home, pid).ok_or("Claude Code detected. Waiting for session data.")
    };
    Some(SessionLog {
        agent,
        path: result,
    })
}

fn open_logs(proc: &Path, root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let Ok(fds) = fs::read_dir(proc.join("fd")) else {
        return paths;
    };
    for fd in fds.flatten() {
        if let Ok(path) = fs::read_link(fd.path())
            && path.starts_with(root)
            && path.extension() == Some(OsStr::new("jsonl"))
            && path.is_file()
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}

fn claude(proc: &Path, home: &Path, pid: u32) -> Option<PathBuf> {
    let root = home.join("projects");
    if let [path] = open_logs(proc, &root).as_slice() {
        return Some(path.clone());
    }
    let cwd = fs::read_link(proc.join("cwd")).ok()?;
    let key = cwd
        .to_str()?
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let project = root.join(key);
    if let Ok(bytes) = fs::read(home.join(format!("sessions/{pid}.json")))
        && let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(id) = value["sessionId"].as_str()
        && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
    {
        let file = project.join(format!("{id}.jsonl"));
        if file.is_file() {
            return Some(file);
        }
    }
    matching_log(&project, &cwd, started(proc)?, 0)
}

fn started(proc: &Path) -> Option<SystemTime> {
    let stat = fs::read_to_string(proc.join("stat")).ok()?;
    let ticks = stat
        .rsplit_once(')')?
        .1
        .split_whitespace()
        .nth(19)?
        .parse::<u64>()
        .ok()?;
    let uptime = fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()?;
    let age = uptime - ticks as f64 / rustix::param::clock_ticks_per_second() as f64;
    SystemTime::now().checked_sub(Duration::from_secs_f64(age.max(0.) + 1.))
}

// Clients may close their log between turns. Only accept an unambiguous,
// recently updated log whose own metadata names this working directory.
fn matching_log(dir: &Path, cwd: &Path, since: SystemTime, depth: u8) -> Option<PathBuf> {
    let mut pending = vec![(dir.to_owned(), depth)];
    let mut candidate = None;
    while let Some((dir, depth)) = pending.pop() {
        let mut files = fs::read_dir(dir).ok()?.flatten().collect::<Vec<_>>();
        files.sort_by_cached_key(|e| std::cmp::Reverse(e.file_name()));
        for e in files.into_iter().take(if depth == 0 { 512 } else { 2 }) {
            if depth > 0 {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    pending.push((e.path(), depth - 1))
                }
                continue;
            }
            if e.path().extension() != Some(OsStr::new("jsonl"))
                || !e.file_type().is_ok_and(|t| t.is_file())
                || !e
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|m| m >= since)
            {
                continue;
            }
            if matches_cwd(&e.path(), cwd) && candidate.replace(e.path()).is_some() {
                return None;
            }
        }
    }
    candidate
}

fn matches_cwd(path: &Path, cwd: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    for line in BufReader::new(file.take(128 * 1024))
        .lines()
        .take(24)
        .map_while(Result::ok)
    {
        let Ok(ev) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if let Some(folder) = ev["cwd"].as_str().or_else(|| ev["payload"]["cwd"].as_str()) {
            return Path::new(folder) == cwd;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_never_guesses_between_concurrent_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        let lookup = || matching_log(dir.path(), Path::new("/work"), SystemTime::UNIX_EPOCH, 0);
        fs::write(file("other.jsonl"), r#"{"cwd":"/private"}"#).unwrap();
        assert_eq!(lookup(), None);
        fs::write(file("a.jsonl"), r#"{"payload":{"cwd":"/work"}}"#).unwrap();
        assert_eq!(lookup(), Some(file("a.jsonl")));
        fs::write(file("b.jsonl"), r#"{"cwd":"/work"}"#).unwrap();
        assert_eq!(lookup(), None);
    }
}

/// Only persist the provider and an unambiguous thread ID. Never reuse flags,
/// startup prompts or credentials from the agent's original command line.
pub(crate) fn resume(pid: u32) -> Option<Vec<String>> {
    let log = find(pid)?;
    Some(log.resume_command())
}

impl SessionLog {
    fn resume_command(&self) -> Vec<String> {
        let (program, action) = match self.agent {
            Agent::Codex => ("codex", "resume"),
            Agent::Claude => ("claude", "--resume"),
        };
        let mut argv = vec![program.to_owned(), action.to_owned()];
        if let Ok(path) = &self.path
            && let Some(stem) = path.file_stem().and_then(OsStr::to_str)
            && let Some(id) = stem.get(stem.len().saturating_sub(36)..)
            && codex::uuid(id)
        {
            argv.push(id.to_owned());
        }
        argv
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;

    #[test]
    fn only_a_valid_id_can_extend_the_resume_command() {
        let id = "019414d1-cd86-733d-a8fe-a1e387a05bd0";
        let command = |agent, name: &str| {
            SessionLog {
                agent,
                path: Ok(name.into()),
            }
            .resume_command()
        };
        assert_eq!(
            command(Agent::Codex, &format!("rollout-2026-03-16-{id}.jsonl")),
            ["codex", "resume", id]
        );
        assert_eq!(
            command(Agent::Claude, &format!("{id}.jsonl")),
            ["claude", "--resume", id]
        );
        assert_eq!(command(Agent::Codex, "--last.jsonl"), ["codex", "resume"]);
        assert_eq!(
            command(Agent::Claude, "other.jsonl"),
            ["claude", "--resume"]
        );
    }
}
