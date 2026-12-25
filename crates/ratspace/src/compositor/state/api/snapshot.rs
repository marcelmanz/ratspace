//! Workspace state shared by inspection and event subscriptions.
use super::{PaneId, State, Target};
use anyhow::{Context, Result};
use rustc_hash::FxHashMap;
use serde_json::{Value, json};
use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};

impl State {
    pub(super) fn api_snapshot(&self, source: Option<&[PaneId]>) -> Result<Value> {
        let mux = self
            .multiplexer
            .as_ref()
            .context("multiplexer unavailable")?;
        let active_tab = mux.active_tab_index();
        let active_pane = mux.active_pane_id();
        let info: Vec<_> = mux.tab_info().filter(|tab| !tab.panes.is_empty()).collect();
        let (cols, rows) = if self.space.visible {
            self.space.layout_size
        } else {
            self.terminal_size()
        };
        let arrangements = mux.space_tabs(ratatui::layout::Rect::new(0, 0, cols, rows));
        let mut geometry = FxHashMap::default();
        for (_, panes) in arrangements {
            for (id, rect) in panes {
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
        let pane_tabs: FxHashMap<_, _> = info
            .iter()
            .flat_map(|tab| tab.panes.iter().map(move |pane| (*pane, tab)))
            .collect();
        let included = |pane: PaneId| source.is_none_or(|ids| ids.contains(&pane));
        let tabs: Vec<_> = info
            .iter()
            .filter(|tab| tab.panes.iter().any(|id| included(*id)))
            .map(|tab| {
                json!({
                    "id": tab.id, "number": tab.number, "focused": tab.index == active_tab,
                    "layout": tab.layout.name(),
                    "panes": tab.panes.iter().filter(|id| included(**id)).map(|id| id.external()).collect::<Vec<_>>()
                })
            })
            .collect();
        let keyboard_available = self.layer_focus.is_none() && self.pane_mode.is_none();
        let panes: Vec<_> = mux
            .panes()
            .filter(|(pane, _)| included(*pane))
            .map(|(pane, owner)| {
                let tab = pane_tabs.get(&pane);
                let records = owner
                    .statuses()
                    .records()
                    .map(|(report, inherited_app)| {
                        let mut record = json!(report);
                        if let Some(app) = inherited_app {
                            record["app"] = json!(app);
                        }
                        record
                    })
                    .collect();
                let focused = pane == active_pane
                    && keyboard_available
                    && self.app_focus.is_none()
                    && (!self.space.visible || self.space.focus == Some(Target::Terminal(pane)));
                let mut value = json!({
                    "id": pane.external(), "tab": tab.map(|tab| &tab.id), "focused": focused,
                    "active": pane == active_pane, "pid": owner.process_id(),
                    "label": owner.label, "command": owner.command, "open": owner.is_open(), "component": owner.component_name(),
                    "dialog": owner.is_dialog(), "source_pane": owner.source().map(|id| id.external()),
                    "scope": owner.scope(),
                    "source_panes":owner.sources.iter().map(|id|id.external()).collect::<Vec<_>>(),
                    "component_ready": owner.component_frame().is_some(),
                    "floating": tab.is_some_and(|tab| tab.floating.contains(&pane)),
                    "geometry": geometry.get(&pane),
                    "space": space_panes.get(&pane)
                });
                value["statuses"] = Value::Array(records);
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
                Some((
                    id,
                    json!({
                        "id": format!("app-{id}"), "pane": pane.map(PaneId::external),
                        "hidden_by_terminal": pane.is_some_and(|id| self.terminal_visible_panes.contains(&id)),
                        "app_id": app_id, "title": title, "focused": focused, "pid": app.pid,
                        "frontmost": pane.is_some_and(|id| top.get(&id) == Some(&surface)
                            && !self.terminal_visible_panes.contains(&id)),
                        "space": space_apps.get(&id)
                    }),
                ))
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
        if let Some(session) = &self.api.session {
            snapshot["session"] = json!(session.name);
            snapshot["output"]["attached"] = json!(!self.detached());
        }
        snapshot["tabs"] = Value::Array(tabs);
        snapshot["panes"] = Value::Array(panes);
        snapshot["apps"] = Value::Array(apps.into_iter().map(|(_, value)| value).collect());
        Ok(snapshot)
    }
}
