//! Animation timings shared by the desktop and the Space renderer.
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Settings")]
pub(crate) struct Animations {
    pub enabled: bool,
    pub pane: Duration,
    pub tab: Duration,
    pub window: Duration,
    pub space: Duration,
    pub camera: Duration,
    pub open: Duration,
    pub close: Duration,
    pub transfer: Duration,
    pub bar_in: Duration,
    pub bar_out: Duration,
}

// User overrides are merged with ratspace.toml before deserialization.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    enabled: bool,
    pane_ms: u16,
    tab_ms: u16,
    window_ms: u16,
    space_ms: u16,
    camera_ms: u16,
    open_ms: u16,
    close_ms: u16,
    transfer_ms: u16,
    bar_in_ms: u16,
    bar_out_ms: u16,
}

impl From<Settings> for Animations {
    fn from(settings: Settings) -> Self {
        if !settings.enabled {
            return Self::default();
        }
        let ms = |value: u16| Duration::from_millis(value.into());
        Self {
            enabled: true,
            pane: ms(settings.pane_ms),
            tab: ms(settings.tab_ms),
            window: ms(settings.window_ms),
            space: ms(settings.space_ms),
            camera: ms(settings.camera_ms),
            open: ms(settings.open_ms),
            close: ms(settings.close_ms),
            transfer: ms(settings.transfer_ms),
            bar_in: ms(settings.bar_in_ms),
            bar_out: ms(settings.bar_out_ms),
        }
    }
}
