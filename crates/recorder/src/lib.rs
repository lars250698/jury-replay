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
//!
//! Both threads restart themselves after a panic (counted in
//! [`InputStats::restarts`]), so one bad frame can't end an input's
//! recording for the rest of the day.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use buffer::{Ring, clock};
use codec::{Encoder, Subsampling, UyvyFrame};
use crossbeam_channel::{Receiver as ChanRx, Sender as ChanTx, TrySendError, bounded};
use parking_lot::Mutex;

mod source;
pub use source::{CaptureStatus, DeviceSource, NdiSource, RawFrame, Source, StreamSource, SyntheticSource};

/// Where an input's video comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceKind {
    /// An NDI source by its full name, e.g. "HOST (Front cam)".
    Ndi(String),
    /// A generated test scene (camera number selects the look).
    Synthetic { width: usize, height: usize, fps: u32, camera: u8 },
    /// A capture device on this computer, by its ID (and name, to find it
    /// again if the ID changes).
    Device { id: String, name: String },
    /// A network stream by its address (rtsp://, srt://, rtmp://).
    Stream(String),
}

#[derive(Debug, Clone)]
pub struct InputConfig {
    pub label: String,
    pub source: SourceKind,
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
            max_bytes_per_input: MAX_BYTES_PER_INPUT,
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
    /// Times a capture or encoder thread restarted after a panic, or the
    /// JPEG encoder couldn't be created (then it is tried again).
    pub restarts: AtomicU64,
    /// Times the ring was enlarged because footage didn't fit the window.
    pub buffer_grown: AtomicU64,
    /// The most recent internal error (panic message), for diagnostics.
    pub last_error: Mutex<Option<String>>,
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

/// Memory used by this process in bytes: the physical footprint on macOS,
/// the private bytes (commit charge) on Windows, the peak resident size on
/// other Unix systems.
pub fn process_memory_bytes() -> Option<u64> {
    // The physical footprint (what Activity Monitor shows as "Memory"): unlike
    // the resident size it includes memory macOS has compressed or swapped,
    // so it doesn't swing when other programs need RAM.
    #[cfg(target_os = "macos")]
    // SAFETY: proc_pid_rusage fills the rusage_info_v2 struct we pass.
    unsafe {
        let mut info: libc::rusage_info_v2 = std::mem::zeroed();
        if libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, &mut info as *mut _ as *mut libc::rusage_info_t) == 0 {
            return Some(info.ri_phys_footprint);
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
    // Private bytes: like the macOS footprint, it counts what the process
    // holds whether it is in RAM or paged out, so it doesn't swing.
    #[cfg(windows)]
    // SAFETY: the struct is plain data; cb tells the call its size.
    unsafe {
        use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut c: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c as *mut _ as *mut PROCESS_MEMORY_COUNTERS, c.cb) != 0 {
            return Some(c.PrivateUsage as u64);
        }
    }
    None
}

/// CPU time used by this process so far (all threads, user + system).
pub fn process_cpu_time() -> Option<Duration> {
    #[cfg(unix)]
    // SAFETY: getrusage fills the struct we pass.
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
            let us = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
            return Some(Duration::from_micros(us(ru.ru_utime) + us(ru.ru_stime)));
        }
    }
    #[cfg(windows)]
    // SAFETY: GetProcessTimes fills the four FILETIMEs we pass.
    unsafe {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        if GetProcessTimes(GetCurrentProcess(), &mut created, &mut exited, &mut kernel, &mut user) != 0 {
            // FILETIME counts 100 ns units.
            let units = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
            return Some(Duration::from_nanos((units(kernel) + units(user)) * 100));
        }
    }
    None
}

/// Largest buffer one input may have, whatever the computer.
pub const MAX_BYTES_PER_INPUT: usize = 4 << 30;
/// The smallest per-input limit, even on a computer short of memory.
const MIN_BYTES_PER_INPUT: usize = 256 << 20;
/// Kept free for the system, this program and anything else running.
const RESERVED_BYTES: u64 = 2 << 30;

