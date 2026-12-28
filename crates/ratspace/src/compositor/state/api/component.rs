//! Launch and reload native components through the owner-only workspace socket.
use super::super::panes::Split;
use super::{PaneId, Request, RpcError, State};
use crate::multiplexer::Pane;
use anyhow::{Context, Result};
use ratatui::buffer::{Buffer, CellWidth};
use serde_json::{Value, json};
use std::{os::unix::fs::MetadataExt, path::Path};

fn executable(request: &Request) -> Result<&str, RpcError> {
    let name = request.params["component"]
        .as_str()
        .ok_or_else(|| RpcError::invalid("component is required"))?;
    if crate::components::Builtin::recognizes(name) {
        return Ok(name);
    }
    let path = Path::new(name);
    if !path.is_absolute() || name.chars().any(char::is_control) {
        return Err(RpcError::invalid(
            "expected a built-in component or an absolute executable path",
        ));
    }
    if std::env::current_exe().is_ok_and(|bin| bin == path) {
        return Err(RpcError::invalid(
            "use a built-in component or a component executable, not Ratspace itself",
        ));
    }
    let metadata = path
        .metadata()
        .map_err(|_| RpcError::not_found("executable"))?;
    if !metadata.is_file()
        || metadata.mode() & 0o100 == 0
        || metadata.uid() != smithay::reexports::rustix::process::geteuid().as_raw()
    {
        return Err(RpcError::invalid(
            "expected an executable owned by the Ratspace user",
        ));
    }
    Ok(name)
}

// Inspect only component cells and keep potentially large text out of workspace events.
pub(super) fn rendered_text(frame: &Buffer) -> String {
    let mut text = String::new();
    for row in frame.content.chunks_exact(usize::from(frame.area.width)) {
        let mut x = 0;
        while x < row.len() {
            let cell = &row[x];
            if text.len() + cell.symbol().len() > 64 * 1024 {
                text.push('…');
                return text;
            }
            text.push_str(cell.symbol());
            x += usize::from(cell.cell_width().max(1));
        }
        text.truncate(text.trim_end_matches(' ').len());
        text.push('\n');
    }
    text.truncate(text.trim_end_matches('\n').len());
    text
}

