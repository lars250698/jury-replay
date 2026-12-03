//! The shared playhead: one position in time for all inputs, and the
//! Live / Paused / Playing state machine. Pure logic: time comes in as an
//! argument, so it is fully testable without threads or clocks.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Tiles show the latest raw frames.
    Live,
    /// Frozen at a position.
    Paused,
    /// Moving forward at 1× or the slow-motion rate.
    Playing,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayheadConfig {
    /// How far "Back" and "Forward" jump.
    pub back_step: Duration,
    /// Speed while slow motion is on (0.5 = half speed).
    pub slow_rate: f64,
    /// Return to Live when playback reaches the live edge (off: it holds
    /// there).
    pub auto_live: bool,
    /// Return to Live when the footage on screen ages out of the buffer
    /// (paused, or in slow motion, for longer than the buffer holds). Off:
    /// playback goes on at 1× from the oldest footage.
    pub live_at_oldest: bool,
}

impl Default for PlayheadConfig {
    fn default() -> Self {
        PlayheadConfig { back_step: Duration::from_secs(5), slow_rate: 0.5, auto_live: true, live_at_oldest: true }
    }
}

/// What footage exists right now, on the shared clock (µs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bounds {
    /// Oldest stored frame of any input.
    pub oldest: Option<i64>,
    /// Newest stored frame of any input (the live edge of the recording).
    pub newest: Option<i64>,
}

/// The playhead stays at least this far inside the oldest footage (when
/// there is that much), so the frame it shows isn't dropped from the buffer
/// before it has been decoded and shown.
pub const OLDEST_MARGIN_US: i64 = 500_000;

/// Recorded on top of the buffer length the operator sets, so the footage
/// the playhead can reach (all but [`OLDEST_MARGIN_US`] of it, less a
/// camera's sync delay) still covers the whole length shown on the timeline.
/// The playhead counts as at the oldest end when it is this close to the
/// oldest frame (its margin plus half a second): there, pausing, stepping
/// back or slowing down would only let the picture drop out of the buffer.
pub const AT_OLDEST_US: i64 = OLDEST_MARGIN_US + 500_000;

pub const BUFFER_HEADROOM: std::time::Duration = std::time::Duration::from_secs(1);

impl Bounds {
    /// Nearest position that has footage, [`OLDEST_MARGIN_US`] inside the
    /// oldest frame.
    fn clamp(&self, pts: i64) -> i64 {
        let mut p = pts;
        if let Some(o) = self.oldest {
            p = p.max(o + OLDEST_MARGIN_US);
        }
        if let Some(n) = self.newest {
            p = p.min(n);
        }
        if let Some(o) = self.oldest {
            p = p.max(o);
        }
        p
    }
}

#[derive(Debug, Clone)]
pub struct Playhead {
    pub cfg: PlayheadConfig,
    mode: Mode,
    slow: bool,
    /// Position when paused; the position at `anchor_now` when playing.
    anchor_pts: i64,
    anchor_now: i64,
}

