//! Health figures per input (setup mode's Diagnostics and Inputs tabs, and
//! the `--dev` strip). Never shown to the jury.

use std::sync::atomic::Ordering;
use std::time::Instant;

use playback::Engine;
use recorder::Recorder;

#[derive(Debug, Clone, Default)]
pub struct InputHealth {
    pub fps: f64,
    pub encode_ms: f64,
    pub queue_drops: u64,
    pub source_drops: u64,
    pub buffer_s: f64,
    pub buffer_mb: f64,
    pub capacity_mb: f64,
    pub cache_mb: f64,
    pub format: String,
    /// Width, height and frame rate of the newest stored frame, if any.
    pub size: Option<(u32, u32)>,
    pub sized_fps: f64,
}

impl InputHealth {
    pub fn line(&self, n: usize) -> String {
        format!(
            "C{n}  {:>4.1} fps  enc {:.1} ms  drops q{} src{}  buffer {:>4.1} s {:>4.0}/{:.0} MB  cache {:>3.0} MB  · {}",
            self.fps, self.encode_ms, self.queue_drops, self.source_drops, self.buffer_s, self.buffer_mb, self.capacity_mb, self.cache_mb, self.format
        )
    }
}

/// Samples counters once a second.
pub struct Health {
    t: Instant,
    frames: u64,
    prev: Vec<(u64, u64, u64)>,
    pub ui_fps: f64,
    pub inputs: Vec<InputHealth>,
    pub rss_mb: Option<f64>,
}

impl Health {
    pub fn new() -> Self {
        Health { t: Instant::now(), frames: 0, prev: vec![], ui_fps: 0.0, inputs: vec![], rss_mb: None }
    }

    /// Call once per displayed frame.
    pub fn update(&mut self, rec: &Recorder, engine: &Engine) {
        self.frames += 1;
        let el = self.t.elapsed().as_secs_f64();
        if el < 1.0 && self.inputs.len() == rec.inputs.len() {
            return;
        }
        if self.prev.len() != rec.inputs.len() {
            self.prev = vec![(0, 0, 0); rec.inputs.len()];
            self.inputs = vec![InputHealth::default(); rec.inputs.len()];
        }
        self.ui_fps = self.frames as f64 / el.max(1e-3);
        for (i, input) in rec.inputs.iter().enumerate() {
            let s = &input.stats;
            let (cap, enc, enc_us) =
                (s.captured.load(Ordering::Relaxed), s.encoded.load(Ordering::Relaxed), s.encode_us_total.load(Ordering::Relaxed));
            let (pc, pe, pu) = self.prev[i];
            let rs = input.ring.stats();
            self.inputs[i] = InputHealth {
                fps: cap.saturating_sub(pc) as f64 / el.max(1e-3),
                encode_ms: if enc > pe { (enc_us - pu) as f64 / (enc - pe) as f64 / 1000.0 } else { 0.0 },
                queue_drops: s.queue_dropped.load(Ordering::Relaxed),
                source_drops: s.source_dropped.load(Ordering::Relaxed),
                buffer_s: rs.span().as_secs_f64(),
                buffer_mb: rs.bytes_used as f64 / 1_048_576.0,
                capacity_mb: rs.capacity_bytes as f64 / 1_048_576.0,
                cache_mb: engine.cache_stats(i).bytes as f64 / 1_048_576.0,
                format: s.format.lock().clone(),
                size: input.ring.newest().map(|m| (m.width, m.height)),
                sized_fps: s.sized_for_mfps.load(Ordering::Relaxed) as f64 / 1000.0,
            };
            self.prev[i] = (cap, enc, enc_us);
        }
        self.rss_mb = recorder::process_rss_bytes().map(|b| b as f64 / 1_048_576.0);
        self.frames = 0;
        self.t = Instant::now();
    }
}