impl State {
    pub(super) fn api_get_component(&self, request: &Request) -> Result<Value, RpcError> {
        let id = PaneId::from_external(request.numeric_id("pane")?)
            .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
        let pane = self
            .multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(id))
            .ok_or_else(|| RpcError::not_found("pane"))?;
        let name = pane
            .component_name()
            .ok_or_else(|| RpcError::invalid("pane is not a component"))?;
        let frame = pane.component_frame();
        let (cols, rows) = pane.size();
        let mut result = json!({
            "id": id.external(), "component": name, "pid": pane.process_id(),
            "scope": pane.data_scope(), "source_panes":pane.sources.iter().map(|id|id.external()).collect::<Vec<_>>(), "source_pane": pane.source().map(PaneId::external), "ready": frame.is_some(),
            "cols":cols, "rows":rows
        });
        if request.params["text"] == true {
            result["text"] = json!(frame.map(rendered_text));
        }
        Ok(result)
    }

    pub(super) fn api_open_component(&mut self, request: &Request) -> Result<Value, RpcError> {
        let name = executable(request)?;
        let scope = request
            .params
            .get("scope")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| RpcError::invalid("scope must be pane or workspace"))?
            .unwrap_or_default();
        let file = match request.params.get("file") {
            None => None,
            Some(Value::String(path))
                if name == "explorer"
                    && std::path::Path::new(path).is_absolute()
                    && !path.contains('\0') =>
            {
                Some(path.as_str())
            }
            _ => {
                return Err(RpcError::invalid(
                    "file requires explorer and an absolute path",
                ));
            }
        };
        let launch = crate::components::Launch {
            name,
            scope,
            file,
            position: None,
            confirm: false,
        };
        let target = match request.selector()? {
            Some(_) => PaneId::from_external(request.numeric_id("pane")?)
                .ok_or_else(|| RpcError::invalid("invalid pane id"))?,
            None => self
                .multiplexer
                .as_ref()
                .context("multiplexer unavailable")?
                .active_pane_id(),
        };
        self.open_component_for_pane(launch, target)
    }

    pub(in crate::compositor::state) fn open_component_for_pane(
        &mut self,
        launch: crate::components::Launch<'_>,
        target: PaneId,
    ) -> Result<Value, RpcError> {
        let name = launch.name;
        let mux = self
            .multiplexer
            .as_ref()
            .context("multiplexer unavailable")?;
        let active = mux.active_pane_id();
        let target_pane = mux
            .pane(target)
            .ok_or_else(|| RpcError::not_found("pane"))?;
        if !target_pane.is_open() || self.closing_panes.contains(&target) {
            return Err(RpcError::new(-32000, "pane is closing"));
        }

        // Re-running a project from its launching shell or the component itself
        // replaces just the child, keeping the pane ID, layout and Space position.
        let existing = if target_pane.remote().is_none()
            && (target_pane.component_name() == Some(name)
                || target_pane.component_name() == Some("picker"))
        {
            Some(target)
        } else {
            mux.panes().find_map(|(id, pane)| {
                (pane.remote().is_none()
                    && pane.component_name() == Some(name)
                    && pane.sources.contains(&target)
                    && mux.tab_for_pane(id) == mux.tab_for_pane(target))
                .then_some(id)
            })
        };
        let id = if let Some(id) = existing {
            if self.closing_panes.contains(&id) {
                return Err(RpcError::new(-32000, "component is closing"));
            }
            let pane = mux.pane(id).context("component unavailable")?;
            let source = pane.source();
            let cwd = launch.directory(
                source
                    .and_then(|id| mux.pane(id))
                    .and_then(Pane::working_directory)
                    .or_else(|| pane.working_directory()),
            )?;
            let mut next = Pane::component(launch, &cwd, &self.host, id, source)?;
            // The confirmation pane for a restored external component holds its
            // settings until the user approves the actual executable.
            if pane.component_name() == Some(name)
                && let Some(config) = pane.component_config()
            {
                next.restore_component_config(config.clone())?;
            }
            next.sources.clone_from(&pane.sources);
            next.font_scale = pane.font_scale;
            let (cols, rows) = pane.size();
            next.resize(cols, rows)?;
            self.forget_ports(id);
            let current = self
                .multiplexer
                .as_mut()
                .and_then(|mux| mux.pane_mut(id))
                .context("component unavailable")?;
            self.pty_reapers
                .extend(std::mem::replace(current, next).close());
            if let Some(renderer) = &mut self.terminal_renderer {
                renderer.transfers.forget(id);
            }
            self.api
                .record(source.unwrap_or(id), "Component opened", name);
            self.shell_key_repeat = None;
            let visible = self.space.visible && self.space_pane_in_view(id);
            self.api_focus_target(id, None)?;
            if visible {
                self.cancel_space_camera();
            }
            id
        } else {
            if active != target {
                let window = self
                    .window_panes
                    .iter()
                    .rev()
                    .find(|(_, owner)| {
                        *owner == target && !self.terminal_visible_panes.contains(owner)
                    })
                    .map(|(surface, _)| surface.clone());
                self.api_focus_target(target, window)?;
            }
            self.split_active_pane(Split::Component(launch), None)?;
            let id = self
                .multiplexer
                .as_ref()
                .context("multiplexer unavailable")?
                .active_pane_id();
            if id == target {
                return Err(RpcError::new(-32000, "pane is too small to split"));
            }
            if self.space.visible {
                self.sync_space_layout();
                self.update_space_placements(true)?;
                let target = super::Target::Terminal(id);
                self.space.selected = Some(target.clone());
                self.space_focus(Some(target));
                self.request_redraw();
            }
            id
        };
        let pane = self
            .multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(id))
            .context("component unavailable")?;
        if existing.is_some() {
            crate::components::remember(name);
        }
        Ok(json!({
            "id": id.external(), "component": name, "pid": pane.process_id(),
            "scope": pane.data_scope(), "source_panes":pane.sources.iter().map(|id|id.external()).collect::<Vec<_>>(), "source_pane": pane.source().map(PaneId::external), "reloaded": existing.is_some()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{layout::Rect, style::Color};

    #[test]
    fn text_keeps_indentation_and_skips_wide_continuations() {
        let mut frame = Buffer::empty(Rect::new(0, 0, 16, 5));
        frame.set_string(0, 0, "界b", Color::Red);
        frame.set_string(3, 2, "hi", Color::Blue);
        assert_eq!(rendered_text(&frame), "界b\n\n   hi");
    }

    #[test]
    fn launch_requires_builtin_or_absolute_executable() {
        for name in ["git", "./tool", "/tmp", "/missing\nname"] {
            let request = Request {
                jsonrpc: "2.0".into(),
                id: json!(1),
                method: "component.open".into(),
                params: json!({"component": name}),
            };
            assert!(executable(&request).is_err());
        }
    }
}
