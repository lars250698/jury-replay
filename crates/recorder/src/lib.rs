//! Ingest: video sources → JPEG encoder threads → ring buffers.
//!
//! Each input runs two threads:
//!
//! ```text
//! capture thread ── raw UYVY frame (Arc) ─┬─► live slot (latest frame, for the live view)
//!                                         └─► bounded queue ─► encoder thread ─► Ring
//! ```
//!
//! The capture thread never blocks on the encoder: when the queue is full the
//! frame is dropped from the recording (and counted), but the live view still
//! gets it. One encoder thread per input keeps that input's frames in order,
//! which the ring requires.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use buffer::{Ring, clock};
use codec::{Encoder, Subsampling, UyvyFrame};
use crossbeam_channel::{Receiver as ChanRx, Sender as ChanTx, TrySendError, bounded};
use parking_lot::Mutex;

mod source;
pub use source::{CaptureStatus, NdiSource, RawFrame, Source, SyntheticSource};

/// Where an input's video comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceKind {
    /// An NDI source by its full name, e.g. "HOST (Front cam)".
    Ndi(String),
    /// A generated test scene (camera number selects the look).
    Synthetic { width: usize, height: usize, fps: u32, camera: u8 },
}

#[derive(Debug, Clone)]
pub struct InputConfig {
    pub label: String,
    pub source: SourceKind,
    /// Subtracted from arrival time, to line up a camera that lags the others.
    pub offset: Duration,
}

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    /// How much footage each ring keeps.
    pub window: Duration,
    pub jpeg_quality: u8,
    pub subsampling: Subsampling,
    /// JPEG size budget used to size each ring (see [`buffer::capacity_for`]).
    pub bytes_per_pixel: f64,
    /// Hard cap per input, whatever the estimate says.
    pub max_bytes_per_input: usize,
    /// Highest frame rate recorded; faster sources are thinned to this.
    pub max_fps: f64,
    /// Largest frame accepted (pixels). Bigger frames are refused.
    pub max_pixels: usize,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        RecorderConfig {
            window: Duration::from_secs(60),
            jpeg_quality: 85,
            subsampling: Subsampling::S420,
            // Measured ~0.11 B/px (q85, 4:2:0, noisy 1080p); margin for real cameras.
            bytes_per_pixel: 0.15,
            // 1080p60 for 60 s needs ~1.9 GB; this leaves room for longer windows.
            max_bytes_per_input: 4 << 30,
            max_fps: 60.0,
            // Up to 4096×2304 (covers UHD); the venue uses 1080p.
            max_pixels: 4096 * 2304,
        }
    }
}

/// A raw frame as captured, shared between the live slot and the encoder.
pub struct LiveFrame {
    pub pts_us: i64,
    pub width: usize,
    pub height: usize,
    /// Tightly packed UYVY (stride = width * 2).
    pub uyvy: Vec<u8>,
    pub fps: f64,
    pub sender_ts: Option<i64>,
}

impl LiveFrame {
    pub fn as_uyvy(&self) -> UyvyFrame<'_> {
        UyvyFrame { width: self.width, height: self.height, stride: self.width * 2, data: &self.uyvy }
    }
}

/// Counters for one input. All values are cumulative unless noted.
#[derive(Default)]
pub struct InputStats {
    pub captured: AtomicU64,
    /// Frames the source itself reports as dropped (NDI receive drops).
    pub source_dropped: AtomicU64,
    /// Frames not recorded because the encoder queue was full.
    pub queue_dropped: AtomicU64,
    pub encoded: AtomicU64,
    pub encode_us_total: AtomicU64,
    pub encode_errors: AtomicU64,
    /// Frames not recorded because the source is faster than `max_fps`.
    pub rate_skipped: AtomicU64,
    /// Frames refused because they exceed `max_pixels`.
    pub oversize_refused: AtomicU64,
    /// Arrival rate measured from frame intervals, in milli-fps (smoothed).
    pub measured_mfps: AtomicU64,
    /// Frame rate the ring is currently sized for, in milli-fps.
    pub sized_for_mfps: AtomicU64,
    /// Shared-clock time of the last captured frame (µs); 0 = never.
    pub last_frame_us: AtomicI64,
    /// e.g. "1920x1080 UYVY 50/1", or a status like "connecting".
    pub format: Mutex<String>,
}

