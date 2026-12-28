//! Explicit, owner-local control of individual terminals. Screen text never enters events.
use super::{PaneId, Request, RpcError, State, WorkspaceApi};
use crate::{
    compositor::input,
    multiplexer::Pane,
    terminal::{self, pty::CommandSpec},
};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use serde_json::{Value, json};

pub(super) struct Completed {
    id: PaneId,
    label: Option<String>,
    code: u32,
    text: String,
}

fn capture(pane: &Pane) -> String {
    if let Some(remote) = pane.remote() {
        return remote
            .source_grid()
            .map(super::component::rendered_text)
            .unwrap_or_default();
    }
    let Some(terminal) = pane.terminal() else {
        return pane
            .component_frame()
            .map(super::component::rendered_text)
            .unwrap_or_default();
    };
    let screen = terminal.screen();
    let mut text = String::new();
    for row in screen
        .rows()
        .skip(
            screen
                .history_len()
                .saturating_sub(terminal.scroll_offset()),
        )
        .take(screen.window().rows().into())
    {
        for col in 0..screen.window().cols() {
            if let Some(cell) = row.cell(col.into())
                && !cell.is_wide_continuation()
            {
                let shown = if cell.attributes().hidden() {
                    " "
                } else {
                    cell.shown()
                };
                if text.len() + shown.len() > 65536 {
                    text.push('…');
                    return text;
                }
                text.push_str(shown);
            }
        }
        text.truncate(text.trim_end_matches(' ').len());
        text.push('\n');
    }
    text.truncate(text.trim_end_matches('\n').len());
    text
}

impl WorkspaceApi {
    pub(in crate::compositor::state) fn complete(&mut self, id: PaneId, pane: &Pane, code: u32) {
        self.record(
            pane.source().unwrap_or(id),
            pane.component_name().unwrap_or("Terminal"),
            &format!("{} closed · {code}", id.external()),
        );
        if pane.command.is_none() {
            return;
        }
        if self.completed.len() == 32 {
            self.completed.pop_front();
        }
        self.completed.push_back(Completed {
            id,
            label: pane.label.clone(),
            code,
            text: capture(pane),
        });
    }
}

impl State {
    pub(super) fn pane_by_label(&self, label: &str) -> Option<PaneId> {
        self.multiplexer
            .as_ref()?
            .panes()
            .find(|(_, p)| p.label.as_deref() == Some(label))
            .map(|(id, _)| id)
            .or_else(|| {
                self.api
                    .completed
                    .iter()
                    .rev()
                    .find(|p| p.label.as_deref() == Some(label))
                    .map(|p| p.id)
            })
    }

    fn launch_pane(
        &mut self,
        tab: Option<usize>,
        spec: Option<&CommandSpec>,
    ) -> Result<Value, RpcError> {
        let id = self
            .multiplexer
            .as_ref()
            .ok_or_else(|| RpcError::not_found("workspace"))?
            .next_pane_id();
        self.exit_fullscreen()?;
        let command = spec.is_some_and(|s| !s.argv.is_empty());
        if !command && tab.is_none() && !self.idle() {
            self.split_active_pane(crate::compositor::state::panes::Split::Shell(spec), None)?;
        } else {
            self.spawn_tab(tab, spec)?;
        }
        if self.multiplexer.as_ref().and_then(|m| m.pane(id)).is_none() {
            return Err(RpcError::invalid("not enough space"));
        }
        self.dismiss_splash();
        if self.space.visible {
            self.relocate_space_pane(id);
            self.update_space_placements(true)?;
            self.api_focus_target(id, None)?;
        }
        Ok(json!({"id":id.external(),"label":spec.and_then(|s| s.label.as_ref())}))
    }

