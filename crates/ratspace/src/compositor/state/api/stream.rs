//! A subscriber has its own visibility and flow-control window. Nothing is
//! sampled when no remote or TUI viewer is connected.
mod input;
mod metadata;
use super::{PaneId, Request, State};
use crate::api::server::stream::{Command, Message, Sample};
use ratatui::{buffer::Buffer, layout::Rect, style::Modifier};
use ratspace_protocol::{Subscription, flow::Window, model::Workspace};
use rustc_hash::FxHashMap;
use std::{
    sync::mpsc::SyncSender,
    time::{Duration, Instant},
};

pub(super) struct Peer {
    id: u64,
    pub(super) tx: SyncSender<Sample>,
    pub(super) clipboard: bool,
    caps: u32,
    meta: Option<Workspace>,
    check: Instant,
    draw: Instant,
    window: Window,
    view: Subscription,
    focus: Option<u64>,
    viewports: FxHashMap<u64, (u16, u16)>,
    notices: crate::notifications::remote::Feed,
    replies: std::collections::VecDeque<ratspace_protocol::model::ComponentReply>,
    seen: FxHashMap<u64, Stamp>,
    pictures: FxHashMap<u64, Instant>,
    next_picture: Instant,
    divisor: u16,
}

#[derive(PartialEq, Eq)]
enum Stamp {
    Grid(u64, usize, u16, u16),
    App(u64, Option<usize>),
}

impl State {
    pub(in crate::compositor::state) fn has_stream_viewers(&self) -> bool {
        !self.api.peers.is_empty()
    }

    pub(in crate::compositor::state) fn peer_focus(&self, id: PaneId) -> bool {
        self.api
            .peers
            .iter()
            .any(|peer| peer.focus == Some(id.number()))
    }

    pub(in crate::compositor::state) fn refresh_notice_feeds(&mut self) {
        for peer in &mut self.api.peers {
            peer.notices.dirty = true;
            // Publish new panes before their first notification.
            peer.check = Instant::now();
        }
    }

    pub(in crate::compositor::state) fn viewer_left_inbox(&mut self) {
        // Keep a live D-Bus connection while remote viewers still need it.
        self.api.stream_inbox = !self.api.peers.is_empty();
        if !self.api.stream_inbox {
            self.inbox.signals = None;
        }
    }