impl InputStats {
    pub fn measured_fps(&self) -> f64 {
        self.measured_mfps.load(Ordering::Relaxed) as f64 / 1000.0
    }

    /// Has the input delivered a frame within `within`?
    pub fn has_signal(&self, within: Duration) -> bool {
        let last = self.last_frame_us.load(Ordering::Relaxed);
        last != 0 && clock::now_us() - last <= within.as_micros() as i64
    }
}

/// Resident memory of this process in bytes (current on macOS, peak on
/// other Unix systems; `None` where not available yet, e.g. Windows).
pub fn process_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    // SAFETY: proc_pidinfo writes at most `size` bytes into `info`.
    unsafe {
        let mut info: libc::proc_taskinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        let n = libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, &mut info as *mut _ as *mut libc::c_void, size);
        if n == size {
            return Some(info.pti_resident_size);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    // SAFETY: getrusage fills the struct we pass.
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
            return Some(ru.ru_maxrss as u64 * 1024);
        }
    }
    None
}

/// One running input: its ring, live slot and counters.
pub struct Input {
    pub config: InputConfig,
    pub ring: Arc<Ring>,
    pub live: Arc<Mutex<Option<Arc<LiveFrame>>>>,
    pub stats: Arc<InputStats>,
    threads: Vec<JoinHandle<()>>,
}

impl Input {
    /// The most recent captured frame (for the live view).
    pub fn live_frame(&self) -> Option<Arc<LiveFrame>> {
        self.live.lock().clone()
    }
}

/// Records all configured inputs until dropped (or [`Recorder::stop`]).
pub struct Recorder {
    pub inputs: Vec<Input>,
    stop: Arc<AtomicBool>,
}

impl Recorder {
    /// Start recording. `ndi` is required if any input is an NDI source.
    /// Fails if any input can't be started.
    pub fn start(cfg: &RecorderConfig, inputs: Vec<InputConfig>, ndi: Option<&ndi::Ndi>) -> Result<Self, String> {
        let (rec, failed) = Self::start_each(cfg, inputs, ndi);
        match failed.into_iter().next() {
            Some((_, e)) => Err(e),
            None => Ok(rec),
        }
    }

    /// Start every input that can be started. Returns the recorder (with the
    /// inputs that started, in order) and, for each input that couldn't be
    /// started, its index in `inputs` and why.
    pub fn start_each(cfg: &RecorderConfig, inputs: Vec<InputConfig>, ndi: Option<&ndi::Ndi>) -> (Self, Vec<(usize, String)>) {
        let stop = Arc::new(AtomicBool::new(false));
        let mut running = Vec::new();
        let mut failed = Vec::new();
        for (idx, ic) in inputs.into_iter().enumerate() {
            let source: Result<Box<dyn Source>, String> = match &ic.source {
                SourceKind::Ndi(name) => match ndi {
                    None => Err("NDI runtime not available".to_owned()),
                    Some(ndi) => NdiSource::new(ndi, name, &format!("Jury Replay {}", idx + 1))
                        .map(|s| Box::new(s) as Box<dyn Source>)
                        .map_err(|e| e.to_string()),
                },
                SourceKind::Synthetic { width, height, fps, camera } => {
                    Ok(Box::new(SyntheticSource::new(*width, *height, *fps, *camera)))
                }
            };
            match source {
                Ok(src) => running.push(spawn_input(running.len(), ic, src, cfg.clone(), stop.clone())),
                Err(e) => failed.push((idx, e)),
            }
        }
        (Recorder { inputs: running, stop }, failed)
    }