    pub(super) fn control(&mut self, req: &Request) -> Result<Value, RpcError> {
        if req.method == "workspace.mode" {
            let space = match req.params["mode"].as_str() {
                Some("space") => true,
                Some("multiplexer") => false,
                _ => return Err(RpcError::invalid("expected space or multiplexer")),
            };
            let fit = match req.params.get("fit") {
                None | Some(Value::Bool(false)) => false,
                Some(Value::Bool(true)) if space => true,
                _ => return Err(RpcError::invalid("fit requires Space mode and a boolean")),
            };
            if space && self.idle() {
                return Err(RpcError::invalid("launch a terminal first"));
            }
            if self.space.visible != space {
                self.toggle_space(fit)?;
            } else if fit {
                self.reset_space_camera(true)?;
            }
            return Ok(json!({"mode":req.params["mode"]}));
        }
        let mux = self
            .multiplexer
            .as_ref()
            .ok_or_else(|| RpcError::not_found("workspace"))?;
        let tab = req
            .params
            .get("tab")
            .map(|value| {
                value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| *n > 0)
                    .ok_or_else(|| RpcError::invalid("tab must be a positive number"))
            })
            .transpose()?;
        if matches!(req.method.as_str(), "pane.pin" | "pane.unpin") {
            let id = if req.selector()?.is_some_and(|s| s.starts_with("app-")) {
                self.app_target(req)?.0
            } else {
                PaneId::from_external(req.numeric_id("pane")?)
                    .ok_or_else(|| RpcError::invalid("invalid pane id"))?
            };
            let rule = if req.method == "pane.pin" {
                Some(
                    serde_json::from_value(req.params["tabs"].clone()).map_err(|_| {
                        RpcError::invalid("tabs must be '*' or 1 to 32 positive numbers")
                    })?,
                )
            } else {
                None
            };
            self.pin_pane(id, rule)?;
            return Ok(json!({"id":id.external()}));
        }
        if matches!(req.method.as_str(), "pane.move" | "app.move") {
            let number = tab.ok_or_else(|| RpcError::invalid("tab is required"))?;
            let (id, surface) = if req.method == "app.move" {
                let (id, surface) = self.app_target(req)?;
                (id, Some(surface))
            } else {
                let id = PaneId::from_external(req.numeric_id("pane")?)
                    .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
                let surface = self.window_panes.iter().rev().find_map(|(s, pane)| {
                    (*pane == id && !self.terminal_visible_panes.contains(&id)).then(|| s.clone())
                });
                (id, surface)
            };
            self.api_focus_target(id, surface)?;
            self.move_pane_to_tab(number)?;
            return Ok(json!({"id":id.external(),"tab":number}));
        }
        if req.method == "pane.spawn" {
            let spec = match req.params.get("cwd") {
                None => self.shell_in_active_directory(),
                Some(value) => {
                    let cwd = value
                        .as_str()
                        .map(std::path::PathBuf::from)
                        .filter(|cwd| cwd.is_absolute() && cwd.is_dir())
                        .ok_or_else(|| RpcError::invalid("expected an absolute directory"))?;
                    Some(CommandSpec::shell(cwd))
                }
            };
            return self.launch_pane(tab, spec.as_ref());
        }
        if req.method == "pane.run" {
            let spec: CommandSpec = serde_json::from_value(req.params.clone())
                .map_err(|_| RpcError::invalid("expected argv, absolute cwd and optional label"))?;
            if !spec.cwd.is_absolute()
                || spec.argv.first().is_none_or(|s| s.is_empty())
                || spec.argv.iter().any(|a| a.contains('\0'))
            {
                return Err(RpcError::invalid(
                    "expected an absolute cwd and a nonempty command",
                ));
            }
            if let Some(label) = &spec.label
                && (label.is_empty()
                    || label.len() > 96
                    || label.starts_with("pane-")
                    || label.chars().any(char::is_control)
                    || mux.panes().any(|(_, p)| p.label.as_ref() == Some(label)))
            {
                return Err(RpcError::invalid("invalid or already running pane label"));
            }
            return self.launch_pane(tab, Some(&spec));
        }
        let id = PaneId::from_external(req.numeric_id("pane")?)
            .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
        if let Some(job) = self.api.completed.iter().find(|job| job.id == id) {
            return match req.method.as_str() {
                "pane.wait" => Ok(json!({"id":id.external(),"done":true,"exit_code":job.code})),
                "pane.capture" => {
                    Ok(json!({"id":id.external(),"text":job.text,"exit_code":job.code}))
                }
                _ => Err(RpcError::invalid("command has exited")),
            };
        }
        let pane = mux
            .pane(id)
            .filter(|p| p.is_open())
            .ok_or_else(|| RpcError::not_found("pane"))?;
        if req.params["visible"] == true && self.visible_app(id).is_some() {
            return Err(RpcError::invalid("terminal is behind an app"));
        }
        match req.method.as_str() {
            "pane.capture" => {
                let selection = pane
                    .terminal()
                    .filter(|_| req.params["selection"] == true)
                    .and_then(|terminal| terminal.selected_text());
                Ok(json!({
                    "id": id.external(),
                    "text": selection.unwrap_or_else(|| capture(pane)),
                    "cursor": pane.terminal().map(|t|t.screen().cursor_position())
                }))
            }
            "pane.dismiss" => {
                let pane = self
                    .multiplexer
                    .as_mut()
                    .and_then(|m| m.pane_mut(id))
                    .ok_or_else(|| RpcError::not_found("pane"))?;
                if pane.resume.take().is_none() {
                    return Err(RpcError::invalid("pane has no saved command"));
                }
                pane.command = None;
                self.schedule_save();
                Ok(json!({"dismissed":id.external()}))
            }
            "pane.wait" if pane.command.is_some() => Ok(json!({"id":id.external(),"done":false})),
            "pane.wait" => Err(RpcError::invalid(
                "wait requires a command started with run",
            )),
            "pane.close" => {
                self.request_close_pane(id)?;
                Ok(json!({"id":id.external(),"requested":true}))
            }
            "pane.send" => {
                let source = self.check_output(&req.params, id, None)?;
                let send: Send = serde_json::from_value(req.params.clone())
                    .map_err(|_| RpcError::invalid("expected text or key and optional submit"))?;
                let key = send.key_event()?;
                if self.closing_panes.contains(&id) {
                    return Err(RpcError::invalid("pane is closing"));
                }
                let pane = self
                    .multiplexer
                    .as_mut()
                    .and_then(|m| m.pane_mut(id))
                    .ok_or_else(|| RpcError::not_found("pane"))?;
                if let Some(r) = pane.remote() {
                    if r.dimmed() {
                        return Err(RpcError::invalid("remote pane unavailable"));
                    }
                    if let Some(text) = send.text {
                        if r.graphical || r.component.is_some() {
                            return Err(RpcError::invalid(
                                "use a named key for app or component input",
                            ));
                        }
                        if !r.send(Event::Paste(text.replace('\n', " "))) {
                            return Err(RpcError::invalid("remote input unavailable"));
                        }
                    }
                    if let Some(k) = key
                        && !r.send(Event::Key(k))
                    {
                        return Err(RpcError::invalid("remote input unavailable"));
                    }
                    self.output_pulse(source, id);
                } else if let Some(terminal) = pane.terminal() {
                    let text = send.text.unwrap_or_default();
                    let mut bytes =
                        if send.paste && terminal.screen().mode(fux_vt::Mode::BracketedPaste) {
                            let mut bytes = Vec::with_capacity(text.len() + 12);
                            fux_vt::keys::encode::paste(&text, true, &mut bytes);
                            bytes
                        } else if send.paste {
                            // A bare newline would execute shell commands outside bracketed paste.
                            text.replace('\n', " ").into_bytes()
                        } else {
                            text.into_bytes()
                        };
                    if let Some(key) = key {
                        bytes.extend(
                            terminal::input::encode_key(key, terminal)
                                .ok_or_else(|| RpcError::invalid("unsupported key"))?,
                        );
                    }
                    if !pane.has_input_capacity(bytes.len()) {
                        return Err(RpcError::new(-32000, "terminal input queue full"));
                    }
                    pane.write_to_shell(&bytes)?;
                    self.output_pulse(source, id);
                } else {
                    if send.text.is_some() {
                        return Err(RpcError::invalid("use a named key for component input"));
                    }
                    if let Some(key) = key
                        && !pane.component_event(Event::Key(key))
                    {
                        return Err(RpcError::new(-32000, "component input unavailable"));
                    }
                }
                Ok(json!({"id":id.external(),"sent":true}))
            }
            _ => unreachable!(),
        }
    }
}

