//! One clock for drawing and finishing a transition, including instant changes.
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub(super) struct Animation {
    start: Instant,
    duration: Duration,
}

impl Animation {
    pub(super) fn new(start: Instant, duration: Duration) -> Self {
        Self { start, duration }
    }

    pub(super) fn finished(self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.duration
    }

    pub(super) fn progress(self, now: Instant) -> f64 {
        if self.finished(now) {
            1.0
        } else {
            now.saturating_duration_since(self.start)
                .div_duration_f64(self.duration)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_duration_finishes_even_on_the_first_frame() {
        let start = Instant::now();
        let instant = Animation::new(start, Duration::ZERO);
        assert!(instant.finished(start));
        assert_eq!(instant.progress(start), 1.0);
        let duration = Duration::from_millis(450);
        let animation = Animation::new(start, duration);
        assert_eq!(animation.progress(start - duration), 0.0);
        assert_eq!(animation.progress(start + duration / 2), 0.5);
        assert_eq!(animation.progress(start + duration), 1.0);
    }
}
