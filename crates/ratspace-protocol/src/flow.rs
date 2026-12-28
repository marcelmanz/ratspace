//! Limit outstanding frames independently per pane and across a connection.
//! When credit runs out the producer keeps its current state, not stale frames.
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Window {
    pending: BTreeMap<u64, usize>,
    bytes: usize,
}

impl Window {
    pub fn available(&self, id: u64) -> bool {
        self.bytes < crate::MAX_FRAME && self.pending.len() < 128 && !self.pending.contains_key(&id)
    }

    pub fn reserve(&mut self, id: u64, bytes: usize) -> bool {
        if !self.available(id) || bytes > crate::MAX_FRAME - self.bytes {
            return false;
        }
        self.pending.insert(id, bytes);
        self.bytes += bytes;
        true
    }

    pub fn acknowledge(&mut self, id: u64) -> bool {
        let Some(n) = self.pending.remove(&id) else {
            return false;
        };
        self.bytes -= n;
        true
    }
}

#[test]
fn slow_pane_cannot_consume_another_panes_credit() {
    let mut w = Window::default();
    assert!(w.reserve(1, 800));
    assert!(!w.reserve(1, 800));
    assert!(w.reserve(2, 500));
    assert!(w.acknowledge(2));
    assert!(!w.acknowledge(2));
    assert!(!w.available(1));
    assert!(!w.reserve(2, crate::MAX_FRAME));
    assert!(w.reserve(2, crate::MAX_FRAME - 800));
    assert!(!w.available(3));
    assert!(w.acknowledge(2));
    assert!(w.available(3));
}
