//! Mirror public content only. D-Bus destinations and action keys never leave
//! the owning session. A bridge can respond only to a revision it received.
use super::{CloseReason, Inbox, Incoming, Notification, Signal, clean};
use ratspace_client::Sender;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Notice {
    #[serde(flatten)]
    pub content: Notification,
    default_action: bool,
    resident: bool,
    pub withdrawn: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Response {
    id: u32,
    revision: u64,
    action: Option<usize>,
}

pub(crate) struct Origin {
    epoch: u64,
    id: u32,
    revision: u64,
    sender: Option<Sender>,
}

impl Origin {
    pub(super) fn respond(&self, signal: Signal) -> Result<(), &'static str> {
        let action = match signal {
            Signal::Action { key, .. } if key == "default" => Some(0),
            Signal::Action { key, .. } => {
                Some(key.parse().map_err(|_| "invalid notification action")?)
            }
            Signal::Closed(CloseReason::Dismissed) => None,
            _ => return Ok(()),
        };
        let response = Response {
            id: self.id,
            revision: self.revision,
            action,
        };
        self.sender
            .as_ref()
            .ok_or("remote session disconnected")?
            .send(ratspace_protocol::Kind::Notice, 0, &response)
            .map_err(|_| "remote notification service unavailable")
    }
}

/// A cursor per viewer. A full stream queue leaves the cursor dirty for retry.
/// Neither PTY output nor frame rendering scans the inbox.
pub(crate) struct Feed {
    since: u64,
    sent: FxHashMap<u32, (u64, bool)>,
    pub dirty: bool,
}

impl Feed {
    pub fn new(inbox: &Inbox) -> Self {
        Self {
            since: inbox.sequence,
            sent: FxHashMap::default(),
            dirty: false,
        }
    }

    pub fn flush(&mut self, inbox: &Inbox, mut send: impl FnMut(Notice) -> bool) {
        let mut removed = self.sent.clone();
        for entry in inbox.entries.iter().rev() {
            let item = &entry.message;
            let n = &item.content;
            if item.origin.is_some() || n.revision <= self.since {
                continue;
            }
            removed.remove(&n.id);
            let stamp = (n.revision, n.expired);
            if self.sent.get(&n.id) == Some(&stamp) {
                continue;
            }
            if !send(Notice {
                content: n.clone(),
                resident: item.resident,
                default_action: item.keys.first().is_some_and(|k| k == "default"),
                withdrawn: false,
            }) {
                return;
            }
            self.sent.insert(n.id, stamp);
        }
        for (id, (revision, _)) in removed {
            if !send(Notice {
                content: Notification {
                    id,
                    revision,
                    ..Default::default()
                },
                withdrawn: true,
                ..Default::default()
            }) {
                return;
            }
            self.sent.remove(&id);
        }
        self.dirty = false;
    }

    pub fn respond(&self, inbox: &mut Inbox, response: Response) -> bool {
        self.sent.get(&response.id) == Some(&(response.revision, false))
            && inbox
                .respond(response.id, response.revision, response.action)
                .is_ok()
    }
}

impl Inbox {
    pub fn mirror(
        &mut self,
        epoch: u64,
        sender: &Sender,
        key: &str,
        pane: Option<String>,
        notice: Notice,
    ) -> bool {
        let n = notice.content;
        let old = self.entries.iter().position(|e| {
            e.message
                .origin
                .as_ref()
                .is_some_and(|o| o.epoch == epoch && o.id == n.id && o.sender.is_some())
        });
        if notice.withdrawn || n.expired {
            let Some(i) = old else { return false };
            if self.entries[i].message.origin.as_ref().unwrap().revision != n.revision {
                return false;
            }
            let reason = if notice.withdrawn {
                CloseReason::Withdrawn
            } else {
                CloseReason::Expired
            };
            return self.close(i, reason).is_ok();
        }
        let replaces = old.map_or(0, |i| self.entries[i].message.content.id);
        let actions: Vec<_> = n.actions.iter().take(16).map(|a| clean(a, 64)).collect();
        let keys = (0..actions.len())
            .map(|i| {
                if i == 0 && notice.default_action {
                    "default".to_owned()
                } else {
                    i.to_string()
                }
            })
            .collect();
        self.notify(
            Incoming {
                content: Notification {
                    app: format!("{} · {key}", clean(&n.app, 80)),
                    summary: clean(&n.summary, 160),
                    body: clean(&n.body, 1024),
                    kind: n.kind,
                    urgent: n.urgent,
                    pane,
                    actions,
                    ..Default::default()
                },
                origin: Some(Origin {
                    epoch,
                    id: n.id,
                    revision: n.revision,
                    sender: Some(sender.clone()),
                }),
                resident: notice.resident,
                keys,
                replaces,
                ..Default::default()
            },
            Instant::now(),
        );
        true
    }

    /// Keep history readable, but don't leave live actions tied to a dead connection.
    pub fn retire(&mut self, epoch: u64, pane: Option<&str>) -> bool {
        let mut changed = false;
        for entry in &mut self.entries {
            let msg = &mut entry.message;
            if msg
                .origin
                .as_ref()
                .is_some_and(|o| o.epoch == epoch && o.sender.is_some())
                && pane.is_none_or(|p| msg.content.pane.as_deref() == Some(p))
            {
                msg.origin.as_mut().unwrap().sender = None;
                msg.keys.clear();
                msg.content.expired = true;
                msg.content.actions.clear();
                entry.shown = None;
                changed = true;
            }
        }
        if changed {
            self.reschedule();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backpressure_retries_unsent_notices_without_replaying_history() {
        let mut inbox = Inbox::default();
        let now = Instant::now();
        inbox.notify(Incoming::default(), now);
        let mut feed = Feed::new(&inbox);
        let one = inbox.notify(Incoming::default(), now);
        let two = inbox.notify(Incoming::default(), now);
        feed.dirty = true;
        feed.flush(&inbox, |n| n.content.id == one);
        assert!(feed.dirty);
        let mut sent = vec![];
        feed.flush(&inbox, |n| {
            sent.push(n.content.id);
            true
        });
        assert_eq!(sent, [two]);
        assert!(!feed.dirty);
    }
}
