//! Suspend detection: wall-clock time runs on during suspend, `CLOCK_MONOTONIC`
//! (`std::time::Instant`) does not. Pure.

/// Wall-clock time ahead of monotonic time by more than this between two ticks counts
/// as a suspend.
pub const SLEEP_SLACK_MS: i64 = 30_000;

/// Last tick's wall and monotonic readings, in ms.
#[derive(Debug, Clone, Copy)]
pub struct Drift {
    last_wall_ms: i64,
    last_mono_ms: i64,
}

impl Drift {
    #[must_use]
    pub fn new(wall_ms: i64, mono_ms: i64) -> Drift {
        Drift {
            last_wall_ms: wall_ms,
            last_mono_ms: mono_ms,
        }
    }

    /// `Some((sleep start, sleep length))` when the wall clock ran ahead by more than
    /// [`SLEEP_SLACK_MS`] since the last tick. The sleep starts after the monotonic time
    /// that did pass. A clock set back gives `None`.
    pub fn tick(&mut self, wall_ms: i64, mono_ms: i64) -> Option<(i64, i64)> {
        let mono_el = mono_ms - self.last_mono_ms;
        let drift = (wall_ms - self.last_wall_ms) - mono_el;
        let start = self.last_wall_ms + mono_el;
        *self = Drift::new(wall_ms, mono_ms);
        (drift > SLEEP_SLACK_MS).then_some((start, drift))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const H: i64 = 3_600_000;

    #[test]
    fn drift_detects_suspend() {
        let mut d = Drift::new(1_000_000, 50);
        assert_eq!(
            d.tick(1_000_000 + 8 * H, 50 + 60_000),
            Some((1_000_000 + 60_000, 8 * H - 60_000))
        );
        assert_eq!(d.tick(1_000_000 + 8 * H + 60_000, 50 + 120_000), None);
    }

    #[test]
    fn clock_set_back_no_sleep() {
        let mut d = Drift::new(1_000_000, 0);
        assert_eq!(d.tick(1_000_000 - H, 60_000), None);
    }

    #[test]
    fn small_jitter_no_sleep() {
        let mut d = Drift::new(0, 0);
        assert_eq!(d.tick(60_000 + SLEEP_SLACK_MS, 60_000), None);
        assert_eq!(d.tick(2 * 60_000 + SLEEP_SLACK_MS + 29_000, 120_000), None);
    }
}
