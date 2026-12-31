//! The seat owns one clipboard shared by terminals and Wayland clients.
mod staged;
mod transfer;
mod viewer;

use super::State;
use crate::{
    clipboard_history::SharedHistory, multiplexer::PaneId, notifications::appearance::Kind,
};
use anyhow::Result;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use smithay::{
    backend::{renderer::gles::GlesRenderer, winit::WinitGraphicsBackend},
    input::Seat,
    reexports::{
        calloop::{EventLoop, channel},
        wayland_server::DisplayHandle,
    },
    wayland::selection::{
        SelectionHandler, SelectionSource, SelectionTarget,
        data_device::{
            current_data_device_selection_userdata, request_data_device_client_selection,
            set_data_device_selection,
        },
        ext_data_control, wlr_data_control,
    },
};
use std::{cell::RefCell, os::fd::OwnedFd, rc::Rc, sync::Arc};
use transfer::{Destination, Input, Worker};

pub(super) const TEXT_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
    "STRING",
];
const PASSWORD_MANAGER_HINT: &str = "x-kde-passwordManagerHint";

fn preferred_type(types: &[String]) -> Option<String> {
    TEXT_TYPES
        .iter()
        .find_map(|preferred| types.iter().find(|ty| ty.eq_ignore_ascii_case(preferred)))
        .cloned()
}

fn is_sensitive(types: &[String]) -> bool {
    types
        .iter()
        .any(|ty| ty.eq_ignore_ascii_case(PASSWORD_MANAGER_HINT))
}

#[derive(Clone)]
pub(crate) enum Offer {
    Text(Arc<str>),
    Host,
}

enum Message {
    Copied(u64),
    Share(u64, Arc<str>),
    Paste(PaneId, String),
    NotSaved(String),
}

pub(super) struct Clipboard {
    wlr: wlr_data_control::DataControlState,
    ext: ext_data_control::DataControlState,
    staged: staged::Staged,
    client_type: Option<String>,
    generation: u64,
    sender: channel::Sender<Message>,
    worker: Worker,
    pub(super) history: Option<SharedHistory>,
    history_open_error: Option<String>,
    // Keep the foreign Wayland display alive until the worker has joined.
    backend: Option<Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>>,
    host_focused: bool,
    viewer: bool,
}

impl Clipboard {
    pub(super) fn new(
        event_loop: &mut EventLoop<'static, State>,
        display: &DisplayHandle,
        history: Option<SharedHistory>,
    ) -> Result<Self> {
        let (sender, receiver) = channel::channel();
        event_loop
            .handle()
            .insert_source(receiver, |event, _, state| match event {
                channel::Event::Msg(Message::Paste(id, text)) => state.paste_text(id, &text),
                channel::Event::Msg(Message::NotSaved(reason)) => {
                    state.notify(
                        Kind::Warning,
                        "Copy not saved to clipboard history",
                        reason,
                        None,
                    );
                }
                channel::Event::Msg(Message::Share(generation, text))
                    if state.clipboard.generation == generation =>
                {
                    state.publish_clipboard(text)
                }
                channel::Event::Msg(Message::Copied(generation))
                    if state.clipboard.generation == generation =>
                {
                    let share = (!state.viewing_session() && state.sharing_clipboard())
                        .then_some(generation);
                    let export = state.exports_copies();
                    if export || share.is_some() || state.clipboard.history.is_some() {
                        state.read_client(Destination::Capture { export, share });
                    }
                }
                _ => {}
            })
            .map_err(|error| anyhow::anyhow!("register clipboard listener: {error:?}"))?;
        let history_open_error = history
            .as_ref()
            .and_then(|history| history.lock().unwrap().open_error.take());
        Ok(Self {
            wlr: wlr_data_control::DataControlState::new::<State, _>(display, None, |_| true),
            ext: ext_data_control::DataControlState::new::<State, _>(display, None, |_| true),
            staged: Default::default(),
            client_type: None,
            generation: 0,
            worker: Worker::new(sender.clone(), history.clone())?,
            history,
            history_open_error,
            sender,
            backend: None,
            host_focused: false,
            viewer: false,
        })
    }
}

