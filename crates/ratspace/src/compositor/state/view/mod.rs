//! A session owns all desktop state. Its viewer owns only the physical output.
mod host;
pub(super) mod surface;
mod viewer;

use super::State;
pub(super) use host::Attachment;
pub(in crate::compositor) use viewer::Viewer;

pub(in crate::compositor) enum Role {
    Session(std::path::PathBuf),
    Viewer(Option<Viewer>),
}

impl State {
    pub(in crate::compositor) fn detached(&self) -> bool {
        self.host.headless && self.attachment.as_ref().is_none_or(|a| a.surface.is_none())
    }
}
