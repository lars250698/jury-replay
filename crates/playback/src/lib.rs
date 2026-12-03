//! Playback engine: one shared playhead over all inputs.
//!
//! ```text
//! UI thread ── Engine::act(Action) / Engine::tick() ──► View (one picture per tile)
//!                  │ requests (latest-wins)
//!                  ▼
//! worker per input ─ live:   newest raw frame ─► converted picture
//!                  └ replay: Ring ─► JPEG decode ─► cache (LRU, decode-ahead)
//! ```
//!
//! While live, tiles show the newest *raw* frames (no codec round-trip).
//! In replay each tile shows its input's newest frame at or before the
//! playhead, so all angles show the same moment even at different frame
//! rates. A tile never goes blank while it waits: it keeps the picture it
//! showed last until the right one is ready (usually within one frame).

pub mod playhead;
mod worker;

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use buffer::{Ring, clock};
use codec::YuvImage;
use parking_lot::Mutex;
use recorder::LiveFrame;

pub use codec::Scale;
pub use playhead::{AT_OLDEST_US, BUFFER_HEADROOM, Bounds, Mode, OLDEST_MARGIN_US, Playhead, PlayheadConfig};
use worker::{Direction, Shared, Work};

/// Inputs whose oldest frames are this close together count as having
/// started together (see [`Engine::bounds`]).
const OLDEST_SPREAD_US: i64 = 1_000_000;

/// The live slot of one input (see [`recorder::Input::live`]).
pub type LiveSlot = Arc<Mutex<Option<Arc<LiveFrame>>>>;
/// Called from worker threads when a new picture is ready (e.g. request a repaint).
pub type Notify = Arc<dyn Fn() + Send + Sync>;

/// A picture ready to show.
#[derive(Debug)]
pub struct Picture {
    /// Unique per picture: upload to the GPU only when it changes.
    pub id: u64,
    /// The frame's time on the shared clock.
    pub pts_us: i64,
    /// Ring sequence number, or `None` for a live (raw) picture.
    pub seq: Option<u64>,
    pub scale: Scale,
    pub image: YuvImage,
}

impl Picture {
    fn bytes(&self) -> usize {
        self.image.y.len() + self.image.u.len() + self.image.v.len()
    }
}

/// What the jury (or a test) can do. Keyboard, mouse and later a HID device
/// all produce these.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Live,
    Back,
    /// Jump forward by the back step (the mirror of `Back`).
    Forward,
    PlayPause,
    ToggleSlow,
    /// Step frames (negative = back) on the focused camera, or the fastest one.
    Step(i64),
    /// Pause at this time (shared clock, µs): timeline scrubbing.
    Seek(i64),
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub playhead: PlayheadConfig,
    /// Decoded-frame cache per input. A 1080p frame is about 3 MB at full
    /// size and 0.8 MB at half size.
    pub cache_bytes_per_input: usize,
    /// Frames decoded ahead of the playhead (and behind it, when paused).
    pub decode_ahead: usize,
}

impl Default for EngineConfig {
    fn default() -> Self {
        EngineConfig { playhead: PlayheadConfig::default(), cache_bytes_per_input: 160 << 20, decode_ahead: 8 }
    }
}

/// One input as the engine needs it.
#[derive(Clone)]
pub struct EngineInput {
    pub ring: Arc<Ring>,
    pub live: LiveSlot,
}

impl From<&recorder::Input> for EngineInput {
    fn from(i: &recorder::Input) -> Self {
        EngineInput { ring: i.ring.clone(), live: i.live.clone() }
    }
}

