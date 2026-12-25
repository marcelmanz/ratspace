//! Workspace API implementation; all state access runs on the compositor loop.
use super::{State, space::Target};
use crate::{
    api::{
        Request, Response, RpcError,
        server::{self, Subscriber},
    },
    multiplexer::{LayoutMode, PaneId},
    terminal::status::Report,
};
use anyhow::{Context, Result};
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use smithay::reexports::calloop::{EventLoop, channel};
use smithay::reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface};
use std::time::Instant;

mod component;
mod control;
mod events;
mod links;
mod snapshot;
mod timeline;

struct App {
    id: u64,
    pid: Option<u32>,
}

#[derive(Default)]
pub(super) struct WorkspaceApi {
    session: Option<crate::session::Info>,
    costs: crate::api::cost::Ledger,
    timeline: timeline::Timeline,
    completed: std::collections::VecDeque<control::Completed>,
    apps: FxHashMap<WlSurface, App>,
    next_app_id: u64,
    subscribers: Vec<Subscriber>,
    snapshot: Option<Value>,
    sequence: u64,
    last_check: Option<Instant>,
}

impl WorkspaceApi {
    pub(super) fn register_app(&mut self, surface: WlSurface, pid: Option<u32>) {
        self.next_app_id += 1;
        self.apps.insert(
            surface,
            App {
                id: self.next_app_id,
                pid,
            },
        );
    }

    pub(super) fn app_number(&self, surface: &WlSurface) -> u64 {
        self.apps.get(surface).map_or(0, |app| app.id)
    }

    pub(super) fn unregister_app(&mut self, surface: &WlSurface) {
        self.apps.remove(surface);
    }
}

impl State {
    pub(in crate::compositor) fn start_api(
        &mut self,
        event_loop: &mut EventLoop<'static, State>,
        runtime: &crate::runtime::RuntimeDir,
    ) -> Result<()> {
        let path = runtime.api_socket();
        let (sender, receiver) = channel::channel();
        server::start(event_loop, &path, sender)?;
        if let crate::runtime::RuntimeDir::Named(lease) = runtime {
            self.api.session = Some(lease.info.clone());
        }
        if let Some(binary) = std::env::current_exe()?.to_str() {
            self.host
                .environment
                .insert("RATSPACE_BIN".into(), binary.to_owned());
        }
        self.host.environment.insert(
            "RATSPACE_SOCKET".into(),
            path.to_str()
                .context("API socket path is not UTF-8")?
                .to_owned(),
        );
        let handle = event_loop.handle().downgrade();
        event_loop
            .handle()
            .insert_source(receiver, move |event, _, state| {
                if let channel::Event::Msg(dispatch) = event {
                    let server::Dispatch::Call(message) = dispatch else {
                        state.stop();
                        return;
                    };
                    // A client that timed out must not change focus when the loop resumes.
                    if Instant::now() >= message.deadline {
                        return;
                    }
                    let mut request = message.request;
                    let result = match message.transport {
                        server::Transport::Subscribe(subscription) => {
                            let _ = message
                                .reply
                                .send(state.api_subscribe(request, subscription));
                            return;
                        }
                        server::Transport::Reload(config) => {
                            let Some(handle) = handle.upgrade() else {
                                return;
                            };
                            state
                                .reload_config(*config, &handle)
                                .map(|()| json!({"reloaded": true}))
                                .map_err(|error| RpcError::new(-32000, format!("{error:#}")))
                        }
                        server::Transport::Switch(socket) => {
                            let Some(handle) = handle.upgrade() else {
                                return;
                            };
                            state
                                .switch_session(&handle, socket)
                                .map(|()| json!({"switching": request.params["name"]}))
                                .map_err(RpcError::from)
                        }
                        server::Transport::Checkpoint(reply) => {
                            state.api_request(&mut request).and_then(|value| {
                                if request.method == "session.delete" {
                                    state
                                        .checkpoints
                                        .as_mut()
                                        .context("missing session")?
                                        .delete(reply)?;
                                } else {
                                    state.save_desktop(crate::session::store::Save::Requested(
                                        reply,
                                    ))?;
                                }
                                Ok(value)
                            })
                        }
                        server::Transport::Request => state.api_request(&mut request),
                    };
                    let response = match result {
                        Ok(value) => Response::success(request.id, value),
                        Err(error) => Response::error(request.id, error.code, error.message),
                    };
                    let _ = message.reply.send(response);
                }
            })
            .map_err(|error| anyhow::anyhow!("register API listener: {error:?}"))?;
        Ok(())
    }

