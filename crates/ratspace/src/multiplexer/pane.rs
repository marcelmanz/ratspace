mod remote;
pub(crate) use remote::RemotePane;
mod editor;
mod title;

use anyhow::Result;
use crossterm::event::Event;
use ratatui::buffer::Buffer;
use std::{
    path::{Path, PathBuf},
    thread,
};

use super::{PaneHost, PaneId, component::Component};
use crate::terminal::{
    Terminal,
    copy::Copied,
    pty::{OutputPoll, PtySession},
    status::Statuses,
};

/// Explicit commands may change directory after launch. Keep their arguments
/// and starting directory together until the user dismisses the recipe.
pub(crate) struct Resume {
    pub(super) argv: Vec<String>,
    pub(super) cwd: PathBuf,
}

/// Live paste links bind to the exact app, never its underlying shell.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Destination {
    pub pane: PaneId,
    pub app: Option<u64>,
}

impl Destination {
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({"pane": self.pane.external(), "app": self.app.map(|n| format!("app-{n}"))})
    }
}

/// A layout leaf owns a shell, a component or a standalone Wayland surface.
pub(crate) struct Pane {
    /// Text scale relative to the workspace grid, independent of the Space camera.
    pub font_scale: f32,
    /// An explicit CLI destination takes precedence over app placement rules.
    pub explicit_tab: bool,
    pub pin_all: bool,
    pub label: Option<String>,
    pub command: Option<String>,
    pub resume: Option<Resume>,
    pub destination: Option<Destination>,
    pub sources: Vec<PaneId>,
    pub output: serde_json::Value,
    title: String,
    content: Content,
    editor: Option<Box<editor::Editor>>,
    open: bool,
}

enum Content {
    Shell {
        terminal: Box<Terminal>,
        pty: PtySession,
        reaped: bool,
    },
    Component(Box<Component>),
    Remote(Box<RemotePane>),
    Window {
        dialog: bool,
        statuses: Box<Statuses>,
    },
}

impl Pane {
    pub(crate) fn process_id(&self) -> Option<u32> {
        match &self.content {
            Content::Shell { pty, .. } => pty.process_id(),
            Content::Component(c) => Some(c.pid()),
            Content::Window { .. } | Content::Remote(_) => None,
        }
    }

    pub(super) fn window(parent: PaneId, dialog: bool) -> Self {
        Self {
            font_scale: 1.0,
            explicit_tab: false,
            pin_all: false,
            title: if dialog { "Dialog" } else { "Window" }.into(),
            label: None,
            destination: None,
            sources: vec![parent],
            output: serde_json::Value::Null,
            resume: None,
            command: None,
            content: Content::Window {
                dialog,
                statuses: Box::default(),
            },
            editor: None,
            open: true,
        }
    }

    pub(crate) fn is_dialog(&self) -> bool {
        matches!(self.content, Content::Window { dialog: true, .. })
    }

    pub(crate) fn is_window_only(&self) -> bool {
        matches!(self.content, Content::Window { .. })
    }

    pub(crate) fn new(cols: u16, rows: u16, host: &PaneHost, id: PaneId) -> Result<Self> {
        Self::spawn(cols, rows, host, id, None)
    }

    pub(crate) fn spawn(
        cols: u16,
        rows: u16,
        host: &PaneHost,
        id: PaneId,
        spec: Option<&crate::terminal::pty::CommandSpec>,
    ) -> Result<Self> {
        Ok(Self {
            font_scale: 1.0,
            explicit_tab: false,
            pin_all: false,
            title: match spec {
                Some(spec) => spec.label.clone().unwrap_or_else(|| {
                    title::shell(spec.argv.first().map(String::as_str), &spec.cwd)
                }),
                None => std::env::current_dir()
                    .map(|cwd| title::shell(None, &cwd))
                    .unwrap_or_default(),
            },
            label: spec.and_then(|s| s.label.clone()),
            destination: None,
            sources: vec![],
            output: serde_json::Value::Null,
            resume: spec.filter(|s| s.resume).map(|s| Resume {
                argv: s.argv.clone(),
                cwd: s.cwd.clone(),
            }),
            command: spec.and_then(|s| s.argv.first().cloned()),
            content: Content::Shell {
                terminal: Box::new(Terminal::new(cols, rows)?),
                pty: PtySession::new(cols, rows, host, &id.external(), spec)?,
                reaped: false,
            },
            editor: None,
            open: true,
        })
    }