impl State {
    pub(crate) fn install_host_clipboard(
        &mut self,
        backend: Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>,
    ) {
        let window = backend.borrow();
        let Ok(display) = window.window().display_handle() else {
            return;
        };
        let provider: Box<dyn copypasta::ClipboardProvider> = match display.as_raw() {
            RawDisplayHandle::Wayland(handle) => {
                // SAFETY: the retained Winit backend outlives the clipboard worker.
                let (_, clipboard) = unsafe {
                    copypasta::wayland_clipboard::create_clipboards_from_external(
                        handle.display.as_ptr(),
                    )
                };
                Box::new(clipboard)
            }
            RawDisplayHandle::Xlib(_) | RawDisplayHandle::Xcb(_) => {
                let Ok(clipboard) = copypasta::ClipboardContext::new() else {
                    return;
                };
                Box::new(clipboard)
            }
            _ => return,
        };
        let focused = window.window().has_focus();
        drop(window);
        self.clipboard.backend = Some(backend);
        self.clipboard.worker.install(provider);
        self.clipboard_focus(focused);
        self.share_host_clipboard();
    }

    pub(in crate::compositor) fn share_host_clipboard(&mut self) {
        if let Some(focused) = self.host_clipboard_focus() {
            self.forward(crate::session::wire::Request::Clipboard);
            self.forward(crate::session::wire::Request::Focus(focused));
        }
    }

    pub(super) fn notify_history_open_error(&mut self) {
        if let Some(error) = self.clipboard.history_open_error.take() {
            self.notify(
                Kind::Warning,
                "Clipboard history is kept only in memory",
                error,
                None,
            );
        }
    }

    pub(super) fn host_clipboard_focus(&self) -> Option<bool> {
        self.clipboard
            .backend
            .as_ref()
            .map(|_| self.clipboard.host_focused)
    }

    pub(super) fn clipboard_focus(&mut self, focused: bool) {
        if (self.clipboard.backend.is_none() && !self.clipboard.viewer)
            || self.clipboard.host_focused == focused
        {
            return;
        }
        self.clipboard.host_focused = focused;
        if focused {
            // The outer desktop may have changed ownership while we were away.
            // Read its text lazily, only on an actual paste request.
            self.offer(Offer::Host);
        }
    }

    pub(super) fn offer_host_selection(&mut self, png: bool, text: bool) {
        if self.clipboard.viewer && self.clipboard.host_focused && (png || text) {
            let mut types = Vec::new();
            if png {
                types.push("image/png".into());
            }
            if text {
                types.extend(TEXT_TYPES.iter().map(|ty| ty.to_string()));
            }
            self.set_offer(Offer::Host, types);
        }
    }

    fn offer(&mut self, offer: Offer) {
        self.set_offer(offer, TEXT_TYPES.iter().map(|ty| ty.to_string()).collect());
    }

    fn set_offer(&mut self, offer: Offer, types: Vec<String>) {
        self.clipboard.generation = self.clipboard.generation.wrapping_add(1);
        self.clipboard.client_type = None;
        set_data_device_selection(&self.display_handle, &self.seat, types, offer);
    }

    pub(super) fn accept_clipboard(&mut self, text: String) {
        if text.len() > 128 * 1024 {
            return;
        }
        self.offer_text(text.into());
    }

    fn exports_copies(&self) -> bool {
        self.clipboard.host_focused && !self.viewing_session()
    }

    pub(super) fn offer_text(&mut self, text: Arc<str>) {
        let export = self.exports_copies();
        self.clipboard.worker.transfer(
            Input::Text(text.clone()),
            Destination::Capture {
                export,
                share: None,
            },
        );
        self.offer(Offer::Text(text));
    }

    pub(super) fn copy_selection(&mut self) {
        let Some(id) = self.focused_pane_id() else {
            return;
        };
        let Some(text) = self
            .multiplexer
            .as_ref()
            .and_then(|mux| mux.pane(id))
            .and_then(|pane| pane.terminal()?.selected_text())
        else {
            return;
        };
        if let Some(terminal) = self
            .multiplexer
            .as_mut()
            .and_then(|mux| mux.pane_mut(id))
            .and_then(|pane| pane.terminal_mut())
            && terminal.vi_active()
        {
            terminal.clear_vi_selection();
            self.queue_terminal_redraw();
        }
        self.copy_text(text);
    }

    pub(super) fn copy_text(&mut self, text: String) {
        let text: Arc<str> = text.into();
        self.publish_clipboard(text.clone());
        self.offer_text(text);
    }