    /// Keep discovery cheap for other processes. Publish a new record only
    /// on attachment changes or when the output actually changes size.
    pub(in crate::compositor) fn sync_session(&mut self, lease: &mut crate::session::Lease) {
        let attached = !self.detached();
        let info = &mut lease.info;
        if info.attached == attached && (info.width, info.height) == self.output_size {
            return;
        }
        self.schedule_save();
        info.attached = attached;
        (info.width, info.height) = self.output_size;
        self.api.session = Some(info.clone());
        if let Err(e) = lease.publish() {
            eprintln!("ratspace: update session record: {e:#}");
        }
    }

    fn api_request(&mut self, request: &mut Request) -> Result<Value, RpcError> {
        if (request.method.starts_with("pane.")
            || request.method.starts_with("cost.")
            || request.method == "timeline.list"
            || request.method == "component.open"
            || request.method == "workspace.snapshot")
            && let Ok(Some(label)) = request.selector()
            && !label.starts_with("pane-")
            && let Some(id) = self.pane_by_label(label)
        {
            request.params["id"] = json!(id.external());
        }
        if matches!(
            request.method.as_str(),
            "tab.focus"
                | "pane.focus"
                | "app.focus"
                | "component.open"
                | "pane.move"
                | "app.move"
                | "pane.run"
                | "pane.close"
                | "workspace.mode"
        ) && (self.layer_focus.is_some()
            || self.pane_mode.is_some()
            || self.resize_drag.is_some()
            || self.dragged_pane.is_some()
            || self.terminal_grabbed()
            || self.space.drag.is_some()
            || self
                .seat
                .get_pointer()
                .is_some_and(|pointer| pointer.is_grabbed())
            || self.space.transition.is_some())
        {
            return Err(RpcError::new(
                -32000,
                "workspace focus is temporarily unavailable",
            ));
        }
        if matches!(
            request.method.as_str(),
            "tab.focus"
                | "pane.focus"
                | "app.focus"
                | "pane.move"
                | "app.move"
                | "pane.run"
                | "pane.close"
                | "workspace.mode"
                | "component.open"
                | "component.connect"
                | "component.disconnect"
                | "component.scope"
        ) {
            self.schedule_save();
        }
        match request.method.as_str() {
            "session.save" => Ok(json!({"saved":self.api.session.as_ref().map(|info| &info.name)})),
            "session.get" => Ok(json!(self.api.session)),
            "session.detach" => {
                if self.api.session.is_none() {
                    return Err(RpcError::not_found("session"));
                }
                Ok(json!({"detached":self.detach_viewer()}))
            }
            "session.stop" | "session.delete" => {
                let name = request.params["name"]
                    .as_str()
                    .ok_or_else(|| RpcError::invalid("session name required"))?;
                if !self
                    .api
                    .session
                    .as_ref()
                    .is_some_and(|s| s.name.as_str() == name)
                {
                    return Err(RpcError::not_found("session"));
                }
                if request.method == "session.delete" {
                    // A viewer may have arrived while the picker was prompting.
                    if request.params["attached"].as_bool() != Some(self.attachment.is_some()) {
                        return Err(RpcError::invalid("session changed, select it again"));
                    }
                    return Ok(json!({"deleted": name}));
                }
                Ok(json!({"stopping": name}))
            }
            "ping" => Ok(json!({"version": 1})),
            "api.list" => Ok(json!([
                {"method":"ping", "description":"Check the API version"},
                {"method":"api.list", "description":"List API methods"},
                {"method":"config.reload", "description":"Reload the running desktop's configuration"},
                {"method":"session.save", "description":"Save this desktop to disk"},
                {"method":"session.saved", "description":"List saved desktop names"},
                {"method":"session.forget", "description":"Forget a stopped desktop by name"},
                {"method":"session.list", "description":"List local named sessions"},
                {"method":"session.create", "description":"Start a new local session"},
                {"method":"session.open", "description":"Start or reuse a local session"},
                {"method":"session.switch", "description":"Switch the viewer to a running local session"},
                {"method":"session.detach", "description":"Disconnect the current local viewer"},
                {"method":"session.stop", "description":"Stop this session by name"},
                {"method":"session.delete", "description":"Stop this session and discard its checkpoint"},
                {"method":"session.get", "description":"Inspect this named session, if any"},
                {"method":"workspace.snapshot", "description":"Read the workspace"},
                {"method":"tab.list", "description":"List tabs"},
                {"method":"tab.get", "description":"Inspect a tab"},
                {"method":"tab.focus", "description":"Focus a tab"},
                {"method":"pane.dismiss","description":"Discard the restart command in a restored pane"},
                {"method":"pane.run","description":"Launch argv in a new pane, optionally in a numbered tab"},
                {"method":"pane.move","description":"Move a pane to a numbered tab"},
                {"method":"app.move","description":"Move an app and its pane to a numbered tab"},
                {"method":"pane.capture","description":"Read the visible terminal screen"},
                {"method":"pane.send","description":"Type text or press a named key in a pane"},
                {"method":"pane.wait","description":"Check completion and exit status"},
                {"method":"pane.close","description":"Request pane closure"},
                {"method":"workspace.mode","description":"Switch between multiplexer and space"},
                {"method":"pane.list", "description":"List panes"},
                {"method":"pane.get", "description":"Inspect a pane"},
                {"method":"pane.cwd", "description":"Read the working directory of a pane"},
                {"method":"cost.report","description":"Replace the running totals for a pane session"},
                {"method":"cost.list","description":"Read reported session costs, optionally filtered by pane"},
                {"method":"timeline.list","description":"Read recent events, optionally filtered by pane"},
                {"method":"component.connect","description":"Connect a source pane to a component"},
                {"method":"component.disconnect","description":"Remove a component input"},
                {"method":"component.inputs","description":"Read connected pane directories and published data"},
                {"method":"component.title","description":"Set the caption next to a component name"},
                {"method":"component.publish","description":"Publish a component value to downstream components"},
                {"method":"component.snapshot","description":"Read the workspace filtered to connected sources"},
                {"method":"component.list","description":"List available built-in components"},
                {"method":"component.scope","description":"Set the component lifetime when its data scope changes"},
                {"method":"component.get", "description":"Inspect a component pane and optionally read its rendered text"},
                {"method":"component.open", "description":"Open or reload a component beside a pane"},
                {"method":"pane.status", "description":"Report or clear program status in a pane"},
                {"method":"pane.focus", "description":"Focus a pane"},
                {"method":"app.list", "description":"List graphical apps"},
                {"method":"app.get", "description":"Inspect a graphical app"},
                {"method":"app.focus", "description":"Focus a graphical app"},
                {"method":"events.subscribe", "description":"Subscribe to workspace snapshots"}
            ])),
            "workspace.snapshot" => {
                let source = if request.params.get("id").is_some() {
                    Some(
                        PaneId::from_external(request.numeric_id("pane")?)
                            .ok_or_else(|| RpcError::invalid("invalid pane id"))?,
                    )
                } else {
                    None
                };
                Ok(self.api_snapshot(source.as_ref().map(std::slice::from_ref))?)
            }
            "tab.list" | "pane.list" | "app.list" | "tab.get" | "pane.get" | "app.get" => {
                let (kind, key) = match request.method.as_str() {
                    "tab.list" | "tab.get" => ("tab", "tabs"),
                    "pane.list" | "pane.get" => ("pane", "panes"),
                    _ => ("app", "apps"),
                };
                let mut snapshot = self.api_snapshot(None)?;
                if request.method.ends_with(".list") {
                    return Ok(snapshot[key].take());
                }
                let id = request.selector()?;
                let current = if kind == "pane" { "active" } else { "focused" };
                snapshot[key]
                    .as_array_mut()
                    .and_then(|items| {
                        items.iter_mut().find(|item| match id {
                            Some(id) => item["id"] == id,
                            None => item[current] == true,
                        })
                    })
                    .map(Value::take)
                    .ok_or_else(|| RpcError::not_found(kind))
            }
            "tab.focus" => {
                let target = request.required_id()?;
                let mux = self
                    .multiplexer
                    .as_ref()
                    .ok_or_else(|| RpcError::new(-32000, "multiplexer unavailable"))?;
                let index = mux
                    .tab_info()
                    .find_map(|tab| (tab.id == target || tab.number == target).then_some(tab.index))
                    .ok_or_else(|| RpcError::not_found("tab"))?;
                self.select_tab(index)?;
                if self.space.visible {
                    self.sync_space_focus();
                    self.pan_space_tab();
                    self.display_handle
                        .flush_clients()
                        .context("flush Wayland clients")?;
                    self.redraw_terminal()?;
                }
                self.request_redraw();
                Ok(json!({"focused": true}))
            }
            "pane.move" | "app.move" | "pane.run" | "pane.dismiss" | "pane.capture"
            | "pane.send" | "pane.wait" | "pane.close" | "workspace.mode" => self.control(request),
            "component.connect"
            | "component.disconnect"
            | "component.inputs"
            | "component.title"
            | "component.publish"
            | "component.snapshot" => self.api_links(request),
            "component.open" => self.api_open_component(request),
            "cost.list" => Ok(self.api.costs.list(request.selector()?)),
            "cost.report" => {
                let id = PaneId::from_external(request.numeric_id("pane")?)
                    .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
                if !self
                    .multiplexer
                    .as_ref()
                    .and_then(|m| m.pane(id))
                    .is_some_and(|p| p.is_open())
                    || self.closing_panes.contains(&id)
                {
                    return Err(RpcError::not_found("pane"));
                }
                self.api.costs.report(id.external(), &request.params)?;
                Ok(json!({"reported":true}))
            }
            "timeline.list" => Ok(self.api.timeline.list(request.selector()?)),
            "component.list" => Ok(json!(crate::components::Builtin::catalog())),
            "component.get" => self.api_get_component(request),
            "component.scope" => {
                let id = PaneId::from_external(request.numeric_id("pane")?)
                    .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
                let scope = serde_json::from_value(request.params["scope"].clone())
                    .map_err(|_| RpcError::invalid("scope must be pane or workspace"))?;
                let pane = self
                    .multiplexer
                    .as_mut()
                    .and_then(|m| m.pane_mut(id))
                    .ok_or_else(|| RpcError::not_found("pane"))?;
                pane.set_scope(scope)?;
                Ok(json!({"scope": scope}))
            }
            "pane.status" => self.api_report_status(request),
            "pane.cwd" => {
                // Resolve only the requested pane, outside the snapshot/event hot path.
                let id = PaneId::from_external(request.numeric_id("pane")?)
                    .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
                let pane = self
                    .multiplexer
                    .as_ref()
                    .and_then(|mux| mux.pane(id))
                    .filter(|pane| pane.is_open())
                    .ok_or_else(|| RpcError::not_found("pane"))?;
                let cwd = pane.working_directory();
                Ok(json!({"cwd": cwd.as_deref().and_then(std::path::Path::to_str)}))
            }
            "pane.focus" => {
                let pane = PaneId::from_external(request.numeric_id("pane")?)
                    .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
                self.api_focus_target(pane, None)?;
                Ok(json!({"focused": true}))
            }
            "app.focus" => {
                let (pane, surface) = self.app_target(request)?;
                self.api_focus_target(pane, Some(surface))?;
                Ok(json!({"focused": true}))
            }
            _ => Err(RpcError::new(-32601, "method not found")),
        }
    }