impl Playhead {
    pub fn new(cfg: PlayheadConfig) -> Self {
        Playhead { cfg, mode: Mode::Live, slow: false, anchor_pts: 0, anchor_now: 0 }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn slow(&self) -> bool {
        self.slow
    }

    pub fn speed(&self) -> f64 {
        if self.slow { self.cfg.slow_rate } else { 1.0 }
    }

    /// Position at `now`, or `None` when live (live has no fixed position).
    pub fn position(&self, now: i64) -> Option<i64> {
        match self.mode {
            Mode::Live => None,
            Mode::Paused => Some(self.anchor_pts),
            Mode::Playing => Some(self.anchor_pts + ((now - self.anchor_now) as f64 * self.speed()) as i64),
        }
    }

    /// Playing at the oldest end of the footage (see [`AT_OLDEST_US`]):
    /// Back, Pause and slow motion do nothing there. A paused picture never
    /// counts: it stays as it is, all buttons working, until its footage
    /// ages out and it plays on (or goes live), so everything changes at
    /// that one moment.
    pub fn at_oldest(&self, now: i64, b: Bounds) -> bool {
        self.mode == Mode::Playing
            && self.position(now).is_some_and(|p| b.oldest.is_some_and(|o| p < o + AT_OLDEST_US))
    }

    /// Position, using `live_pts` (the moment on screen while live) when live.
    fn here(&self, now: i64, live_pts: i64) -> i64 {
        self.position(now).unwrap_or(live_pts)
    }

    fn set(&mut self, mode: Mode, pts: i64, now: i64) {
        self.mode = mode;
        self.anchor_pts = pts;
        self.anchor_now = now;
    }

    pub fn go_live(&mut self) {
        self.mode = Mode::Live;
    }

    /// Live → paused on the frame on screen; paused → playing; playing →
    /// paused, except at the oldest end (see [`Self::at_oldest`]).
    pub fn play_pause(&mut self, now: i64, live_pts: i64, b: Bounds) {
        if self.mode == Mode::Playing && self.at_oldest(now, b) {
            return;
        }
        let p = b.clamp(self.here(now, live_pts));
        match self.mode {
            Mode::Live | Mode::Playing => self.set(Mode::Paused, p, now),
            Mode::Paused => self.set(Mode::Playing, p, now),
        }
    }

    /// Pause and jump `back_step` back (from wherever we are, except while
    /// playing at the oldest end). Never forward: a paused picture already
    /// closer to the oldest frame than the margin stays where it is.
    pub fn back(&mut self, now: i64, live_pts: i64, b: Bounds) {
        if self.at_oldest(now, b) {
            return;
        }
        let here = self.here(now, live_pts);
        let to = b.clamp(here - self.cfg.back_step.as_micros() as i64).min(here);
        self.set(Mode::Paused, to, now);
    }

    /// Pause and jump `back_step` forward. Nothing ahead while live. A jump
    /// that reaches the live edge returns to Live (with `auto_live`) or
    /// pauses on the newest frame.
    pub fn forward(&mut self, now: i64, b: Bounds) {
        let Some(p) = self.position(now) else { return };
        let to = p + self.cfg.back_step.as_micros() as i64;
        if self.cfg.auto_live && b.newest.is_some_and(|n| to >= n) {
            self.go_live();
            return;
        }
        self.set(Mode::Paused, b.clamp(to), now);
    }

    /// Slow motion on/off. Stays set across modes; while playing it takes
    /// effect immediately without a jump. While live it starts slow-motion
    /// playback from the moment on screen. Can't be switched on while
    /// playing at the oldest end (only off).
    pub fn toggle_slow(&mut self, now: i64, live_pts: i64, b: Bounds) {
        if !self.slow && self.at_oldest(now, b) {
            return;
        }
        if self.mode == Mode::Live {
            self.slow = true;
            self.set(Mode::Playing, b.clamp(live_pts), now);
            return;
        }
        if let Some(p) = self.position(now) {
            self.anchor_pts = p;
            self.anchor_now = now;
        }
        self.slow = !self.slow;
    }

    /// Change settings. A new slow-motion rate takes effect without a jump.
    pub fn set_config(&mut self, now: i64, cfg: PlayheadConfig) {
        if let Some(p) = self.position(now) {
            self.anchor_pts = p;
            self.anchor_now = now;
        }
        self.cfg = cfg;
    }

    /// Pause at an exact position (timeline scrub, frame step).
    pub fn seek(&mut self, now: i64, pts: i64, b: Bounds) {
        self.set(Mode::Paused, b.clamp(pts), now);
    }

    /// Call once per displayed frame. Keeps the position inside the stored
    /// footage. At the live edge playback returns to Live (with `auto_live`)
    /// or holds there. When the footage it shows ages out of the buffer
    /// (paused, or in slow motion, for longer than the buffer holds), it
    /// returns to Live (with `live_at_oldest`) or plays on at 1× from the
    /// oldest footage, which then keeps pace with the buffer.
    pub fn update(&mut self, now: i64, b: Bounds) {
        let Some(p) = self.position(now) else { return };
        // Slower than real time never catches up with live (it would only
        // "reach" the edge between two frames), so only 1× returns to live.
        if self.mode == Mode::Playing
            && self.cfg.auto_live
            && self.speed() >= 1.0
            && b.newest.is_some_and(|n| p >= n)
        {
            self.go_live();
            return;
        }
        if b.oldest.is_some_and(|o| p < o) {
            if self.cfg.live_at_oldest {
                self.go_live();
            } else {
                self.slow = false;
                self.set(Mode::Playing, b.clamp(p), now);
            }
            return;
        }
        // Ran past the live edge with auto-live off (or in slow motion
        // between two frames): hold at the newest frame. (Never pushed
        // forward from the old end: a paused picture stays put until its
        // footage is gone, see above.)
        let c = b.clamp(p);
        if c < p {
            self.anchor_pts = c;
            self.anchor_now = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000;

    fn bounds(o: i64, n: i64) -> Bounds {
        Bounds { oldest: Some(o), newest: Some(n) }
    }

    #[test]
    fn pause_freezes_the_live_moment_and_play_moves_on() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        let b = bounds(0, 100 * S);
        assert_eq!(ph.position(50 * S), None);
        ph.play_pause(90 * S, 89 * S, b);
        assert_eq!(ph.mode(), Mode::Paused);
        assert_eq!(ph.position(95 * S), Some(89 * S), "paused on the frame that was on screen");
        ph.play_pause(95 * S, 0, b);
        assert_eq!(ph.mode(), Mode::Playing);
        assert_eq!(ph.position(97 * S), Some(91 * S), "1× from where it paused");
        ph.play_pause(97 * S, 0, b);
        assert_eq!(ph.position(120 * S), Some(91 * S));
    }

    #[test]
    fn back_steps_and_clamps_to_oldest() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        let b = bounds(80 * S, 100 * S);
        ph.back(100 * S, 100 * S, b);
        assert_eq!((ph.mode(), ph.position(101 * S)), (Mode::Paused, Some(95 * S)));
        ph.back(101 * S, 0, b);
        assert_eq!(ph.position(101 * S), Some(90 * S));
        for _ in 0..5 {
            ph.back(102 * S, 0, b);
        }
        let first = 80 * S + OLDEST_MARGIN_US;
        assert_eq!(ph.position(102 * S), Some(first), "never before the oldest frame (and a little inside it)");
        // Back while playing pauses.
        ph.play_pause(102 * S, 0, b);
        ph.back(104 * S, 0, b);
        assert_eq!((ph.mode(), ph.position(110 * S)), (Mode::Paused, Some(first)));
    }

    #[test]
    fn slow_motion_halves_speed_without_a_jump() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        let b = bounds(0, 1000 * S);
        ph.seek(0, 10 * S, b);
        ph.play_pause(0, 0, b);
        assert_eq!(ph.position(2 * S), Some(12 * S));
        ph.toggle_slow(2 * S, 0, b);
        assert_eq!(ph.position(2 * S), Some(12 * S), "no jump when switching");
        assert_eq!(ph.position(6 * S), Some(14 * S), "half speed");
        ph.toggle_slow(6 * S, 0, b);
        assert_eq!(ph.position(7 * S), Some(15 * S));
    }

