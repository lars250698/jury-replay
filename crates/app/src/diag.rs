//! Health figures per input (setup mode's Diagnostics and Inputs tabs, and
//! the `--dev` strip), and the events that go into the log: signal lost and
//! back, format changes, drops, restarts after internal errors, buffer
//! growth, and a status line every few minutes. Never shown to the jury.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use playback::Engine;
use recorder::Recorder;

use crate::log;

/// No frame for this long = no signal (same as the jury screen).
pub const NO_SIGNAL_AFTER: Duration = Duration::from_secs(1);
/// Drops and encode errors are summed up and logged at most this often.
const DROP_REPORT_EVERY: Duration = Duration::from_secs(60);
/// How often a status line goes into the log.
const STATUS_EVERY: Duration = Duration::from_secs(300);
/// A camera that hasn't sent anything this long after start is logged.
const NO_SIGNAL_AT_START: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default)]
pub struct InputHealth {
    pub fps: f64,
    pub encode_ms: f64,
    pub queue_drops: u64,
    pub source_drops: u64,
    /// Frames left out on purpose: the source sends faster than the
    /// frame-rate limit.
    pub thinned: u64,
    pub buffer_s: f64,
    pub window_s: f64,
    pub buffer_mb: f64,
    pub capacity_mb: f64,
    pub cache_mb: f64,
    pub format: String,
    /// Width, height of the newest stored frame, if any.
    pub size: Option<(u32, u32)>,
    pub sized_fps: f64,
    pub has_signal: bool,
    /// Times the signal went away since recording started.
    pub signal_losses: u64,
    /// Restarts after internal errors (recording and decode threads).
    pub restarts: u64,
    pub last_error: Option<String>,
    /// Times the buffer was enlarged because pictures needed more room.
    pub buffer_grown: u64,
    pub encode_errors: u64,
}

impl InputHealth {
    pub fn line(&self, n: usize) -> String {
        format!(
            "C{n}  {:>4.1} fps  enc {:.1} ms  drops q{} src{} thin{}  buffer {:>4.1} s {:>4.0}/{:.0} MB  cache {:>3.0} MB  · {}",
            self.fps, self.encode_ms, self.queue_drops, self.source_drops, self.thinned, self.buffer_s, self.buffer_mb, self.capacity_mb, self.cache_mb, self.format
        )
    }
}

/// What was last seen of one input, to notice changes.
#[derive(Debug, Clone, Default)]
struct Seen {
    captured: u64,
    encoded: u64,
    encode_us: u64,
    signal: Option<bool>,
    lost_at: Option<Instant>,
    format: Option<(usize, usize, i64)>,
    drops_reported: (u64, u64, u64, u64),
    restarts: u64,
    playback_restarts: u64,
    buffer_grown: u64,
    warned_no_signal_at_start: bool,
}

/// Samples counters once a second and logs what changed.
pub struct Health {
    t: Instant,
    started: Instant,
    frames: u64,
    seen: Vec<Seen>,
    cpu: Option<Duration>,
    last_drop_report: Instant,
    last_status: Instant,
    pub ui_fps: f64,
    pub inputs: Vec<InputHealth>,
    pub rss_mb: Option<f64>,
    /// Share of all CPU cores used by this process (0–100).
    pub cpu_pct: Option<f64>,
    pub cores: usize,
}

impl Health {
    pub fn new() -> Self {
        let now = Instant::now();
        Health {
            t: now,
            started: now,
            frames: 0,
            seen: vec![],
            cpu: recorder::process_cpu_time(),
            last_drop_report: now,
            last_status: now,
            ui_fps: 0.0,
            inputs: vec![],
            rss_mb: None,
            cpu_pct: None,
            cores: std::thread::available_parallelism().map_or(1, |n| n.get()),
        }
    }

    /// Forget the per-input history (call after recording restarts: the
    /// new recorder's counters start from zero).
    pub fn reset(&mut self) {
        self.seen.clear();
        self.inputs.clear();
        self.started = Instant::now();
    }