    /// Stop all threads and wait for them.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for input in &mut self.inputs {
            for t in input.threads.drain(..) {
                let _ = t.join();
            }
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_input(idx: usize, config: InputConfig, mut source: Box<dyn Source>, cfg: RecorderConfig, stop: Arc<AtomicBool>) -> Input {
    let ring = Arc::new(Ring::new(cfg.window));
    let live: Arc<Mutex<Option<Arc<LiveFrame>>>> = Arc::new(Mutex::new(None));
    let stats = Arc::new(InputStats::default());
    *stats.format.lock() = "connecting".into();
    let (tx, rx): (ChanTx<Arc<LiveFrame>>, ChanRx<Arc<LiveFrame>>) = bounded(4);
    let offset_us = config.offset.as_micros() as i64;
    let max_pixels = cfg.max_pixels;

    let capture = {
        let (live, stats, stop) = (live.clone(), stats.clone(), stop.clone());
        std::thread::Builder::new()
            .name(format!("capture-{}", idx + 1))
            .spawn(move || {
                let mut last_pts = i64::MIN;
                let mut last_arrival: Option<i64> = None;
                let mut interval_us = 0.0f64; // smoothed frame interval
                let mut samples = 0u32; // intervals since the last gap
                let mut last_format_update = Instant::now() - Duration::from_secs(10);
                while !stop.load(Ordering::Relaxed) {
                    let status = source.capture(Duration::from_millis(200), &mut |raw: RawFrame<'_>| {
                        let now = clock::now_us();
                        let (w, h) = (raw.frame.width, raw.frame.height);
                        if w * h > max_pixels {
                            stats.oversize_refused.fetch_add(1, Ordering::Relaxed);
                            *stats.format.lock() = format!("{w}x{h} is larger than supported");
                            return;
                        }
                        // Measure the real arrival rate (smoothed; a gap over 1 s restarts it).
                        // Frames often arrive in a burst right after connecting, so the
                        // value is published only after ~1 s worth of intervals.
                        if let Some(prev) = last_arrival {
                            let d = (now - prev) as f64;
                            if d > 0.0 && d < 1_000_000.0 {
                                interval_us = if samples == 0 { d } else { interval_us * 0.95 + d * 0.05 };
                                samples += 1;
                                let warm = samples as f64 * interval_us >= 1_000_000.0 && samples >= 10;
                                if warm {
                                    stats.measured_mfps.store((1e9 / interval_us) as u64, Ordering::Relaxed);
                                }
                            } else {
                                samples = 0;
                            }
                        }
                        last_arrival = Some(now);
                        // Strictly increasing per input, even if two frames land in the same µs.
                        let pts = (now - offset_us).max(last_pts + 1);
                        last_pts = pts;
                        // Copy out of the source's buffer, dropping any stride padding.
                        let mut uyvy = Vec::with_capacity(w * 2 * h);
                        for row in 0..h {
                            let s = row * raw.frame.stride;
                            uyvy.extend_from_slice(&raw.frame.data[s..s + w * 2]);
                        }
                        let frame = Arc::new(LiveFrame { pts_us: pts, width: w, height: h, uyvy, fps: raw.fps, sender_ts: raw.sender_ts });
                        *live.lock() = Some(frame.clone());
                        stats.captured.fetch_add(1, Ordering::Relaxed);
                        stats.last_frame_us.store(now.max(1), Ordering::Relaxed);
                        match tx.try_send(frame) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => {
                                stats.queue_dropped.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(TrySendError::Disconnected(_)) => {}
                        }
                        if last_format_update.elapsed() > Duration::from_secs(1) {
                            *stats.format.lock() = format!("{}x{} {} {:.2} fps (measured {:.1})", w, h, raw.format, raw.fps, stats.measured_fps());
                            last_format_update = Instant::now();
                        }
                    });
                    match status {
                        CaptureStatus::Frame | CaptureStatus::Timeout => {}
                        CaptureStatus::Unsupported(what) => *stats.format.lock() = format!("unsupported format {what}"),
                        CaptureStatus::Lost => *stats.format.lock() = "connection lost, retrying".into(),
                    }
                    stats.source_dropped.store(source.dropped(), Ordering::Relaxed);
                }
            })
            .expect("spawn capture thread")
    };

