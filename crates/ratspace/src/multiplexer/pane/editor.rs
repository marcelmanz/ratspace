//! A temporary foreground PTY. The pane keeps its original shell, identity and streams.
use super::{Pane, PaneHost, PaneId, PtySession, Terminal};
use crate::terminal::pty::{CommandSpec, OutputPoll};
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::{File, Permissions},
    io::BufWriter,
    os::unix::fs::PermissionsExt,
    thread::JoinHandle,
};

pub(super) struct Editor {
    pub terminal: Terminal,
    pub pty: PtySession,
    _directory: tempfile::TempDir,
}

impl Pane {
    pub(crate) fn editing_scrollback(&self) -> bool {
        self.editor.is_some()
    }

    pub(crate) fn edit_scrollback(&mut self, host: &PaneHost, id: PaneId) -> Result<()> {
        if self.editor.is_some() {
            return Ok(());
        }
        let terminal = self.terminal().context("select a terminal first")?;
        let command = ["EDITOR", "VISUAL"]
            .into_iter()
            .find_map(|name| {
                host.environment
                    .get(name)
                    .cloned()
                    .or_else(|| env::var(name).ok())
                    .filter(|value| !value.trim().is_empty())
            })
            .or_else(|| {
                ["vi", "vim", "nvim", "nano", "hx", "helix"]
                    .into_iter()
                    .find(|name| PtySession::resolve_program(name.as_ref()).is_some())
                    .map(str::to_owned)
            })
            .context("set EDITOR to an installed terminal editor")?;
        let mut argv = shell_words::split(&command).context("parse editor command")?;
        ensure!(!argv.is_empty(), "missing editor command");
        // Keep editor backups and swap files private too.
        let directory = tempfile::Builder::new()
            .prefix("ratspace-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let path = directory.path().join("scrollback.txt");
        terminal.write_scrollback(BufWriter::new(File::create(&path)?))?;
        argv.push(
            path.to_str()
                .context("non-UTF-8 scrollback path")?
                .to_owned(),
        );
        let spec = CommandSpec {
            argv,
            cwd: self
                .working_directory()
                .map(Ok)
                .unwrap_or_else(env::current_dir)?,
            label: None,
            resume: false,
            confirm: false,
        };
        let (cols, rows) = self.size();
        self.editor = Some(Box::new(Editor {
            terminal: Terminal::new(cols, rows)?,
            pty: PtySession::new(cols, rows, host, id, Some(&spec))?,
            _directory: directory,
        }));
        Ok(())
    }

    pub(crate) fn close_editor(&mut self) -> Option<JoinHandle<()>> {
        Some(self.editor.take()?.pty.close())
    }

    /// Drain at most one chunk alongside each shell read. Editor output must
    /// never be published as output from the underlying command.
    pub(crate) fn poll_editor(&mut self) -> Result<bool> {
        let Some(editor) = self.editor.as_mut() else {
            return Ok(false);
        };
        match editor.pty.poll_output() {
            OutputPoll::Data(bytes) => {
                let replies = editor.terminal.process_output(&bytes)?;
                if !replies.is_empty() {
                    editor.pty.write(&replies)?;
                }
            }
            OutputPoll::Closed => {
                let mut editor = self.editor.take().unwrap();
                editor.pty.wait()?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
