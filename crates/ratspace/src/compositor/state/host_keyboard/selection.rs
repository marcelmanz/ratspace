//! Observe MIME offers on the same seat as the nested window. Copypasta
//! handles text. For PNG, pass the requesting client's pipe to the owner.
use super::{HostLocks, Locks, State};
use crate::session::wire::Request;
use std::os::fd::AsFd;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::WlDataDeviceManager,
        wl_data_offer::{self, WlDataOffer},
    },
};

#[derive(Default)]
pub(super) struct Selection {
    pub(super) manager: Option<WlDataDeviceManager>,
    pub(super) device: Option<WlDataDevice>,
    pending: Formats,
    image: Option<WlDataOffer>,
    text: bool,
    dirty: bool,
}

#[derive(Default)]
struct Formats {
    png: bool,
    text: bool,
}

impl Selection {
    pub(super) fn clear(&mut self) {
        if let Some(offer) = self.image.take() {
            offer.destroy();
            self.dirty = true;
        }
    }
}

wayland_client::delegate_noop!(Locks: ignore WlDataDeviceManager);

impl Dispatch<WlDataOffer, ()> for Locks {
    fn event(
        this: &mut Self,
        _: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            this.selection.pending.png |= mime_type == "image/png";
            this.selection.pending.text |= super::super::clipboard::TEXT_TYPES
                .iter()
                .any(|ty| mime_type.eq_ignore_ascii_case(ty));
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Locks {
    wayland_client::event_created_child!(Locks, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ())
    ]);

    fn event(
        this: &mut Self,
        device: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let selection = &mut this.selection;
        match event {
            // Wayland sends the offer and its formats immediately before
            // selection or drag enter. Never treat a drag as the clipboard.
            wl_data_device::Event::DataOffer { .. } => selection.pending = Formats::default(),
            wl_data_device::Event::Enter {
                id: Some(offer), ..
            } => offer.destroy(),
            wl_data_device::Event::Selection { id } => {
                if selection.device.as_ref() != Some(device) {
                    if let Some(offer) = id {
                        offer.destroy();
                    }
                    return;
                }
                selection.clear();
                if let Some(offer) = id {
                    if selection.pending.png {
                        selection.image = Some(offer);
                        selection.text = selection.pending.text;
                        selection.dirty = true;
                    } else {
                        offer.destroy();
                    }
                }
            }
            _ => {}
        }
    }
}

impl State {
    pub(in crate::compositor) fn sync_host_selection(&mut self, initial: bool) {
        let focused = self.host_clipboard_focus() == Some(true);
        let Some(host) = &mut self.host_locks else {
            return;
        };
        // Winit reads the display. Dispatch only already queued events.
        let _ = host.queue.dispatch_pending(&mut host.locks);
        let selection = &mut host.locks.selection;
        if !self
            .viewer
            .as_ref()
            .is_some_and(|viewer| viewer.clipboard_offers)
            || !focused
        {
            return;
        }
        let was_dirty = std::mem::take(&mut selection.dirty);
        let png = selection.image.is_some();
        let text = !png || selection.text;
        if was_dirty || (initial && png) {
            self.forward(Request::HostSelection { png, text });
        }
    }
}

impl HostLocks {
    pub(in crate::compositor::state) fn send_png(&mut self, fd: impl AsFd) {
        if let Some(offer) = &self.locks.selection.image {
            offer.receive("image/png".into(), fd.as_fd());
            let _ = self.queue.flush();
        }
    }
}
