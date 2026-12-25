//! Leader overlay visibility and animation.

use std::time::{Duration, Instant};

use super::{State, status};
use anyhow::{Result, anyhow};
use smithay::reexports::calloop::{LoopHandle, RegistrationToken, channel::Event};

const FADE_IN: Duration = Duration::from_millis(180);
const FADE_OUT: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Fade {
    from: f32,
    target: bool,
    started: Option<Instant>,
}

impl Fade {
    fn value(&self, now: Instant) -> f32 {
        let Some(started) = self.started else {
            return if self.target { 1.0 } else { 0.0 };
        };
        let duration = if self.target { FADE_IN } else { FADE_OUT };
        let t = (now.saturating_duration_since(started).as_secs_f32() / duration.as_secs_f32())
            .clamp(0.0, 1.0);
        let eased = t * t * (3.0 - 2.0 * t);
        let target = if self.target { 1.0 } else { 0.0 };
        self.from + (target - self.from) * eased
    }

    fn set(&mut self, target: bool, now: Instant) -> bool {
        if self.target == target {
            return false;
        }
        self.from = self.value(now);
        self.target = target;
        self.started = Some(now);
        true
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Some(started) = self.started else {
            return false;
        };
        let duration = if self.target { FADE_IN } else { FADE_OUT };
        if now.saturating_duration_since(started) >= duration {
            self.started = None;
        }
        true
    }
}

#[derive(Default)]
pub(super) struct BarAnimation {
    tabs: Fade,
    status: Fade,
}

/// Keep the event registration and its process alive for exactly the same lifetime.
pub(super) struct StatusSource {
    pub(super) provider: status::Provider,
    handle: LoopHandle<'static, State>,
    token: RegistrationToken,
}

impl Drop for StatusSource {
    fn drop(&mut self) {
        self.handle.remove(self.token);
    }
}

impl StatusSource {
    pub(super) fn start(
        handle: &LoopHandle<'static, State>,
        command: &[String],
    ) -> Result<Option<Self>> {
        let Some((provider, channel)) = status::Provider::spawn(command)? else {
            return Ok(None);
        };
        let token = handle
            .insert_source(channel, |event, _, state| match event {
                Event::Msg(status::Event::Header(clicks)) => {
                    if let Some(source) = &mut state.status_provider {
                        source.provider.enable_clicks(clicks);
                    }
                }
                Event::Msg(status::Event::Blocks(blocks)) => {
                    if state.status_blocks != blocks {
                        if blocks.is_empty() {
                            state.status_ready_at = None;
                        } else if state.status_blocks.is_empty() {
                            state.status_ready_at = Some(Instant::now());
                        }
                        state.status_blocks = blocks;
                        if state.bar_status_requested() {
                            if let Err(error) = state.redraw_terminal() {
                                state.stop_with_error(error);
                            }
                            state.request_redraw();
                        }
                    }
                }
                Event::Msg(status::Event::End(error)) => {
                    eprintln!("ratspace: {error}");
                    state.status_provider = None;
                    state.status_blocks.clear();
                    state.status_ready_at = None;
                    if state.bar_status_requested() {
                        if let Err(error) = state.redraw_terminal() {
                            state.stop_with_error(error);
                        }
                        state.request_redraw();
                    }
                }
                Event::Closed => {}
            })
            .map_err(|error| anyhow!("watch status command: {error:?}"))?;
        Ok(Some(Self {
            provider,
            handle: handle.clone(),
            token,
        }))
    }
}

impl State {
    // An unavailable optional status program must not prevent starting a desktop.
    pub(super) fn start_status(
        handle: &LoopHandle<'static, Self>,
        command: &[String],
    ) -> Option<StatusSource> {
        StatusSource::start(handle, command).unwrap_or_else(|error| {
            eprintln!("ratspace: {error:#}");
            None
        })
    }

    pub(super) fn bar_opacities_at(&self, now: Instant) -> (f32, f32) {
        let tabs = self
            .bar_animation
            .tabs
            .value(now)
            .max(self.tab_notice.map_or(0.0, super::notice_opacity));
        let status = self.status_ready_at.map_or(0.0, |ready| {
            let t = (now.saturating_duration_since(ready).as_secs_f32() / FADE_IN.as_secs_f32())
                .clamp(0.0, 1.0);
            self.bar_animation
                .status
                .value(now)
                .min(t * t * (3.0 - 2.0 * t))
        });
        (tabs, status)
    }

    pub(super) fn set_leader_down(&mut self, down: bool) {
        let now = Instant::now();
        self.leader_pressed_at = down.then_some(now);
        self.bar_animation.tabs.set(down, now);
    }

    pub(super) fn set_bar_status(&mut self, visible: bool) -> bool {
        self.bar_animation.status.set(visible, Instant::now())
    }

    pub(super) fn bar_status_requested(&self) -> bool {
        self.bar_animation.status.target
    }

    pub(super) fn animate_bar(&mut self, now: Instant) {
        let tabs = self.bar_animation.tabs.tick(now);
        let status = self.bar_animation.status.tick(now);
        let tab_notice = self.tab_notice.is_some_and(|started| {
            let elapsed = now.saturating_duration_since(started);
            elapsed < Duration::from_millis(160) || elapsed >= Duration::from_millis(1400)
        });
        if self.tab_notice.is_some_and(|started| {
            now.saturating_duration_since(started) >= Duration::from_millis(1800)
        }) {
            self.tab_notice = None;
        }
        let status_ready = self.bar_status_requested()
            && self
                .status_ready_at
                .is_some_and(|ready| now.saturating_duration_since(ready) < FADE_IN);
        if tabs || status || status_ready || tab_notice {
            self.request_redraw();
        }
    }

    /// Animate the overlay from its configured physical screen edge.
    pub(crate) fn animated_bar_y(&self, height: usize, opacity: f32) -> f64 {
        let offset = height as f64 * f64::from(1.0 - opacity.clamp(0.0, 1.0));
        match self.bar_position {
            crate::config::BarPosition::Top => self.bar_y(height) - offset,
            crate::config::BarPosition::Bottom => self.bar_y(height) + offset,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FADE_IN, Fade};
    use std::time::{Duration, Instant};

    #[test]
    fn reversing_a_fade_keeps_its_current_value() {
        let start = Instant::now();
        let mut fade = Fade::default();
        fade.set(true, start);
        let midway = start + FADE_IN / 2;
        let before = fade.value(midway);
        fade.set(false, midway);
        assert!((fade.value(midway) - before).abs() < f32::EPSILON);
        assert!(fade.value(midway + FADE_IN / 2) < before);
    }

    #[test]
    fn notice_visibility_tracks_tabs_but_pane_mode_notice_stays_visible() {
        let start = Instant::now();
        let later = start + Duration::from_secs(3);
        assert_eq!(
            super::super::notice_overlay_opacity(start, later, false, 1.0),
            1.0
        );
        assert_eq!(
            super::super::notice_overlay_opacity(start, later, false, 0.4),
            0.4
        );
        assert_eq!(
            super::super::notice_overlay_opacity(start, later, false, 0.0),
            0.0
        );
        assert_eq!(
            super::super::notice_overlay_opacity(start, later, true, 0.0),
            1.0
        );
    }
}