    #[test]
    fn slow_motion_while_live_plays_slowly_from_the_live_moment() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        // Live, the newest frame on screen is at 100 s.
        ph.toggle_slow(100 * S, 100 * S, bounds(0, 100 * S));
        assert!(ph.slow());
        assert_eq!((ph.mode(), ph.position(100 * S)), (Mode::Playing, Some(100 * S)));
        // It falls behind live and doesn't snap back to it: between two
        // frames the playhead can be at or past the newest one.
        for t in 1..=20 {
            let now = 100 * S + t * S / 60;
            ph.update(now, bounds(0, 100 * S));
            assert_eq!(ph.mode(), Mode::Playing, "still playing after {t} display frames");
        }
        // (Held at the newest frame until the next one arrives, then half speed.)
        let held_until = 100 * S + 20 * S / 60;
        ph.update(104 * S, bounds(0, 104 * S));
        let p = 100 * S + (104 * S - held_until) / 2;
        assert_eq!((ph.mode(), ph.position(104 * S)), (Mode::Playing, Some(p)), "half speed");
        // Slow off: 1× from there; Live returns to live as always.
        ph.toggle_slow(104 * S, 0, bounds(0, 104 * S));
        assert_eq!(ph.position(106 * S), Some(p + 2 * S));
        ph.go_live();
        assert_eq!(ph.mode(), Mode::Live);
    }

    #[test]
    fn reaching_the_live_edge_goes_live() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        let b = bounds(0, 100 * S);
        ph.seek(0, 99 * S, b);
        ph.play_pause(0, 0, b);
        ph.update(S / 2, b);
        assert_eq!(ph.mode(), Mode::Playing);
        ph.update(S, b);
        assert_eq!(ph.mode(), Mode::Live);

        let mut ph = Playhead::new(PlayheadConfig { auto_live: false, ..Default::default() });
        ph.seek(0, 99 * S, b);
        ph.play_pause(0, 0, b);
        ph.update(3 * S, b);
        assert_eq!((ph.mode(), ph.position(3 * S)), (Mode::Playing, Some(100 * S)), "holds at the edge");
    }

    #[test]
    fn a_paused_picture_stays_until_its_footage_is_gone() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        ph.seek(0, 10 * S, bounds(0, 60 * S));
        // The oldest footage comes close, frame by frame: nothing moves.
        for k in 0..10 {
            let o = 9 * S + k * S / 10;
            ph.update(S + k * S / 10, bounds(o, o + 60 * S));
            assert_eq!((ph.mode(), ph.position(2 * S)), (Mode::Paused, Some(10 * S)), "oldest {o}");
        }
    }

    #[test]
    fn footage_aging_out_goes_live() {
        // Independent of auto_live (the live edge).
        let mut ph = Playhead::new(PlayheadConfig { auto_live: false, ..Default::default() });
        ph.seek(0, 10 * S, bounds(0, 60 * S));
        ph.update(S, bounds(10 * S + 1, 70 * S));
        assert_eq!(ph.mode(), Mode::Live);
        // Slow motion falls behind until its footage ages out, too.
        let mut ph = Playhead::new(PlayheadConfig::default());
        ph.seek(0, 10 * S, bounds(0, 60 * S));
        ph.toggle_slow(0, 0, bounds(0, 60 * S));
        ph.play_pause(0, 0, bounds(0, 60 * S));
        ph.update(30 * S, bounds(26 * S, 86 * S));
        assert_eq!(ph.mode(), Mode::Live);
    }

    #[test]
    fn footage_aging_out_plays_on_without_auto_live() {
        // Independent of auto_live (the live edge).
        let cfg = PlayheadConfig { live_at_oldest: false, ..Default::default() };
        let mut ph = Playhead::new(cfg);
        ph.seek(0, 10 * S, bounds(0, 60 * S));
        ph.update(S, bounds(10 * S + 1, 70 * S));
        let start = 10 * S + 1 + OLDEST_MARGIN_US;
        assert_eq!((ph.mode(), ph.position(S)), (Mode::Playing, Some(start)), "plays from just inside the oldest footage");
        // At 1×, keeping pace with the buffer: no further jumps.
        for k in 1..=100 {
            let now = S + k * S / 10;
            let o = 10 * S + 1 + k * S / 10;
            ph.update(now, bounds(o, o + 60 * S));
            assert_eq!((ph.mode(), ph.position(now)), (Mode::Playing, Some(start + k * S / 10)));
        }
        // Slow motion that runs out of footage plays on at 1×.
        let mut ph = Playhead::new(cfg);
        ph.seek(0, 10 * S, bounds(0, 60 * S));
        ph.toggle_slow(0, 0, bounds(0, 60 * S));
        ph.play_pause(0, 0, bounds(0, 60 * S));
        ph.update(30 * S, bounds(26 * S, 86 * S));
        assert_eq!((ph.mode(), ph.slow()), (Mode::Playing, false));
        assert_eq!(ph.position(32 * S), Some(26 * S + OLDEST_MARGIN_US + 2 * S));
    }

    #[test]
    fn changing_the_slow_rate_while_playing_does_not_jump() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        let b = bounds(0, 1000 * S);
        ph.seek(0, 10 * S, b);
        ph.toggle_slow(0, 0, b);
        ph.play_pause(0, 0, b);
        assert_eq!(ph.position(4 * S), Some(12 * S));
        ph.set_config(4 * S, PlayheadConfig { slow_rate: 0.25, ..Default::default() });
        assert_eq!(ph.position(4 * S), Some(12 * S));
        assert_eq!(ph.position(8 * S), Some(13 * S));
    }

    #[test]
    fn seek_clamps_to_footage() {
        let mut ph = Playhead::new(PlayheadConfig::default());
        let b = bounds(10 * S, 20 * S);
        ph.seek(0, 5 * S, b);
        assert_eq!(ph.position(0), Some(10 * S + OLDEST_MARGIN_US));
        ph.seek(0, 25 * S, b);
        assert_eq!(ph.position(0), Some(20 * S));
        // No footage at all: position is kept as given.
        ph.seek(0, 7, Bounds::default());
        assert_eq!(ph.position(0), Some(7));
    }

    #[test]
    fn at_the_oldest_end_back_pause_and_slow_do_nothing_while_playing() {
        let b = Bounds { oldest: Some(10 * S), newest: Some(70 * S) };
        let mut ph = Playhead::new(PlayheadConfig { live_at_oldest: false, ..PlayheadConfig::default() });
        // Playing from the oldest end.
        ph.seek(0, 0, b);
        let first = 10 * S + OLDEST_MARGIN_US;
        ph.play_pause(0, 70 * S, b);
        assert_eq!(ph.mode(), Mode::Playing);
        assert!(ph.at_oldest(0, b));
        ph.back(100_000, 70 * S, b);
        assert_eq!((ph.mode(), ph.position(100_000)), (Mode::Playing, Some(first + 100_000)), "back does nothing");
        ph.toggle_slow(100_000, 70 * S, b);
        assert!(!ph.slow(), "slow motion stays off");
        ph.play_pause(100_000, 70 * S, b);
        assert_eq!(ph.mode(), Mode::Playing, "can't pause at the oldest end");
        // Half a second later it is no longer at the oldest end.
        let later = 600_000;
        assert!(!ph.at_oldest(later, b));
        ph.play_pause(later, 70 * S, b);
        assert_eq!(ph.mode(), Mode::Paused);
        // Slow motion already on can still be switched off there.
        ph.seek(later, 0, b);
        ph.play_pause(later, 70 * S, b);
        let mut on = ph.clone();
        on.slow = true;
        on.toggle_slow(later, 70 * S, b);
        assert!(!on.slow());
        // Live is never at the oldest end.
        ph.go_live();
        assert!(!ph.at_oldest(later, b));
    }

    #[test]
    fn a_paused_picture_keeps_its_buttons_until_it_ages_out() {
        // Everything changes at one moment: when the picture plays on.
        let cfg = PlayheadConfig { live_at_oldest: false, ..PlayheadConfig::default() };
        let mut ph = Playhead::new(cfg);
        ph.seek(0, 10 * S, bounds(0, 60 * S));
        // The oldest footage comes right up to the picture: still not "at
        // the oldest end", and Back never jumps forward.
        let close = bounds(10 * S - 100_000, 70 * S);
        ph.update(S, close);
        assert!(!ph.at_oldest(S, close));
        ph.back(S, 0, close);
        assert_eq!((ph.mode(), ph.position(S)), (Mode::Paused, Some(10 * S)), "back stays put");
        // Its footage ages out: it plays on and is at the oldest end.
        let gone = bounds(10 * S + 1, 70 * S);
        ph.update(2 * S, gone);
        assert_eq!(ph.mode(), Mode::Playing);
        assert!(ph.at_oldest(2 * S, gone));
        // Paused at the oldest end, Back stays put there too.
        let b = bounds(10 * S, 70 * S);
        ph.seek(0, 0, b);
        assert!(!ph.at_oldest(0, b));
        ph.back(0, 0, b);
        assert_eq!(ph.position(0), Some(10 * S + OLDEST_MARGIN_US));
    }

    #[test]
    fn forward_jumps_ahead_and_reaches_live() {
        let b = Bounds { oldest: Some(10 * S), newest: Some(70 * S) };
        let mut ph = Playhead::new(PlayheadConfig::default());
        ph.forward(0, b);
        assert_eq!(ph.mode(), Mode::Live, "nothing ahead while live");
        // Playing at 50 s: pauses 5 s later in the footage.
        ph.seek(0, 50 * S, b);
        ph.play_pause(0, 70 * S, b);
        ph.forward(S, b);
        assert_eq!((ph.mode(), ph.position(S)), (Mode::Paused, Some(56 * S)));
        // Into the live edge: back to live.
        ph.seek(S, 66 * S, b);
        ph.forward(S, b);
        assert_eq!(ph.mode(), Mode::Live);
        // Without auto-live it holds on the newest frame.
        let mut hold = Playhead::new(PlayheadConfig { auto_live: false, ..PlayheadConfig::default() });
        hold.seek(0, 66 * S, b);
        hold.forward(0, b);
        assert_eq!((hold.mode(), hold.position(0)), (Mode::Paused, Some(70 * S)));
        // It is the way out of the oldest end.
        hold.seek(0, 0, b);
        hold.play_pause(0, 0, b);
        assert!(hold.at_oldest(0, b));
        hold.forward(0, b);
        assert_eq!(hold.position(0), Some(10 * S + OLDEST_MARGIN_US + 5 * S));
    }
}
