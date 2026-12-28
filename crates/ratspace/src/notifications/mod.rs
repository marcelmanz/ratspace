//! Session-local desktop notifications. Only the session's event loop mutates the inbox.
pub(crate) mod appearance;
pub(crate) mod bus;
pub(crate) mod remote;

use crate::config::NotificationConfig;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};

// About one desktop notification every two minutes over an eight-hour day.
const HISTORY: usize = 250;

pub(crate) fn clean(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_owned()
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Notification {
    pub id: u32,
    pub revision: u64,
    pub app: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    pub urgent: bool,
    #[serde(default)]
    pub kind: appearance::Kind,
    pub expired: bool,
    pub pane: Option<String>,
    pub window: Option<String>,
}

#[derive(Default)]
pub(crate) struct Incoming {
    /// Only external notifications have a D-Bus sender.
    pub sender: Option<String>,
    pub origin: Option<remote::Origin>,
    pub pid: Option<u32>,
    pub desktop: String,
    pub replaces: u32,
    pub resident: bool,
    pub transient: bool,
    pub timeout: i32,
    pub keys: Vec<String>,
    pub content: Notification,
}

/// Wire values defined by org.freedesktop.Notifications.NotificationClosed.
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(u32)]
pub(crate) enum CloseReason {
    Expired = 1,
    Dismissed = 2,
    Withdrawn = 3,
    Evicted = 4,
}

#[derive(Debug)]
pub(crate) enum Signal {
    Action { key: String, close: bool },
    Closed(CloseReason),
}

struct Entry {
    message: Incoming,
    expires: Option<Instant>,
    shown: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Inbox {
    entries: VecDeque<Entry>,
    sequence: u64,
    next_id: u32,
    pub settings: NotificationConfig,
    deadline: Option<Instant>,
    visible_count: usize,
    pub signals: Option<SyncSender<(String, u32, Signal)>>,
}

impl Inbox {
    pub fn list(&self) -> impl Iterator<Item = &Notification> {
        self.entries.iter().map(|e| &e.message.content)
    }

    pub fn new(settings: NotificationConfig) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    pub fn banners(&self) -> impl Iterator<Item = (&Notification, Instant)> {
        self.entries
            .iter()
            .filter_map(|e| Some((&e.message.content, e.shown?)))
            .take(self.visible_count)
    }

    pub fn hide_banners(&mut self) {
        for item in &mut self.entries {
            item.shown = None;
        }
        self.reschedule();
    }

    pub fn configure(&mut self, settings: NotificationConfig) {
        self.settings = settings;
        let count = if settings.enabled {
            usize::from(settings.max_visible)
        } else {
            0
        };
        for entry in self
            .entries
            .iter_mut()
            .filter(|e| e.shown.is_some())
            .skip(count)
        {
            entry.shown = None;
        }
        self.reschedule();
    }

    pub fn click(&mut self, revision: u64, dismiss: bool) {
        let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.shown.is_some() && e.message.content.revision == revision)
        else {
            return;
        };
        let item = &entry.message;
        let default = item.keys.first().is_some_and(|key| key == "default");
        if dismiss || default {
            let id = item.content.id;
            let _ = self.respond(id, revision, (!dismiss).then_some(0));
        } else {
            // A custom action such as "Delete" must never run on a banner click.
            entry.shown = None;
            self.reschedule();
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs(self.settings.timeout.into())
    }

    fn reschedule(&mut self) {
        self.visible_count = self.entries.iter().filter(|e| e.shown.is_some()).count();
        let duration = self.duration();
        self.deadline = self
            .entries
            .iter()
            .filter_map(|e| e.expires)
            .chain(self.banners().map(|(_, start)| start + duration))
            .min();
    }

    fn emit(&self, message: &Incoming, signal: Signal) -> Result<(), &'static str> {
        if let Some(origin) = &message.origin {
            return origin.respond(signal);
        }
        if let (Some(tx), Some(sender)) = (&self.signals, &message.sender) {
            tx.try_send((sender.clone(), message.content.id, signal))
                .map_err(|_| "notification service unavailable")?;
        }
        Ok(())
    }

    pub fn notify(&mut self, mut message: Incoming, now: Instant) -> u32 {
        // Only the original client can replace a live notification and its action keys.
        let id = if message.replaces != 0
            && let Some(i) = self.entries.iter().position(|e| {
                e.message.content.id == message.replaces
                    && !e.message.content.expired
                    && e.message.sender == message.sender
            }) {
            self.entries.remove(i);
            message.replaces
        } else {
            if self.entries.len() == HISTORY
                && let Some(old) = self.entries.pop_back()
                && !old.message.content.expired
            {
                let _ = self.emit(&old.message, Signal::Closed(CloseReason::Evicted));
            }
            loop {
                self.next_id = self.next_id.wrapping_add(1).max(1);
                if !self.list().any(|entry| entry.id == self.next_id) {
                    break self.next_id;
                }
            }
        };
        self.sequence += 1;
        message.content.id = id;
        message.content.revision = self.sequence;
        // A popup can disappear while its actions remain available in the center.
        let expires = match message.timeout {
            1.. => Some(now + Duration::from_millis(message.timeout as u64)),
            -1 if message.transient => Some(now + self.duration()),
            _ => None,
        };
        self.entries.push_front(Entry {
            message,
            expires,
            shown: Some(now),
        });
        self.configure(self.settings);
        id
    }