/// Snapshot for drawing one frame of the UI.
#[derive(Debug, Clone)]
pub struct View {
    pub mode: Mode,
    pub slow: bool,
    /// Playhead time; `None` while live.
    pub position: Option<i64>,
    /// How far behind live the playhead is.
    pub behind: Option<Duration>,
    pub bounds: Bounds,
    /// Playing at the oldest end of the footage: Back, Pause and slow
    /// motion (on) do nothing. Never while paused.
    pub at_oldest: bool,
    /// Shared-clock time this view was made.
    pub now: i64,
    /// Picture per tile; `None` when the input has nothing to show for this moment.
    pub tiles: Vec<Option<Arc<Picture>>>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CacheStats {
    pub bytes: usize,
    pub hits: u64,
    pub misses: u64,
    /// Times the decode worker restarted after a panic.
    pub restarts: u64,
}

struct Tile {
    input: EngineInput,
    shared: Arc<Shared>,
    shown: Option<Arc<Picture>>,
    thread: Option<JoinHandle<()>>,
    /// Sync offset: this camera is shown this much later than it arrived
    /// (µs, ≥ 0), live and in replay, so it lines up with slower cameras.
    delay_us: i64,
}

pub struct Engine {
    playhead: Playhead,
    tiles: Vec<Tile>,
    focus: Option<usize>,
}

impl Engine {
    pub fn new(inputs: Vec<EngineInput>, cfg: EngineConfig, notify: Notify) -> Self {
        let tiles = inputs
            .into_iter()
            .enumerate()
            .map(|(i, input)| {
                let shared = Arc::new(Shared::new(cfg.cache_bytes_per_input));
                let (s, r, l, n) = (shared.clone(), input.ring.clone(), input.live.clone(), notify.clone());
                let ahead = cfg.decode_ahead;
                let thread = std::thread::Builder::new()
                    .name(format!("playback-{}", i + 1))
                    .spawn(move || {
                        // A panic (e.g. a corrupt frame hitting a decoder bug) restarts
                        // the worker instead of freezing this camera for the day.
                        loop {
                            let run = std::panic::AssertUnwindSafe(|| worker::run(s.clone(), r.clone(), l.clone(), ahead, n.clone()));
                            if std::panic::catch_unwind(run).is_ok() || s.stopping() {
                                return;
                            }
                            s.restarts.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            std::thread::sleep(std::time::Duration::from_millis(200));
                        }
                    })
                    .expect("spawn playback worker");
                Tile { input, shared, shown: None, thread: Some(thread), delay_us: 0 }
            })
            .collect();
        Engine { playhead: Playhead::new(cfg.playhead), tiles, focus: None }
    }

    pub fn mode(&self) -> Mode {
        self.playhead.mode()
    }

    pub fn config(&self) -> PlayheadConfig {
        self.playhead.cfg
    }

    /// Change Back step, slow-motion rate or auto-live; applies at once.
    pub fn set_config(&mut self, cfg: PlayheadConfig) {
        if cfg != self.playhead.cfg {
            self.playhead.set_config(clock::now_us(), cfg);
        }
    }

    /// Sync offsets per tile (missing entries = none). Each camera is shown
    /// that much later than it arrived; applies at once, live and in replay.
    pub fn set_delays(&mut self, delays: &[Duration]) {
        for (i, t) in self.tiles.iter_mut().enumerate() {
            t.delay_us = delays.get(i).map_or(0, |d| d.as_micros() as i64);
        }
    }

    pub fn delays(&self) -> Vec<Duration> {
        self.tiles.iter().map(|t| Duration::from_micros(t.delay_us as u64)).collect()
    }

    /// The enlarged camera: shown at full size and used for frame steps.
    /// `None` = multiview (all tiles at half size).
    pub fn set_focus(&mut self, focus: Option<usize>) {
        self.focus = focus.filter(|&i| i < self.tiles.len());
    }

    pub fn focus(&self) -> Option<usize> {
        self.focus
    }

    fn scale(&self, i: usize) -> Scale {
        if self.focus == Some(i) { Scale::Full } else { Scale::Half }
    }

    /// Oldest usable moment and newest frame (stored or live) across all inputs.
    /// The newest live frame counts because it's what was on screen when the
    /// jury paused, even if the encoder hasn't stored it yet.
    pub fn bounds(&self) -> Bounds {
        let mut b = Bounds::default();
        let mut newest = |pts: i64| b.newest = Some(b.newest.map_or(pts, |x: i64| x.max(pts)));
        for t in &self.tiles {
            if let Some(n) = t.input.ring.newest() {
                newest(n.pts_us);
            }
            if let Some(f) = t.input.live.lock().as_ref() {
                newest(f.pts_us);
            }
        }
        // Oldest: the moment from which every input that started (or still
        // has footage) at about the same time can show a frame. Inputs whose
        // footage begins much later (connected later) don't hold the others back.
        // A delayed camera can show a moment only `delay` after its oldest frame.
        let oldest: Vec<i64> = self.tiles.iter().filter_map(|t| t.input.ring.oldest().map(|m| m.pts_us + t.delay_us)).collect();
        if let Some(&first) = oldest.iter().min() {
            b.oldest = oldest.iter().copied().filter(|&o| o - first <= OLDEST_SPREAD_US).max();
        }
        b
    }

    /// The moment on screen while live: the newest picture shown (a delayed
    /// camera's picture counts at the moment it stands for).
    fn live_pts(&self, now: i64, b: Bounds) -> i64 {
        self.tiles
            .iter()
            .filter_map(|t| {
                let p = t.shown.as_ref()?;
                if t.delay_us == 0 {
                    p.seq.is_none().then_some(p.pts_us)
                } else {
                    Some((p.pts_us + t.delay_us).min(now))
                }
            })
            .max()
            .or(b.newest)
            .unwrap_or(now)
    }

    pub fn act(&mut self, a: Action) {
        self.act_at(a, clock::now_us());
    }