    let encoder = {
        let (ring, stats) = (ring.clone(), stats.clone());
        std::thread::Builder::new()
            .name(format!("encode-{}", idx + 1))
            .spawn(move || {
                let mut enc = match Encoder::new(cfg.jpeg_quality, cfg.subsampling) {
                    Ok(e) => e,
                    Err(e) => {
                        *stats.format.lock() = format!("encoder error: {e}");
                        return;
                    }
                };
                let mut jpeg = Vec::new();
                let mut sized: Option<(usize, usize, f64)> = None;
                let mut thinner = Decimator::new(cfg.max_fps);
                // Ends when the capture thread exits and drops the sender.
                for frame in rx {
                    // Thin sources faster than max_fps (arrival jitter is tolerated).
                    if !thinner.admit(frame.pts_us) {
                        stats.rate_skipped.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    // Size for the higher of declared and measured rate, within limits.
                    let measured = stats.measured_fps();
                    let fps = sizing_fps(frame.fps, measured, cfg.max_fps);
                    let resize = match sized {
                        None => true,
                        Some((w, h, f)) => w != frame.width || h != frame.height || fps > f * 1.05,
                    };
                    if resize {
                        let want = buffer::capacity_for(frame.width as u32, frame.height as u32, fps, cfg.window, cfg.bytes_per_pixel)
                            .min(cfg.max_bytes_per_input);
                        // Grows only if needed, keeping stored footage.
                        ring.ensure_capacity(want);
                        stats.sized_for_mfps.store((fps * 1000.0) as u64, Ordering::Relaxed);
                        sized = Some((frame.width, frame.height, fps));
                    }
                    let t0 = Instant::now();
                    if enc.encode_uyvy(&frame.as_uyvy(), &mut jpeg).is_err() {
                        stats.encode_errors.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    stats.encode_us_total.fetch_add(t0.elapsed().as_micros() as u64, Ordering::Relaxed);
                    // Rejections (too large / not monotonic) are counted by the ring.
                    if ring.push(frame.pts_us, frame.width as u32, frame.height as u32, frame.sender_ts, &jpeg).is_ok() {
                        stats.encoded.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
            .expect("spawn encoder thread")
    };

    Input { config, ring, live, stats, threads: vec![capture, encoder] }
}

/// Lets through at most `max_fps` frames per second on average. Keeps a
/// running schedule instead of a minimum gap, so a source at exactly the limit
/// passes untouched despite jitter (frames may come up to 40 % of a period
/// early), while a faster source is thinned evenly.
struct Decimator {
    period_us: i64,
    next_due: i64,
}

impl Decimator {
    fn new(max_fps: f64) -> Self {
        Decimator { period_us: (1e6 / max_fps.max(1.0)) as i64, next_due: i64::MIN / 2 }
    }

    fn admit(&mut self, pts_us: i64) -> bool {
        if pts_us < self.next_due - self.period_us * 2 / 5 {
            return false;
        }
        // Late frames rebase the schedule; early/on-time ones advance it one period.
        self.next_due = self.next_due.max(pts_us) + self.period_us;
        true
    }
}

/// Frame rate to size a ring for, clamped to 1..=max. The declared rate is
/// used when the measurement agrees with it (within 10 %, or no measurement
/// yet); if the source sends clearly faster than it declares, the measured
/// rate wins. Unknown → 30.
fn sizing_fps(declared: f64, measured: f64, max: f64) -> f64 {
    let declared_ok = declared.is_finite() && declared > 0.0;
    let best = if declared_ok && measured <= declared * 1.1 { declared } else { declared.max(measured) };
    let f = if best.is_finite() && best > 0.0 { best } else { 30.0 };
    f.clamp(1.0, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use codec::{Decoder, Scale, YuvImage};

    #[test]
    fn records_synthetic_inputs_into_rings() {
        let cfg = RecorderConfig { window: Duration::from_secs(2), ..Default::default() };
        let inputs = (1..=2)
            .map(|cam| InputConfig {
                label: format!("cam {cam}"),
                source: SourceKind::Synthetic { width: 320, height: 180, fps: 30, camera: cam },
                offset: Duration::ZERO,
            })
            .collect();
        let mut rec = Recorder::start(&cfg, inputs, None).unwrap();
        std::thread::sleep(Duration::from_millis(1200));
        let rings: Vec<_> = rec.inputs.iter().map(|i| i.ring.clone()).collect();
        assert!(rec.inputs.iter().all(|i| i.live_frame().is_some()));
        rec.stop();

        let mut dec = Decoder::new().unwrap();
        let mut img = YuvImage::default();
        let mut buf = Vec::new();
        for ring in rings {
            let st = ring.stats();
            // ~1.2 s at 30 fps; allow for thread start-up.
            assert!(st.frames >= 25, "only {} frames", st.frames);
            assert!(st.span() >= Duration::from_millis(700), "span {:?}", st.span());
            assert_eq!(st.rejected_not_monotonic, 0);
            ring.check_invariants();
            // Middle frame decodes to the right size.
            let mid = (st.oldest_pts_us.unwrap() + st.newest_pts_us.unwrap()) / 2;
            let m = ring.read_at(mid, &mut buf).unwrap();
            dec.decode(&buf, Scale::Full, &mut img).unwrap();
            assert_eq!((img.width, img.height, m.width, m.height), (320, 180, 320, 180));
        }
    }

    /// Frame times at `fps` with ±`jitter_us` deterministic jitter.
    fn jittered(fps: f64, secs: f64, jitter_us: i64) -> Vec<i64> {
        let n = (fps * secs) as i64;
        let mut x = 12345u64;
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let j = (x % (2 * jitter_us as u64 + 1)) as i64 - jitter_us;
                (i as f64 * 1e6 / fps) as i64 + j
            })
            .collect()
    }

    #[test]
    fn decimator_passes_sources_at_or_below_the_limit() {
        for fps in [25.0, 30.0, 50.0, 59.94, 60.0] {
            let mut d = Decimator::new(60.0);
            let t = jittered(fps, 10.0, 3000);
            let kept = t.iter().filter(|p| d.admit(**p)).count();
            assert_eq!(kept, t.len(), "{fps} fps lost frames");
        }
    }

    #[test]
    fn decimator_thins_faster_sources_to_the_limit() {
        for fps in [100.0, 120.0, 144.0, 240.0] {
            let mut d = Decimator::new(60.0);
            let t = jittered(fps, 10.0, 1000);
            let kept = t.iter().filter(|p| d.admit(**p)).count() as f64 / 10.0;
            assert!((50.0..=61.0).contains(&kept), "{fps} fps -> {kept} fps kept");
        }
    }

    #[test]
    fn sizing_fps_limits() {
        assert_eq!(sizing_fps(30.0, 29.9, 60.0), 30.0);
        assert_eq!(sizing_fps(30.0, 32.5, 60.0), 30.0, "small measurement noise ignored");
        assert_eq!(sizing_fps(0.0, 29.0, 60.0), 29.0, "no declared rate: measured");
        assert_eq!(sizing_fps(30.0, 50.0, 60.0), 50.0, "measured wins when higher");
        assert_eq!(sizing_fps(120.0, 119.0, 60.0), 60.0, "capped");
        assert_eq!(sizing_fps(0.0, 0.0, 60.0), 30.0, "unknown -> 30");
        assert_eq!(sizing_fps(f64::NAN, 0.0, 60.0), 30.0);
    }

    #[test]
    fn fast_source_is_thinned_and_huge_frames_refused() {
        let cfg = RecorderConfig { window: Duration::from_secs(2), max_fps: 25.0, max_pixels: 100 * 100, ..Default::default() };
        let mk = |w, fps, cam| InputConfig {
            label: String::new(),
            source: SourceKind::Synthetic { width: w, height: 64, fps, camera: cam },
            offset: Duration::ZERO,
        };
        let mut rec = Recorder::start(&cfg, vec![mk(64, 100, 1), mk(256, 30, 2)], None).unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        rec.stop();
        let fast = &rec.inputs[0];
        let enc = fast.stats.encoded.load(Ordering::Relaxed);
        let skipped = fast.stats.rate_skipped.load(Ordering::Relaxed);
        // ~100 fps in, ~25 fps recorded.
        assert!((18..=28).contains(&enc), "recorded {enc}");
        assert!(skipped > 40, "skipped {skipped}");
        let big = &rec.inputs[1];
        assert_eq!(big.stats.encoded.load(Ordering::Relaxed), 0);
        assert!(big.stats.oversize_refused.load(Ordering::Relaxed) > 10);
    }

    #[test]
    fn offset_shifts_timestamps_back() {
        let cfg = RecorderConfig { window: Duration::from_secs(2), ..Default::default() };
        let mk = |cam, ms| InputConfig {
            label: String::new(),
            source: SourceKind::Synthetic { width: 64, height: 64, fps: 50, camera: cam },
            offset: Duration::from_millis(ms),
        };
        let rec = Recorder::start(&cfg, vec![mk(1, 0), mk(2, 500)], None).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let a = rec.inputs[0].ring.newest().unwrap().pts_us;
        let b = rec.inputs[1].ring.newest().unwrap().pts_us;
        let diff = a - b;
        assert!((440_000..560_000).contains(&diff), "offset diff {diff} µs");
    }
}
