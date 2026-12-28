//! Workspace API implementation; all state access runs on the compositor loop.
use super::{State, space::Target};
use crate::{
    api::{
        Request, Response, RpcError,
        server::{self, Subscriber},
    },
    multiplexer::{LayoutMode, PaneId},
    notifications::appearance::Kind,
};
use anyhow::{Context, Result};
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use smithay::reexports::calloop::{EventLoop, channel};
use smithay::reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface};
use std::time::Instant;

mod approval;
mod attention;
mod capture;
mod component;
mod control;
mod events;
mod imports;
mod links;
mod paste;
mod ports;
mod program;
mod remote_component;
mod sharing;
mod snapshot;
mod stream;
mod timeline;

// Expand each entry separately so the catalog can grow without hitting
// serde_json's recursive array macro limit.
macro_rules! methods {
    ([$($entry:tt),* $(,)?]) => { Value::Array(vec![$(json!($entry)),*]) };
}

struct App {
    id: u64,
    pid: Option<u32>,
}

#[derive(Default)]
pub(super) struct WorkspaceApi {
    peers: Vec<stream::Peer>,
    stream_inbox: bool,
    share_clipboard: bool,
    profiles: crate::session::profiles::Profiles,
    profile_watch: Option<notify::RecommendedWatcher>,
    imports: FxHashMap<String, crate::session::remote::Connection>,
    pending_return_hint: Option<String>,
    costs: crate::api::cost::Ledger,
    ports: ports::Router,
    timeline: timeline::Timeline,
    completed: std::collections::VecDeque<control::Completed>,
    apps: FxHashMap<WlSurface, App>,
    pub(super) app_names_dirty: bool,
    approvals: Vec<approval::Pending>,
    next_approval: u64,
    attention: attention::Navigation,
    capture: Option<capture::Capture>,
    next_app_id: u64,
    subscribers: Vec<Subscriber>,
    snapshot: Option<Value>,
    sequence: u64,
    last_check: Option<Instant>,
}

impl WorkspaceApi {
    pub(super) fn window_pid(&self, surface: &WlSurface) -> Option<u32> {
        self.apps.get(surface)?.pid
    }

    pub(super) fn register_app(&mut self, surface: WlSurface, pid: Option<u32>) {
        self.app_names_dirty = true;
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
        self.app_names_dirty |= self.apps.remove(surface).is_some();
    }
}