    pub(super) fn stream_command(&mut self, cmd: Command) {
        let now = Instant::now();
        match cmd.message {
            Message::Open(tx, caps) => self.api.peers.push(Peer {
                id: cmd.id,
                clipboard: false,
                tx,
                caps,
                meta: None,
                check: now,
                draw: now,
                window: Window::default(),
                focus: None,
                viewports: FxHashMap::default(),
                notices: crate::notifications::remote::Feed::new(&self.inbox),
                replies: Default::default(),
                view: Subscription {
                    panes: vec![],
                    max_width: 0,
                    max_height: 0,
                },
                seen: FxHashMap::default(),
                pictures: FxHashMap::default(),
                next_picture: now,
                divisor: 1,
            }),
            Message::End => {
                self.api.peers.retain(|p| p.id != cmd.id);
                self.api.ports.remove_peer(cmd.id);
                if self.api.peers.is_empty() && self.api.stream_inbox {
                    self.api.stream_inbox = false;
                    if self.detached() {
                        self.inbox.signals = None;
                    }
                }
            }
            message => {
                // Browsing the catalog alone must not claim a notification name.
                if matches!(message, Message::Subscribe(_) | Message::Watch(..))
                    && self.detached()
                    && self.inbox.signals.is_none()
                {
                    self.activate_notifications(false);
                    self.api.stream_inbox = true;
                }
                let Some(peer) = self.api.peers.iter_mut().find(|p| p.id == cmd.id) else {
                    if let Some(done) = cmd.done {
                        let _ = done.send(());
                    }
                    return;
                };
                match message {
                    Message::Component(n, request)
                        if peer.caps & ratspace_protocol::COMPONENTS != 0
                            && peer.caps & ratspace_protocol::INPUT != 0
                            && peer.replies.len() < 16 =>
                    {
                        peer.check = now;
                        if let Some(reply) = self.serve_component(n, request)
                            && let Some(p) = self.api.peers.iter_mut().find(|p| p.id == cmd.id)
                        {
                            if let Ok(opened) = &reply.result {
                                p.seen.remove(&opened.id);
                            }
                            p.replies.push_back(reply);
                        }
                    }
                    Message::Notice(response) if peer.caps & ratspace_protocol::INPUT != 0 => {
                        if peer.notices.respond(&mut self.inbox, response) {
                            self.notifications_changed();
                        }
                    }
                    Message::Clipboard(serde_json::Value::Bool(on)) => peer.clipboard = on,
                    Message::Clipboard(serde_json::Value::String(text))
                        if peer.clipboard && self.api.share_clipboard =>
                    {
                        self.accept_clipboard(text)
                    }
                    Message::Watch(n, names) if peer.caps & ratspace_protocol::PORTS != 0 => {
                        if let (Some(mux), Some(id)) = (&self.multiplexer, PaneId::from_external(n))
                        {
                            self.api
                                .ports
                                .watch_remote(cmd.id, id, names, &peer.tx, mux);
                        }
                    }
                    Message::Deliver(n, value) if peer.caps & ratspace_protocol::PORTS != 0 => {
                        if let (Some(mux), Some(id)) = (&self.multiplexer, PaneId::from_external(n))
                        {
                            self.api.ports.deliver_remote(cmd.id, id, value, mux);
                        }
                    }
                    Message::Subscribe(mut view) => {
                        view.panes.retain(|n| {
                            peer.meta
                                .as_ref()
                                .is_some_and(|m| m.panes.iter().any(|p| p.id == *n))
                        });
                        view.panes.sort_unstable();
                        view.panes.dedup();
                        peer.seen.retain(|id, _| {
                            view.panes.contains(id)
                                && (peer.view.max_width, peer.view.max_height)
                                    == (view.max_width, view.max_height)
                        });
                        peer.viewports.retain(|n, _| view.panes.contains(n));
                        peer.focus = peer.focus.filter(|id| view.panes.contains(id));
                        peer.view = view;
                        peer.draw = now;
                    }
                    Message::Action(n, action)
                        if action.starts_with("answer-")
                            && peer.caps & ratspace_protocol::INPUT != 0
                            && peer
                                .meta
                                .as_ref()
                                .is_some_and(|m| m.panes.iter().any(|p| p.id == n)) =>
                    {
                        if let Some((num, decision)) = action[7..].split_once('-')
                            && let (Ok(number), Ok(approved)) =
                                (num.parse::<u64>(), decision.parse::<bool>())
                        {
                            let req = Request {
                                jsonrpc: "2.0".into(),
                                method: "pane.answer".into(),
                                id: serde_json::Value::Null,
                                params: serde_json::json!({"id":format!("pane-{n}"),"request":number,"approved":approved}),
                            };
                            let _ = self.answer(&req);
                        }
                    }
                    // An empty viewer cannot subscribe to a pane. Recheck the live
                    // workspace so a second viewer cannot race the first shell.
                    Message::Action(0, action)
                        if peer.caps & ratspace_protocol::INPUT != 0
                            && matches!(action.as_str(), "tab" | "split")
                            && peer.meta.as_ref().is_some_and(|m| m.panes.is_empty())
                            && self
                                .multiplexer
                                .as_ref()
                                .is_some_and(|m| m.panes().all(|(_, p)| p.remote().is_some())) =>
                    {
                        peer.check = now;
                        self.stream_action(0, "tab");
                    }
                    Message::Action(n, action)
                        if peer.caps & ratspace_protocol::INPUT != 0
                            && peer.view.panes.contains(&n) =>
                    {
                        peer.check = now;
                        self.stream_action(n, &action);
                    }
                    Message::Ack(id) => {
                        peer.window.acknowledge(id);
                        if let Some(sent) = peer.pictures.remove(&id) {
                            // Include capture, compression, transport and viewer processing.
                            // Hysteresis prevents size oscillation on variable latency links.
                            let elapsed = now.saturating_duration_since(sent).as_millis();
                            if elapsed > 240 {
                                peer.divisor = (peer.divisor * 2).min(4);
                            } else if elapsed < 45 {
                                peer.divisor = (peer.divisor / 2).max(1);
                            }
                        }
                    }
                    Message::Input(id, event)
                        if peer.caps & ratspace_protocol::INPUT != 0
                            && peer.view.panes.contains(&id) =>
                    {
                        match event {
                            crossterm::event::Event::Resize(w, h) => {
                                if w > 0
                                    && h > 0
                                    && u32::from(w) * u32::from(h)
                                        <= ratspace_component::protocol::MAX_CELLS
                                {
                                    // Coalesce a drag to the latest size for the next frame.
                                    peer.viewports.insert(id, (w, h));
                                }
                            }
                            crossterm::event::Event::FocusGained => peer.focus = Some(id),
                            crossterm::event::Event::FocusLost => {
                                peer.focus = peer.focus.filter(|p| *p != id)
                            }
                            _ => {
                                if let Some(pane) = PaneId::from_external(id) {
                                    self.stream_input(pane, event);
                                }
                            }
                        }
                    }
                    Message::Close(id)
                        if peer.caps & ratspace_protocol::INPUT != 0
                            && peer
                                .meta
                                .as_ref()
                                .is_some_and(|m| m.panes.iter().any(|p| p.id == id)) =>
                    {
                        if let Some(pane) = PaneId::from_external(id) {
                            let _ = self.request_close_pane(pane);
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(done) = cmd.done {
            let _ = done.send(());
        }
    }

    pub(in crate::compositor) fn publish_streams(&mut self, now: Instant) -> Option<Instant> {
        if !self.api.imports.is_empty() {
            self.update_subscriptions();
        }
        if self.api.peers.is_empty() {
            return None;
        }
        let mut peers = std::mem::take(&mut self.api.peers);
        if self.detached() {
            self.fit_remote_grids(&peers, now);
        }
        let mut next = now + Duration::from_secs(1);
        let mut meta = None;
        for peer in &mut peers {
            if now >= peer.check {
                let current = meta.get_or_insert_with(|| self.stream_metadata());
                if peer.meta.as_ref() != Some(current)
                    && peer.tx.try_send(Sample::Workspace(current.clone())).is_ok()
                {
                    peer.meta = Some(current.clone());
                }
                // Publish the resulting workspace before resolving the caller's local pane ID.
                if !peer.replies.is_empty() && peer.meta.as_ref() == Some(current) {
                    while let Some(reply) = peer.replies.front() {
                        if peer.tx.try_send(Sample::Component(reply.clone())).is_err() {
                            break;
                        }
                        peer.replies.pop_front();
                    }
                }
                if peer.notices.dirty && peer.meta.as_ref() == Some(current) {
                    peer.notices
                        .flush(&self.inbox, |n| peer.tx.try_send(Sample::Notice(n)).is_ok());
                }
                peer.check = now
                    + Duration::from_millis(if peer.notices.dirty || !peer.replies.is_empty() {
                        32
                    } else {
                        250
                    });
            }
            next = next.min(peer.check);
            if now >= peer.draw {
                peer.draw = now + Duration::from_millis(16);
                let mut sampled = None;
                for i in 0..peer.view.panes.len() {
                    let id = peer.view.panes[i];
                    if peer.window.available(id) {
                        self.sample_pane(peer, id, now);
                        if peer.pictures.get(&id) == Some(&now) {
                            sampled = Some(i);
                        }
                    }
                }
                if let Some(i) = sampled {
                    peer.view.panes.rotate_left(i + 1);
                }
                if peer.next_picture > now {
                    next = next.min(peer.next_picture);
                }
            } else {
                next = next.min(peer.draw);
            }
        }
        self.api.peers = peers;
        Some(next)
    }

    // A PTY has one size. Prefer the focused viewer for each pane, breaking
    // ties by connection order so mirrors cannot continually resize each other.
    fn fit_remote_grids(&mut self, peers: &[Peer], now: Instant) {
        for peer in peers.iter().filter(|p| now >= p.draw) {
            for (&n, &(w, h)) in &peer.viewports {
                let Some(id) = PaneId::from_external(n) else {
                    continue;
                };
                let Some(pane) = self.multiplexer.as_ref().and_then(|m| m.pane(id)) else {
                    continue;
                };
                if pane.size() == (w, h)
                    || !pane.is_open()
                    || pane.remote().is_some()
                    || self.visible_app(id).is_some()
                {
                    continue;
                }
                if peers.len() > 1
                    && peers
                        .iter()
                        .filter(|p| p.viewports.contains_key(&n))
                        .max_by_key(|p| p.focus == Some(n))
                        .is_some_and(|owner| owner.id != peer.id)
                {
                    continue;
                }
                if let Some(pane) = self.multiplexer.as_mut().and_then(|m| m.pane_mut(id))
                    && let Err(error) = pane.resize(w, h)
                {
                    eprintln!("ratspace: resize remote pane {n}: {error:#}");
                }
            }
        }
    }

    pub(super) fn stream_picture(&mut self, peer: u64, n: u64, pixels: Option<image::RgbaImage>) {
        let Some(peer) = self.api.peers.iter_mut().find(|p| p.id == peer) else {
            return;
        };
        if let Some(img) = pixels
            && peer.view.panes.contains(&n)
            && peer
                .tx
                .try_send(Sample::Picture(
                    n,
                    img,
                    peer.view.max_width / peer.divisor,
                    peer.view.max_height / peer.divisor,
                ))
                .is_ok()
        {
            return;
        }
        peer.pictures.remove(&n);
        peer.window.acknowledge(n);
        peer.seen.remove(&n);
    }

    fn sample_pane(&mut self, peer: &mut Peer, n: u64, now: Instant) {
        let Some(id) = PaneId::from_external(n) else {
            return;
        };
        let Some(pane) = self.multiplexer.as_ref().and_then(|mux| mux.pane(id)) else {
            return;
        };
        if !pane.is_open() || pane.remote().is_some() {
            return;
        }
        let (cols, rows) = pane.size();
        let (stamp, sample, cost) = if let Some(surface) = self.visible_app(id) {
            if now < peer.next_picture
                || peer.caps & ratspace_protocol::GRAPHICS == 0
                || self.api.capture.is_some()
            {
                return;
            }
            let app = self.api.app_number(surface);
            let revision =
                smithay::backend::renderer::utils::with_renderer_surface_state(surface, |state| {
                    state.current_commit().distance(Some(0.into()))
                })
                .flatten();
            let stamp = Stamp::App(app, revision);
            if peer.seen.get(&n) == Some(&stamp) {
                return;
            }
            // Capture completes on the next render. The encoder can keep serving
            // terminals and control messages while it waits for the GPU.
            if !peer.window.reserve(n, 6 * 1024 * 1024) {
                return;
            }
            self.api.capture = Some(super::capture::Capture::viewer(surface.clone(), peer.id, n));
            peer.pictures.insert(n, now);
            peer.next_picture =
                now + Duration::from_millis(if peer.view.max_width < 512 { 65 } else { 32 });
            peer.seen.insert(n, stamp);
            self.request_redraw();
            return;
        } else {
            let area = Rect::new(0, 0, cols, rows);
            if area.is_empty()
                || u32::from(cols) * u32::from(rows) > ratspace_component::protocol::MAX_CELLS
            {
                return;
            }
            let stamp = if let Some(t) = pane.terminal() {
                Stamp::Grid(t.revision, t.scroll_offset(), cols, rows)
            } else {
                Stamp::Grid(pane.component_revision(), 0, cols, rows)
            };
            if peer.seen.get(&n) == Some(&stamp) {
                return;
            }
            let grid = if let Some(t) = pane.terminal() {
                let mut b = Buffer::empty(area);
                crate::terminal::buffer::render_clipped(t, (0, 0), (cols, rows), &mut b);
                let (row, col) = t.screen().cursor_position();
                if t.scroll_offset() == 0
                    && t.screen().mode(fux_vt::Mode::ShowCursor)
                    && row < rows
                    && col < cols
                {
                    b[(col, row)].modifier.toggle(Modifier::REVERSED);
                }
                b
            } else if let Some(b) = pane.component_frame() {
                b.clone()
            } else {
                return;
            };
            let image = pane.component_image().cloned();
            let cost = std::mem::size_of_val(grid.content.as_slice())
                + image.as_ref().map_or(0, |im| im.pixels.len());
            (stamp, Sample::Cells(n, grid, image), cost)
        };
        if !peer
            .window
            .reserve(n, cost.min(ratspace_protocol::MAX_FRAME))
        {
            return;
        }
        if peer.tx.try_send(sample).is_ok() {
            peer.seen.insert(n, stamp);
        } else {
            peer.window.acknowledge(n);
        }
    }
}