/// How large one input's buffer may grow on a computer with `ram` bytes
/// installed (`None` = unknown) and `inputs` running inputs, each with a
/// decode cache of `cache_bytes`.
///
/// Buffers get 70 % of the memory less a fixed reserve and the caches,
/// shared by the inputs plus one: growing a buffer holds the old and the new
/// one at the same time for a moment.
pub fn buffer_limit_per_input(ram: Option<u64>, inputs: usize, cache_bytes: usize) -> usize {
    let Some(ram) = ram else { return MAX_BYTES_PER_INPUT };
    let n = inputs.max(1) as u64;
    let budget = (ram / 10 * 7).saturating_sub(RESERVED_BYTES).saturating_sub(n * cache_bytes as u64);
    let share = (budget / (n + 1)).min(usize::MAX as u64) as usize;
    share.clamp(MIN_BYTES_PER_INPUT, MAX_BYTES_PER_INPUT)
}

/// Installed RAM in bytes.
pub fn physical_memory_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    // SAFETY: hw.memsize is a u64; sysctlbyname writes at most `len` bytes.
    unsafe {
        let mut v: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        if libc::sysctlbyname(c"hw.memsize".as_ptr(), &mut v as *mut u64 as *mut libc::c_void, &mut len, std::ptr::null_mut(), 0) == 0 {
            return Some(v);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    // SAFETY: sysconf has no preconditions.
    unsafe {
        let (pages, size) = (libc::sysconf(libc::_SC_PHYS_PAGES), libc::sysconf(libc::_SC_PAGESIZE));
        if pages > 0 && size > 0 {
            return Some(pages as u64 * size as u64);
        }
    }
    #[cfg(windows)]
    // SAFETY: the struct is plain data; dwLength tells the call its size.
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            return Some(m.ullTotalPhys);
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
                // Opened on its capture thread; problems show as its status.
                SourceKind::Device { id, name } => Ok(Box::new(DeviceSource::new(id, name))),
                SourceKind::Stream(url) => Ok(Box::new(StreamSource::new(url))),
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
    // Room for a bunch of frames from a network stream.
    let (tx, rx): (ChanTx<Queued>, ChanRx<Queued>) = bounded(8);
    let max_pixels = cfg.max_pixels;

    let capture = {
        let (live, stats, stop) = (live.clone(), stats.clone(), stop.clone());
        std::thread::Builder::new()
            .name(format!("capture-{}", idx + 1))
            .spawn(move || {
                let cx = CaptureCx { live, stats, stop, tx, max_pixels };
                supervise(&cx.stats, &cx.stop, || run_capture(&mut *source, &cx));
            })
            .expect("spawn capture thread")
    };

    let encoder = {
        let (ring, stats, stop) = (ring.clone(), stats.clone(), stop.clone());
        std::thread::Builder::new()
            .name(format!("encode-{}", idx + 1))
            .spawn(move || {
                supervise(&stats, &stop, || run_encoder(&rx, &ring, &stats, &cfg));
            })
            .expect("spawn encoder thread")
    };

    Input { config, ring, live, stats, threads: vec![capture, encoder] }
}

/// Runs `body` until it returns normally; after a panic, records it and runs
/// it again (unless stopping). The panic itself is reported by the panic hook.
fn supervise(stats: &InputStats, stop: &AtomicBool, mut body: impl FnMut()) {
    loop {
        match catch_unwind(AssertUnwindSafe(&mut body)) {
            Ok(()) => return,
            Err(payload) => {
                let msg = panic_message(&*payload);
                stats.restarts.fetch_add(1, Ordering::Relaxed);
                *stats.last_error.lock() = Some(msg);
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // Don't spin if it fails at once again.
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

struct CaptureCx {
    live: Arc<Mutex<Option<Arc<LiveFrame>>>>,
    stats: Arc<InputStats>,
    stop: Arc<AtomicBool>,
    tx: ChanTx<Queued>,
    max_pixels: usize,
}

/// A frame on its way to the encoder.
struct Queued {
    frame: Arc<LiveFrame>,
    /// Time used to keep to `max_fps`: evenly spaced for a source that sends
    /// its own frame times, even when frames arrive in bunches.
    rate_us: i64,
}

/// Source frame times this far behind the arrival time are taken as drift:
/// the mapping starts again from the arrival time.
const MAX_LAG_US: i64 = 500_000;
/// A step in the source's frame times larger than this (or backwards) is a
/// jump, e.g. after the sender restarted.
const MAX_STEP_US: i64 = 2_000_000;

/// Turns arrival times, and the source's own frame times where it has them,
/// into frame times on the shared clock.
///
/// A source time is mapped with an offset so that a frame never lies after
/// its arrival: the offset follows the quickest delivery seen so far. Frames
/// that came in a bunch so keep their even spacing, after the first bunch.
#[derive(Default)]
struct Timing {
    /// Source clock → shared clock, once known.
    offset: Option<i64>,
    last_src: i64,
    last_pts: i64,
    last_rate: i64,
}

impl Timing {
    /// Frame time and rate time for a frame that arrived at `arrival`.
    fn next(&mut self, arrival: i64, src: Option<i64>) -> (i64, i64) {
        let (t, rate) = match src {
            None => (arrival, arrival),
            Some(s) => {
                let step = s - self.last_src;
                let continuous = self.offset.is_some() && step > 0 && step <= MAX_STEP_US;
                let mut off = match self.offset {
                    Some(o) if continuous => o,
                    _ => arrival - s,
                };
                // Faster delivery than before, or drifted too far behind.
                if s + off > arrival || s + off < arrival - MAX_LAG_US {
                    off = arrival - s;
                }
                self.offset = Some(off);
                self.last_src = s;
                let rate = if continuous { self.last_rate + step } else { arrival };
                (s + off, rate)
            }
        };
        // Strictly increasing per input, even if two frames land in the same µs.
        let pts = t.max(self.last_pts + 1);
        self.last_pts = pts;
        self.last_rate = rate.max(self.last_rate + 1);
        (pts, self.last_rate)
    }
}

/// Capture loop: source → live slot + encoder queue. Returns when stopping.
fn run_capture(source: &mut dyn Source, cx: &CaptureCx) {
    let CaptureCx { live, stats, stop, tx, max_pixels } = cx;
    let max_pixels = *max_pixels;
    let mut timing = Timing { last_pts: i64::MIN / 2, last_rate: i64::MIN / 2, ..Default::default() };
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
            // Arrival time, or the source's own time where it sends one.
            // (Sync offsets are applied at playback.)
            let (pts, rate_us) = timing.next(now, raw.source_pts_us);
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
            match tx.try_send(Queued { frame, rate_us }) {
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
            CaptureStatus::Status(what) => *stats.format.lock() = what,
        }
        stats.source_dropped.store(source.dropped(), Ordering::Relaxed);
    }
}

/// How often the encoder evicts old footage while no frames arrive.
const EXPIRE_EVERY: Duration = Duration::from_millis(500);
/// Pause before trying again to create a JPEG encoder that failed.
const ENCODER_RETRY: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });

/// Encoder loop: queue → JPEG → ring. Returns when the capture side is gone.
fn run_encoder(rx: &ChanRx<Queued>, ring: &Ring, stats: &InputStats, cfg: &RecorderConfig) {
    run_encoder_with(rx, ring, stats, cfg, &mut || Encoder::new(cfg.jpeg_quality, cfg.subsampling));
}

fn run_encoder_with(
    rx: &ChanRx<Queued>,
    ring: &Ring,
    stats: &InputStats,
    cfg: &RecorderConfig,
    new_encoder: &mut dyn FnMut() -> codec::Result<Encoder>,
) {
    // Without an encoder nothing is recorded: try again until it works,
    // keeping the error visible and old footage expiring meanwhile.
    let mut failed = false;
    let mut enc = loop {
        match new_encoder() {
            Ok(e) => break e,
            Err(e) => {
                // Shown and logged like a restart, once; each try is counted.
                if !failed {
                    stats.restarts.fetch_add(1, Ordering::Relaxed);
                    failed = true;
                }
                stats.encode_errors.fetch_add(1, Ordering::Relaxed);
                *stats.last_error.lock() = Some(format!("encoder error: {e}"));
                let until = Instant::now() + ENCODER_RETRY;
                while Instant::now() < until {
                    match rx.recv_timeout(EXPIRE_EVERY) {
                        Ok(_) => {} // dropped: there is no encoder yet
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return,
                    }
                    ring.expire(clock::now_us());
                }
            }
        }
    };
    let mut jpeg = Vec::new();
    let mut sized: Option<(usize, usize, f64)> = None;
    let mut thinner = Decimator::new(cfg.max_fps);
    let mut last_fill_check = Instant::now();
    let mut space_evictions = ring.stats().evicted_by_space;
    // Ends when the capture thread exits and drops the sender. While no
    // frames come (signal lost), old footage still leaves the ring on time.
    loop {
        let (frame, rate_us) = match rx.recv_timeout(EXPIRE_EVERY) {
            Ok(q) => (q.frame, q.rate_us),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                ring.expire(clock::now_us());
                continue;
            }
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
        // Thin sources faster than max_fps (arrival jitter is tolerated).
        if !thinner.admit(rate_us) {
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
        // Buffer full: the picture compresses worse than the size estimate,
        // so space runs out before the window does. Grow, keeping footage.
        if last_fill_check.elapsed() >= Duration::from_secs(1) {
            last_fill_check = Instant::now();
            let st = ring.stats();
            let evicting = st.evicted_by_space > space_evictions;
            space_evictions = st.evicted_by_space;
            if evicting && let Some(want) = grow_target(&st, cfg.window, cfg.max_bytes_per_input) {
                ring.ensure_capacity(want);
                stats.buffer_grown.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// New arena size when footage is being pushed out by space before the time
/// window is reached: enough for the whole window at the current bytes per
/// second, plus 15 %, up to `max`. `None` if no growth is needed or possible.
fn grow_target(st: &buffer::RingStats, window: Duration, max: usize) -> Option<usize> {
    let span = st.span().as_secs_f64();
    let win = window.as_secs_f64();
    if span <= 0.0 || span >= win * 0.97 || st.capacity_bytes >= max {
        return None;
    }
    let need = (st.bytes_used as f64 * win / span * 1.15) as usize;
    let want = need.min(max);
    (want > st.capacity_bytes).then_some(want)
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

    /// Waits until `done` holds, at most `limit`. Tests wait for what they
    /// need instead of a fixed time: shared CI machines can be several times
    /// slower than a desk computer. The assertions afterwards still check.
    fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + limit;
        while !done() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn records_synthetic_inputs_into_rings() {
        // A window longer than the test runs, so no frame ages out and the
        // counts only grow: with 2 s a busy CI machine that delivered fewer
        // than ~13 fps held about 25 frames, reached 25 during the wait and
        // had 23 again at the checks below.
        let cfg = RecorderConfig { window: Duration::from_secs(30), ..Default::default() };
        let inputs = (1..=2)
            .map(|cam| InputConfig {
                label: format!("cam {cam}"),
                source: SourceKind::Synthetic { width: 320, height: 180, fps: 30, camera: cam },
            })
            .collect();
        let mut rec = Recorder::start(&cfg, inputs, None).unwrap();
        let rings: Vec<_> = rec.inputs.iter().map(|i| i.ring.clone()).collect();
        wait_until(Duration::from_secs(10), || {
            rings.iter().all(|r| {
                let st = r.stats();
                st.frames >= 25 && st.span() >= Duration::from_millis(700)
            })
        });
        assert!(rec.inputs.iter().all(|i| i.live_frame().is_some()));
        rec.stop();

        let mut dec = Decoder::new().unwrap();
        let mut img = YuvImage::default();
        let mut buf = Vec::new();
        for ring in rings {
            let st = ring.stats();
            assert!(st.frames >= 25, "only {} frames", st.frames);
            assert!(st.span() >= Duration::from_millis(700), "span {:?}", st.span());
            assert_eq!(st.rejected_not_monotonic, 0);
            assert_eq!((st.evicted_by_space, st.evicted_by_time), (0, 0), "nothing may be evicted");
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
    fn buffer_limit_follows_the_installed_memory() {
        const GB: u64 = 1 << 30;
        let cache = 160 << 20;
        let limit = |ram: Option<u64>, n| buffer_limit_per_input(ram, n, cache) as f64 / GB as f64;
        assert_eq!(limit(None, 4), 4.0, "unknown memory: the fixed limit");
        assert_eq!(limit(Some(128 * GB), 2), 4.0, "never more than 4 GB");
        // 16 GB, 4 cameras: (11.2 - 2 - 0.625) / 5 ≈ 1.7 GB each.
        assert!((1.6..1.8).contains(&limit(Some(16 * GB), 4)), "{}", limit(Some(16 * GB), 4));
        // More cameras share the same memory.
        assert!(limit(Some(16 * GB), 4) < limit(Some(16 * GB), 2));
        // All buffers at their limit, one growing, plus the caches still
        // leave the reserve and 30 % free.
        for ram in [8, 16, 32] {
            for n in 1..=4u64 {
                let each = buffer_limit_per_input(Some(ram * GB), n as usize, cache) as u64;
                let peak = each * (n + 1) + n * cache as u64;
                assert!(peak <= ram * GB / 10 * 7 - RESERVED_BYTES, "{ram} GB, {n} inputs");
            }
        }
        assert_eq!(limit(Some(2 * GB), 4), 0.25, "short of memory: the floor");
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

    /// Delivers frames 40 ms apart on its own clock, in bunches of five
    /// every 200 ms, like a network stream.
    struct Bunched {
        frame: Vec<u8>,
        n: i64,
        /// Set at the first frame.
        next_bunch: Option<Instant>,
    }

    impl Source for Bunched {
        fn capture(&mut self, _timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
            if self.n % 5 == 0 {
                let at = *self.next_bunch.get_or_insert_with(Instant::now);
                std::thread::sleep(at.saturating_duration_since(Instant::now()));
                self.next_bunch = Some(at + Duration::from_millis(200));
            }
            let frame = UyvyFrame { width: 64, height: 64, stride: 128, data: &self.frame };
            sink(RawFrame { frame, fps: 25.0, sender_ts: None, format: "UYVY", source_pts_us: Some(self.n * 40_000) });
            self.n += 1;
            CaptureStatus::Frame
        }
    }

    #[test]
    fn bunched_stream_frames_are_all_kept_and_evenly_spaced() {
        let cfg = RecorderConfig { window: Duration::from_secs(30), ..Default::default() };
        let stop = Arc::new(AtomicBool::new(false));
        let src = Box::new(Bunched { frame: vec![128; 64 * 64 * 2], n: 0, next_bunch: None });
        let ic = InputConfig { label: String::new(), source: SourceKind::Synthetic { width: 64, height: 64, fps: 25, camera: 1 } };
        let mut input = spawn_input(0, ic, src, cfg, stop.clone());
        wait_until(Duration::from_secs(10), || input.ring.len() >= 30);
        stop.store(true, Ordering::Relaxed);
        for t in input.threads.drain(..) {
            t.join().unwrap();
        }
        let st = &input.stats;
        assert_eq!(st.rate_skipped.load(Ordering::Relaxed), 0, "bunched frames thinned");
        assert_eq!(st.queue_dropped.load(Ordering::Relaxed), 0);
        let captured = st.captured.load(Ordering::Relaxed);
        assert_eq!(input.ring.len() as u64, captured, "every frame stored");
        // After the first bunch, frames are 40 ms apart as the source meant.
        let mut f = input.ring.oldest().unwrap();
        let mut gaps = Vec::new();
        while let Some(next) = input.ring.step_from(f.pts_us, 1).filter(|n| n.pts_us > f.pts_us) {
            gaps.push(next.pts_us - f.pts_us);
            f = next;
        }
        assert!(gaps.len() >= 29, "{} gaps", gaps.len());
        // Bunched, they would be about 0 and 200 ms. A bunch that came
        // quicker than all before moves the mapping earlier once, which
        // shortens one gap: the test's sleeps can wake up late (by several
        // ms on Windows under load).
        let after_first = &gaps[5..];
        for (i, g) in after_first.iter().enumerate() {
            assert!((20_000..=41_000).contains(g), "gap {} is {g} µs: {gaps:?}", i + 5);
        }
        let exact = after_first.iter().filter(|g| (39_000..=41_000).contains(*g)).count();
        assert!(exact * 10 >= after_first.len() * 8, "{exact} of {} gaps are 40 ms: {gaps:?}", after_first.len());
    }

    #[test]
    fn timing_spaces_bunches_evenly_and_never_runs_ahead_of_arrival() {
        let mut t = Timing { last_pts: i64::MIN / 2, last_rate: i64::MIN / 2, ..Default::default() };
        let mut d = Decimator::new(60.0);
        let mut out = Vec::new();
        // Source time 1000 s, frames 40 ms apart, five at a time every 200 ms.
        for i in 0..50i64 {
            let arrival = 5_000_000 + (i / 5 + 1) * 200_000;
            let (pts, rate) = t.next(arrival, Some(1_000_000_000 + i * 40_000));
            // (Up to a few µs: frames arriving together are kept apart by 1 µs.)
            assert!(pts <= arrival + 4, "frame {i} lies after its arrival");
            assert!(d.admit(rate), "frame {i} thinned");
            out.push((pts, rate));
        }
        for w in out[5..].windows(2) {
            assert_eq!(w[1].0 - w[0].0, 40_000);
        }
        for w in out.windows(2) {
            assert_eq!(w[1].1 - w[0].1, 40_000, "rate time even from the start");
        }
    }

    #[test]
    fn timing_starts_again_after_a_jump_or_drift() {
        let mut t = Timing { last_pts: i64::MIN / 2, last_rate: i64::MIN / 2, ..Default::default() };
        let (a, _) = t.next(10_000_000, Some(500));
        assert_eq!(a, 10_000_000);
        // The sender restarted: its clock went back to zero.
        let (b, _) = t.next(10_040_000, Some(0));
        assert_eq!(b, 10_040_000, "anchored to arrival again");
        // A jump forward by a minute.
        let (c, _) = t.next(10_080_000, Some(60_000_000));
        assert_eq!(c, 10_080_000);
        // A sender clock that runs slow falls behind; past 0.5 s it's reset.
        let mut last = c;
        for i in 1..=40i64 {
            let arrival = 10_080_000 + i * 40_000;
            let (p, _) = t.next(arrival, Some(60_000_000 + i * 20_000));
            assert!(p > last && p <= arrival);
            assert!(arrival - p <= MAX_LAG_US, "frame {i} {} µs behind", arrival - p);
            last = p;
        }
        // Sources without their own times use the arrival time.
        let (e, r) = t.next(20_000_000, None);
        assert_eq!((e, r), (20_000_000, 20_000_000));
    }

    #[test]
    fn an_encoder_that_fails_to_start_is_tried_again() {
        let cfg = RecorderConfig { window: Duration::from_secs(30), ..Default::default() };
        let (ring, stats) = (Ring::new(cfg.window), InputStats::default());
        let (tx, rx) = bounded::<Queued>(8);
        let feeder = std::thread::spawn(move || {
            for i in 0..40i64 {
                let pts = clock::now_us();
                let frame = Arc::new(LiveFrame { pts_us: pts, width: 16, height: 16, uyvy: vec![128; 512], fps: 25.0, sender_ts: None });
                let _ = tx.send(Queued { frame, rate_us: pts + i });
                std::thread::sleep(Duration::from_millis(25));
            }
        });
        let mut tries = 0;
        run_encoder_with(&rx, &ring, &stats, &cfg, &mut || {
            tries += 1;
            if tries <= 2 { Err(codec::CodecError::InvalidFrame("test failure")) } else { Encoder::new(85, Subsampling::S422) }
        });
        feeder.join().unwrap();
        assert_eq!(tries, 3);
        assert_eq!(stats.encode_errors.load(Ordering::Relaxed), 2);
        assert_eq!(stats.restarts.load(Ordering::Relaxed), 1, "shown once");
        assert!(stats.last_error.lock().as_deref().unwrap_or("").starts_with("encoder error"));
        assert!(stats.encoded.load(Ordering::Relaxed) > 5, "records once the encoder works");
    }

    /// A source that panics on every 20th frame.
    struct Flaky {
        inner: SyntheticSource,
        n: u64,
    }

    impl Source for Flaky {
        fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
            self.n += 1;
            if self.n.is_multiple_of(20) {
                panic!("test panic {}", self.n);
            }
            self.inner.capture(timeout, sink)
        }
    }

    #[test]
    fn capture_restarts_after_a_panic() {
        // Keep this test's own panics out of the output. The hook is shared
        // by all tests running at the same time, so other panics (a failing
        // assertion elsewhere) are still reported.
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !panic_message(info.payload()).starts_with("test panic") {
                prev(info);
            }
        }));
        let cfg = RecorderConfig { window: Duration::from_secs(2), ..Default::default() };
        let stop = Arc::new(AtomicBool::new(false));
        let src = Box::new(Flaky { inner: SyntheticSource::new(64, 64, 50, 1), n: 0 });
        let ic = InputConfig { label: String::new(), source: SourceKind::Synthetic { width: 64, height: 64, fps: 50, camera: 1 } };
        let mut input = spawn_input(0, ic, src, cfg, stop.clone());
        // Two restarts and 40 frames: more than two runs of 19 frames
        // between panics, so recording went on after both.
        wait_until(Duration::from_secs(10), || {
            input.stats.restarts.load(Ordering::Relaxed) >= 2 && input.stats.encoded.load(Ordering::Relaxed) >= 40
        });
        stop.store(true, Ordering::Relaxed);
        for t in input.threads.drain(..) {
            t.join().unwrap();
        }
        drop(std::panic::take_hook()); // back to the default hook
        let restarts = input.stats.restarts.load(Ordering::Relaxed);
        let encoded = input.stats.encoded.load(Ordering::Relaxed);
        assert!(restarts >= 2, "restarts {restarts}");
        assert!(encoded >= 40, "kept recording after panics: {encoded} frames");
        let err = input.stats.last_error.lock().clone().unwrap_or_default();
        assert!(err.starts_with("test panic"), "last error {err:?}");
        input.ring.check_invariants();
    }

    #[test]
    fn a_missing_device_says_so_and_waits_before_retrying() {
        let mut src = DeviceSource::new("no-such-device", "No Such Camera");
        match src.capture(Duration::from_millis(10), &mut |_| panic!("no frames expected")) {
            CaptureStatus::Status(s) => assert_eq!(s, "camera not connected"),
            _ => panic!("expected a status"),
        }
        // Right after, it doesn't look again (once a second is enough).
        let t = Instant::now();
        assert!(matches!(src.capture(Duration::from_millis(10), &mut |_| {}), CaptureStatus::Timeout));
        assert!(t.elapsed() < Duration::from_millis(500));
        assert_eq!(src.dropped(), 0);
    }

    #[test]
    fn full_buffer_grows_to_hold_the_window() {
        let st = |used: usize, cap: usize, span_s: i64| buffer::RingStats {
            frames: 100,
            bytes_used: used,
            capacity_bytes: cap,
            oldest_pts_us: Some(0),
            newest_pts_us: Some(span_s * 1_000_000),
            evicted_by_time: 0,
            evicted_by_space: 5,
            rejected_not_monotonic: 0,
            rejected_too_large: 0,
        };
        let w = Duration::from_secs(60);
        // 40 s fit in 100 MB: 60 s need 150 MB, +15 %.
        assert_eq!(grow_target(&st(100 << 20, 100 << 20, 40), w, 1 << 30), Some((150.0 * 1.15 * 1048576.0) as usize));
        assert_eq!(grow_target(&st(100 << 20, 100 << 20, 59), w, 1 << 30), None, "window (nearly) reached");
        assert_eq!(grow_target(&st(100 << 20, 100 << 20, 40), w, 120 << 20), Some(120 << 20), "capped");
        assert_eq!(grow_target(&st(100 << 20, 120 << 20, 40), w, 120 << 20), None, "already at the cap");
    }

    #[test]
    fn busy_pictures_grow_the_ring_while_recording() {
        // A size budget far too small for the real pictures: the ring must
        // grow until it holds the whole window.
        let cfg = RecorderConfig { window: Duration::from_secs(2), bytes_per_pixel: 0.01, ..Default::default() };
        let ic = InputConfig { label: String::new(), source: SourceKind::Synthetic { width: 320, height: 180, fps: 50, camera: 1 } };
        let rec = Recorder::start(&cfg, vec![ic], None).unwrap();
        wait_until(Duration::from_secs(20), || {
            rec.inputs[0].stats.buffer_grown.load(Ordering::Relaxed) >= 1
                && rec.inputs[0].ring.stats().span() >= Duration::from_millis(1900)
        });
        let st = rec.inputs[0].ring.stats();
        assert!(rec.inputs[0].stats.buffer_grown.load(Ordering::Relaxed) >= 1);
        assert!(st.span() >= Duration::from_millis(1900), "span {:?}", st.span());
    }
}