    fn api_report_status(&mut self, request: &Request) -> Result<Value, RpcError> {
        let id = PaneId::from_external(request.numeric_id("pane")?)
            .ok_or_else(|| RpcError::invalid("invalid pane id"))?;
        let report: Report = serde::Deserialize::deserialize(&request.params["status"])
            .map_err(|e| RpcError::new(-32602, format!("invalid status: {e}")))?;
        report.validate().map_err(RpcError::invalid)?;
        let pane = self
            .multiplexer
            .as_mut()
            .and_then(|mux| mux.pane_mut(id))
            .ok_or_else(|| RpcError::not_found("pane"))?;
        if !pane.is_open() || self.closing_panes.contains(&id) {
            return Err(RpcError::new(-32000, "pane is closing"));
        }
        let statuses = pane.statuses_mut();
        let marker = |r: &Report| (r.state, r.progress);
        let before = statuses.indicator().map(marker);
        let changed = statuses.report(report);
        if let Some((state, detail)) = statuses.take_change() {
            self.api.record(id, &format!("{state:?}"), detail);
        }
        let after = statuses.indicator().map(marker);
        let space_changed =
            before != after && self.space.visible && self.space_terminal_visible(id);
        let bar_changed = before.map(|m| m.0) != after.map(|m| m.0) && self.tab_overlay().is_some();
        if space_changed || bar_changed {
            self.redraw_terminal()?;
            self.request_redraw();
        }
        Ok(json!({"changed": changed}))
    }

