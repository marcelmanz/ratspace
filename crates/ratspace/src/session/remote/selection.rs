//! A pane follows its ID across host tabs. A tab follows its current membership.
//! Never match a tab by its display number after the initial selection.
use anyhow::{Context, Result, ensure};
use ratspace_client::model::{Tab, Workspace};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};

pub(crate) enum Pick {
    Workspace,
    Tab(String),
    Pane(u64),
}

impl Pick {
    pub fn parse(params: &Value, meta: &Workspace) -> Result<Self> {
        if let Some(expected) = params.get("generation") {
            ensure!(
                expected.as_str() == Some(meta.generation.as_str()),
                "Session changed. Browse it again"
            );
        }
        let selector = |key: &str| {
            params
                .get(key)
                .map(|s| s.as_str().context("expected a string selector"))
                .transpose()
        };
        match (selector("tab")?, selector("pane")?) {
            (None, None) => Ok(Self::Workspace),
            (Some(id), None) => {
                let t = meta
                    .tabs
                    .iter()
                    .find(|t| t.id == id || t.number == id)
                    .context("Remote tab not found")?;
                Ok(Self::Tab(t.id.clone()))
            }
            (None, Some(id)) => {
                let n = id.strip_prefix("pane-").unwrap_or(id).parse::<u64>()?;
                ensure!(
                    meta.panes.iter().any(|p| p.id == n)
                        && meta.tabs.iter().any(|t| t.panes.contains(&n)),
                    "Remote pane not found"
                );
                Ok(Self::Pane(n))
            }
            _ => anyhow::bail!("Choose a tab or a pane"),
        }
    }
}

#[derive(Default, Clone, PartialEq)]
pub(crate) struct Selection {
    pub all: bool,
    pub tabs: FxHashSet<String>,
    pub panes: FxHashSet<u64>,
    pub removed: FxHashSet<u64>,
}

impl Selection {
    pub fn add(&mut self, pick: &Pick, meta: &Workspace) {
        match pick {
            Pick::Workspace => {
                self.all = true;
                self.tabs.clear();
                self.removed.clear();
            }
            Pick::Tab(id) => {
                if !self.all {
                    self.tabs.insert(id.clone());
                }
                if let Some(t) = meta.tabs.iter().find(|t| &t.id == id) {
                    for n in &t.panes {
                        self.removed.remove(n);
                    }
                }
            }
            Pick::Pane(n) => {
                if !meta
                    .tabs
                    .iter()
                    .any(|t| self.whole_tab(t) && t.panes.contains(n))
                {
                    self.panes.insert(*n);
                }
                self.removed.remove(n);
            }
        }
    }

    pub fn whole_tab(&self, tab: &Tab) -> bool {
        self.all || self.tabs.contains(&tab.id)
    }

    pub fn includes(&self, tab: &Tab, id: u64) -> bool {
        !self.removed.contains(&id) && (self.whole_tab(tab) || self.panes.contains(&id))
    }
}

/// Do not send cell data, port state or approval contents to the picker.
pub(crate) fn catalog(meta: &Workspace) -> Value {
    let by_id: FxHashMap<_, _> = meta.panes.iter().map(|p| (p.id, p)).collect();
    let tabs: Vec<_> = meta
        .tabs
        .iter()
        .map(|tab| {
            let panes: Vec<_> = tab
                .panes
                .iter()
                .filter_map(|n| {
                    let pane = by_id.get(n)?;
                    let kind = if pane.graphical {
                        "app"
                    } else if pane.component.is_some() {
                        "component"
                    } else {
                        "terminal"
                    };
                    let title: String = pane
                        .title
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(128)
                        .collect();
                    Some(json!({"id":format!("pane-{n}"),"title":title,"kind":kind}))
                })
                .collect();
            json!({"id":tab.id,"number":tab.number,"layout":tab.layout,"panes":panes})
        })
        .collect();
    json!({"host":meta.host,"session":meta.session,"generation":meta.generation,"tabs":tabs})
}