    /// Call once per displayed frame. `names[i]` is how camera `i` is
    /// called in the log.
    pub fn update(&mut self, rec: &Recorder, engine: &Engine, names: &[String]) {
        self.frames += 1;
        let el = self.t.elapsed().as_secs_f64();
        if el < 1.0 && self.inputs.len() == rec.inputs.len() {
            return;
        }
        if self.seen.len() != rec.inputs.len() {
            self.seen = vec![Seen::default(); rec.inputs.len()];
            self.inputs = vec![InputHealth::default(); rec.inputs.len()];
        }
        let now = Instant::now();
        let el = el.max(1e-3);
        self.ui_fps = self.frames as f64 / el;
        let report_drops = now - self.last_drop_report >= DROP_REPORT_EVERY;
        for (i, input) in rec.inputs.iter().enumerate() {
            let name = names.get(i).cloned().unwrap_or_else(|| format!("Camera {}", i + 1));
            let s = &input.stats;
            let seen = &mut self.seen[i];
            let (cap, enc, enc_us) = (s.captured.load(Ordering::Relaxed), s.encoded.load(Ordering::Relaxed), s.encode_us_total.load(Ordering::Relaxed));
            let rs = input.ring.stats();
            let cache = engine.cache_stats(i);
            let h = &mut self.inputs[i];
            h.fps = cap.saturating_sub(seen.captured) as f64 / el;
            h.encode_ms = if enc > seen.encoded { enc_us.saturating_sub(seen.encode_us) as f64 / (enc - seen.encoded) as f64 / 1000.0 } else { 0.0 };
            h.queue_drops = s.queue_dropped.load(Ordering::Relaxed);
            h.source_drops = s.source_dropped.load(Ordering::Relaxed);
            h.thinned = s.rate_skipped.load(Ordering::Relaxed);
            h.encode_errors = s.encode_errors.load(Ordering::Relaxed);
            // In the operator's terms: the headroom recorded on top of the
            // set length doesn't count.
            let headroom = playback::BUFFER_HEADROOM.as_secs_f64();
            h.window_s = (input.ring.window().as_secs_f64() - headroom).max(0.0);
            h.buffer_s = rs.span().as_secs_f64().min(h.window_s);
            h.buffer_mb = rs.bytes_used as f64 / 1_048_576.0;
            h.capacity_mb = rs.capacity_bytes as f64 / 1_048_576.0;
            h.cache_mb = cache.bytes as f64 / 1_048_576.0;
            h.format = s.format.lock().clone();
            h.size = input.ring.newest().map(|m| (m.width, m.height));
            h.sized_fps = s.sized_for_mfps.load(Ordering::Relaxed) as f64 / 1000.0;
            h.buffer_grown = s.buffer_grown.load(Ordering::Relaxed);
            let rec_restarts = s.restarts.load(Ordering::Relaxed);
            h.restarts = rec_restarts + cache.restarts;
            h.last_error = s.last_error.lock().clone();
            (seen.captured, seen.encoded, seen.encode_us) = (cap, enc, enc_us);

            // Signal lost / back.
            let signal = s.has_signal(NO_SIGNAL_AFTER);
            h.has_signal = signal;
            match (seen.signal, signal) {
                (None | Some(false), true) => {
                    match seen.lost_at.take() {
                        Some(t) => log::info(format!("{name}: signal back after {:.1} s", t.elapsed().as_secs_f64())),
                        None => log::info(format!("{name}: receiving ({})", input.config_source())),
                    }
                    seen.signal = Some(true);
                }
                (Some(true), false) => {
                    log::warn(format!("{name}: no signal ({})", input.config_source()));
                    h.signal_losses += 1;
                    seen.lost_at = Some(now);
                    seen.signal = Some(false);
                }
                (None, false) if !seen.warned_no_signal_at_start && now - self.started >= NO_SIGNAL_AT_START => {
                    log::warn(format!("{name}: no signal yet ({}; status: {})", input.config_source(), h.format));
                    seen.warned_no_signal_at_start = true;
                }
                _ => {}
            }

            // Format changes (size or declared frame rate).
            if let Some(f) = input.live_frame() {
                let fmt = (f.width, f.height, (f.fps * 100.0).round() as i64);
                if seen.format != Some(fmt) {
                    let what = format!("{}x{} at {:.2} fps", f.width, f.height, f.fps);
                    match seen.format {
                        None => log::info(format!("{name}: format {what}")),
                        Some(_) => log::warn(format!("{name}: format changed to {what}")),
                    }
                    seen.format = Some(fmt);
                }
            }

            // Restarts after internal errors.
            if rec_restarts > seen.restarts {
                log::error(format!(
                    "{name}: recording restarted after an internal error ({} so far): {}",
                    rec_restarts,
                    h.last_error.as_deref().unwrap_or("?")
                ));
                seen.restarts = rec_restarts;
            }
            if cache.restarts > seen.playback_restarts {
                log::error(format!("{name}: picture decoding restarted after an internal error ({} so far)", cache.restarts));
                seen.playback_restarts = cache.restarts;
            }
            if h.buffer_grown > seen.buffer_grown {
                log::info(format!(
                    "{name}: buffer enlarged to {:.0} MB, the pictures need more room than estimated (held {:.1} of {:.0} s)",
                    h.capacity_mb, h.buffer_s, h.window_s
                ));
                seen.buffer_grown = h.buffer_grown;
            }

            // Drops, summed up per minute.
            if report_drops {
                let now_drops = (h.queue_drops, h.source_drops, h.encode_errors, h.thinned);
                let (q, src, e, thin) = (
                    now_drops.0 - seen.drops_reported.0.min(now_drops.0),
                    now_drops.1 - seen.drops_reported.1.min(now_drops.1),
                    now_drops.2 - seen.drops_reported.2.min(now_drops.2),
                    now_drops.3 - seen.drops_reported.3.min(now_drops.3),
                );
                if q + src + e > 0 {
                    log::warn(format!("{name}: in the last minute {q} frames dropped (encoder busy), {src} lost by the source, {e} encode errors"));
                }
                if thin > 0 {
                    log::info(format!("{name}: in the last minute {thin} frames left out on purpose (the source sends faster than the frame-rate limit)"));
                }
                seen.drops_reported = now_drops;
            }
        }
        if report_drops {
            self.last_drop_report = now;
        }

        let cpu = recorder::process_cpu_time();
        self.cpu_pct = match (cpu, self.cpu) {
            (Some(c), Some(p)) => Some((c.saturating_sub(p).as_secs_f64() / el / self.cores as f64 * 100.0).clamp(0.0, 100.0)),
            _ => None,
        };
        self.cpu = cpu;
        self.rss_mb = recorder::process_memory_bytes().map(|b| b as f64 / 1_048_576.0);
        self.frames = 0;
        self.t = now;

        if now - self.last_status >= STATUS_EVERY {
            self.last_status = now;
            log::info(self.status_line());
        }
    }