    fn app_target(&self, request: &Request) -> Result<(PaneId, WlSurface), RpcError> {
        let app_id = request.numeric_id("app")?;
        let surface = self
            .api
            .apps
            .iter()
            .find_map(|(surface, app)| {
                (app.id == app_id && surface.is_alive()).then(|| surface.clone())
            })
            .ok_or_else(|| RpcError::not_found("app"))?;
        let pane = self
            .window_pane_id(&surface)
            .ok_or_else(|| RpcError::new(-32004, "app has no pane"))?;
        Ok((pane, surface))
    }

    fn api_focus_target(
        &mut self,
        pane: PaneId,
        surface: Option<WlSurface>,
    ) -> Result<(), RpcError> {
        let tab = self
            .multiplexer
            .as_ref()
            .and_then(|m| m.tab_for_pane(pane))
            .ok_or_else(|| RpcError::not_found("pane"))?;
        if self.closing_panes.contains(&pane) {
            return Err(RpcError::new(-32000, "pane is closing"));
        }
        let surface = surface.or_else(|| {
            self.multiplexer
                .as_ref()?
                .pane(pane)
                .filter(|p| p.is_dialog())?;
            self.window_panes
                .iter()
                .rev()
                .find_map(|(s, id)| (*id == pane).then(|| s.clone()))
        });
        let window = surface
            .as_ref()
            .map(|surface| {
                self.desktop
                    .elements()
                    .find(|window| {
                        window
                            .toplevel()
                            .is_some_and(|toplevel| toplevel.wl_surface() == surface)
                    })
                    .cloned()
                    .ok_or_else(|| RpcError::not_found("app"))
            })
            .transpose()?;
        let target = surface
            .as_ref()
            .map(|s| Target::App(s.clone()))
            .unwrap_or(Target::Terminal(pane));
        if self.space.visible && self.space.item(&target).is_none() {
            return Err(RpcError::new(-32000, "item is unavailable in Space"));
        }
        // Capture the outgoing tab once, before raising the target or revealing its shell.
        let tab_changed = !self.space.visible && self.select_tab_layout(tab);
        if self
            .window_fade
            .as_ref()
            .is_some_and(|fade| fade.pane == pane)
        {
            self.window_fade = None;
        }
        if let (Some(surface), Some(window)) = (&surface, window) {
            self.terminal_visible_panes.remove(&pane);
            self.desktop.raise_element(&window, true);
            // Pane navigation returns to the most recently raised window.
            if let Some(index) = self.window_panes.iter().position(|(s, _)| s == surface) {
                let owner = self.window_panes.remove(index);
                self.window_panes.push(owner);
            }
        } else if self.window_panes.iter().any(|(_, id)| *id == pane) {
            self.terminal_visible_panes.insert(pane);
        }
        if self.space.visible {
            self.raise_space_pane(&target);
            if let Some(index) = self
                .space
                .items
                .iter()
                .position(|item| item.target == target)
            {
                let item = self.space.items.remove(index);
                self.space.items.push(item);
            }
            self.space.selected = Some(target.clone());
            self.space_focus(Some(target));
            self.follow_space_pane();
        } else {
            let mux = self
                .multiplexer
                .as_mut()
                .context("multiplexer unavailable")?;
            let relayout = mux.focus_pane(pane)
                && (mux.layout_mode() == LayoutMode::Scrolling
                    || mux.floating_pane_ids().next().is_some());
            self.set_app_focus(surface);
            if tab_changed || relayout {
                self.resize_terminal()?;
                self.request_redraw();
                return Ok(());
            }
        }
        self.redraw_terminal()?;
        self.display_handle
            .flush_clients()
            .context("flush Wayland clients")?;
        self.request_redraw();
        Ok(())
    }
}
