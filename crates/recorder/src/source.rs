//! Video sources the recorder can capture from.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use codec::UyvyFrame;
use testsrc::Scene;

/// A captured frame, borrowed from the source for the duration of the callback.
pub struct RawFrame<'a> {
    pub frame: UyvyFrame<'a>,
    pub fps: f64,
    /// Sender timestamp in 100 ns units since the Unix epoch, if any.
    pub sender_ts: Option<i64>,
    /// Pixel format name for display, e.g. "UYVY".
    pub format: &'a str,
}

pub enum CaptureStatus {
    /// A frame was passed to the callback.
    Frame,
    /// Nothing arrived within the timeout.
    Timeout,
    /// A frame arrived in a format we can't record (name given).
    Unsupported(String),
    /// The connection dropped; the source keeps trying to reconnect.
    Lost,
}

pub trait Source: Send {
    /// Wait up to `timeout` for one frame and pass it to `sink`.
    fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus;
    /// Frames the source dropped before we saw them (cumulative).
    fn dropped(&self) -> u64 {
        0
    }
}

/// An NDI receiver. Reconnects by name on its own.
pub struct NdiSource {
    rx: ndi::Receiver,
    last_stats: Instant,
    dropped: u64,
}

impl NdiSource {
    pub fn new(ndi: &ndi::Ndi, source_name: &str, recv_name: &str) -> ndi::Result<Self> {
        Ok(NdiSource {
            rx: ndi::Receiver::new(ndi, source_name, recv_name)?,
            last_stats: Instant::now(),
            dropped: 0,
        })
    }
}

impl Source for NdiSource {
    fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
        let status = match self.rx.capture(timeout.as_millis() as u32) {
            ndi::Capture::Video(f) => {
                if !f.is_uyvy() {
                    CaptureStatus::Unsupported(f.fourcc_str())
                } else {
                    let (n, d) = f.frame_rate();
                    let fps = if d > 0 { n as f64 / d as f64 } else { 0.0 };
                    let fourcc = f.fourcc_str();
                    sink(RawFrame {
                        frame: UyvyFrame { width: f.width(), height: f.height(), stride: f.stride(), data: f.data() },
                        fps,
                        sender_ts: f.timestamp(),
                        format: &fourcc,
                    });
                    CaptureStatus::Frame
                }
            }
            ndi::Capture::Timeout | ndi::Capture::Changed => CaptureStatus::Timeout,
            ndi::Capture::Error => CaptureStatus::Lost,
        };
        if self.last_stats.elapsed() > Duration::from_secs(1) {
            self.dropped = self.rx.video_stats().1.max(0) as u64;
            self.last_stats = Instant::now();
        }
        status
    }

    fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// Generated test scene, paced to its frame rate.
pub struct SyntheticSource {
    scene: Scene,
    fps: u32,
    buf: Vec<u8>,
    n: u64,
    start: Option<Instant>,
}

impl SyntheticSource {
    pub fn new(width: usize, height: usize, fps: u32, camera: u8) -> Self {
        SyntheticSource { scene: Scene::new(width, height, camera), fps: fps.max(1), buf: Vec::new(), n: 0, start: None }
    }
}

impl Source for SyntheticSource {
    fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
        let start = *self.start.get_or_insert_with(Instant::now);
        let due = start + Duration::from_secs_f64(self.n as f64 / self.fps as f64);
        let now = Instant::now();
        if due > now {
            if due - now > timeout {
                std::thread::sleep(timeout);
                return CaptureStatus::Timeout;
            }
            std::thread::sleep(due - now);
        }
        let wall_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        self.scene.render_uyvy(self.n, wall_ms % 86_400_000, self.fps as f64, &mut self.buf);
        self.n += 1;
        let (w, h) = (self.scene.width(), self.scene.height());
        sink(RawFrame {
            frame: UyvyFrame { width: w, height: h, stride: w * 2, data: &self.buf },
            fps: self.fps as f64,
            sender_ts: Some(wall_ms as i64 * 10_000),
            format: "UYVY synthetic",
        });
        CaptureStatus::Frame
    }
}
