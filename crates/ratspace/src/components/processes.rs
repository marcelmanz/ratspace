//! Resolve only the source process trees, shared with the Ports component.
use super::monitor::{BLUE, GREEN, Row, Snapshot};
use ratspace_component::workspace::Scope;
use rustc_hash::FxHashSet;
use std::{collections::VecDeque, fs};

#[derive(Clone, Copy)]
pub(super) struct Owner<'a> {
    pub pane: &'a str,
    pub app: Option<&'a str>,
    pub name: Option<&'a str>,
}

/// An app's client and its workers take precedence over the launching shell.
/// In pane scope never broaden a visible app to its parent shell, even if its
/// client credentials are unavailable.
pub(super) fn roots(snapshot: &Snapshot, scope: Scope) -> Vec<(u32, Owner<'_>)> {
    let mut roots = vec![];
    for app in &snapshot.apps {
        if (scope == Scope::Workspace || app.frontmost)
            && let (Some(pid), Some(pane)) = (app.pid, app.pane.as_deref())
        {
            roots.push((
                pid,
                Owner {
                    pane,
                    app: Some(&app.id),
                    name: app.app_id.as_deref(),
                },
            ));
        }
    }
    for pane in &snapshot.panes {
        if (scope == Scope::Workspace || snapshot.app(pane).is_none())
            && let Some(pid) = pane.pid
        {
            roots.push((
                pid,
                Owner {
                    pane: &pane.id,
                    app: None,
                    name: None,
                },
            ));
        }
    }
    roots
}

/// Walk only the requested trees. A thread other than the main one can fork
/// the network worker, so consult every task's children.
pub(super) fn tree(roots: Vec<(u32, Owner<'_>)>) -> Vec<(u32, Owner<'_>)> {
    let mut pending = VecDeque::from(roots);
    let mut seen = FxHashSet::default();
    let mut result = Vec::new();
    while let Some((pid, owner)) = pending.pop_front() {
        if pid == 0 || !seen.insert(pid) {
            continue;
        }
        let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
        if let Ok(tasks) = fs::read_dir(proc.join("task")) {
            for task in tasks.flatten() {
                if let Ok(children) = fs::read_to_string(task.path().join("children")) {
                    pending.extend(
                        children
                            .split_ascii_whitespace()
                            .filter_map(|s| s.parse::<u32>().ok())
                            .map(|child| (child, owner)),
                    );
                }
            }
        }
        result.push((pid, owner));
    }
    result
}

pub(super) fn rows(snapshot: &Snapshot, scope: Scope) -> anyhow::Result<Vec<Row>> {
    let mut rows = vec![];
    for (pid, owner) in tree(roots(snapshot, scope)) {
        let Ok(status) = fs::read_to_string(format!("/proc/{pid}/status")) else {
            continue;
        };
        let field = |key: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(key))
                .unwrap_or("")
                .trim()
        };
        let kib = field("VmRSS:")
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<u64>().ok());
        let state = field("State:")
            .split_once('(')
            .map(|(_, s)| s.trim_end_matches(')'))
            .unwrap_or("unknown");
        let parent = field("PPid:");
        rows.push(Row {
            review: None,
            key: pid.to_string(),
            target: owner.app.unwrap_or(owner.pane).into(),
            color: if state == "running" { GREEN } else { BLUE },
            label: field("Name:").replace(char::is_control, ""),
            value: kib
                .map(|n| format!("{:.1} MiB", n as f64 / 1024.))
                .unwrap_or_default(),
            detail: format!(
                "PID {pid}  ← {parent}  {state}{}",
                if scope == Scope::Workspace {
                    format!("  {}", snapshot.title(owner.pane))
                } else {
                    String::new()
                }
            ),
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_own_process_once() {
        let pid = std::process::id();
        let snapshot: Snapshot = serde_json::from_value(
            json!({"panes":[{"id":"pane-1","pid":pid,"statuses":[]}],"apps":[]}),
        )
        .unwrap();
        let rows = rows(&snapshot, Scope::Pane).unwrap();
        assert_eq!(
            rows.iter().filter(|row| row.key == pid.to_string()).count(),
            1
        );
    }

    #[test]
    fn visible_app_excludes_sibling_jobs_and_hidden_windows() {
        let mut snapshot: Snapshot = serde_json::from_value(json!({
            "panes":[{"id":"pane-1","pid":10,"statuses":[]}],
            "apps":[
                {"id":"app-1","pane":"pane-1","pid":11,"frontmost":false},
                {"id":"app-2","pane":"pane-1","pid":12,"frontmost":true}
            ]
        }))
        .unwrap();
        let scoped = roots(&snapshot, Scope::Pane);
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].0, 12);
        assert_eq!(scoped[0].1.app, Some("app-2"));
        assert_eq!(roots(&snapshot, Scope::Workspace).len(), 3);
        snapshot.apps[1].pid = None;
        assert!(roots(&snapshot, Scope::Pane).is_empty());
        snapshot.apps[1].frontmost = false;
        assert_eq!(roots(&snapshot, Scope::Pane)[0].0, 10);
    }
}
