//! Local aliases are cheap to list. Contact a machine only when selected.
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::{collections::BTreeMap, process::Output};

#[derive(Default)]
pub(crate) struct Machine {
    pub ssh: bool,
    pub device_id: Option<String>,
}

impl Machine {
    pub fn transport(&self) -> &'static str {
        if self.device_id.is_some() {
            "p2p"
        } else {
            "ssh"
        }
    }
}

pub fn devices(
    profiles: &super::profiles::Profiles,
    show_ssh: bool,
) -> Result<BTreeMap<String, String>> {
    Ok(inventory(profiles, show_ssh)?
        .into_iter()
        .map(|(host, machine)| (host, machine.transport().into()))
        .collect())
}

pub fn inventory(
    profiles: &super::profiles::Profiles,
    show_ssh: bool,
) -> Result<BTreeMap<String, Machine>> {
    let mut hosts = BTreeMap::<String, Machine>::new();
    for (host, profile) in profiles {
        if profile.saved_ssh && host != "local" {
            hosts.entry(host.clone()).or_default().ssh = true;
        }
    }
    if show_ssh
        && let Some(path) = dirs::home_dir()
        && let Ok(config) = std::fs::read_to_string(path.join(".ssh/config"))
    {
        for line in config.lines() {
            let mut fields = line
                .split('#')
                .next()
                .unwrap_or_default()
                .split_whitespace();
            if fields
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case("host"))
            {
                for alias in fields {
                    if alias != "local"
                        && format!("{alias}:test")
                            .parse::<ratspace_client::Target>()
                            .is_ok()
                    {
                        hosts.entry(alias.to_owned()).or_default().ssh = true;
                    }
                }
            }
        }
    }
    #[cfg(feature = "p2p")]
    for (name, id) in crate::p2p::devices()? {
        hosts.entry(name).or_default().device_id = Some(id);
    }
    Ok(hosts)
}

/// Compare stable sockets rather than names, which can change while attached.
pub fn local_sessions(exclude: Option<&std::ffi::OsStr>) -> Result<Vec<String>> {
    Ok(super::list()?
        .into_iter()
        .filter(|s| Some(s.socket.as_os_str()) != exclude)
        .map(|s| s.name.to_string())
        .collect())
}

pub fn sessions(host: &str) -> Result<Value> {
    try_sessions(host)?.with_context(|| format!("Ratspace is not installed on {host}"))
}

/// None means the remote shell explicitly reported no Ratspace executable.
pub fn try_sessions(host: &str) -> Result<Option<Value>> {
    if host == "local" {
        return Ok(Some(json!(local_sessions(None)?)));
    }
    let _: ratspace_client::Target = format!("{host}:test").parse()?;
    #[cfg(feature = "p2p")]
    if crate::p2p::paired(host)? {
        return Ok(Some(
            crate::p2p::call(json!({"cmd":"sessions","host":host}))?.0,
        ));
    }
    let result = ratspace_client::ssh_command(host)?
        .args([ratspace_client::SSH_RATSPACE, "--json", "session", "list"])
        .output()
        .context("Start OpenSSH")?;
    session_list(host, result)
}

fn session_list(host: &str, result: Output) -> Result<Option<Value>> {
    if result.status.code() == Some(127) && result.stderr.ends_with(b"RATSPACE_MISSING\n") {
        return Ok(None);
    }
    check_output(host, &result)?;
    let list: Vec<Value> =
        serde_json::from_slice(&result.stdout).context("invalid session list")?;
    Ok(Some(Value::Array(
        list.into_iter()
            .filter_map(|s| {
                s["name"]
                    .as_str()?
                    .parse::<super::Name>()
                    .ok()
                    .map(|n| json!(n))
            })
            .collect(),
    )))
}

fn check_output(host: &str, output: &Output) -> Result<()> {
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason: String = stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("SSH command failed")
        .chars()
        .filter(|c| !c.is_control())
        .take(512)
        .collect();
    anyhow::bail!("{host}: {reason}")
}

/// Copy this exact build over the authenticated SSH connection. Validate it
/// before publishing with a no-replace hard link on the same filesystem.
pub fn install(host: &str) -> Result<()> {
    let binary = std::fs::File::open("/proc/self/exe")?;
    let size = binary.metadata()?.len();
    let script = shell_words::quote(include_str!("install-remote.sh"));
    let result = ratspace_client::ssh_command(host)?
        .arg(format!("sh -c {script} ratspace-install {size}"))
        .stdin(binary)
        .output()
        .context("Start OpenSSH")?;
    check_output(host, &result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::process::ExitStatusExt, process::Command};

    #[test]
    fn only_a_missing_executable_prompts_for_installation() {
        for (code, stderr) in [
            (255, "Permission denied"),
            (127, "libseat.so missing"),
            (255, "RATSPACE_MISSING\n"),
        ] {
            let result = Output {
                status: std::process::ExitStatus::from_raw(code << 8),
                stdout: vec![],
                stderr: stderr.as_bytes().into(),
            };
            assert!(session_list("lab", result).is_err());
        }
    }

    #[test]
    fn install_checks_the_transfer_and_the_executable_and_never_overwrites() {
        let home = tempfile::tempdir().unwrap();
        // Keep a system-wide Ratspace installation out of this fake SSH host.
        for tool in ["sh", "mkdir", "mktemp", "rm", "cat", "wc", "chmod", "ln"] {
            std::os::unix::fs::symlink(format!("/bin/{tool}"), home.path().join(tool)).unwrap();
        }
        let file = home.path().join("upload");
        let target = home.path().join(".local/bin/ratspace");
        let shell = |command: &str| {
            let mut sh = Command::new("/bin/sh");
            sh.env_clear()
                .env("HOME", home.path())
                .env("PATH", home.path())
                .args(["-c", command]);
            sh
        };
        let probe = || {
            let command = format!("{} --json session list", ratspace_client::SSH_RATSPACE);
            session_list("lab", shell(&command).output().unwrap()).unwrap()
        };
        let upload = |bytes: &[u8], size| {
            fs::write(&file, bytes).unwrap();
            let script = shell_words::quote(include_str!("install-remote.sh"));
            shell(&format!("sh -c {script} ratspace-install {size}"))
                .stdin(fs::File::open(&file).unwrap())
                .output()
                .unwrap()
                .status
                .success()
        };
        let binary = b"#!/bin/sh\nif [ \"$*\" = '--json session list' ]; then echo '[{\"name\":\"work\"}]'; fi\n";
        assert!(probe().is_none());
        assert!(!upload(binary, binary.len() + 1));
        assert!(!upload(b"#!/bin/false\n", 13));
        assert!(!target.exists());
        assert!(upload(binary, binary.len()));
        assert_eq!(probe(), Some(json!(["work"])));
        assert!(!upload(b"#!/bin/true\n", 12));
        assert_eq!(fs::read(target).unwrap(), binary);
        assert_eq!(
            fs::read_dir(home.path().join(".local/bin"))
                .unwrap()
                .count(),
            1
        );
    }
}
