//! Leader overlay visibility and animation.

use std::time::{Duration, Instant};

use super::{Animation, State, status};
use anyhow::{Result, anyhow};
use smithay::reexports::calloop::{LoopHandle, RegistrationToken, channel::Event};

#[derive(Default)]
struct Fade {
    from: f32,
    target: bool,
    clock: Option<Animation>,
}

impl Fade {
    fn value(&self, now: Instant) -> f32 {
        let Some(clock) = self.clock else {
            return if self.target { 1.0 } else { 0.0 };
        };
        let t = clock.progress(now) as f32;
        let eased = t * t * (3.0 - 2.0 * t);
        let target = if self.target { 1.0 } else { 0.0 };
        self.from + (target - self.from) * eased
    }

    fn set(&mut self, target: bool, now: Instant, duration: Duration) -> bool {
        if self.target == target {
            return false;
        }
        self.from = self.value(now);
        self.target = target;
        self.clock = (!duration.is_zero()).then(|| Animation::new(now, duration));
        true
    }

    fn tick(&mut self, now: Instant) -> bool {
        let Some(clock) = self.clock else {
            return false;
        };
        if clock.finished(now) {
            self.clock = None;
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
            .max(self.tab_notice.map_or(0.0, |start| {
                if self.animations.enabled {
                    super::notice_opacity(start)
                } else {
                    1.0
                }
            }));
        let status = self.status_ready_at.map_or(0.0, |ready| {
            let t = Animation::new(ready, self.animations.bar_in).progress(now) as f32;
            self.bar_animation
                .status
                .value(now)
                .min(t * t * (3.0 - 2.0 * t))
        });
        (tabs, status)
    }

    fn bar_duration(&self, visible: bool) -> Duration {
        if visible {
            self.animations.bar_in
        } else {
            self.animations.bar_out
        }
    }

    pub(super) fn set_leader_down(&mut self, down: bool) {
        let now = Instant::now();
        self.leader_pressed_at = down.then_some(now);
        self.bar_animation
            .tabs
            .set(down, now, self.bar_duration(down));
    }

    pub(super) fn set_bar_status(&mut self, visible: bool) -> bool {
        self.bar_animation
            .status
            .set(visible, Instant::now(), self.bar_duration(visible))
    }

    pub(super) fn bar_status_requested(&self) -> bool {
        self.bar_animation.status.target
    }

    pub(super) fn animate_bar(&mut self, now: Instant) {
        let tabs = self.bar_animation.tabs.tick(now);
        let status = self.bar_animation.status.tick(now);
        let tab_notice = self.tab_notice.is_some_and(|started| {
            let elapsed = now.saturating_duration_since(started);
            if self.animations.enabled {
                elapsed < Duration::from_millis(160) || elapsed >= Duration::from_millis(1400)
            } else {
                elapsed >= Duration::from_millis(1800)
            }
        });
        if self.tab_notice.is_some_and(|started| {
            now.saturating_duration_since(started) >= Duration::from_millis(1800)
        }) {
            self.tab_notice = None;
        }
        let status_ready = self.bar_status_requested()
            && self
                .status_ready_at
                .is_some_and(|ready| now.saturating_duration_since(ready) < self.animations.bar_in);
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
    use super::Fade;
    use std::time::{Duration, Instant};

    const FADE_IN: Duration = Duration::from_millis(180);

    #[test]
    fn zero_duration_updates_the_overlay_without_scheduling_frames() {
        let now = Instant::now();
        let mut fade = Fade::default();
        for visible in [true, false] {
            assert!(fade.set(visible, now, Duration::ZERO));
            assert_eq!(fade.value(now), if visible { 1.0 } else { 0.0 });
            assert!(!fade.tick(now));
        }
    }

    #[test]
    fn reversing_a_fade_keeps_its_current_value() {
        let start = Instant::now();
        let mut fade = Fade::default();
        fade.set(true, start, FADE_IN);
        let midway = start + FADE_IN / 2;
        let before = fade.value(midway);
        fade.set(false, midway, Duration::from_millis(200));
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