    pub(super) fn paste_selection(&mut self) {
        let Some(id) = self.focused_pane_id() else {
            return;
        };
        let offer = current_data_device_selection_userdata(&self.seat).map(|offer| offer.clone());
        match offer {
            Some(Offer::Text(text)) => self.paste_text(id, &text),
            Some(Offer::Host) if self.clipboard.host_focused => self
                .clipboard
                .worker
                .transfer(Input::Host, Destination::Terminal(id)),
            None => self.read_client(Destination::Terminal(id)),
            _ => {}
        }
    }

    fn read_client(&mut self, destination: Destination) {
        let Some(mime) = self.clipboard.client_type.clone() else {
            return;
        };
        let Ok((reader, writer)) = std::os::unix::net::UnixStream::pair() else {
            return;
        };
        if request_data_device_client_selection(&self.seat, mime, writer.into()).is_ok() {
            self.clipboard
                .worker
                .transfer(Input::Client(reader), destination);
            let _ = self.display_handle.flush_clients();
        }
    }

    fn paste_text(&mut self, id: PaneId, text: &str) {
        if text.is_empty()
            || self.viewing_session()
            || self.focused_pane_id() != Some(id)
            || (self.clipboard.backend.is_some() && !self.clipboard.host_focused)
        {
            return;
        }
        let Some(pane) = self.multiplexer.as_mut().and_then(|mux| mux.pane_mut(id)) else {
            return;
        };
        let Some(terminal) = pane.terminal_mut() else {
            pane.component_event(crossterm::event::Event::Paste(text.to_owned()));
            return;
        };
        if terminal.vi_paste(text) {
            self.queue_terminal_redraw();
            return;
        }
        let mut bytes = Vec::with_capacity(text.len() + 12);
        let bracketed = terminal.screen().mode(fux_vt::Mode::BracketedPaste);
        fux_vt::keys::encode::paste(text, bracketed, &mut bytes);
        let redraw = terminal.scroll_to_bottom();
        if let Err(error) = pane.write_to_shell(&bytes) {
            self.stop_with_error(error.context("paste into terminal"));
        } else if redraw {
            if let Err(error) = self.redraw_terminal() {
                self.stop_with_error(error.context("redraw after paste"));
            }
            self.request_redraw();
        }
    }
}

impl SelectionHandler for State {
    type SelectionUserData = Offer;

    fn new_selection(
        &mut self,
        target: SelectionTarget,
        source: Option<SelectionSource>,
        _: Seat<Self>,
    ) {
        if target != SelectionTarget::Clipboard {
            return;
        }
        self.clipboard.generation = self.clipboard.generation.wrapping_add(1);
        let types = source.map_or_else(Vec::new, |source| source.mime_types());
        self.clipboard.client_type = preferred_type(&types);
        if self.clipboard.client_type.is_some() && !is_sensitive(&types) {
            // Smithay installs the new selection after returning from this callback.
            let _ = self
                .clipboard
                .sender
                .send(Message::Copied(self.clipboard.generation));
        }
    }

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        mime: String,
        fd: OwnedFd,
        _: Seat<Self>,
        offer: &Offer,
    ) {
        if target != SelectionTarget::Clipboard {
            return;
        }
        let input = match offer {
            Offer::Host if !self.viewing_session() && self.clipboard.host_focused => {
                if mime == "image/png" {
                    self.request_host_png(fd);
                    return;
                }
                Input::Host
            }
            Offer::Host => return,
            Offer::Text(text) => Input::Text(text.clone()),
        };
        self.clipboard
            .worker
            .transfer(input, Destination::Client(fd));
    }
}

impl wlr_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &wlr_data_control::DataControlState {
        &self.clipboard.wlr
    }
}

impl ext_data_control::DataControlHandler for State {
    fn data_control_state(&self) -> &ext_data_control::DataControlState {
        &self.clipboard.ext
    }
}

smithay::delegate_data_control!(State);
smithay::delegate_ext_data_control!(State);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefer_utf8_but_request_the_exact_offered_spelling() {
        let types = ["image/png", "text/plain", "text/plain;charset=UTF-8"].map(String::from);
        assert_eq!(
            preferred_type(&types).as_deref(),
            Some("text/plain;charset=UTF-8")
        );
        assert_eq!(preferred_type(&types[..1]), None);
    }

    #[test]
    fn password_manager_hint_marks_a_copy_as_sensitive() {
        let types = ["text/plain", "x-kde-passwordManagerHint"].map(String::from);
        assert!(is_sensitive(&types));
        assert!(!is_sensitive(&types[..1]));
    }
}