    /// One line with the state of everything, for the log.
    pub fn status_line(&self) -> String {
        let mut s = format!(
            "status: CPU {}, memory {}, screen {:.0} fps",
            self.cpu_pct.map_or("?".into(), |c| format!("{c:.0} %")),
            self.rss_mb.map_or("?".into(), |m| format!("{:.2} GB", m / 1024.0)),
            self.ui_fps
        );
        for (i, h) in self.inputs.iter().enumerate() {
            s += &format!(
                "; C{} {} {:.1} fps, buffer {:.1}/{:.0} s {:.0}/{:.0} MB, drops {}+{}",
                i + 1,
                if h.has_signal { "ok" } else { "NO SIGNAL" },
                h.fps,
                h.buffer_s,
                h.window_s,
                h.buffer_mb,
                h.capacity_mb,
                h.queue_drops,
                h.source_drops
            );
        }
        s
    }
}

trait SourceName {
    fn config_source(&self) -> String;
}

impl SourceName for recorder::Input {
    fn config_source(&self) -> String {
        match &self.config.source {
            recorder::SourceKind::Ndi(n) => format!("NDI {n}"),
            recorder::SourceKind::Synthetic { .. } => "test camera".into(),
            recorder::SourceKind::Device { name, .. } => format!("camera {name}"),
            recorder::SourceKind::Stream(url) => format!("stream {}", stream::redact(url)),
        }
    }
}
