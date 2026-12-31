use std::collections::HashMap;

use serde::{Deserialize, Deserializer, de::Error};

use crate::multiplexer::MultiplexerAction;

mod animations;
mod load;
mod notifications;
pub(crate) use notifications::{Corner, NotificationConfig};

pub(crate) use animations::Animations;

/// Name of the Wayland display environment variable.
pub(crate) const WAYLAND_DISPLAY: &str = "WAYLAND_DISPLAY";
const MAX_HISTORY_ENTRIES: usize = 1000;

/// Application settings loaded from the TOML configuration file.
#[derive(Debug, Deserialize)]
pub(crate) struct Config {
    /// Font settings for the terminal renderer.
    pub(crate) font: FontConfig,
    /// Keyboard repeat behavior.
    #[serde(default)]
    pub(crate) keyboard: KeyboardConfig,
    /// Cursor theme and libinput acceleration settings for TTY sessions.
    #[serde(default)]
    pub(crate) pointer: PointerConfig,
    /// Display settings for TTY sessions.
    #[serde(default)]
    pub(crate) output: OutputConfig,
    /// Environment variables passed to shell processes.
    #[serde(default)]
    pub(crate) env: HashMap<String, String>,
    /// Exact Wayland app IDs mapped to numbered tabs.
    #[serde(default)]
    pub(crate) window_groups: HashMap<String, crate::multiplexer::Membership>,
    /// Settings for the Wayland compositor and its output.
    #[serde(default)]
    pub(crate) compositor: CompositorConfig,
    /// Default and ANSI terminal colors.
    pub(crate) theme: ThemeConfig,
    /// Shortcuts and per-mode leader modifiers.
    #[serde(default)]
    pub(crate) bindings: BindingsConfig,
    /// Command providing status blocks for the leader overlay.
    #[serde(default)]
    pub(crate) bar: BarConfig,
    /// Clipboard history settings.
    #[serde(default)]
    pub(crate) clipboard: ClipboardConfig,
    #[serde(default)]
    pub(crate) notifications: NotificationConfig,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ClipboardConfig {
    /// Number of recent copies to keep; zero disables the history.
    #[serde(deserialize_with = "parse_history_entries")]
    pub(crate) history_entries: usize,
    /// Keep the history on disk instead of in the runtime directory.
    pub(crate) persist: bool,
}

impl Default for ClipboardConfig {
    fn default() -> Self {
        Self {
            history_entries: 100,
            persist: false,
        }
    }
}

fn parse_history_entries<'de, D: Deserializer<'de>>(deserializer: D) -> Result<usize, D::Error> {
    let entries = usize::deserialize(deserializer)?;
    if entries > MAX_HISTORY_ENTRIES {
        return Err(D::Error::custom(format!(
            "must be between 0 and {MAX_HISTORY_ENTRIES}, got {entries}"
        )));
    }
    Ok(entries)
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub(crate) struct BarConfig {
    /// An empty command disables the status provider.
    pub(crate) command: Vec<String>,
    /// Screen edge used by the overlay.
    pub(crate) position: BarPosition,
    /// Font size in pixels; defaults to the terminal font size.
    pub(crate) font_size: Option<f32>,
    /// Choose between status-provider colors and the bar theme.
    pub(crate) status_colors: StatusColors,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum StatusColors {
    #[default]
    Theme,
    Provider,
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BarPosition {
    Top,
    #[default]
    Bottom,
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            command: vec!["i3status".into()],
            position: BarPosition::default(),
            font_size: None,
            status_colors: StatusColors::default(),
        }
    }
}

/// Cursor, pointer and hover-focus settings.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default)]
pub(crate) struct PointerConfig {
    /// Cursor theme; defaults to XCURSOR_THEME or the system default.
    pub(crate) cursor_theme: Option<String>,
    /// Cursor size in logical pixels; defaults to XCURSOR_SIZE or 32.
    pub(crate) cursor_size: Option<u32>,
    /// Libinput acceleration in the range -1.0 to 1.0.
    pub(crate) touchpad_acceleration: f64,
    pub(crate) mouse_acceleration: f64,
    /// Adaptive is libinput's default. Flat moves the pointer the same
    /// distance at every speed.
    pub(crate) mouse_acceleration_profile: AccelerationProfile,
    /// Multiplier for continuous scrolling, independent of cursor acceleration.
    pub(crate) touchpad_scroll_speed: f64,
    /// Change keyboard focus after hovering a different pane.
    pub(crate) hover_focus: bool,
    /// Delay in milliseconds before hover focus changes.
    pub(crate) hover_focus_delay_ms: u64,
}

/// Libinput pointer acceleration profile.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(not(feature = "tty"), allow(dead_code))]
pub(crate) enum AccelerationProfile {
    #[default]
    Adaptive,
    Flat,
}

impl Default for PointerConfig {
    fn default() -> Self {
        Self {
            cursor_theme: None,
            cursor_size: None,
            touchpad_acceleration: 0.3,
            mouse_acceleration: 0.0,
            mouse_acceleration_profile: AccelerationProfile::Adaptive,
            touchpad_scroll_speed: 1.5,
            hover_focus: false,
            hover_focus_delay_ms: 0,
        }
    }
}

/// Display settings.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct OutputConfig {
    pub(crate) max_fps: u16,
    /// Scale for Wayland apps and the cursor in the range 1.0 to 4.0.
    pub(crate) scale: f64,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            scale: 1.0,
            max_fps: 60,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct BindingsConfig {
    pub(crate) terminal: Option<BindingList>,
    pub(crate) multiplexer: LeaderBindings,
    pub(crate) space: LeaderBindings,
    pub(crate) resize: LeaderBindings,
    #[serde(rename = "move")]
    pub(crate) movement: LeaderBindings,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct BindingList {
    pub(crate) keys: Vec<MultiplexerBinding>,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct LeaderBindings {
    pub(crate) leader: String,
    pub(crate) keys: Vec<MultiplexerBinding>,
}

impl Default for LeaderBindings {
    fn default() -> Self {
        Self {
            leader: "super".to_owned(),
            keys: Vec::new(),
        }
    }
}

/// Font settings for the terminal renderer.
#[derive(Debug, Deserialize)]
pub(crate) struct FontConfig {
    /// Preferred font family, with a system monospace fallback.
    pub(crate) family: String,
    /// Font size in logical pixels.
    pub(crate) size: f32,
}

/// Keyboard layout, options, and key-repeat settings.
#[derive(Debug, Deserialize)]
#[serde(default)]
pub(crate) struct KeyboardConfig {
    pub(crate) tui_leader: String,
    /// XKB layout; if empty, defaults to XKB_DEFAULT_LAYOUT or the system default.
    pub(crate) layout: String,
    /// XKB options; if empty, defaults to XKB_DEFAULT_OPTIONS or the system default.
    pub(crate) options: String,
    /// Delay in milliseconds before a held key begins repeating.
    pub(crate) repeat_delay: i32,
    /// Repeated key events per second; zero disables key repeat.
    pub(crate) repeat_rate: i32,
}

impl Default for KeyboardConfig {
    fn default() -> Self {
        Self {
            layout: String::new(),
            options: String::new(),
            tui_leader: "alt".into(),
            repeat_delay: 200,
            repeat_rate: 25,
        }
    }
}

/// Default and ANSI terminal colors.
#[derive(Debug, Deserialize)]
pub(crate) struct ThemeConfig {
    /// Default terminal foreground as a hex color.
    pub(crate) foreground: String,
    /// Default terminal background as a hex color.
    pub(crate) background: String,
    /// Center-cropped wallpaper behind the multiplexer.
    pub(crate) background_image: Option<std::path::PathBuf>,
    pub(crate) pane_opacity: Option<f32>,
    /// Standard ANSI colors.
    pub(crate) normal: AnsiColors,
    /// Bright ANSI colors.
    pub(crate) bright: AnsiColors,
    /// Colors for workspace indicators, notices, and status blocks.
    #[serde(default)]
    pub(crate) bar: UiThemeConfig,
    #[serde(default)]
    pub(crate) ui: UiThemeConfig,
    #[serde(default)]
    pub(crate) space: SpaceThemeConfig,
}

impl ThemeConfig {
    pub(crate) fn pane_alpha(&self) -> u8 {
        let default = if self.background_image.is_some() {
            0.8
        } else {
            1.0
        };
        (self.pane_opacity.unwrap_or(default) * 255.0).round() as u8
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub(crate) struct UiThemeConfig {
    pub(crate) text: String,
    pub(crate) muted: String,
    pub(crate) active: String,
    pub(crate) selected: String,
    pub(crate) inactive: String,
}

impl Default for UiThemeConfig {
    fn default() -> Self {
        Self {
            text: "#cbd5e1".into(),
            muted: "#8a9aaa".into(),
            active: "#27384d".into(),
            selected: "#273344".into(),
            inactive: "#1b2534".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default)]
pub(crate) struct SpaceThemeConfig {
    pub(crate) background: String,
    pub(crate) star_dim: String,
    pub(crate) star_medium: String,
    pub(crate) star_bright: String,
    pub(crate) twinkle_strength: u8,
    pub(crate) twinkle_interval_ms: u64,
}

impl SpaceThemeConfig {
    pub(crate) fn interval(&self) -> Option<std::time::Duration> {
        (self.twinkle_strength > 0 && self.twinkle_interval_ms > 0)
            .then(|| std::time::Duration::from_millis(self.twinkle_interval_ms.max(50)))
    }
}

impl Default for SpaceThemeConfig {
    fn default() -> Self {
        Self {
            background: "#111827".into(),
            star_dim: "#39485b".into(),
            star_medium: "#58697e".into(),
            star_bright: "#8292a5".into(),
            twinkle_strength: 64,
            twinkle_interval_ms: 150,
        }
    }
}

/// Named ANSI colors from one half of the terminal palette.
#[derive(Debug, Deserialize)]
pub(crate) struct AnsiColors {
    /// ANSI black.
    pub(crate) black: String,
    /// ANSI red.
    pub(crate) red: String,
    /// ANSI green.
    pub(crate) green: String,
    /// ANSI yellow.
    pub(crate) yellow: String,
    /// ANSI blue.
    pub(crate) blue: String,
    /// ANSI magenta.
    pub(crate) magenta: String,
    /// ANSI cyan.
    pub(crate) cyan: String,
    /// ANSI white.
    pub(crate) white: String,
}

/// Compositor behavior and appearance.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct CompositorConfig {
    pub(crate) detach_on_close: bool,
    pub(crate) animations: Animations,
    /// Pane borders and focus colors.
    pub(crate) style: PaneStyleConfig,
}

/// Configurable pane appearance.
#[derive(Debug, Deserialize)]
#[serde(default)]
pub(crate) struct PaneStyleConfig {
    /// Border drawn around each pane.
    pub(crate) border: PaneBorder,
    /// Border color for the active pane.
    pub(crate) active_border_color: String,
    /// Border color for inactive panes.
    pub(crate) inactive_border_color: String,
}

impl Default for PaneStyleConfig {
    fn default() -> Self {
        Self {
            border: PaneBorder::Rounded,
            active_border_color: "#74879a".to_owned(),
            inactive_border_color: "#465363".to_owned(),
        }
    }
}

/// Border styles supported by Ratatui's pane frame.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PaneBorder {
    /// Draw no pane border.
    None,
    /// Draw plain box-drawing characters.
    Plain,
    /// Draw rounded box-drawing characters.
    #[default]
    Rounded,
    /// Draw double box-drawing characters.
    Double,
    /// Draw thick box-drawing characters.
    Thick,
}

/// A key assigned to a multiplexer action.
#[derive(Debug, Deserialize)]
pub(crate) struct MultiplexerBinding {
    /// Built-in component name or executable for ToggleComponent.
    #[serde(default)]
    pub(crate) component: Option<String>,
    /// Executable followed by literal arguments.
    pub(crate) command: Option<Vec<String>>,
    /// Key that triggers the configured action.
    pub(crate) key: String,
    /// Additional modifiers required for this binding.
    #[serde(default)]
    pub(crate) with: String,
    /// Action to invoke when this key combination is pressed.
    pub(crate) action: MultiplexerAction,
    /// ExecPopup dimensions in percent of the workspace.
    pub(crate) width: Option<u8>,
    pub(crate) height: Option<u8>,
}
