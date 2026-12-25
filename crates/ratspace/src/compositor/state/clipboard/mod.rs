//! The seat owns one clipboard shared by terminals and Wayland clients.
mod transfer;
mod viewer;

use super::State;
use crate::multiplexer::PaneId;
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

const TEXT_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "TEXT",
    "STRING",
];

fn preferred_type(types: &[String]) -> Option<String> {
    TEXT_TYPES
        .iter()
        .find_map(|preferred| types.iter().find(|ty| ty.eq_ignore_ascii_case(preferred)))
        .cloned()
}

#[derive(Clone)]
pub(crate) enum Offer {
    Text(Arc<str>),
    Host,
}

enum Message {
    Export(u64),
    Paste(PaneId, String),
}

pub(super) struct Clipboard {
    wlr: wlr_data_control::DataControlState,
    ext: ext_data_control::DataControlState,
    client_type: Option<String>,
    generation: u64,
    sender: channel::Sender<Message>,
    worker: Worker,
    // Keep the foreign Wayland display alive until the worker has joined.
    backend: Option<Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>>,
    host_focused: bool,
    viewer: bool,
}

impl Clipboard {
    pub(super) fn new(
        event_loop: &mut EventLoop<'static, State>,
        display: &DisplayHandle,
    ) -> Result<Self> {
        let (sender, receiver) = channel::channel();
        event_loop
            .handle()
            .insert_source(receiver, |event, _, state| match event {
                channel::Event::Msg(Message::Paste(id, text)) => state.paste_text(id, &text),
                channel::Event::Msg(Message::Export(generation))
                    if !state.viewing_session()
                        && state.clipboard.host_focused
                        && state.clipboard.generation == generation =>
                {
                    state.read_client(Destination::Host)
                }
                _ => {}
            })
            .map_err(|error| anyhow::anyhow!("register clipboard listener: {error:?}"))?;
        Ok(Self {
            wlr: wlr_data_control::DataControlState::new::<State, _>(display, None, |_| true),
            ext: ext_data_control::DataControlState::new::<State, _>(display, None, |_| true),
            client_type: None,
            generation: 0,
            worker: Worker::new(sender.clone())?,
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
        self.forward(crate::session::wire::Request::Clipboard);
        self.forward(crate::session::wire::Request::Focus(focused));
        self.clipboard_focus(focused);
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

    fn offer(&mut self, offer: Offer) {
        self.clipboard.generation = self.clipboard.generation.wrapping_add(1);
        self.clipboard.client_type = None;
        set_data_device_selection(
            &self.display_handle,
            &self.seat,
            TEXT_TYPES.iter().map(|ty| ty.to_string()).collect(),
            offer,
        );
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
        let text: Arc<str> = text.into();
        if self.clipboard.host_focused {
            self.clipboard
                .worker
                .transfer(Input::Text(text.clone()), Destination::Host);
        }
        self.offer(Offer::Text(text));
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
        self.clipboard.client_type = source.and_then(|source| preferred_type(&source.mime_types()));
        if !self.viewing_session()
            && self.clipboard.host_focused
            && self.clipboard.client_type.is_some()
        {
            // Smithay installs the new selection after returning from this callback.
            let _ = self
                .clipboard
                .sender
                .send(Message::Export(self.clipboard.generation));
        }
    }

    fn send_selection(
        &mut self,
        target: SelectionTarget,
        _: String,
        fd: OwnedFd,
        _: Seat<Self>,
        offer: &Offer,
    ) {
        if target != SelectionTarget::Clipboard {
            return;
        }
        let input = match offer {
            Offer::Host if !self.viewing_session() && self.clipboard.host_focused => Input::Host,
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
}
