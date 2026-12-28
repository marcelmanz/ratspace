use super::{State, Workspace};
use crate::compositor::state::space::Target;
use ratatui::layout::Rect;
use ratspace_protocol::model::{Area, Pane, Tab};
use rustc_hash::FxHashMap;

impl State {
    pub(super) fn stream_metadata(&self) -> Workspace {
        static HOST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let mut meta = Workspace {
            host: HOST
                .get_or_init(|| {
                    std::fs::read_to_string("/proc/sys/kernel/hostname")
                        .unwrap_or_default()
                        .trim()
                        .into()
                })
                .clone(),
            session: String::new(),
            generation: String::new(),
            tabs: vec![],
            panes: vec![],
        };
        if let Some(lease) = &self.lease {
            meta.generation = lease
                .info
                .socket
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            meta.session = lease.info.name.to_string();
        }
        let Some(mux) = &self.multiplexer else {
            return meta;
        };
        let (cols, rows) = if self.space.visible {
            self.space.layout_size
        } else {
            self.terminal_size()
        };
        let mut places = FxHashMap::default();
        for (tab, (_, layout)) in mux
            .tab_info()
            .zip(mux.tab_arrangements(Rect::new(0, 0, cols, rows)))
        {
            for (id, r) in layout {
                places.entry(id).or_insert((
                    Area {
                        x: r.x.into(),
                        y: r.y.into(),
                        width: r.width,
                        height: r.height,
                    },
                    tab.floating.contains(&id),
                ));
            }
            let panes: Vec<_> = tab
                .panes
                .iter()
                .filter(|id| mux.pane(**id).is_some_and(|p| p.remote().is_none()))
                .map(|p| p.number())
                .collect();
            if panes.is_empty() {
                continue;
            }
            meta.tabs.push(Tab {
                id: tab.id,
                number: tab.number.into(),
                layout: tab.layout.name().into(),
                panes,
            });
        }
        for (id, pane) in mux.panes() {
            if pane.remote().is_some() {
                continue;
            }
            let (area, floating) = places.get(&id).copied().unwrap_or_default();
            let app = self.visible_app(id);
            let space = self
                .space
                .items
                .iter()
                .find(|item| match &item.target {
                    Target::Terminal(p) => *p == id,
                    Target::App(s) => Some(s) == app,
                })
                .map(|i| Area {
                    x: i.x.round() as i32,
                    y: i.y.round() as i32,
                    width: i.width,
                    height: i.height,
                });
            meta.panes.push(Pane {
                id: id.number(),
                title: app
                    .and_then(Self::surface_title)
                    .unwrap_or_else(|| pane.label.as_deref().unwrap_or(pane.title()).into()),
                graphical: app.is_some(),
                component: pane.component_name().map(str::to_string),
                pane_scoped: pane.scope() == Some(ratspace_component::workspace::Scope::Pane),
                destination: pane
                    .destination
                    .filter(|d| mux.pane(d.pane).is_some_and(|p| p.remote().is_none()))
                    .map(|d| d.pane.number()),
                sources: pane
                    .sources
                    .iter()
                    .filter(|n| mux.pane(**n).is_some_and(|p| p.remote().is_none()))
                    .map(|p| p.number())
                    .collect(),
                space,
                area,
                floating,
                approval: self
                    .api
                    .approvals
                    .iter()
                    .find(|a| a.pane == id && a.live())
                    .map(|a| (a.number, a.question.clone())),
                ports: serde_json::to_string(
                    &self.api.ports.describe(id, pane.terminal().is_some()),
                )
                .unwrap_or_default(),
                statuses: serde_json::to_string(&pane.statuses().snapshot()).unwrap_or_default(),
            });
        }
        meta
    }
}
