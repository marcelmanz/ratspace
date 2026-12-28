//! OpenSSH owns authentication, host verification and SSH config resolution.
use anyhow::{Context, Result, ensure};
use std::{
    io::Read,
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, Stdio},
    str::FromStr,
    sync::mpsc,
    thread,
    time::Duration,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub host: String,
    pub session: String,
}

pub fn valid_host(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 255
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

impl FromStr for Target {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        let (host, name) = s.split_once(':').context("expected HOST:SESSION")?;
        ensure!(
            valid_host(host),
            "invalid host. Use an SSH config alias for custom addresses"
        );
        ensure!(
            name.len() <= 32
                && name.starts_with(|c: char| c.is_ascii_alphanumeric())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)),
            "invalid session name"
        );
        Ok(Self {
            host: host.to_string(),
            session: name.to_string(),
        })
    }
}

/// Non-interactive OpenSSH transport. The remote shell joins all trailing arguments.
pub fn ssh_command(host: &str) -> Result<Command> {
    ensure!(valid_host(host), "invalid SSH host");
    let mut command = Command::new("ssh");
    command.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=10",
        "-o",
        "ServerAliveCountMax=3",
        "--",
        host,
    ]);
    Ok(command)
}

/// A non-interactive SSH shell often skips the user's PATH setup. Keep system
/// commands first, then check both user installation locations. The marker
/// distinguishes a missing executable from a failed login or broken binary.
pub const SSH_RATSPACE: &str = r#"sh -c 'PATH="$PATH:$HOME/.local/bin:$HOME/.cargo/bin"
if ! command -v ratspace >/dev/null; then
    echo RATSPACE_MISSING >&2
    exit 127
fi
exec ratspace "$@"' ratspace"#;

fn bridge(target: &Target, stderr: Stdio) -> Result<(UnixStream, Child)> {
    // OpenSSH joins the remote command into a shell string. Validate even
    // manually constructed targets and keep all other data on the stream.
    let safe: Target = format!("{}:{}", target.host, target.session).parse()?;
    let (client, child) = UnixStream::pair()?;
    let process = ssh_command(&safe.host)?
        .args([SSH_RATSPACE, "bridge", &safe.session])
        .stdin(OwnedFd::from(child.try_clone()?))
        .stdout(OwnedFd::from(child))
        .stderr(stderr)
        .spawn()
        .context("start OpenSSH")?;
    Ok((client, process))
}

pub fn ssh(target: &Target) -> Result<UnixStream> {
    let (stream, mut child) = bridge(target, Stdio::inherit())?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(stream)
}

impl super::Client {
    pub fn connect_ssh(target: &Target) -> Result<Self> {
        let (stream, mut child) = bridge(target, Stdio::piped())?;
        let (tx, rx) = mpsc::sync_channel(1);
        // Keep draining even after negotiation. A full stderr pipe can stall
        // the SSH bridge. Reuse its reaper thread and retain only the tail.
        thread::spawn(move || {
            let mut stderr = child.stderr.take().unwrap();
            let mut buf = [0; 2048];
            let mut tail = Vec::new();
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                tail.extend_from_slice(&buf[..n]);
                tail.drain(..tail.len().saturating_sub(buf.len()));
            }
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = tx.send((code, tail));
        });
        Self::connect(stream).map_err(|error| {
            use std::io::ErrorKind::*;
            // A protocol mismatch is more informative than SSH login banners.
            if !error.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(e.kind(), UnexpectedEof | BrokenPipe | ConnectionReset)
            }) {
                return error;
            }
            let (code, tail) = rx.recv_timeout(Duration::from_millis(200)).unwrap_or_default();
            let reason = String::from_utf8_lossy(&tail);
            let last = reason.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
            if code == Some(127) && last == "RATSPACE_MISSING" {
                return anyhow::anyhow!(
                    "Ratspace was not found on {}. Open Remotes and add the host to install it over SSH.",
                    target.host
                );
            }
            let detail: String = last.chars().filter(|c| !c.is_control()).take(512).collect();
            // OpenSSH reserves 255 for transport errors. A remote command
            // failure (missing libraries, for example) needs a different fix.
            if detail.is_empty() {
                return std::io::Error::new(NotConnected, error.to_string()).into();
            }
            if code == Some(255) {
                return std::io::Error::new(NotConnected, detail).into();
            }
            anyhow::Error::msg(detail)
        })
    }
}

#[test]
fn accepts_ssh_aliases_without_allowing_shell_or_option_injection() {
    for s in ["bee:work", "orhun@bee.local:x-2"] {
        assert!(s.parse::<Target>().is_ok())
    }
    for s in [
        "-V:x",
        "bee:--tty",
        "bee:x;ls",
        "bee:$(id)",
        "a b:x",
        "bee:x:y",
        "bee:",
        "bee:..",
    ] {
        assert!(s.parse::<Target>().is_err(), "{s}")
    }
}