impl State {
    pub(in crate::compositor) fn start_api(
        &mut self,
        event_loop: &mut EventLoop<'static, State>,
        info: &crate::session::Info,
    ) -> Result<()> {
        let path = &info.socket;
        let (sender, receiver) = channel::channel();
        let history = self.clipboard.history.clone();
        let history = history.context("missing clipboard history")?;
        server::start(event_loop, path, sender, history)?;
        self.host
            .environment
            .insert("RATSPACE_SESSION".into(), info.name.to_string());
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
                    if let server::Dispatch::PickSource(pid, stream) = dispatch {
                        if let Some(handle) = handle.upgrade() {
                            state.pick_cast_source(&handle, pid, stream);
                        }
                        return;
                    }
                    if let server::Dispatch::Remote(key, reply) = dispatch {
                        let _ = reply.send(state.api.imports.get(&key).map(|c| c.latest.clone()));
                        return;
                    }
                    if let server::Dispatch::Profiles(profiles) = dispatch {
                        state.apply_remote_profiles(profiles);
                        return;
                    }
                    if let server::Dispatch::Import(event) = dispatch {
                        state.import_event(*event);
                        return;
                    }
                    if let server::Dispatch::Stream(command) = dispatch {
                        state.stream_command(command);
                        return;
                    }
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
                        server::Transport::Import(open, tx) => state
                            .import_workspace(open.map(|o| *o), tx, &request.params)
                            .map_err(RpcError::from),
                        server::Transport::Paste(paste) => state.api_stage_paste(&request, paste),
                        server::Transport::Copy(text) => {
                            state.offer_text(text);
                            Ok(json!({"selected": true}))
                        }
                        server::Transport::Capture(reply) => state.queue_capture(&request, reply),
                        server::Transport::Subscribe(subscription) => {
                            let _ = message
                                .reply
                                .send(state.api_subscribe(request, subscription));
                            return;
                        }
                        server::Transport::Notifications(settings) => {
                            state.configure_notifications(settings);
                            Ok(json!(settings))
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
                        server::Transport::Switch(socket) => state
                            .switch_session(socket, request.params["return_on_detach"] == true)
                            .map(|()| json!({"switching": request.params["name"]}))
                            .map_err(RpcError::from),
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
                        server::Transport::Request
                            if request.method == "component.open"
                                && !state.api.imports.is_empty() =>
                        {
                            match state.queue_remote_component(
                                &request,
                                &message.reply,
                                message.deadline,
                            ) {
                                Ok(true) => return,
                                Ok(false) => state.api_request(&mut request),
                                Err(error) => Err(error),
                            }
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

    /// Keep discovery cheap. App changes update the live registry only,
    /// without scheduling a layout checkpoint or polling idle sessions.
    pub(in crate::compositor) fn sync_session(&mut self) {
        let attached = !self.detached();
        let Some(lease) = &mut self.lease else { return };
        let info = &mut lease.info;
        let output_changed =
            info.attached != attached || (info.width, info.height) != self.output_size;
        let names = std::mem::take(&mut self.api.app_names_dirty)
            .then(|| self.api.session_app_names())
            .filter(|names| *names != info.app_names);
        if !output_changed && names.is_none() {
            return;
        }
        if let Some(names) = names {
            info.app_names = names;
        }
        if output_changed {
            info.attached = attached;
            (info.width, info.height) = self.output_size;
        }
        if let Err(e) = lease.publish() {
            eprintln!("ratspace: update session record: {e:#}");
        }
        if output_changed {
            self.schedule_save();
        }
    }

    pub(super) fn workspace_focus_blocked(&self) -> bool {
        self.layer_focus.is_some()
            || self.pane_mode.is_some()
            || self.resize_drag.is_some()
            || self.dragged_pane.is_some()
            || self.terminal_grabbed()
            || self.space.snapshots.is_some()
            || self.space.drag.is_some()
            || self
                .seat
                .get_pointer()
                .is_some_and(|pointer| pointer.is_grabbed())
            || self.space.transition.is_some()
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
                | "snapshot.select"
                | "snapshot.save"
                | "snapshot.restore"
                | "pane.pin"
                | "pane.unpin"
                | "pane.move"
                | "app.move"
                | "pane.spawn"
                | "pane.run"
                | "pane.close"
                | "workspace.mode"
        ) && self.workspace_focus_blocked()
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
                | "snapshot.save"
                | "snapshot.restore"
                | "pane.pin"
                | "pane.unpin"
                | "pane.move"
                | "app.move"
                | "pane.spawn"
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
            "session.save" => {
                Ok(json!({"saved":self.lease.as_ref().map(|lease| &lease.info.name)}))
            }
            "session.get" => Ok(json!(self.lease.as_ref().map(|lease| &lease.info))),
            "session.detach" => Ok(json!({"detached":self.detach_viewer()})),
            "session.stop" | "session.delete" | "session.rename" => {
                let name = request.params["name"]
                    .as_str()
                    .ok_or_else(|| RpcError::invalid("session name required"))?;
                let lease = self
                    .lease
                    .as_mut()
                    .filter(|lease| lease.info.name.as_str() == name)
                    .ok_or_else(|| RpcError::not_found("session"))?;
                if request.method == "session.rename" {
                    let new_name = serde_json::from_value(request.params["new_name"].clone())
                        .map_err(|_| RpcError::invalid("invalid new session name"))?;
                    if lease.info.name != new_name {
                        self.checkpoints
                            .as_mut()
                            .context("missing checkpoint writer")?
                            .rename(lease, new_name)?;
                        self.automatic_session = false;
                        self.host
                            .environment
                            .insert("RATSPACE_SESSION".into(), lease.info.name.to_string());
                        let detail = format!("{name} → {}", lease.info.name);
                        self.notify(Kind::Success, "Session renamed", detail, None);
                    }
                    return Ok(json!({"name": request.params["new_name"]}));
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
            "api.list" => Ok(methods!([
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
                {"method":"session.rename", "description":"Rename this running session and its checkpoint (name, new_name)"},
                {"method":"session.get", "description":"Inspect this session"},
                {"method":"snapshot.list","description":"List saved workflows"},
                {"method":"snapshot.select","description":"Start selecting panes in Space"},
                {"method":"snapshot.duplicate","description":"Copy a saved workflow"},
                {"method":"snapshot.delete","description":"Remove a saved workflow without closing panes"},
                {"method":"snapshot.save","description":"Save a selection of Space panes"},
                {"method":"snapshot.restore","description":"Restore a fresh copy of a workflow"},
                {"method":"workspace.browse","description":"List remote tabs and panes without importing them"},
                {"method":"workspace.import","description":"Import HOST:SESSION with an optional tab or pane selector"},
                {"method":"workspace.reconnect","description":"Retry an offline import"},
                {"method":"workspace.forward","description":"Forward or stop a loopback port"},
                {"method":"workspace.clipboard","description":"Opt in to clipboard sharing for the host or a named import"},
                {"method":"workspace.imports","description":"List imported workspaces"},
                {"method":"workspace.disconnect","description":"Remove imported panes locally"},
                {"method":"workspace.stats", "description":"Inspect session rendering counters"},
                {"method":"workspace.snapshot", "description":"Read the workspace"},
                {"method":"tab.list", "description":"List tabs"},
                {"method":"tab.get", "description":"Inspect a tab"},
                {"method":"tab.focus", "description":"Focus a tab"},
                {"method":"pane.dismiss","description":"Discard the restart command in a restored pane"},
                {"method":"pane.spawn","description":"Open a shell in the active or specified tab"},
                {"method":"pane.run","description":"Launch argv in a new pane, optionally in a numbered tab"},
                {"method":"pane.pin","description":"Share a pane across tabs"},
                {"method":"pane.unpin","description":"Keep a pane in a single tab"},
                {"method":"pane.move","description":"Move a pane to a numbered tab"},
                {"method":"app.move","description":"Move an app and its pane to a numbered tab"},
                {"method":"pane.screenshot","description":"Save one visible terminal grid as a PNG"},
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
                {"method":"notification.settings","description":"Get current desktop banner settings"},
                {"method":"notification.configure","description":"Save and apply desktop banner settings"},
                {"method":"notification.list","description":"List desktop notifications, newest first"},
                {"method":"notification.dismiss","description":"Dismiss a desktop notification by id and revision"},
                {"method":"notification.invoke","description":"Invoke an action by id, revision and zero-based action index"},
                {"method":"timeline.list","description":"Read recent events, optionally filtered by pane"},
                {"method":"clipboard.list","description":"List clipboard history previews, newest first"},
                {"method":"clipboard.select","description":"Make a history entry the current clipboard"},
                {"method":"clipboard.delete","description":"Remove an entry from the clipboard history"},
                {"method":"component.ports","description":"Inspect typed inputs, outputs and retained state"},
                {"method":"component.register","description":"Declare component ports on startup"},
                {"method":"component.emit","description":"Publish state, a signal or a stream batch"},
                {"method":"component.watch","description":"Subscribe to one output and its latest state"},
                {"method":"component.connect","description":"Connect a component input or paste destination"},
                {"method":"component.disconnect","description":"Remove a component input or paste destination"},
                {"method":"component.received","description":"Animate connected inputs updated outside the port stream"},
                {"method":"component.inputs","description":"Read connected pane directories and published data"},
                {"method":"component.title","description":"Set the caption next to a component name"},
                {"method":"component.publish","description":"Publish a component value to downstream components"},
                {"method":"component.snapshot","description":"Read the workspace filtered to connected sources"},
                {"method":"component.list","description":"List available built-in components"},
                {"method":"component.scope","description":"Set the component lifetime when its data scope changes"},
                {"method":"component.get", "description":"Inspect a component pane and optionally read its rendered text"},
                {"method":"component.open", "description":"Open or reload a component beside a pane"},
                {"method":"approval.request","description":"Wait for a one-time decision in Activity"},
                {"method":"approval.respond","description":"Answer a pending approval"},
                {"method":"pane.status", "description":"Report or clear program status in a pane"},
                {"method":"pane.focus", "description":"Focus a pane"},
                {"method":"app.stage","description":"Stage text or a file for the next Ctrl+V in a specific app"},
                {"method":"app.capture","description":"Save one application window as a PNG"},
                {"method":"app.list", "description":"List graphical apps"},
                {"method":"app.get", "description":"Inspect a graphical app"},
                {"method":"app.focus", "description":"Focus a graphical app"},
                {"method":"events.subscribe", "description":"Subscribe to workspace snapshots"}
            ])),
            "snapshot.list" | "snapshot.select" | "snapshot.save" | "snapshot.restore"
            | "snapshot.duplicate" | "snapshot.delete" => self.workflow_request(request),
            "workspace.reconnect" => {
                let c = self
                    .api
                    .imports
                    .get(request.params["target"].as_str().unwrap_or_default())
                    .ok_or_else(|| RpcError::not_found("workspace"))?;
                c.reconnect().map_err(RpcError::from)?;
                Ok(json!({"reconnecting":true}))
            }
            "workspace.forward" => self.configure_forward(request).map_err(RpcError::from),
            "workspace.clipboard" => self.configure_clipboard(request),
            "workspace.imports" => Ok(self.imported_workspaces()),
            "workspace.disconnect" => self
                .disconnect_workspace(request.params["target"].as_str().unwrap_or_default())
                .map_err(RpcError::from),
            "workspace.stats" => Ok(self.frame_stats()),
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
            "pane.pin" | "pane.unpin" | "pane.move" | "app.move" | "pane.spawn" | "pane.run"
            | "pane.dismiss" | "pane.capture" | "pane.send" | "pane.wait" | "pane.close"
            | "workspace.mode" => self.control(request),
            "component.ports" | "component.register" | "component.emit" => self.api_ports(request),
            "component.connect"
            | "component.disconnect"
            | "component.received"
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
                let usage = self.api.costs.report(id.external(), &request.params)?;
                self.program_output(id, ratspace_component::ports::PROGRAM_USAGE, usage);
                Ok(json!({"reported":true}))
            }
            "notification.settings" => Ok(json!(self.inbox.settings)),
            "notification.list" | "notification.dismiss" | "notification.invoke" => {
                self.notification_request(request)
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
            "approval.respond" => self.answer(request),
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

    fn visible_app(&self, pane: PaneId) -> Option<&WlSurface> {
        if self.terminal_visible_panes.contains(&pane) {
            return None;
        }
        self.window_panes
            .iter()
            .rev()
            .find_map(|(s, id)| (*id == pane).then_some(s))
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

    pub(super) fn api_focus_target(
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
                .filter(|p| p.is_window_only())?;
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