    pub(crate) fn component(
        launch: crate::components::Launch<'_>,
        cwd: &Path,
        host: &PaneHost,
        id: PaneId,
        source: Option<PaneId>,
    ) -> Result<Self> {
        let component = Component::spawn(launch, cwd, host, id, source)?;
        Ok(Self {
            font_scale: 1.0,
            explicit_tab: false,
            pin_all: false,
            title: title::initial_component(launch.name, cwd),
            label: None,
            command: None,
            resume: None,
            destination: None,
            sources: source.into_iter().collect(),
            output: serde_json::Value::Null,
            content: Content::Component(Box::new(component)),
            editor: None,
            open: true,
        })
    }

    pub(crate) fn component_config(&self) -> Option<&serde_json::Value> {
        match &self.content {
            Content::Component(c) if !c.config.is_null() => Some(&c.config),
            _ => None,
        }
    }

    pub(crate) fn restore_component_config(&mut self, config: serde_json::Value) -> Result<()> {
        if let Content::Component(c) = &mut self.content {
            c.restore_config(config)?;
        }
        Ok(())
    }

    pub(super) fn preview_file(&self) -> Option<String> {
        match &self.content {
            Content::Component(c) => c.file.clone(),
            _ => None,
        }
    }

    pub(super) fn foreground_pid(&self) -> Option<u32> {
        match &self.content {
            Content::Shell { pty, .. } => pty.foreground_pid(),
            _ => None,
        }
    }

    pub(crate) fn working_directory(&self) -> Option<std::path::PathBuf> {
        let cwd = |pid| {
            std::fs::read_link(format!("/proc/{pid}/cwd"))
                .ok()
                .filter(|path| path.is_dir())
        };
        if let Content::Shell { pty, .. } = &self.content
            && let Some(path) = pty.foreground_pid().and_then(cwd)
        {
            return Some(path);
        }
        self.process_id().and_then(cwd)
    }

    pub(crate) fn source(&self) -> Option<PaneId> {
        self.sources.first().copied()
    }

    pub(crate) fn scope(&self) -> Option<ratspace_component::workspace::Scope> {
        match &self.content {
            Content::Component(c) => Some(c.scope),
            Content::Remote(_) => Some(ratspace_component::workspace::Scope::Workspace),
            _ => None,
        }
    }

    pub(crate) fn set_scope(&mut self, scope: ratspace_component::workspace::Scope) -> Result<()> {
        let Content::Component(c) = &mut self.content else {
            anyhow::bail!("not a component")
        };
        c.scope = scope;
        Ok(())
    }

    pub(crate) fn invalidate(&mut self) {
        if let Content::Component(c) = &mut self.content {
            c.invalidate();
        }
    }

    pub(crate) fn deliver(&self, update: ratspace_component::ports::Update) -> bool {
        match &self.content {
            Content::Component(c) => c.deliver(update),
            Content::Remote(r) => r
                .sender
                .as_ref()
                .is_some_and(|s| s.send(ratspace_protocol::Kind::Port, r.id, &update).is_ok()),
            _ => false,
        }
    }

    pub(crate) fn component_name(&self) -> Option<&str> {
        match &self.content {
            Content::Component(c) => Some(&c.name),
            Content::Remote(c) => Some(c.component.as_deref().unwrap_or("remote")),
            _ => None,
        }
    }

    pub(crate) fn can_paste(&self) -> bool {
        matches!(
            self.component_name(),
            Some("window-capture" | "explorer" | "prompt-builder" | "runner" | "diff" | "watcher")
        )
    }