    pub fn expire(&mut self, now: Instant) {
        let duration = self.duration();
        for i in (0..self.entries.len()).rev() {
            if self.entries[i]
                .shown
                .is_some_and(|start| start + duration <= now)
            {
                self.entries[i].shown = None;
            }
            if self.entries[i].expires.is_some_and(|due| due <= now) {
                let _ = self.close(i, CloseReason::Expired);
            }
        }
        self.reschedule();
    }

    fn close(&mut self, i: usize, reason: CloseReason) -> Result<(), &'static str> {
        let entry = &self.entries[i];
        if !entry.message.content.expired {
            let result = self.emit(&entry.message, Signal::Closed(reason));
            if reason == CloseReason::Dismissed {
                result?
            }
        }
        if reason == CloseReason::Expired && !entry.message.transient {
            let entry = &mut self.entries[i];
            entry.message.content.expired = true;
            entry.message.content.actions.clear();
            entry.message.keys.clear();
            entry.expires = None;
            entry.shown = None;
        } else {
            self.entries.remove(i);
        }
        self.reschedule();
        Ok(())
    }

    pub fn withdraw(&mut self, id: u32) -> bool {
        let Some(i) = self.entries.iter().position(|e| {
            e.message.sender.is_some() && e.message.content.id == id && !e.message.content.expired
        }) else {
            return false;
        };
        self.close(i, CloseReason::Withdrawn).is_ok()
    }

    pub fn respond(
        &mut self,
        id: u32,
        revision: u64,
        action: Option<usize>,
    ) -> Result<(), &'static str> {
        let i = self
            .entries
            .iter()
            .position(|e| e.message.content.id == id && e.message.content.revision == revision)
            .ok_or("notification has changed")?;
        if let Some(index) = action {
            let message = &self.entries[i].message;
            let key = message
                .keys
                .get(index)
                .ok_or("action no longer available")?;
            // Queue both signals together. If the queue fills, retrying must
            // never send the app the same action twice.
            let close = !message.resident;
            self.emit(
                message,
                Signal::Action {
                    key: key.clone(),
                    close,
                },
            )?;
            if close {
                self.entries.remove(i);
            } else {
                self.entries[i].shown = None;
            }
            self.reschedule();
            return Ok(());
        }
        self.close(i, CloseReason::Dismissed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    impl Inbox {
        fn banner(&self) -> Option<&Notification> {
            self.banners().next().map(|(message, _)| message)
        }
    }

    fn sample(sender: &str, replaces: u32) -> Incoming {
        Incoming {
            sender: Some(sender.into()),
            replaces,
            keys: vec!["reply".into()],
            content: Notification {
                actions: vec!["Reply".into()],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn local_events_cannot_be_withdrawn_or_replaced_over_dbus() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut inbox = Inbox {
            signals: Some(tx),
            ..Default::default()
        };
        let now = Instant::now();
        let id = inbox.notify(Incoming::default(), now);
        let revision = inbox.banner().unwrap().revision;
        assert!(!inbox.withdraw(id));
        assert_ne!(inbox.notify(sample(":1", id), now), id);
        inbox.respond(id, revision, None).unwrap();
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn replacement_is_atomic_and_stale_reviews_cannot_invoke_new_actions() {
        let mut inbox = Inbox::default();
        let now = Instant::now();
        let id = inbox.notify(sample(":1", 0), now);
        let revision = inbox.banner().unwrap().revision;
        assert_ne!(inbox.notify(sample(":2", id), now), id);
        assert_eq!(inbox.notify(sample(":1", id), now), id);
        assert_eq!(inbox.list().count(), 2);
        assert!(inbox.respond(id, revision, Some(0)).is_err());
        assert!(inbox.respond(id, revision, None).is_err());
        assert!(
            inbox
                .respond(id, inbox.banner().unwrap().revision, Some(5))
                .is_err()
        );
    }

    #[test]
    fn only_a_default_action_is_safe_on_a_banner_click() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut inbox = Inbox {
            signals: Some(tx),
            ..Default::default()
        };
        let now = Instant::now();
        let id = inbox.notify(sample(":1", 0), now);
        inbox.click(inbox.banner().unwrap().revision, false);
        assert!(rx.try_recv().is_err());
        assert!(inbox.banner().is_none());
        let mut update = sample(":1", id);
        update.keys[0] = "default".into();
        update.resident = true;
        inbox.notify(update, now);
        inbox.click(inbox.banner().unwrap().revision, false);
        assert!(
            matches!(rx.try_recv().unwrap().2, Signal::Action { key, close: false } if key == "default")
        );
        assert_eq!(inbox.list().count(), 1);
        assert!(inbox.withdraw(id));
        assert!(matches!(
            rx.try_recv().unwrap().2,
            Signal::Closed(CloseReason::Withdrawn)
        ));
    }

    #[test]
    fn an_action_and_its_dismissal_share_one_queue_slot() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut inbox = Inbox {
            signals: Some(tx),
            ..Default::default()
        };
        let now = Instant::now();
        for n in 1..=2 {
            let id = inbox.notify(sample(":1", 0), now);
            let revision = inbox.banner().unwrap().revision;
            if n == 2 {
                assert!(inbox.respond(id, revision, Some(0)).is_err());
                assert_eq!(inbox.banner().unwrap().id, id);
                assert!(matches!(
                    rx.try_recv().unwrap().2,
                    Signal::Action { close: true, .. }
                ));
            }
            inbox.respond(id, revision, Some(0)).unwrap();
            assert_eq!(inbox.list().count(), 0);
        }
    }

    #[test]
    fn visibility_limits_banners_without_removing_history() {
        let now = Instant::now();
        let mut inbox = Inbox::new(NotificationConfig {
            max_visible: 2,
            timeout: 2,
            ..Default::default()
        });
        for i in 0..3 {
            inbox.notify(sample(":1", 0), now + Duration::from_secs(i));
        }
        let visible = |inbox: &Inbox| inbox.banners().map(|(n, _)| n.id).collect::<Vec<_>>();
        assert_eq!(visible(&inbox), [3, 2]);
        inbox.expire(now + Duration::from_secs(3));
        assert_eq!(visible(&inbox), [3]);
        inbox.configure(NotificationConfig {
            enabled: false,
            ..Default::default()
        });
        inbox.notify(sample(":1", 0), now + Duration::from_secs(4));
        inbox.configure(Default::default());
        assert_eq!(inbox.deadline(), None);
        assert!(visible(&inbox).is_empty());
        assert_eq!(inbox.list().count(), 4);
    }

    #[test]
    fn clicking_a_lower_banner_only_dismisses_that_message() {
        let mut inbox = Inbox::default();
        for _ in 0..3 {
            inbox.notify(sample(":1", 0), Instant::now());
        }
        let revision = inbox.banners().nth(1).unwrap().0.revision;
        inbox.click(revision, true);
        assert_eq!(
            inbox.banners().map(|(m, _)| m.id).collect::<Vec<_>>(),
            [3, 1]
        );
    }

    #[test]
    fn a_full_inbox_only_evicts_the_oldest_on_a_new_message() {
        let (tx, rx) = mpsc::sync_channel(2);
        let mut inbox = Inbox {
            signals: Some(tx),
            ..Default::default()
        };
        let now = Instant::now();
        let mut ids = Vec::new();
        for _ in 0..HISTORY {
            ids.push(inbox.notify(sample(":1", 0), now));
        }

        // An update brings the oldest message to the front, freeing no slots.
        assert_eq!(inbox.notify(sample(":1", ids[0]), now), ids[0]);
        assert!(rx.try_recv().is_err());
        let new = inbox.notify(sample(":1", 0), now);
        let (sender, id, reason) = rx.try_recv().unwrap();
        assert_eq!(sender, ":1");
        assert_eq!(id, ids[1]);
        assert!(matches!(reason, Signal::Closed(CloseReason::Evicted)));
        assert!(rx.try_recv().is_err());
        let expected = [new, ids[0]]
            .into_iter()
            .chain(ids[2..].iter().rev().copied());
        assert!(inbox.list().map(|message| message.id).eq(expected));
    }

    #[test]
    fn bounded_history_expires_transient_messages_and_leaves_no_timer() {
        let mut inbox = Inbox::default();
        let now = Instant::now();
        for _ in 0..HISTORY + 1 {
            inbox.notify(sample(":1", 0), now);
        }
        assert_eq!(inbox.list().count(), HISTORY);
        assert!(!inbox.withdraw(1));
        let mut transient = sample(":1", 0);
        transient.transient = true;
        transient.timeout = -1;
        let id = inbox.notify(transient, now);
        inbox.expire(now + inbox.duration());
        assert!(inbox.banner().is_none());
        assert_eq!(inbox.deadline(), None);
        assert!(inbox.list().all(|n| n.id != id));
        assert_eq!(inbox.list().count(), HISTORY - 1);
    }
}
