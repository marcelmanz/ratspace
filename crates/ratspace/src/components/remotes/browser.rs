//! Expand a machine or session on demand. Moving through an open branch never dials.
use super::{Remotes, Result, Value};
use crate::session::profiles::{Accent, Profile};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Tree {
    pub devices: BTreeMap<String, String>,
    pub sessions: BTreeMap<String, Vec<String>>,
    pub catalogs: BTreeMap<String, Value>,
    pub hosts: BTreeSet<String>,
    pub open: BTreeSet<String>,
    pub folded: BTreeSet<(String, String)>,
}

#[derive(PartialEq)]
pub(super) enum Item {
    Machine(bool),
    Session,
    Tab(String),
    Pane(String),
}

#[derive(PartialEq)]
pub(super) struct Row {
    pub target: String,
    pub item: Item,
    pub label: String,
    pub detail: String,
    pub prefix: String,
    pub parent: Option<usize>,
    pub expanded: bool,
    pub accent: Accent,
}

impl Row {
    pub fn host(&self) -> &str {
        self.target.split(':').next().unwrap_or_default()
    }

    fn child(&self, parent: usize, last: bool, item: Item, label: String, detail: String) -> Self {
        let mut prefix = self.prefix.clone();
        if self.parent.is_some() {
            let tail = if prefix.ends_with("└─") {
                "  "
            } else {
                "│ "
            };
            prefix.pop();
            prefix.pop();
            prefix.push_str(tail);
        }
        prefix.push_str(if last { "└─" } else { "├─" });
        Self {
            target: self.target.clone(),
            item,
            label,
            detail,
            prefix,
            parent: Some(parent),
            expanded: false,
            accent: self.accent,
        }
    }
}

pub(super) fn connection<'a>(imports: &'a Value, target: &str) -> &'a Value {
    imports
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["target"] == target)
        .unwrap_or(&Value::Null)
}

fn session_detail(c: &Value) -> String {
    let mut detail = match &c["connected"] {
        Value::Bool(true) => "online",
        Value::Bool(false) => "offline",
        _ => "session",
    }
    .to_owned();
    if c["clipboard"] == true {
        detail.push_str(" · clipboard")
    }
    for f in c["forwards"].as_array().into_iter().flatten() {
        detail.push_str(&format!(" · {}→{}", f["local"], f["remote"]));
    }
    detail
}

impl Tree {
    pub fn set_sessions(&mut self, host: &str, names: Vec<String>) {
        // Drop stale browse results, but keep live imports in the tree until disconnected.
        if let Some(previous) = self.sessions.remove(host) {
            for name in previous {
                if !names.contains(&name) {
                    self.forget(&format!("{host}:{name}"));
                }
            }
        }
        if !names.is_empty() {
            self.sessions.insert(host.into(), names);
        }
    }

    pub fn forget(&mut self, target: &str) {
        self.open.remove(target);
        self.catalogs.remove(target);
        self.folded.retain(|(t, _)| t != target);
    }

    pub fn forget_host(&mut self, host: &str) {
        self.sessions.remove(host);
        self.hosts.remove(host);
        let prefix = format!("{host}:");
        self.catalogs.retain(|t, _| !t.starts_with(&prefix));
        self.open.retain(|t| !t.starts_with(&prefix));
        self.folded.retain(|(t, _)| !t.starts_with(&prefix));
    }

    fn append_tabs(&self, rows: &mut Vec<Row>, parent: usize, link: &Value) {
        let target = rows[parent].target.clone();
        let Some(tabs) = self
            .catalogs
            .get(&target)
            .and_then(|v| v["tabs"].as_array())
        else {
            return;
        };
        for (i, t) in tabs.iter().enumerate() {
            let (Some(id), Some(panes)) = (t["id"].as_str(), t["panes"].as_array()) else {
                continue;
            };
            let linked = link["all"] == true
                || link["tabs"]
                    .as_array()
                    .is_some_and(|tabs| tabs.iter().any(|n| n == id));
            let mark = if linked { "✓ " } else { "" };
            let label = format!("{mark}Tab {}", t["number"].as_str().unwrap_or("?"));
            let count = panes.len();
            let detail = format!("{count} pane{}", if count == 1 { "" } else { "s" });
            let mut row = rows[parent].child(
                parent,
                i + 1 == tabs.len(),
                Item::Tab(id.into()),
                label,
                detail,
            );
            row.expanded = !self.folded.contains(&(target.clone(), id.into()));
            let index = rows.len();
            rows.push(row);
            if !rows[index].expanded {
                continue;
            }
            for (j, p) in panes.iter().enumerate() {
                let Some(id) = p["id"].as_str() else { continue };
                let title = p["title"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(id);
                let mark = if link["panes"][id].is_string() {
                    "✓ "
                } else {
                    ""
                };
                rows.push(rows[index].child(
                    index,
                    j + 1 == panes.len(),
                    Item::Pane(id.into()),
                    format!("{mark}{title}"),
                    p["kind"].as_str().unwrap_or_default().into(),
                ));
            }
        }
    }
}

impl Remotes {
    pub(super) fn rebuild(&mut self) {
        let mut rows = vec![];
        let mut devices = self.tree.devices.clone();
        let mut targets = BTreeSet::new();
        for c in self.imports.as_array().into_iter().flatten() {
            if let Some((host, name)) = c["target"].as_str().and_then(|s| s.split_once(':')) {
                devices.insert(
                    host.into(),
                    c["transport"].as_str().unwrap_or_default().into(),
                );
                targets.insert((host, name));
            }
        }
        for (host, names) in &self.tree.sessions {
            if host == "local" {
                devices.insert(host.clone(), "local".into());
            }
            for name in names {
                targets.insert((host.as_str(), name.as_str()));
            }
        }
        for key in self.tree.catalogs.keys() {
            if let Some((host, name)) = key.split_once(':') {
                devices.entry(host.into()).or_insert_with(|| "ssh".into());
                targets.insert((host, name));
            }
        }
        for (host, transport) in devices {
            let default = Profile::default();
            let profile = self.profiles.get(&host).unwrap_or(&default);
            let name = profile.label(if host == "local" {
                "This machine"
            } else {
                &host
            });
            let detail = if name == host || host == "local" {
                transport.to_uppercase()
            } else {
                format!("{} · {host}", transport.to_uppercase())
            };
            let root = rows.len();
            rows.push(Row {
                label: name.into(),
                target: host.clone(),
                detail,
                item: Item::Machine(transport == "p2p"),
                prefix: String::new(),
                parent: None,
                expanded: self.tree.hosts.contains(&host),
                accent: profile.color,
            });
            if !rows[root].expanded {
                continue;
            }
            let mut sessions = targets
                .range((host.as_str(), "")..)
                .take_while(|(h, _)| *h == host)
                .peekable();
            while let Some((_, name)) = sessions.next() {
                let target = format!("{host}:{name}");
                let c = connection(&self.imports, &target);
                let mut row = rows[root].child(
                    root,
                    sessions.peek().is_none(),
                    Item::Session,
                    (*name).into(),
                    session_detail(c),
                );
                row.expanded = self.tree.open.contains(&target);
                row.target = target;
                let index = rows.len();
                rows.push(row);
                if rows[index].expanded {
                    self.tree.append_tabs(&mut rows, index, c)
                }
            }
        }
        // A disappearing leaf should select its parent, never a different pane
        // that happened to slide into the same row.
        let mut current = self.rows.get(self.selected);
        let mut selected = None;
        while let Some(r) = current {
            selected = rows.iter().position(|v| {
                v.target == r.target
                    && v.item == r.item
                    && v.parent.map(|i| &rows[i].item) == r.parent.map(|i| &self.rows[i].item)
            });
            if selected.is_some() {
                break;
            }
            current = r.parent.map(|i| &self.rows[i]);
        }
        self.selected = selected.unwrap_or_default();
        self.rows = rows;
    }

