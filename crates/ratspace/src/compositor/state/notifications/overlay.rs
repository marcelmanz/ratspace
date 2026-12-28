//! Layout is shared by the scene and hit testing, including during camera motion.
use super::super::{Animation, BarPosition, State, space::Target};
use crate::{
    compositor::renderer::toast::{Group, PULSE_HEIGHT, PULSE_WIDTH, pulse_frame},
    multiplexer::PaneId,
};

use smithay::{
    backend::renderer::element::memory::MemoryRenderBuffer,
    utils::{Physical, Rectangle},
};
use std::time::Instant;

type Bounds = Rectangle<i32, Physical>;

pub(crate) struct Overlay<'a> {
    pub pixels: &'a MemoryRenderBuffer,
    pub rect: Bounds,
    pub pulse: Option<(&'a MemoryRenderBuffer, Bounds)>,
    pub alpha: f32,
    group: &'a Group,
}

impl State {
    pub(in crate::compositor::state) fn notification_click(
        &mut self,
        point: (f64, f64),
        right: bool,
    ) -> bool {
        let scale = self
            .output
            .as_ref()
            .map_or(1.0, |o| o.current_scale().fractional_scale());
        let pos = ((point.0 * scale) as i32, (point.1 * scale) as i32);
        let Some((revision, pane)) = self.notification_overlays().find_map(|item| {
            if item.rect.contains(pos) {
                Some((
                    item.group
                        .hit(pos.0 - item.rect.loc.x, pos.1 - item.rect.loc.y)?,
                    item.group.pane,
                ))
            } else {
                None
            }
        }) else {
            return false;
        };
        if !right
            && let Some(pane) = pane
            && !self.workspace_focus_blocked()
        {
            let window = self
                .inbox
                .banners()
                .find(|(msg, _)| msg.revision == revision)
                .and_then(|(msg, _)| {
                    msg.window
                        .as_deref()?
                        .strip_prefix("app-")?
                        .parse::<u64>()
                        .ok()
                });
            let surface = self
                .window_panes
                .iter()
                .rev()
                .find(|(surface, owner)| {
                    *owner == pane && window.is_none_or(|id| self.api.app_number(surface) == id)
                })
                .map(|(surface, _)| surface.clone());
            // A stale app notification must never reveal the shell underneath.
            if (window.is_none() || surface.is_some())
                && self.api_focus_target(pane, surface).is_ok()
            {
                self.schedule_save();
            }
        }
        self.inbox.click(revision, right);
        self.notifications_changed();
        true
    }

    fn banner_progress(&self, start: Instant, now: Instant) -> f32 {
        let duration = self.inbox.duration();
        let enter = self.animations.bar_in.min(duration / 2);
        let exit = self.animations.bar_out.min(duration / 2);
        let t = if now < start + duration - exit {
            Animation::new(start, enter).progress(now)
        } else {
            1.0 - Animation::new(start + duration - exit, exit).progress(now)
        } as f32;
        t * t * (3.0 - 2.0 * t)
    }

    pub(in crate::compositor) fn animate_notifications(&mut self, now: Instant) {
        let Some(cache) = self
            .terminal_renderer
            .as_mut()
            .and_then(|r| r.toasts.as_mut())
        else {
            return;
        };
        let duration = self.inbox.duration();
        let mut redraw = false;
        for group in &mut cache.groups {
            let age = now.saturating_duration_since(group.start);
            let frame = pulse_frame(age, duration, self.animations);
            // Only request a frame when the dots change or text is fading.
            redraw |= group.pulse_frame != frame
                || age <= self.animations.bar_in
                || duration.saturating_sub(age) < self.animations.bar_out;
            group.pulse_frame = frame;
        }
        if redraw {
            self.request_redraw();
        }
    }

