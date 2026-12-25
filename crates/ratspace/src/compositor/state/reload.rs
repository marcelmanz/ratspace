//! Apply a complete set of settings to the running desktop, keeping the PTYs,
//! Wayland seat, component processes and viewer connection intact.
use super::{Config, PaneStyle, State, TerminalRenderer, bar, compositor_input};
use anyhow::{Context, Result};
use smithay::reexports::calloop::LoopHandle;
use std::time::{Duration, Instant};

impl State {
    pub(super) fn reload_config(
        &mut self,
        mut config: Config,
        handle: &LoopHandle<'static, Self>,
    ) -> Result<()> {
        // Resolve every fallible setting before replacing any live state.
        let bindings = compositor_input::Bindings::resolve(&config.bindings)?;
        let pane_style = PaneStyle::new(&config.compositor.style)?;
        let old = self
            .terminal_renderer
            .as_ref()
            .context("missing renderer")?;
        let resized = old.default_font_size() != config.font.size;
        let (width, height) = self.output_size;
        let renderer = if old.matches_config(&config, pane_style)? {
            None
        } else {
            let mut renderer = TerminalRenderer::new(width, height, &config, pane_style)?;
            // Space uses its grid font for camera zoom. Keep its world coordinates
            // and any interactive font adjustments across unrelated edits.
            if (self.space.visible || !resized) && old.font_size() != config.font.size {
                renderer.set_space_font_size(old.font_size())?;
            }
            if let Some(splash) = &self.splash {
                renderer.start_splash(width, height, splash.logo_step, splash.star_tick)?;
            }
            Some(renderer)
        };

        let bar_changed = config.bar.command != self.bar_command;
        let provider = if bar_changed && (!self.host.headless || self.attachment.is_some()) {
            bar::StatusSource::start(handle, &config.bar.command)?
        } else {
            None
        };
        if let Some(reload) = &self.tty_pointer {
            reload(&config.pointer)?;
        } else {
            self.reload_viewer_pointer()?;
        }
        if bar_changed {
            self.status_provider = provider;
            self.status_blocks.clear();
            self.status_ready_at = None;
            self.bar_command = config.bar.command;
        }

        // These values identify this particular running host, even if a new
        // configuration overrides or removes the rest of the environment.
        for key in ["RATSPACE_BIN", "RATSPACE_SOCKET"] {
            if let Some(value) = self.host.environment.remove(key) {
                config.env.insert(key.into(), value);
            }
        }
        self.host.environment = config.env;
        self.window_groups = config.window_groups;
        self.bindings = bindings;
        self.touchpad_scroll_speed = config.pointer.touchpad_scroll_speed;
        self.terminal_scroll = Default::default();
        self.shell_key_repeat = None;
        self.pane_repeat = None;
        self.keyboard_repeat_delay =
            Duration::from_millis(config.keyboard.repeat_delay.max(0) as u64);
        self.keyboard_repeat_rate = config.keyboard.repeat_rate.max(0);
        if let Some(keyboard) = self.seat.get_keyboard() {
            keyboard.change_repeat_info(
                self.keyboard_repeat_rate,
                config.keyboard.repeat_delay.max(0),
            );
        }

        self.bar_position = config.bar.position;
        self.bar_key = None;
        self.leader_pressed_at = None;
        self.bar_animation = bar::BarAnimation::default();
        self.star_interval = config.theme.space.interval();
        let animations = config.compositor.animations;
        let renderer_changed = renderer.is_some();
        if let Some(renderer) = renderer {
            self.pane_style = pane_style;
            if self.space.visible && resized {
                self.space.mux_font_size = config.font.size;
            }
            self.terminal_renderer = Some(renderer);
        } else if self.animations.transfer != animations.transfer
            && let Some(current) = &mut self.terminal_renderer
        {
            current.transfers = super::super::transfers::Transfers::new(animations.transfer);
        }
        if renderer_changed || self.animations != animations {
            self.animations = animations;
            self.window_fade = None;
            self.pane_animations.clear();
            self.pending_pane_geometry = None;
            self.tab_transition = None;
            // Complete the transition on the new renderer so exiting Space
            // restores the correct grid even if the font changed too.
            self.finish_space_animations()?;
        }
        if self.pane_mode.is_none() && !self.detached() {
            let now = Instant::now();
            self.tab_notice = Some(now);
            self.notice = Some((now, "Config reloaded"));
        }
        if renderer_changed {
            self.resize_terminal()?;
            self.schedule_save();
        } else {
            self.redraw_terminal()?;
            self.display_handle.flush_clients()?;
        }
        self.request_redraw();
        Ok(())
    }
}
