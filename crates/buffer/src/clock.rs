//! The shared monotonic clock that all inputs are timestamped on.
//!
//! Microseconds since the first call in this process. Monotonic (never jumps
//! with wall-clock changes), so frames from different inputs line up by
//! arrival time.

use std::sync::LazyLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

struct Epoch {
    instant: Instant,
    /// Wall clock (µs since the Unix epoch) at `instant`, for display only.
    wall_us: i64,
}

static EPOCH: LazyLock<Epoch> = LazyLock::new(|| Epoch {
    instant: Instant::now(),
    wall_us: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0),
});

/// Current time on the shared clock, in µs.
pub fn now_us() -> i64 {
    EPOCH.instant.elapsed().as_micros() as i64
}

/// Convert a shared-clock time to wall-clock µs since the Unix epoch (for
/// showing "14:32:07.18" next to a frame). Approximate: assumes the wall clock
/// did not jump while the app was running.
pub fn to_wall_us(pts_us: i64) -> i64 {
    EPOCH.wall_us + pts_us
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_and_maps_to_wall_clock() {
        let a = now_us();
        let b = now_us();
        assert!(b >= a);
        let wall_now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as i64;
        assert!((to_wall_us(now_us()) - wall_now).abs() < 50_000);
    }
}
