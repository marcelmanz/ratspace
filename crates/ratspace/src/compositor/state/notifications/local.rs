//! Feedback for deliberate desktop changes. Navigation and live data stay quiet.
use super::{State, app_key};
use crate::{
    multiplexer::{Membership, PaneId},
    notifications::{Incoming, Notification, appearance::Kind, clean},
};
use smithay::wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData};
use std::time::Instant;

impl State {
    /// Local events stay in this session even when another desktop owns the bus.
    pub(in crate::compositor::state) fn notify(
        &mut self,
        kind: Kind,
        summary: &str,
        body: impl AsRef<str>,
        pane: Option<PaneId>,
    ) {
        let window = pane
            .and_then(|id| self.focused_window_for_pane(id))
            .map(|w| format!("app-{}", self.api.app_number(&w)));
        let message = Incoming {
            content: Notification {
                app: "Ratspace".into(),
                summary: summary.into(),
                body: clean(body.as_ref(), 1024),
                kind,
                pane: pane.map(PaneId::external),
                window,
                ..Default::default()
            },
            ..Default::default()
        };
        self.inbox.notify(message, Instant::now());
        self.notifications_changed();
    }

    pub(in crate::compositor::state) fn terminal_alerts(
        &mut self,
        id: PaneId,
        alerts: Vec<String>,
    ) {
        let app = self.notification_title(id);
        for text in alerts {
            let (summary, body) = text.split_once(';').unwrap_or((&text, ""));
            let message = Incoming {
                content: Notification {
                    app: clean(&app, 80),
                    summary: clean(summary, 160),
                    body: clean(body, 1024),
                    pane: Some(id.external()),
                    ..Default::default()
                },
                ..Default::default()
            };
            self.inbox.notify(message, Instant::now());
        }
        self.notifications_changed();
    }

    fn notification_title(&self, id: PaneId) -> String {
        if let Some(window) = self.focused_window_for_pane(id)
            && let Some(name) = with_states(&window, |states| {
                let data = states
                    .data_map
                    .get::<XdgToplevelSurfaceData>()?
                    .lock()
                    .ok()?;
                data.app_id
                    .as_deref()
                    .map(app_key)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
        {
            return name;
        }
        self.multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(id))
            .map(|p| p.label.as_deref().unwrap_or(p.title()))
            .unwrap_or_default()
            .to_owned()
    }

    pub(in crate::compositor::state) fn notify_connection(
        &mut self,
        summary: &str,
        source: PaneId,
        target: PaneId,
    ) {
        let from = self.notification_title(source);
        let to = self.notification_title(target);
        self.notify(
            Kind::Message,
            summary,
            format!("{from} → {to}"),
            Some(target),
        );
    }

    pub(in crate::compositor::state) fn notify_membership(
        &mut self,
        id: PaneId,
        membership: Option<&Membership>,
    ) {
        let summary = match membership {
            Some(Membership::All) => "Pinned to all tabs".into(),
            None => "Unpinned".into(),
            Some(Membership::Tabs(tabs)) if tabs.len() == 1 => return,
            Some(Membership::Tabs(tabs)) => format!(
                "Pinned to tabs {}",
                tabs.iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        self.notify(
            Kind::Message,
            &summary,
            self.notification_title(id),
            Some(id),
        );
    }
}