    pub fn act_at(&mut self, a: Action, now: i64) {
        let b = self.bounds();
        let live_pts = self.live_pts(now, b);
        let ph = &mut self.playhead;
        match a {
            Action::Live => ph.go_live(),
            Action::Back => ph.back(now, live_pts, b),
            Action::Forward => ph.forward(now, b),
            Action::PlayPause => ph.play_pause(now, live_pts, b),
            Action::ToggleSlow => ph.toggle_slow(now, live_pts, b),
            Action::Seek(pts) => ph.seek(now, pts, b),
            Action::Step(n) => {
                let here = ph.position(now).unwrap_or(live_pts);
                // Step through the reference camera's own frames (in its time).
                if let Some((r, d)) = self.reference_ring()
                    && let Some(m) = r.step_from(here - d, n)
                {
                    self.playhead.seek(now, m.pts_us + d, b);
                } else {
                    self.playhead.seek(now, here, b);
                }
            }
        }
    }

    /// Ring that defines "one frame" for stepping: the focused camera, else
    /// the input with the highest frame rate in its buffer.
    /// The ring frame steps follow, and that camera's delay.
    fn reference_ring(&self) -> Option<(&Arc<Ring>, i64)> {
        if let Some(t) = self.focus.and_then(|f| self.tiles.get(f))
            && !t.input.ring.is_empty()
        {
            return Some((&t.input.ring, t.delay_us));
        }
        self.tiles
            .iter()
            .filter(|t| t.input.ring.len() >= 2)
            .max_by(|a, b| fps_of(&a.input.ring).total_cmp(&fps_of(&b.input.ring)))
            .map(|t| (&t.input.ring, t.delay_us))
    }

    pub fn tick(&mut self) -> View {
        self.tick_at(clock::now_us())
    }

    /// Advance the playhead to `now`, update worker requests and return what to show.
    pub fn tick_at(&mut self, now: i64) -> View {
        let b = self.bounds();
        self.playhead.update(now, b);
        let mode = self.playhead.mode();
        let position = self.playhead.position(now);
        let dir = if mode == Mode::Playing { Direction::Forward } else { Direction::Both };
        for i in 0..self.tiles.len() {
            let scale = self.scale(i);
            let t = &mut self.tiles[i];
            // A delayed camera shows stored frames even while live.
            let at = match position {
                None if t.delay_us > 0 => Some(now - t.delay_us),
                None => None,
                Some(pos) => Some(pos - t.delay_us),
            };
            match at {
                None => {
                    t.shared.request(Work::Live, scale);
                    if let Some(p) = t.shared.live_picture.lock().clone() {
                        t.shown = Some(p);
                    }
                }
                Some(pos) => {
                    // Drop the old live picture so going live later never
                    // flashes a frame from before the replay.
                    t.shared.live_picture.lock().take();
                    let Some(m) = t.input.ring.meta_at(pos) else {
                        // Nothing recorded this early for this input.
                        t.shown = None;
                        continue;
                    };
                    // A shown picture newer than the ring's frame, but not past
                    // the playhead, is the better match: it's the live frame we
                    // paused on, not yet encoded into the ring.
                    if t.shown.as_ref().is_some_and(|p| p.pts_us > m.pts_us && p.pts_us <= pos) {
                        continue;
                    }
                    // Live with a delay always moves forward.
                    let dir = if position.is_none() { Direction::Forward } else { dir };
                    t.shared.request(Work::Replay { target: m.seq, dir }, scale);
                    let mut cache = t.shared.cache.lock();
                    if let Some(p) = cache.get(m.seq, scale) {
                        t.shown = Some(p);
                    } else if let Some(p) = cache.any(m.seq) {
                        t.shown = Some(p);
                    }
                    // Otherwise keep showing the previous picture until it decodes.
                }
            }
        }
        View {
            mode,
            slow: self.playhead.slow(),
            position,
            behind: position.map(|p| Duration::from_micros((now - p).max(0) as u64)),
            bounds: b,
            at_oldest: self.playhead.at_oldest(now, b),
            now,
            tiles: self.tiles.iter().map(|t| t.shown.clone()).collect(),
        }
    }

    pub fn cache_stats(&self, input: usize) -> CacheStats {
        self.tiles
            .get(input)
            .map(|t| {
                let c = t.shared.cache.lock();
                CacheStats { bytes: c.bytes(), hits: c.hits, misses: c.misses, restarts: t.shared.restarts.load(std::sync::atomic::Ordering::Relaxed) }
            })
            .unwrap_or_default()
    }
}

fn fps_of(r: &Ring) -> f64 {
    let s = r.stats();
    let span = s.span().as_secs_f64();
    if span > 0.0 { (s.frames - 1) as f64 / span } else { 0.0 }
}

impl Drop for Engine {
    fn drop(&mut self) {
        for t in &self.tiles {
            t.shared.stop();
        }
        for t in &mut self.tiles {
            if let Some(h) = t.thread.take() {
                let _ = h.join();
            }
        }
    }
}

#[cfg(test)]
mod tests;
