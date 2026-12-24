//! Track deliveries per directed link, without retaining component payloads.
use crate::multiplexer::PaneId;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHasher};
use serde_json::Value;
use std::{
    hash::{BuildHasher, Hash, Hasher},
    time::{Duration, Instant},
};

const DURATION: Duration = Duration::from_millis(260);

#[derive(Default)]
struct Link {
    inputs: Option<u64>,
    snapshot: Option<u64>,
    started: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Transfers {
    links: FxHashMap<(PaneId, PaneId), Link>,
    next_frame: Option<Instant>,
}

impl Transfers {
    pub(super) fn inputs(&mut self, source: PaneId, target: PaneId, input: &Value) {
        let link = self.links.entry((source, target)).or_default();
        let fingerprint = FxBuildHasher.hash_one(input);
        if link.inputs.replace(fingerprint) != Some(fingerprint) {
            link.start(&mut self.next_frame);
        }
    }

    pub(super) fn snapshot(&mut self, sources: &[PaneId], target: PaneId, snapshot: &Value) {
        let Some(panes) = snapshot["panes"].as_array() else {
            return;
        };
        for &source in sources {
            let id = source.external();
            let Some(pane) = panes.iter().find(|pane| pane["id"] == id) else {
                continue;
            };
            // Moving, focusing or zooming a pane is not new program data.
            let mut hash = FxHasher::default();
            for key in ["pid", "command", "label", "component", "statuses"] {
                pane[key].hash(&mut hash);
            }
            for app in snapshot["apps"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|app| app["pane"] == id)
            {
                for key in ["id", "pid", "app_id", "title", "frontmost"] {
                    app[key].hash(&mut hash);
                }
            }
            let fingerprint = hash.finish();
            let link = self.links.entry((source, target)).or_default();
            if link.snapshot.replace(fingerprint) != Some(fingerprint) {
                link.start(&mut self.next_frame);
            }
        }
    }

    pub(super) fn frame_due(&mut self, now: Instant) -> bool {
        self.next_frame.take_if(|time| *time <= now).is_some()
    }

    /// Only a rendered connector requests another frame. Wake when its marker
    /// advances one cell, capped at 50 fps, then once more to clear the arrow.
    pub(super) fn step(
        &mut self,
        source: PaneId,
        target: PaneId,
        now: Instant,
        length: i64,
    ) -> Option<i64> {
        let start = self.links.get(&(source, target))?.started?;
        let elapsed = now.duration_since(start);
        if elapsed >= DURATION {
            return None;
        }
        let step = (elapsed.div_duration_f64(DURATION) * length as f64).round() as i64;
        let next = if step == length {
            start + DURATION
        } else {
            let boundary = DURATION.mul_f64((step as f64 + 0.5) / length as f64);
            start
                + boundary
                    .max(elapsed + Duration::from_millis(20))
                    .min(DURATION)
        };
        self.next_frame = Some(self.next_frame.map_or(next, |pending| pending.min(next)));
        Some(step)
    }

    pub(super) fn disconnect(&mut self, source: PaneId, target: PaneId) {
        self.links.remove(&(source, target));
    }

    pub(super) fn forget(&mut self, id: PaneId) {
        self.links
            .retain(|&(source, target), _| source != id && target != id);
    }
}

impl Link {
    fn start(&mut self, next_frame: &mut Option<Instant>) {
        // Coalesce bursts without restarting the dot halfway along the link.
        let now = Instant::now();
        if self
            .started
            .is_none_or(|start| now.duration_since(start) >= DURATION)
        {
            self.started = Some(now);
            *next_frame = Some(now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn idle_polls_and_bursts_do_not_restart_a_pulse() {
        let mut transfers = Transfers::default();
        let a = PaneId::first();
        let b = PaneId::from_external(2).unwrap();
        let data = json!({"file":"notes.md"});
        transfers.inputs(a, b, &data);
        let start = transfers.next_frame.unwrap();
        assert!(transfers.frame_due(start));
        assert_eq!(transfers.step(a, b, start, 1), Some(0));
        assert_eq!(transfers.step(b, a, start, 1), None);
        transfers.inputs(a, b, &json!({"file":"main.rs"}));
        assert!(!transfers.frame_due(start + DURATION / 4));
        assert!(transfers.frame_due(start + DURATION / 2));
        assert_eq!(transfers.step(a, b, start + DURATION / 2, 1), Some(1));
        assert!(transfers.frame_due(start + DURATION));
        assert_eq!(transfers.step(a, b, start + DURATION, 1), None);
        assert!(transfers.next_frame.is_none());
        transfers.disconnect(a, b);
        assert!(transfers.links.is_empty());
    }

    #[test]
    fn snapshot_tracks_changed_sources_independently_of_layout() {
        let a = PaneId::first();
        let b = PaneId::from_external(2).unwrap();
        let target = PaneId::from_external(3).unwrap();
        let mut transfers = Transfers::default();
        let mut snapshot = json!({"panes":[{"id":"pane-2"},{"id":"pane-1"}],"apps":[]});
        transfers.snapshot(&[a, b], target, &snapshot);
        for link in transfers.links.values_mut() {
            link.started = None;
        }
        snapshot["panes"][0]["focused"] = json!(true);
        snapshot["panes"][1]["statuses"] = json!([{"state":"done"}]);
        transfers.snapshot(&[a, b], target, &snapshot);
        assert!(transfers.links[&(a, target)].started.is_some());
        assert!(transfers.links[&(b, target)].started.is_none());
        transfers.forget(target);
        assert!(transfers.links.is_empty());
    }
}