    pub(super) fn expand(&mut self) -> Result<()> {
        let Some(row) = self.rows.get(self.selected) else {
            return Ok(());
        };
        let target = &row.target;
        // Restored imports only tell us about their own sessions. Enter on the
        // machine should also discover its other sessions on the first visit.
        if matches!(row.item, Item::Machine(_))
            && target != "local"
            && !self.tree.sessions.contains_key(target)
        {
            self.sessions(target.clone());
            return Ok(());
        }
        if row.expanded {
            self.select_child();
            return Ok(());
        }
        match &row.item {
            Item::Machine(_) => {
                self.tree.hosts.insert(target.clone());
            }
            Item::Session => return self.browse(target.clone()),
            Item::Tab(id) => {
                self.tree.folded.remove(&(target.clone(), id.clone()));
            }
            Item::Pane(_) => return self.import(false),
        }
        self.rebuild();
        self.select_child();
        Ok(())
    }

    pub(super) fn select_child(&mut self) {
        if self
            .rows
            .get(self.selected + 1)
            .is_some_and(|r| r.parent == Some(self.selected))
        {
            self.selected += 1;
        }
    }

    pub(super) fn collapse(&mut self) {
        let Some(row) = self.rows.get(self.selected) else {
            return;
        };
        match &row.item {
            Item::Machine(_) => {
                self.tree.hosts.remove(&row.target);
            }
            Item::Session => {
                self.tree.open.remove(&row.target);
            }
            Item::Tab(id) => {
                self.tree.folded.insert((row.target.clone(), id.clone()));
            }
            Item::Pane(_) => return,
        }
        self.rebuild();
    }

    pub(super) fn back(&mut self, escape: bool) -> bool {
        let Some(row) = self.rows.get(self.selected) else {
            return false;
        };
        if row.expanded && !escape {
            self.collapse();
        } else if let Some(parent) = row.parent {
            self.selected = parent;
            if escape {
                self.collapse();
            }
        } else if row.expanded {
            self.collapse();
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn folding_one_branch_preserves_the_other_and_removal_selects_the_parent() {
        let mut ui = Remotes::default();
        for host in ["alpha", "beta"] {
            let target = format!("{host}:work");
            ui.tree.hosts.insert(host.into());
            ui.tree.open.insert(target.clone());
            ui.tree.catalogs.insert(
                target,
                json!({"tabs":[
                    {"id":"tab-1","number":"1","panes":[{"id":"pane-1","title":"logs"}]},
                    {"id":"tab-2","number":"2","panes":[{"id":"pane-1","title":"logs"}]}
                ]}),
            );
        }
        ui.rebuild();
        assert_eq!(ui.rows.len(), 12);
        assert_eq!(ui.rows[3].prefix, "  │ └─");
        ui.selected = 2;
        ui.collapse();
        assert_eq!(ui.rows.len(), 11);
        assert_eq!(ui.rows.last().unwrap().target, "beta:work");
        ui.selected = 4;
        ui.tree.folded.clear();
        ui.rebuild();
        assert_eq!(ui.selected, 5); // Same sticky pane, still under Tab 2.
        ui.tree.catalogs.get_mut("alpha:work").unwrap()["tabs"][1]["panes"] = json!([]);
        ui.rebuild();
        assert_eq!(ui.selected, 4);
        assert_eq!(ui.rows[ui.selected].label, "Tab 2");
    }
}