#[derive(serde::Deserialize)]
struct Send {
    text: Option<String>,
    key: Option<String>,
    #[serde(default)]
    submit: bool,
    #[serde(default)]
    paste: bool,
}

impl Send {
    fn key_event(&self) -> Result<Option<KeyEvent>, RpcError> {
        if self.paste {
            if self.key.is_some()
                || self.submit
                || self
                    .text
                    .as_ref()
                    .is_none_or(|s| s.chars().any(|c| c.is_control() && c != '\n'))
            {
                return Err(RpcError::invalid(
                    "paste requires text without key or submit",
                ));
            }
            return Ok(None);
        }
        if let Some(key) = &self.key {
            if self.text.is_some() || self.submit {
                return Err(RpcError::invalid("key and text/submit are exclusive"));
            }
            let (mods, name) = key.rsplit_once('+').unwrap_or(("", key));
            let mods = input::parse_modifiers(&mods.replace('+', "|"))
                .map_err(|_| RpcError::invalid("invalid modifiers"))?;
            let mut code =
                input::parse_key(name).ok_or_else(|| RpcError::invalid("invalid key"))?;
            if matches!(code, KeyCode::Modifier(_)) || mods.contains(KeyModifiers::SUPER) {
                return Err(RpcError::invalid("unsupported modifier"));
            }
            if let KeyCode::Char(c) = &mut code
                && mods.contains(KeyModifiers::SHIFT)
            {
                c.make_ascii_uppercase();
            }
            return Ok(Some(KeyEvent::new(code, mods)));
        }
        if self.text.is_none() && !self.submit
            || self
                .text
                .as_ref()
                .is_some_and(|s| s.chars().any(char::is_control))
        {
            return Err(RpcError::invalid("use single-line text, --key or --submit"));
        }
        Ok(self
            .submit
            .then(|| KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_is_explicit() {
        let parse = |v: Value| serde_json::from_value::<Send>(v).unwrap().key_event();
        assert!(
            parse(json!({"text":"x\ny","paste":true}))
                .unwrap()
                .is_none()
        );
        assert!(parse(json!({"text":"x\ny","paste":true,"submit":true})).is_err());
        assert!(parse(json!({"text":"\u{1b}[201~","paste":true})).is_err());
        assert!(parse(json!({"text":"x"})).unwrap().is_none());
        assert!(parse(json!({"text":"x\n"})).is_err());
        assert!(parse(json!({"key":"Enter","text":"x"})).is_err());
        assert!(
            parse(json!({"key":"ctrl+c"}))
                .unwrap()
                .unwrap()
                .modifiers
                .contains(KeyModifiers::CONTROL)
        );
    }
}
