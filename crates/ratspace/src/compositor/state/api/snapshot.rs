//! Workspace state shared by inspection and event subscriptions.
use super::{PaneId, State, Target};
use anyhow::{Context, Result};
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};

impl super::WorkspaceApi {
    pub(super) fn session_app_names(&self) -> Vec<String> {
        let mut names: Vec<_> = self
            .apps
            .iter()
            .filter_map(|(surface, app)| {
                // Titles often contain private document names or browser tabs.
                let name = with_states(surface, |states| {
                    let data = states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()?
                        .lock()
                        .ok()?;
                    let id = data.app_id.as_deref()?.trim();
                    let id = id.strip_suffix(".desktop").unwrap_or(id);
                    Some(id.rsplit(['.', '/']).next()?.to_owned())
                })
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    let exe = std::fs::read_link(format!("/proc/{}/exe", app.pid?)).ok()?;
                    Some(exe.file_name()?.to_string_lossy().into_owned())
                })?;
                let name: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
                (!name.is_empty()).then_some(name)
            })
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }
}

impl State {
    pub(super) fn api_snapshot(&self, source: Option<&[PaneId]>) -> Result<Value> {
        self.snapshot_for(source, false)
    }

    // Never put output revisions in the general event stream. Capture samples
    // them at the component tick rate to avoid encoding an unchanged frame.
    pub(super) fn snapshot_for(&self, source: Option<&[PaneId]>, revisions: bool) -> Result<Value> {
        let mux = self
            .multiplexer
            .as_ref()
            .context("multiplexer unavailable")?;
        let active_tab = mux.active_tab_index();
        let active_pane = mux.active_pane_id();
        let info: Vec<_> = mux
            .tab_info()
            .filter(|tab| !tab.panes.is_empty() || !self.idle())
            .collect();
        let (cols, rows) = if self.space.visible {
            self.space.layout_size
        } else {
            self.terminal_size()
        };
        let arrangements = mux.tab_arrangements(ratatui::layout::Rect::new(0, 0, cols, rows));
        let mut geometry = FxHashMap::default();
        for (i, panes) in arrangements {
            for (id, rect) in panes {
                if i != active_tab && geometry.contains_key(&id) {
                    continue;
                }
                geometry.insert(
                    id,
                    json!({
                        "x": rect.x, "y": rect.y, "width": rect.width, "height": rect.height
                    }),
                );
            }
        }
        let mut space_panes = FxHashMap::default();
        let mut space_apps = FxHashMap::default();
        if self.space.visible {
            for (z, item) in self.space.items.iter().enumerate() {
                let placement = json!({
                    "x": item.x, "y": item.y, "width": item.width, "height": item.height,
                    "z": z, "selected": self.space.selected.as_ref() == Some(&item.target)
                });
                match &item.target {
                    Target::Terminal(pane) => {
                        space_panes.insert(*pane, placement);
                    }
                    Target::App(surface) => {
                        if let Some(app) = self.api.apps.get(surface) {
                            space_apps.insert(app.id, placement);
                        }
                    }
                }
            }
        }
        let mut pane_tabs = FxHashMap::default();
        for tab in &info {
            for id in &tab.panes {
                pane_tabs.entry(*id).or_insert_with(Vec::new).push(tab);
            }
        }
        let included = |pane: PaneId| source.is_none_or(|ids| ids.contains(&pane));
        let tabs: Vec<_> = info
            .iter()
            .filter(|tab| source.is_none() || tab.panes.iter().any(|id| included(*id)))
            .map(|tab| {
                json!({
                    "id": tab.id, "number": tab.number, "focused": tab.index == active_tab,
                    "layout": tab.layout.name(),
                    "panes": tab.panes.iter().filter(|id| included(**id)).map(|id| id.external()).collect::<Vec<_>>()
                })
            })
            .collect();
        let keyboard_available = self.layer_focus.is_none()
            && self.pane_mode.is_none()
            && self.space.snapshots.is_none();
        let panes: Vec<_> = mux
            .panes()
            .filter(|(pane, _)| included(*pane))
            .map(|(pane, owner)| {
                let memberships = pane_tabs.get(&pane).map(Vec::as_slice).unwrap_or_default();
                let tab = memberships.iter().find(|t| t.index == active_tab).or_else(|| memberships.first());
                let focused = pane == active_pane
                    && keyboard_available
                    && self.app_focus.is_none()
                    && (!self.space.visible || self.space.focus == Some(Target::Terminal(pane)));
                let mut value = json!({
                    "id": pane.external(), "tab": tab.map(|tab| &tab.id), "tabs":memberships.iter().map(|t|&t.id).collect::<Vec<_>>(), "pinned_all":owner.pin_all, "focused": focused,
                    "active": pane == active_pane, "pid": owner.process_id(),
                    "title":owner.label.as_deref().unwrap_or(owner.title()),"label": owner.label, "command": owner.command, "open": owner.is_open(), "component": owner.component_name(),
                    "dialog": owner.is_dialog(), "source_pane": owner.source().map(|id| id.external()),
                    "scope": owner.data_scope(),
                    "source_panes":owner.sources.iter().map(|id|id.external()).collect::<Vec<_>>(),
                    "component_ready": owner.component_frame().is_some(),
                    "floating": tab.is_some_and(|tab| tab.floating.contains(&pane)),
                    "geometry": geometry.get(&pane),
                    "space": space_panes.get(&pane)
                });
                if let Some(r)=owner.remote(){value["remote"]=json!({"target":r.key,"pane":format!("pane-{}",r.id),"connected":r.sender.is_some()});}
                if let Some(d)=owner.destination {value["destination"]=d.json();}
                value["approval"]=self.api.approvals.iter().find(|a|a.pane==pane && a.live())
                    .map_or(Value::Null,|a|json!({"request":a.number,"question":a.question}));
                if let Some((number,question))=owner.remote().and_then(|r|r.approval.as_ref()){
                    value["approval"]=json!({"request":number,"question":question});
                }
                value["statuses"] = Value::Array(owner.statuses().snapshot());
                if revisions && let Some(t)=owner.terminal(){value["revision"]=json!(t.revision);}
                value
            })
            .collect();
        let focused_app = self
            .app_focus
            .as_ref()
            .map(|focus| self.app_root_surface(focus));
        let owners: FxHashMap<_, _> = self
            .window_panes
            .iter()
            .filter_map(|(surface, pane)| Some((self.api.apps.get(surface)?.id, *pane)))
            .collect();
        // Window order tracks the last raised toplevel in each pane.
        let top: FxHashMap<_, _> = self
            .window_panes
            .iter()
            .map(|(surface, pane)| (*pane, surface))
            .collect();
        let mut apps: Vec<_> = self
            .desktop
            .elements()
            .filter_map(|window| {
                let surface = window.toplevel()?.wl_surface();
                let app = self.api.apps.get(surface)?;
                let id = app.id;
                let pane = owners.get(&id).copied();
                if source.is_some() && !pane.is_some_and(included) {
                    return None;
                }
                let (title, app_id) = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|data| data.lock().ok())
                        .map(|data| (data.title.clone(), data.app_id.clone()))
                        .unwrap_or_default()
                });
                let focused = keyboard_available && focused_app.as_ref() == Some(surface);
                let mut value=json!({
                        "id": format!("app-{id}"), "pane": pane.map(PaneId::external),
                        "hidden_by_terminal": pane.is_some_and(|id| self.terminal_visible_panes.contains(&id)),
                        "app_id": app_id, "title": title, "focused": focused, "pid": app.pid,
                        "frontmost": pane.is_some_and(|id| top.get(&id) == Some(&surface)
                            && !self.terminal_visible_panes.contains(&id)),
                        "space": space_apps.get(&id)
                    });
                if revisions{
                    value["revision"]=json!(smithay::backend::renderer::utils::with_renderer_surface_state(surface,|state|state.current_commit().distance(Some(0.into()))).flatten());
                }
                Some((id,value))
            })
            .collect();
        apps.sort_by_key(|(id, _)| *id);
        let mode = if self.idle() {
            "splash"
        } else if self.space.visible {
            "space"
        } else {
            "multiplexer"
        };
        let mut snapshot = json!({"mode": mode,"output":{
            "width":self.output_size.0,"height":self.output_size.1,"headless":self.host.headless
        }});
        if let Some(lease) = &self.lease {
            snapshot["session"] = json!(lease.info.name);
            snapshot["output"]["attached"] = json!(!self.detached());
        }
        snapshot["tabs"] = Value::Array(tabs);
        snapshot["panes"] = Value::Array(panes);
        snapshot["apps"] = Value::Array(apps.into_iter().map(|(_, value)| value).collect());
        Ok(snapshot)
    }
}