    pub(crate) fn links(&self, id: PaneId) -> impl Iterator<Item = (PaneId, PaneId)> + '_ {
        self.sources
            .iter()
            .map(move |&source| (source, id))
            .chain(self.destination.map(|d| (id, d.pane)))
    }

    pub(crate) fn component_image(&self) -> Option<&ratspace_component::protocol::Image> {
        match &self.content {
            Content::Remote(r) if !r.dimmed() => r.image.as_ref(),
            Content::Component(c) if self.component_frame().is_some() => c.image.as_ref(),
            _ => None,
        }
    }

    pub(crate) fn component_revision(&self) -> u64 {
        match &self.content {
            Content::Component(c) => c.revision,
            _ => 0,
        }
    }

    pub(crate) fn component_frame(&self) -> Option<&Buffer> {
        match &self.content {
            Content::Remote(r) => r.grid(),
            Content::Component(c) => c
                .frame
                .as_ref()
                .filter(|b| (b.area.width, b.area.height) == c.size),
            _ => None,
        }
    }

    pub(crate) fn component_event(&self, event: Event) -> bool {
        if let Content::Component(c) = &self.content {
            c.send(event)
        } else if let Content::Remote(r) = &self.content {
            r.send(event)
        } else {
            false
        }
    }

    pub(crate) fn terminal(&self) -> Option<&Terminal> {
        if let Some(editor) = &self.editor {
            return Some(&editor.terminal);
        }
        match &self.content {
            Content::Shell { terminal, .. } => Some(terminal),
            _ => None,
        }
    }

    pub(crate) fn terminal_mut(&mut self) -> Option<&mut Terminal> {
        if let Some(editor) = &mut self.editor {
            return Some(&mut editor.terminal);
        }
        match &mut self.content {
            Content::Shell { terminal, .. } => Some(terminal),
            _ => None,
        }
    }

    pub(crate) fn statuses(&self) -> &Statuses {
        match &self.content {
            Content::Shell { terminal, .. } => &terminal.statuses,
            Content::Component(c) => &c.statuses,
            Content::Remote(r) => &r.statuses,
            Content::Window { statuses, .. } => statuses,
        }
    }

    pub(crate) fn statuses_mut(&mut self) -> &mut Statuses {
        match &mut self.content {
            Content::Shell { terminal, .. } => &mut terminal.statuses,
            Content::Component(c) => &mut c.statuses,
            Content::Remote(r) => &mut r.statuses,
            Content::Window { statuses, .. } => statuses,
        }
    }

    pub(crate) fn report_focus(&mut self, focused: bool) {
        if let Content::Shell { terminal, pty, .. } = &mut self.content
            && let Some(bytes) = terminal.focus_change(focused && self.editor.is_none())
        {
            let _ = pty.write(bytes);
        }
    }

    pub(crate) fn process_output(&mut self, bytes: &[u8], focused: bool) -> Result<Vec<String>> {
        if let Content::Shell { terminal, pty, .. } = &mut self.content {
            let replies = terminal.process_output(bytes)?;
            if !replies.is_empty() {
                pty.write(&replies)?;
            }
            return Ok(terminal.take_alerts(focused));
        }
        Ok(Vec::new())
    }

    pub(crate) fn take_copied(&mut self) -> Option<Copied> {
        match &mut self.content {
            Content::Shell { terminal, .. } => terminal.take_copied(),
            _ => None,
        }
    }

    pub(crate) fn poll_output(&mut self, visible: bool, focused: bool) -> OutputPoll {
        if !self.open {
            return OutputPoll::Closed;
        }
        let output = match &mut self.content {
            Content::Shell { pty, .. } => pty.poll_output(),
            Content::Component(c) => c.poll(visible, focused),
            Content::Window { .. } | Content::Remote(_) => OutputPoll::Empty,
        };
        if matches!(output, OutputPoll::Closed) {
            // Leave the scrollback open even if the original command finishes.
            if self.editor.is_some() {
                return OutputPoll::Empty;
            }
            self.open = false;
        }
        output
    }

    /// Next deadline when the host sleeps between events. Readers wake it on output.
    pub(crate) fn next_poll(&self, focused: bool) -> Option<std::time::Instant> {
        use std::time::{Duration, Instant};
        match &self.content {
            Content::Component(c) => Some(c.next_poll(focused)),
            Content::Shell { pty, .. }
                if pty.has_pending_input()
                    || self
                        .editor
                        .as_ref()
                        .is_some_and(|e| e.pty.has_pending_input()) =>
            {
                Some(Instant::now() + Duration::from_millis(10))
            }
            _ => None,
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn has_input_capacity(&self, len: usize) -> bool {
        if let Some(editor) = &self.editor {
            return editor.pty.has_input_capacity(len);
        }
        matches!(&self.content, Content::Shell { pty, .. } if pty.has_input_capacity(len))
    }

    pub(crate) fn write_to_shell(&mut self, bytes: &[u8]) -> Result<()> {
        if let Some(editor) = &mut self.editor {
            return editor.pty.write(bytes);
        }
        if let Content::Shell { pty, .. } = &mut self.content {
            pty.write(bytes)?;
        }
        Ok(())
    }

    pub(crate) fn size(&self) -> (u16, u16) {
        match &self.content {
            Content::Component(c) => c.size,
            Content::Remote(r) => r.size,
            Content::Window { .. } => (0, 0),
            Content::Shell { terminal, .. } => {
                let window = terminal.screen().window();
                (window.cols(), window.rows())
            }
        }
    }

    /// Fit the pane's own grid inside its allocated workspace cells.
    pub(crate) fn fit(&mut self, width: u16, height: u16, global_scale: f32) -> Result<()> {
        let (cols, rows) = grid_size(width, height, self.font_scale * global_scale);
        if self.size() != (cols, rows) {
            self.resize(cols, rows)?;
        }
        Ok(())
    }

    pub(crate) fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        if let Some(editor) = &mut self.editor {
            if let Some(report) = editor.terminal.resize(cols, rows)? {
                editor.pty.write(&report)?;
            }
            editor.pty.resize(cols, rows)?;
        }
        match &mut self.content {
            Content::Shell { terminal, pty, .. } => {
                let report = terminal.resize(cols, rows)?;
                if self.open {
                    if let Some(report) = report {
                        pty.write(&report)?;
                    }
                    pty.resize(cols, rows)?;
                }
            }
            Content::Component(c) => c.resize(cols, rows),
            Content::Remote(r) => r.resize(cols, rows),
            Content::Window { .. } => {}
        }
        Ok(())
    }

    pub(crate) fn wait(&mut self) -> Result<u32> {
        if let Content::Shell { pty, reaped, .. } = &mut self.content
            && !*reaped
        {
            let code = pty.wait()?;
            *reaped = true;
            return Ok(code);
        }
        Ok(0)
    }

    pub(crate) fn close(mut self) -> Option<thread::JoinHandle<()>> {
        self.close_editor();
        match self.content {
            Content::Shell { pty, .. } => Some(pty.close()),
            Content::Component(c) => Some(thread::spawn(move || drop(c))),
            Content::Window { .. } | Content::Remote(_) => None,
        }
    }
}

