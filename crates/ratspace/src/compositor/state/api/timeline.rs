//! A small in-memory journal. No screen contents, input or command arguments.
use super::{PaneId, WorkspaceApi};
use serde_json::{Value, json};
use std::{collections::VecDeque, time::SystemTime};

#[derive(Default)]
pub(super) struct Timeline {
    sequence: u64,
    entries: VecDeque<Value>,
}

impl WorkspaceApi {
    pub(in crate::compositor::state) fn record(&mut self, pane: PaneId, label: &str, detail: &str) {
        let log = &mut self.timeline;
        log.sequence += 1;
        if log.entries.len() == 256 {
            log.entries.pop_front();
        }
        let clean = |s: &str| {
            s.chars()
                .filter(|c| !c.is_control())
                .take(160)
                .collect::<String>()
        };
        log.entries.push_back(json!({
            "sequence":log.sequence,"pane":pane.external(),
            "time":SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs(),
            "label":clean(label),"detail":clean(detail),
        }));
    }
}

impl Timeline {
    pub(super) fn list(&self, pane: Option<&str>) -> Value {
        Value::Array(
            self.entries
                .iter()
                .rev()
                .filter(|e| pane.is_none_or(|id| e["pane"] == id))
                .cloned()
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_and_scoped() {
        let mut api = WorkspaceApi::default();
        for n in 0..300 {
            api.record(PaneId::from_external(1 + n % 2).unwrap(), "event", "a\nb");
        }
        let list = api.timeline.list(Some("pane-2"));
        assert_eq!(list.as_array().unwrap().len(), 128);
        assert_eq!(list[0]["sequence"], 300);
        assert_eq!(list[0]["detail"], "ab");
    }
}
