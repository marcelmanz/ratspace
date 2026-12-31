//! Compose text only after compositor shortcuts and native Wayland clients
//! have had their turn. Native clients handle their own compose sequences.
use smithay::input::keyboard::{
    Keysym,
    xkb::{self, compose},
};

pub(super) struct Compose(Option<compose::State>);

impl Compose {
    pub(super) fn new() -> Self {
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .into_iter()
            .filter_map(std::env::var_os)
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| "C.UTF-8".into());
        let context = xkb::Context::new(0);
        let table = compose::Table::new_from_locale(&context, &locale, 0)
            .or_else(|_| compose::Table::new_from_locale(&context, "C.UTF-8".as_ref(), 0));
        Self(table.ok().map(|table| compose::State::new(&table, 0)))
    }

    pub(super) fn reset(&mut self) {
        if let Some(state) = &mut self.0 {
            state.reset();
        }
    }

    pub(super) fn resolve(&mut self, sym: Keysym) -> Option<Keysym> {
        let Some(state) = &mut self.0 else {
            return Some(sym);
        };
        if state.feed(sym) == compose::FeedResult::Ignored {
            return Some(sym);
        }
        match state.status() {
            compose::Status::Nothing => Some(sym),
            compose::Status::Composing => None,
            compose::Status::Composed => {
                let key = state.keysym();
                state.reset();
                key
            }
            compose::Status::Cancelled => {
                state.reset();
                // Consume an invalid pair, but keep navigation and editing keys.
                sym.key_char()
                    .filter(|c| !c.is_control())
                    .is_none()
                    .then_some(sym)
            }
        }
    }
}
