//! A shooting star moves as one small, translucent sprite over exposed sky.
use super::{Animation, State};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            ImportMem,
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
        },
    },
    output::Output,
    utils::{Physical, Rectangle, Transform},
};
use std::time::{Duration, Instant};

type Bounds = Rectangle<i32, Physical>;

pub(super) struct Meteors {
    next: Instant,
    active: Option<Meteor>,
}

struct Meteor {
    pixels: MemoryRenderBuffer,
    start: Bounds,
    travel: (i32, i32),
    clock: Animation,
    frame: Instant,
}

impl Default for Meteors {
    fn default() -> Self {
        Self {
            next: Instant::now() + Duration::from_secs(fastrand::u64(25..=90)),
            active: None,
        }
    }
}

impl State {
    fn clear_sky(&self, path: Bounds) -> bool {
        let (w, h) = self.output_size;
        if !Bounds::from_size((w, h).into()).contains_rect(path) {
            return false;
        }
        let Some(renderer) = &self.terminal_renderer else {
            return false;
        };
        let (cw, ch) = renderer.cell_pixel_size();
        let (cw, ch) = (cw as f64, ch as f64);
        if self.splash.is_some() {
            // Reserve the wordmark and both prompt lines.
            let (x, y) = (f64::from(w) / 2., f64::from(h) / 2.);
            return !path.to_f64().overlaps(Rectangle::new(
                (x - 24. * cw, y - 5. * ch).into(),
                (48. * cw, 13. * ch).into(),
            ));
        }
        !self.space.items.iter().any(|item| {
            let x = (item.x.floor() - self.space.x.floor()) * cw;
            let y = (item.y.floor() - self.space.y.floor()) * ch;
            path.to_f64().overlaps(Rectangle::new(
                (x, y).into(),
                (f64::from(item.width) * cw, f64::from(item.height) * ch).into(),
            ))
        })
    }

    pub(super) fn animate_meteor(&mut self, now: Instant) {
        if self.meteors.active.is_none() && now < self.meteors.next {
            return;
        }
        let visible = self.fullscreen.is_none()
            && self.animations.enabled
            && self.star_interval.is_some()
            && (self.empty_tab_sky()
                || self.splash.as_ref().is_some_and(|s| s.idle)
                || (self.space.visible
                    && self.space.transition.is_none()
                    && self.space.exits.is_empty()));
        if let Some(star) = &mut self.meteors.active {
            if !visible || star.clock.finished(now) {
                self.meteors.active = None;
            } else if now.duration_since(star.frame) >= Duration::from_millis(16) {
                star.frame = now;
            } else {
                return;
            }
            self.request_redraw();
        } else if visible {
            self.meteors.next = now + Duration::from_secs(fastrand::u64(45..=120));
            self.meteors.active =
                Meteor::launch(now, self.output_size, |path| self.clear_sky(path));
        }
    }

    pub(crate) fn render_meteor<R: ImportMem>(
        &self,
        renderer: &mut R,
        output: &Output,
    ) -> Result<Option<MemoryRenderBufferRenderElement<R>>, R::Error>
    where
        R::TextureId: Clone + Send + 'static,
    {
        let Some(star) = &self.meteors.active else {
            return Ok(None);
        };
        let t = star.clock.progress(star.frame);
        let rect = star.bounds(t);
        // A pane may have moved into the path since launch.
        if !(self.space.visible || self.splash.is_some() || self.empty_tab_sky())
            || !self.clear_sky(rect)
        {
            return Ok(None);
        }
        let scale = output.current_scale().fractional_scale();
        let opacity = (t / 0.18).min(1.).min((1. - t) / 0.42) as f32;
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            rect.loc.to_f64(),
            &star.pixels,
            Some(opacity * opacity),
            Some(Rectangle::from_size(
                (f64::from(rect.size.w), f64::from(rect.size.h)).into(),
            )),
            Some(rect.size.to_f64().to_logical(scale).to_i32_ceil()),
            Kind::Unspecified,
        )
        .map(Some)
    }
}