    pub(crate) fn notification_overlays(&self) -> impl Iterator<Item = Overlay<'_>> {
        let now = Instant::now();
        let settings = self.inbox.settings;
        let margin = i32::from(settings.margin);
        let top = settings.position.top();
        let right = settings.position.right();
        let renderer = self.terminal_renderer.as_ref();
        let bar = renderer.map_or(0, |r| r.tab_cell_height() as i32);
        let (width, height) = self.output_size;
        let screen = Bounds::new(
            (
                margin,
                margin
                    + if matches!(self.bar_position, BarPosition::Top) {
                        bar
                    } else {
                        0
                    },
            )
                .into(),
            (
                (width - 2 * margin).max(0),
                (height - 2 * margin - bar).max(0),
            )
                .into(),
        );
        let mut placed = Vec::new();
        let cache = renderer.and_then(|r| r.toasts.as_ref());
        cache
            .into_iter()
            .flat_map(|t| t.groups.iter())
            .filter_map(move |group| {
                let (w, h) = group.size;
                let source = group
                    .pane
                    .filter(|_| self.space.visible)
                    .and_then(|pane| self.notification_source(pane, screen));
                let rect = place(screen, (w, h), top, right, source, &placed)?;
                placed.push(rect);
                let t = self.banner_progress(group.start, now);
                let cache = cache?;
                let pulse = cache.pulse(group).map(|pixels| {
                    let (cw, ch) = cache.cell_size();
                    (
                        pixels,
                        Bounds::new(
                            (rect.loc.x + cw, rect.loc.y).into(),
                            (i32::from(PULSE_WIDTH) * cw, i32::from(PULSE_HEIGHT) * ch).into(),
                        ),
                    )
                });
                Some(Overlay {
                    pixels: &group.pixels,
                    rect,
                    pulse,
                    alpha: t,
                    group,
                })
            })
    }

    fn notification_source(&self, pane: PaneId, screen: Bounds) -> Option<Bounds> {
        let item = self.space.item(&Target::Terminal(pane))?;
        let (x, y, w, h) = self.space.geometry(item);
        let (cw, ch) = self.terminal_renderer.as_ref()?.cell_pixel_size();
        let rect = Bounds::new(
            (
                ((x.floor() - self.space.x.floor()) * cw as f64) as i32,
                ((y.floor() - self.space.y.floor()) * ch as f64) as i32,
            )
                .into(),
            (i32::from(w) * cw as i32, i32::from(h) * ch as i32).into(),
        );
        rect.intersection(screen)
    }
}

// Prefer the space below the pane. If no side fits, stack at the configured corner.
fn place(
    screen: Bounds,
    size: (i32, i32),
    top: bool,
    right: bool,
    source: Option<Bounds>,
    placed: &[Bounds],
) -> Option<Bounds> {
    let (w, h) = size;
    if w > screen.size.w || h > screen.size.h {
        return None;
    }
    let left = screen.loc.x;
    let upper = screen.loc.y;
    let last_x = left + screen.size.w - w;
    let last_y = upper + screen.size.h - h;
    let available =
        |r: Bounds| screen.contains_rect(r) && !placed.iter().any(|other| other.overlaps(r));
    if let Some(src) = source {
        let x = src.loc.x.clamp(left, last_x);
        let y = src.loc.y.clamp(upper, last_y);
        for pos in [
            (x, src.loc.y + src.size.h),
            (x, src.loc.y - h),
            (src.loc.x + src.size.w, y),
            (src.loc.x - w, y),
        ] {
            let rect = Bounds::new(pos.into(), size.into());
            if available(rect) {
                return Some(rect);
            }
        }
    }
    let mut rect = Bounds::new(
        (
            if right { last_x } else { left },
            if top { upper } else { last_y },
        )
            .into(),
        size.into(),
    );
    while let Some(other) = placed.iter().find(|other| other.overlaps(rect)) {
        rect.loc.y = if top {
            other.loc.y + other.size.h
        } else {
            other.loc.y - h
        };
    }
    screen.contains_rect(rect).then_some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_source_without_covering_it_or_other_messages() {
        let screen = Bounds::new((12, 36).into(), (760, 420).into());
        let pane = Bounds::new((80, 170).into(), (300, 120).into());
        let first = place(screen, (360, 100), true, true, Some(pane), &[]).unwrap();
        assert_eq!(first.loc, (80, 290).into());
        let next = place(screen, (360, 100), true, true, Some(pane), &[first]).unwrap();
        assert_eq!(next.loc, (80, 70).into());
        assert!(!next.overlaps(first));
        assert!(!next.overlaps(pane));
        let fallback = place(screen, (360, 100), false, true, Some(screen), &[]).unwrap();
        assert_eq!(fallback.loc, (412, 356).into());
        assert_eq!(
            Some(fallback),
            place(screen, (360, 100), false, true, None, &[])
        );
    }
}
