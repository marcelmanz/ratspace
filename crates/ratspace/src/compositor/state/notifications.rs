//! Deliver desktop and Ratspace events to the same session inbox.
use super::State;
mod local;
mod overlay;
use crate::config::NotificationConfig;
use crate::{
    api::{Request, RpcError},
    notifications::{Incoming, bus},
};
use serde_json::{Value, json};
use smithay::{
    reexports::calloop::{EventLoop, channel},
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};
use std::time::Instant;

fn app_key(id: &str) -> &str {
    let name = id.strip_suffix(".desktop").unwrap_or(id);
    name.rsplit(['.', '/']).next().unwrap_or(name)
}

impl State {
    pub(in crate::compositor) fn start_notifications(
        &mut self,
        event_loop: &EventLoop<'static, Self>,
    ) -> anyhow::Result<()> {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
            && !dirs::runtime_dir().is_some_and(|p| p.join("bus").exists())
        {
            return Ok(());
        }
        let (sender, receiver) = channel::sync_channel(64);
        self.notification_requests = Some(sender);
        event_loop
            .handle()
            .insert_source(receiver, |event, _, state| {
                match event {
                    channel::Event::Msg(bus::Request::Notify(mut message, reply)) => {
                        state.associate_notification(&mut message);
                        let id = state.inbox.notify(*message, Instant::now());
                        let _ = reply.try_send(id);
                    }
                    channel::Event::Msg(bus::Request::Close(id, reply)) => {
                        let changed = state.inbox.withdraw(id);
                        let _ = reply.try_send(changed);
                        if !changed {
                            return;
                        }
                    }
                    channel::Event::Closed => return,
                }
                state.notifications_changed();
            })
            .map_err(|error| anyhow::anyhow!("register notifications: {}", error.error))?;
        Ok(())
    }

    pub(in crate::compositor) fn activate_notifications(&mut self, tty: bool) {
        // A foreground --headless host may already hold the name. A nested
        // viewer uses the same policy and must not race its own registration.
        if !tty && self.inbox.signals.is_some() {
            return;
        }
        let Some(sender) = &self.notification_requests else {
            return;
        };
        match bus::start(sender.clone(), tty) {
            Ok(signals) => self.inbox.signals = Some(signals),
            Err(error) => eprintln!("ratspace: start notifications: {error}"),
        }
    }

    fn associate_notification(&self, message: &mut Incoming) {
        let key = app_key(if message.desktop.is_empty() {
            &message.content.app
        } else {
            &message.desktop
        });
        let mut named = None;
        let mut ambiguous = false;
        for (surface, pane) in self.window_panes.iter().rev() {
            if message.pid.is_some() && self.api.window_pid(surface) == message.pid {
                message.content.pane = Some(pane.external());
                message.content.window = Some(format!("app-{}", self.api.app_number(surface)));
                return;
            }
            if !key.is_empty()
                && with_states(surface, |states| {
                    states
                        .data_map
                        .get::<XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok())
                        .and_then(|data| {
                            data.app_id
                                .as_deref()
                                .map(|id| app_key(id).eq_ignore_ascii_case(key))
                        })
                        .unwrap_or(false)
                })
            {
                if named.is_some() {
                    ambiguous = true
                }
                named = Some((surface, *pane));
            }
        }
        if let Some(pane) = message.pid.and_then(|pid| self.pane_for_process(pid)) {
            message.content.pane = Some(pane.external());
        } else if !ambiguous && let Some((surface, pane)) = named {
            message.content.pane = Some(pane.external());
            message.content.window = Some(format!("app-{}", self.api.app_number(surface)));
        }
    }

    pub(super) fn configure_notifications(&mut self, settings: NotificationConfig) {
        self.inbox.configure(settings);
        self.notifications_changed();
    }

    pub(super) fn notifications_changed(&mut self) {
        self.refresh_notice_feeds();
        if let Some(mux) = &mut self.multiplexer {
            for pane in mux
                .panes_mut()
                .filter(|p| matches!(p.component_name(), Some("notifications" | "activity")))
            {
                pane.invalidate();
            }
        }
        if self.detached() {
            self.inbox.hide_banners();
        } else {
            if let Some(renderer) = self.terminal_renderer.as_mut()
                && let Err(e) = renderer.draw_toasts(&self.inbox, self.output_size)
            {
                eprintln!("ratspace: notification overlay: {e}");
            }
            self.request_redraw();
        }
    }

    pub(in crate::compositor) fn notification_deadline(&mut self, now: Instant) -> Option<Instant> {
        if self.inbox.deadline().is_some_and(|due| due <= now) {
            self.inbox.expire(now);
            self.notifications_changed();
        }
        self.inbox.deadline()
    }

    pub(super) fn notification_request(&mut self, request: &Request) -> Result<Value, RpcError> {
        if request.method == "notification.list" {
            return Ok(json!(self.inbox.list().collect::<Vec<_>>()));
        }
        let field = |k: &str| {
            request.params[k].as_u64().ok_or_else(|| {
                RpcError::invalid("expected numeric notification id, revision and action index")
            })
        };
        let id = u32::try_from(field("id")?)
            .map_err(|_| RpcError::invalid("invalid notification id"))?;
        let revision = field("revision")?;
        let action = if request.method == "notification.invoke" {
            Some(
                usize::try_from(field("action")?)
                    .map_err(|_| RpcError::invalid("invalid action index"))?,
            )
        } else {
            None
        };
        self.inbox
            .respond(id, revision, action)
            .map_err(RpcError::invalid)?;
        self.notifications_changed();
        Ok(json!({"ok":true}))
    }
}