impl Meteor {
    fn launch(now: Instant, (w, h): (i32, i32), clear: impl Fn(Bounds) -> bool) -> Option<Self> {
        let span = w.min(h);
        if span < 160 {
            return None;
        }
        // Try open sky first, then shallower trajectories in narrow margins.
        for attempt in 0..32 {
            let dx = fastrand::i32(span / 4..=span / 2);
            let dy = if attempt < 16 {
                fastrand::i32(dx / 4..=dx * 3 / 4)
            } else {
                dx / 8
            };
            let (dx, dy) = if attempt >= 16 && attempt % 2 == 1 {
                (dy, dx)
            } else {
                (dx, dy)
            };
            let mut x = fastrand::i32(8..=w - dx - 8);
            let mut y = fastrand::i32(8..=h - dy - 8);
            if attempt >= 16 {
                match attempt % 4 {
                    0 => y = 8,
                    1 => x = 8,
                    2 => y = h - dy - 8,
                    _ => x = w - dx - 8,
                }
            }
            if !clear(Bounds::new(
                (x - PAD, y - PAD).into(),
                (dx + 2 * PAD, dy + 2 * PAD).into(),
            )) {
                continue;
            }
            let leftward = fastrand::bool();
            let (tail_x, tail_y) = (dx / 3, dy / 3);
            let travel_x = dx - tail_x;
            let left = if leftward { x + travel_x } else { x };
            return Some(Self {
                pixels: streak(tail_x, tail_y, leftward),
                start: Bounds::new(
                    (left - PAD, y - PAD).into(),
                    (tail_x + 2 * PAD, tail_y + 2 * PAD).into(),
                ),
                travel: (if leftward { -travel_x } else { travel_x }, dy - tail_y),
                frame: now,
                clock: Animation::new(now, Duration::from_millis(fastrand::u64(580..=850))),
            });
        }
        None
    }

    fn bounds(&self, t: f64) -> Bounds {
        let mut rect = self.start;
        rect.loc.x += (f64::from(self.travel.0) * t).round() as i32;
        rect.loc.y += (f64::from(self.travel.1) * t).round() as i32;
        rect
    }
}

const PAD: i32 = 7;

// Project each pixel along and across the flight path. A near-white head
// cools into a thin blue-grey trail. Smithay expects premultiplied RGBA.
fn streak(dx: i32, dy: i32, leftward: bool) -> MemoryRenderBuffer {
    let (w, h) = (dx + 2 * PAD, dy + 2 * PAD);
    let mut rgba = vec![0; (w * h * 4) as usize];
    let length = (dx as f32).hypot(dy as f32);
    let (ux, uy) = (dx as f32 / length, dy as f32 / length);
    let radius = (length / 90.).clamp(0.85, 2.2);
    for y in 0..h {
        for x in 0..w {
            let px = (x - PAD - dx) as f32;
            let py = (y - PAD - dy) as f32;
            let across = (px * uy - py * ux) / radius;
            if across.abs() > 4. {
                continue;
            }
            let along = px * ux + py * uy;
            let t = (1. + along / length).clamp(0., 1.);
            let core = (-0.4 * (across * across + (along / radius).powi(2))).exp();
            let trail = if along <= 0. {
                t * t * (-across * across).exp()
            } else {
                0.
            };
            let alpha = (core + 0.85 * trail).min(1.);
            let col = if leftward { w - 1 - x } else { x };
            let i = ((y * w + col) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&[
                ((164. + 84. * t) * alpha) as u8,
                ((198. + 54. * t) * alpha) as u8,
                (255. * alpha) as u8,
                (255. * alpha) as u8,
            ]);
        }
    }
    MemoryRenderBuffer::from_slice(&rgba, Fourcc::Abgr8888, (w, h), 1, Transform::Normal, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flight_stays_inside_the_visible_sky() {
        for size in [(320, 240), (1920, 1080), (900, 1600)] {
            let viewport = Bounds::from_size(size.into());
            let pane = Bounds::new(
                (size.0 / 8, size.1 / 8).into(),
                (size.0 * 3 / 4, size.1 * 3 / 4).into(),
            );
            let star = Meteor::launch(Instant::now(), size, |rect| !rect.overlaps(pane)).unwrap();
            for frame in 0..=60 {
                let rect = star.bounds(f64::from(frame) / 60.);
                assert!(viewport.contains_rect(rect));
                assert!(!rect.overlaps(pane));
            }
            assert!(star.bounds(1.).loc.y > star.bounds(0.).loc.y);
        }
    }

    #[test]
    fn no_flight_when_sky_is_covered_or_too_small() {
        assert!(Meteor::launch(Instant::now(), (800, 600), |_| false).is_none());
        assert!(Meteor::launch(Instant::now(), (80, 60), |_| true).is_none());
    }
}
