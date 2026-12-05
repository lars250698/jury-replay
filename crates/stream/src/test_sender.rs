//! A stream sender for tests (feature `test-sender`): pushes a recorded
//! MPEG-TS clip over SRT, in a loop, at the clip's own pace, like an
//! encoder or vMix would. It writes the bytes through FFmpeg's protocol
//! layer only, so it needs no muxer or encoder, just the SRT protocol the
//! receiving side uses anyway.
//!
//! Each loop starts the clip's timestamps over, as a restarted encoder
//! would; receivers have to cope with that.

use std::ffi::CString;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ffmpeg_next::ffi;

/// SRT carries MPEG-TS in packets of seven TS packets.
const CHUNK: usize = 7 * 188;

/// A running sender; stops when dropped.
pub struct Sender {
    stop: Arc<AtomicBool>,
    sent: Arc<AtomicU64>,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Sender {
    /// Starts sending `clip` (MPEG-TS, `seconds` long) to `url`, e.g.
    /// `srt://127.0.0.1:9000` (calls a listener) or
    /// `srt://127.0.0.1:9000?mode=listener` (waits for a receiver to call).
    /// Retries opening until it works or the sender is dropped.
    pub fn start(url: &str, clip: Vec<u8>, seconds: f64) -> Sender {
        super::init();
        let stop = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicU64::new(0));
        let (url, stop2, sent2) = (url.to_owned(), stop.clone(), sent.clone());
        let thread =
            std::thread::Builder::new().name("test-sender".into()).spawn(move || run(&url, &clip, seconds, &stop2, &sent2)).expect("spawn the test sender");
        Sender { stop, sent, thread: Some(thread) }
    }

    /// Bytes sent so far.
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    /// Stops sending, like an encoder that is switched off. Returns the
    /// error that ended sending early, if any.
    pub fn stop(mut self) -> Result<(), String> {
        self.finish()
    }

    fn finish(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Relaxed);
        match self.thread.take() {
            Some(t) => t.join().unwrap_or_else(|_| Err("the test sender panicked".into())),
            None => Ok(()),
        }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

/// Checked between blocking calls: lets a listener give up waiting.
unsafe extern "C" fn interrupted(opaque: *mut std::ffi::c_void) -> i32 {
    // SAFETY: `opaque` is the AtomicBool `run` keeps alive while FFmpeg runs.
    let stop = unsafe { &*(opaque as *const AtomicBool) };
    stop.load(Ordering::Relaxed) as i32
}

fn run(url: &str, clip: &[u8], seconds: f64, stop: &AtomicBool, sent: &AtomicU64) -> Result<(), String> {
    let c_url = CString::new(url).map_err(|e| e.to_string())?;
    let bytes_per_second = clip.len() as f64 / seconds;
    while !stop.load(Ordering::Relaxed) {
        let mut ctx: *mut ffi::AVIOContext = std::ptr::null_mut();
        let cb = ffi::AVIOInterruptCB { callback: Some(interrupted), opaque: stop as *const AtomicBool as *mut _ };
        // SAFETY: valid C string and callback; `ctx` is closed below.
        let err = unsafe { ffi::avio_open2(&mut ctx, c_url.as_ptr(), ffi::AVIO_FLAG_WRITE, &cb, std::ptr::null_mut()) };
        if err < 0 {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        let start = Instant::now();
        let mut total = 0u64;
        let mut broken = false;
        'clip: while !stop.load(Ordering::Relaxed) {
            for chunk in clip.chunks(CHUNK) {
                if stop.load(Ordering::Relaxed) {
                    break 'clip;
                }
                // Keep to the clip's pace.
                let due = Duration::from_secs_f64(total as f64 / bytes_per_second);
                if let Some(wait) = due.checked_sub(start.elapsed()) {
                    std::thread::sleep(wait);
                }
                // SAFETY: open context, valid buffer.
                unsafe {
                    ffi::avio_write(ctx, chunk.as_ptr(), chunk.len() as i32);
                    ffi::avio_flush(ctx);
                    if (*ctx).error < 0 {
                        broken = true;
                        break 'clip;
                    }
                }
                total += chunk.len() as u64;
                sent.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            }
        }
        // SAFETY: opened above, closed once.
        unsafe { ffi::avio_closep(&mut ctx) };
        if !broken {
            break;
        }
        // The receiver went away: wait for it again, like an encoder.
        std::thread::sleep(Duration::from_millis(200));
    }
    Ok(())
}
