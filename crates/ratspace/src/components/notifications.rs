//! Desktop notifications, agent requests and program reports.
mod review;
mod settings;
use super::monitor::{BLUE, GREEN, MUTED, Row, Snapshot};
use crate::terminal::status::State;
use ratspace_component::prelude::*;
pub(super) use review::{Kind, Review};
pub(super) use settings::Settings;

fn ordered_rows(
    snapshot: &Snapshot,
    scope: Scope,
    notices: Vec<crate::notifications::Notification>,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut reports = Vec::new();
    for pane in &snapshot.panes {
        if let Some(approval) = &pane.approval {
            rows.push(Row {
                key: format!("approval-{}-{}", pane.id, approval.request),
                target: pane.id.clone(),
                review: Some(Kind::Approval(approval.request)),
                label: format!("{} · Approval", snapshot.title(&pane.id)),
                value: "↵ Review".into(),
                color: Color::Rgb(229, 190, 114),
                detail: approval.question.clone(),
            });
        }
        let app = snapshot.app(pane);
        for report in &pane.statuses {
            reports.push((pane, app, report));
        }
    }
    let approvals = rows.len();
    for notice in notices {
        let linked = snapshot
            .panes
            .iter()
            .any(|pane| Some(&pane.id) == notice.pane.as_ref());
        if scope == Scope::Pane && !linked {
            continue;
        }
        let target = snapshot
            .apps
            .iter()
            .find(|app| Some(&app.id) == notice.window.as_ref())
            .map(|app| app.id.clone())
            .or_else(|| notice.pane.clone().filter(|_| linked))
            .unwrap_or_default();
        let label = if notice.summary.is_empty() {
            notice.app
        } else {
            format!("{} · {}", notice.app, notice.summary)
        };
        rows.push(Row {
            key: format!("desktop-{}-{}", notice.id, notice.revision),
            target,
            color: if notice.expired {
                MUTED
            } else {
                notice.kind.color()
            },
            label,
            detail: notice.body,
            value: if notice.expired {
                "History"
            } else if notice.actions.is_empty() {
                "↵ Read"
            } else {
                "↵ Actions"
            }
            .into(),
            review: Some(Kind::Desktop {
                id: notice.id,
                revision: notice.revision,
                actions: notice.actions,
            }),
        });
    }
    let desktop = rows.len() - approvals;
    reports.sort_by_key(|(_, _, report)| std::cmp::Reverse(report.priority()));

    let urgent = reports
        .iter()
        .take_while(|(_, _, report)| matches!(report.state, State::Blocked | State::Error))
        .count();
    for (pane, app, report) in reports {
        let color = match report.state {
            State::Blocked => Color::Rgb(229, 190, 114),
            State::Error => Color::Rgb(234, 148, 151),
            State::Working => BLUE,
            State::Done => GREEN,
            State::Idle => MUTED,
            State::Clear => continue,
        };
        let state = report.label();
        let name = report
            .app
            .as_deref()
            .or_else(|| app.and_then(|a| a.app_id.as_deref()));
        let task = report.title.as_deref().or(report.id.as_deref());
        let label = match (name, task) {
            (Some(app), Some(task)) => format!("{app} · {task}"),
            (Some(s), _) | (_, Some(s)) => s.to_owned(),
            _ => snapshot.title(&pane.id).to_owned(),
        }
        .replace(char::is_control, "");
        let mut detail = report.message.clone().unwrap_or_default();
        if scope == Scope::Workspace && label != snapshot.title(&pane.id) {
            detail = format!("{}  {detail}", snapshot.title(&pane.id));
        }
        rows.push(Row {
            review: None,
            key: format!("{}:{}", pane.id, report.id.as_deref().unwrap_or_default()),
            target: app.map_or(&pane.id, |a| &a.id).clone(),
            color,
            label,
            detail,
            value: report
                .progress
                .map_or_else(|| state.to_owned(), |p| format!("{state} {p}%")),
        });
    }
    // Put actionable items ahead of desktop history, preserving order in each group.
    rows[approvals..approvals + desktop + urgent].rotate_right(urgent);
    rows
}

pub(super) fn rows(snapshot: &Snapshot, scope: Scope) -> anyhow::Result<Vec<Row>> {
    // The host keeps receiving desktop messages even with no component open.
    let notices = workspace::call("notification.list", &serde_json::json!({}))
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let mut rows = ordered_rows(snapshot, scope, notices);
    // Keep requests and active reports above the bounded, newest-first journal.
    if let Ok(serde_json::Value::Array(entries)) =
        workspace::call("timeline.list", &serde_json::json!({}))
    {
        for event in entries {
            let Some(id) = event["pane"].as_str() else {
                continue;
            };
            if !snapshot.panes.iter().any(|pane| pane.id == id) {
                continue;
            }
            let label = event["label"].as_str().unwrap_or_default();
            let detail = event["detail"].as_str().unwrap_or_default();
            if !matches!(
                label,
                "Window opened"
                    | "Window closed"
                    | "Component opened"
                    | "Terminal opened"
                    | "Terminal closed"
                    | "Command started"
                    | "Command exited"
            ) {
                continue;
            }
            rows.push(Row {
                review: None,
                key: format!("event-{}", event["sequence"]),
                target: id.into(),
                color: MUTED,
                label: snapshot.title(id).to_owned(),
                detail: if detail.starts_with("app-") {
                    String::new()
                } else {
                    detail.into()
                },
                value: label.into(),
            });
        }
    }
    Ok(rows)
}

#[derive(serde::Deserialize)]
pub(super) struct Approval {
    request: u64,
    question: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prioritizes_attention_and_keeps_each_task_linked_to_its_owner() {
        let snapshot = serde_json::from_value(json!({
            "panes":[
                {"id":"pane-1","statuses":[{"state":"done"},{"state":"working","app":"ci","id":"build/test","progress":68}]},
                {"id":"pane-2","statuses":[{"state":"error"},{"state":"blocked","message":"Approve?"}]}
            ],
            "apps":[{"id":"app-3","pane":"pane-2","frontmost":true,"app_id":"Firefox"}]
        })).unwrap();
        let rows = ordered_rows(&snapshot, Scope::Workspace, Vec::new());
        assert_eq!(rows[0].target, "app-3");
        assert_eq!(rows[0].label, "Firefox");
        assert!(rows[0].detail.contains("Approve?"));
        assert_eq!(rows[1].value, "Error");
        assert_eq!(rows[2].value, "Working 68%");
        assert_eq!(rows[2].label, "ci · build/test");
        assert_eq!(rows[2].target, "pane-1");
        assert_eq!(rows[3].value, "Done");
    }
}
