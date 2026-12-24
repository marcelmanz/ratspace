//! Coalesce workspace changes for connected subscribers.
use super::{Request, Response, State, Subscriber, WorkspaceApi};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

impl State {
    pub(super) fn api_subscribe(&mut self, request: Request, subscriber: Subscriber) -> Response {
        self.api.prune();
        if self.api.subscribers.len() >= 8 {
            return Response::error(request.id, -32000, "too many event subscribers");
        }
        let snapshot = match self.api_snapshot(None) {
            Ok(snapshot) => snapshot,
            Err(error) => return Response::error(request.id, -32000, error.to_string()),
        };
        // Flush pending changes to existing subscribers before establishing the new baseline.
        self.api.publish(snapshot);
        self.api.subscribers.push(subscriber);
        Response::success(
            request.id,
            json!({
                "sequence": self.api.sequence, "workspace": self.api.snapshot
            }),
        )
    }

    /// Return the end of the coalescing window so the final change is delivered
    /// even if no more events arrive. Idle subscribers need no recurring timer.
    pub(in crate::compositor) fn publish_api_events(&mut self) -> Option<Instant> {
        if self.api.subscribers.is_empty() {
            return None;
        }
        if let Some(last) = self.api.last_check {
            let due = last + Duration::from_millis(50);
            if Instant::now() < due {
                return Some(due);
            }
        }
        self.api.prune();
        if !self.api.subscribers.is_empty()
            && let Ok(snapshot) = self.api_snapshot(None)
        {
            self.api.publish(snapshot);
            if self.api.subscribers.is_empty() {
                self.api.snapshot = None;
            }
        }
        None
    }
}

impl WorkspaceApi {
    fn prune(&mut self) {
        self.subscribers
            .retain(|subscriber| subscriber.alive.strong_count() > 0);
        if self.subscribers.is_empty() {
            self.snapshot = None;
        }
    }

    fn publish(&mut self, snapshot: Value) {
        self.last_check = Some(Instant::now());
        if let Some(previous) = &self.snapshot {
            if previous == &snapshot {
                return;
            }
            let changes = workspace_changes(previous, &snapshot);
            self.sequence += 1;
            let event = Arc::new(json!({"jsonrpc": "2.0", "method": "event", "params": {
                "sequence": self.sequence, "type": "workspace.changed", "changes": changes, "workspace": snapshot
            }}));
            self.subscribers
                .retain(|subscriber| subscriber.events.try_send(event.clone()).is_ok());
        }
        self.snapshot = Some(snapshot);
    }
}

fn workspace_changes(previous: &Value, current: &Value) -> Vec<Value> {
    let mut changes = Vec::new();
    if previous["output"] != current["output"] {
        changes.push(json!({"kind":"workspace","change":"updated","fields":["output"]}));
    }
    if previous["mode"] != current["mode"] {
        changes.push(json!({"kind": "workspace", "change": "updated", "fields": ["mode"]}));
    }
    for (key, kind) in [("tabs", "tab"), ("panes", "pane"), ("apps", "app")] {
        if previous[key] == current[key] {
            continue;
        }
        let old = previous[key]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let new = current[key]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let old_by_id: rustc_hash::FxHashMap<_, _> = old
            .iter()
            .filter_map(|item| Some((item["id"].as_str()?, item)))
            .collect();
        let new_by_id: rustc_hash::FxHashMap<_, _> = new
            .iter()
            .filter_map(|item| Some((item["id"].as_str()?, item)))
            .collect();
        for item in old {
            if let Some(id) = item["id"].as_str()
                && !new_by_id.contains_key(id)
            {
                changes.push(json!({"kind": kind, "id": id, "change": "removed"}));
            }
        }
        for item in new {
            let Some(id) = item["id"].as_str() else {
                continue;
            };
            if let Some(old_item) = old_by_id.get(id) {
                let fields: Vec<_> = item
                    .as_object()
                    .into_iter()
                    .flat_map(|object| object.iter())
                    .filter_map(|(key, value)| (old_item.get(key) != Some(value)).then_some(key))
                    .collect();
                if !fields.is_empty() {
                    changes.push(
                        json!({"kind": kind, "id": id, "change": "updated", "fields": fields}),
                    );
                }
            } else {
                changes.push(json!({"kind": kind, "id": id, "change": "added"}));
            }
        }
    }
    changes
}