pub(super) fn grid_size(width: u16, height: u16, scale: f32) -> (u16, u16) {
    let cells = |n| (f32::from(n) / scale).round().max(1.0) as u16;
    let (cols, rows) = (cells(width), cells(height));
    // A very large Space pane or a small local font can exceed the component
    // protocol's grid budget. Bound allocation before starting or resizing a pane.
    let count = u32::from(cols) * u32::from(rows);
    let limit = ratspace_component::protocol::MAX_CELLS;
    if count <= limit {
        return (cols, rows);
    }
    let factor = (f64::from(limit) / f64::from(count)).sqrt();
    let fit = |n| (f64::from(n) * factor).floor().max(1.) as u16;
    (fit(cols), fit(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_grid_fits_its_allocation_and_never_becomes_empty() {
        assert_eq!(grid_size(80, 24, 1.0), (80, 24));
        assert_eq!(grid_size(80, 24, 1.25), (64, 19));
        assert_eq!(grid_size(80, 24, 0.5), (160, 48));
        assert_eq!(grid_size(1, 0, 3.0), (1, 1));
        assert_eq!(grid_size(1024, 1024, 0.01), (512, 512));
        let (cols, rows) = grid_size(u16::MAX, 200, 0.125);
        assert!(u32::from(cols) * u32::from(rows) <= ratspace_component::protocol::MAX_CELLS);
    }
}
