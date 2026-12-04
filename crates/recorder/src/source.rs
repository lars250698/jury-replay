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
    /// When the source meant this frame to be shown, on its own clock (µs),
    /// for sources that deliver frames in bunches (network streams). The
    /// recorder maps it onto the shared clock; `None` = time of arrival.
    pub source_pts_us: Option<i64>,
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
    /// No frames, and why, as the source puts it (e.g. "camera not
    /// connected"). Stays shown until frames arrive again.
    Status(String),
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
    /// BGRA frames converted to UYVY.
    uyvy: Vec<u8>,
}

impl NdiSource {
    pub fn new(ndi: &ndi::Ndi, source_name: &str, recv_name: &str) -> ndi::Result<Self> {
        Ok(NdiSource {
            rx: ndi::Receiver::new(ndi, source_name, recv_name)?,
            last_stats: Instant::now(),
            dropped: 0,
            uyvy: Vec::new(),
        })
    }
}

impl Source for NdiSource {
    fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
        let status = match self.rx.capture(timeout.as_millis() as u32) {
            ndi::Capture::Video(f) => {
                // NDI sends UYVY, or BGRA for senders with an alpha channel
                // (OBS with DistroAV, graphics); BGRA becomes UYVY here.
                let frame = if f.is_uyvy() {
                    Some(UyvyFrame { width: f.width(), height: f.height(), stride: f.stride(), data: f.data() })
                } else if [ndi::FOURCC_BGRA, ndi::FOURCC_BGRX].contains(&f.fourcc())
                    && codec::bgra_to_uyvy(f.width(), f.height(), f.stride(), f.data(), &mut self.uyvy).is_ok()
                {
                    Some(UyvyFrame { width: f.width() & !1, height: f.height(), stride: (f.width() & !1) * 2, data: &self.uyvy })
                } else {
                    None
                };
                match frame {
                    None => CaptureStatus::Unsupported(f.fourcc_str()),
                    Some(frame) => {
                        let (n, d) = f.frame_rate();
                        let fps = if d > 0 { n as f64 / d as f64 } else { 0.0 };
                        let fourcc = f.fourcc_str();
                        sink(RawFrame { frame, fps, sender_ts: f.timestamp(), format: &fourcc, source_pts_us: None });
                        CaptureStatus::Frame
                    }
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

/// A capture device on this computer (webcam, HDMI/SDI capture). Opened on
/// the capture thread on first use; reopened, by ID or else by name, about
/// once a second after it fails or goes away.
pub struct DeviceSource {
    id: String,
    name: String,
    dev: Option<capture::Device>,
    retry_at: Instant,
    /// The device's own format, shown in the status line (e.g. "MJPG").
    format: String,
    fps: f64,
    uyvy: Vec<u8>,
    /// Drops counted by devices opened before the current one.
    dropped_before: u64,
}

/// How long to wait before trying a failed device again.
const DEVICE_RETRY: Duration = Duration::from_secs(1);

impl DeviceSource {
    pub fn new(id: &str, name: &str) -> Self {
        DeviceSource {
            id: id.to_owned(),
            name: name.to_owned(),
            dev: None,
            retry_at: Instant::now(),
            format: String::new(),
            fps: 0.0,
            uyvy: Vec::new(),
            dropped_before: 0,
        }
    }

    /// Opens the device if it is time to try; `Err` says why it isn't open.
    fn ensure_open(&mut self, timeout: Duration) -> Result<(), CaptureStatus> {
        if self.dev.is_some() {
            return Ok(());
        }
        let now = Instant::now();
        if now < self.retry_at {
            std::thread::sleep((self.retry_at - now).min(timeout));
            return Err(CaptureStatus::Timeout);
        }
        self.retry_at = now + DEVICE_RETRY;
        let list = capture::devices();
        let Some(found) = capture::find(&list, &self.id, &self.name) else {
            return Err(CaptureStatus::Status(capture::Error::NotConnected.to_string()));
        };
        match capture::Device::open(&found.id) {
            Ok(dev) => {
                let m = dev.mode();
                self.format = m.fourcc_str();
                self.fps = m.fps;
                self.dev = Some(dev);
                Ok(())
            }
            Err(e) => Err(CaptureStatus::Status(e.to_string())),
        }
    }
}

impl Source for DeviceSource {
    fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
        if let Err(status) = self.ensure_open(timeout) {
            return status;
        }
        let Some(dev) = self.dev.as_mut() else { return CaptureStatus::Timeout };
        match dev.next(timeout) {
            capture::Next::Frame(f) => {
                let frame = if f.format == capture::PixelFormat::Uyvy {
                    UyvyFrame { width: f.width & !1, height: f.height, stride: f.stride, data: &f.data }
                } else {
                    capture::to_uyvy(&f, &mut self.uyvy);
                    let w = f.width & !1;
                    UyvyFrame { width: w, height: f.height, stride: w * 2, data: &self.uyvy }
                };
                sink(RawFrame { frame, fps: self.fps, sender_ts: None, format: &self.format, source_pts_us: None });
                dev.recycle(f);
                CaptureStatus::Frame
            }
            capture::Next::Timeout => CaptureStatus::Timeout,
            capture::Next::Lost(e) => {
                self.dropped_before += dev.dropped();
                self.dev = None;
                self.retry_at = Instant::now() + DEVICE_RETRY;
                CaptureStatus::Status(e.to_string())
            }
        }
    }

    fn dropped(&self) -> u64 {
        self.dropped_before + self.dev.as_ref().map_or(0, |d| d.dropped())
    }
}

/// A network stream (RTSP, SRT, RTMP). Connects and reconnects on its own
/// thread; until pictures arrive the status says why not.
pub struct StreamSource {
    url: String,
    stream: stream::Stream,
    /// Opens the stream (again); replaceable in tests.
    open: fn(&str) -> stream::Stream,
    /// After the stream's thread ended: when to open a new one.
    reopen_at: Option<Instant>,
    /// Drops counted by streams that ended.
    dropped_before: u64,
    format: String,
    fps: f64,
}

impl StreamSource {
    pub fn new(url: &str) -> Self {
        Self::with_opener(url, stream::Stream::open)
    }

    fn with_opener(url: &str, open: fn(&str) -> stream::Stream) -> Self {
        StreamSource { url: url.to_owned(), stream: open(url), open, reopen_at: None, dropped_before: 0, format: String::new(), fps: 0.0 }
    }
}

impl Source for StreamSource {
    fn capture(&mut self, timeout: Duration, sink: &mut dyn FnMut(RawFrame<'_>)) -> CaptureStatus {
        // A stream whose thread ended delivers nothing more: open a new one
        // after the usual retry pause.
        if let Some(at) = self.reopen_at {
            let now = Instant::now();
            if now < at {
                std::thread::sleep((at - now).min(timeout));
                return CaptureStatus::Timeout;
            }
            self.dropped_before += self.stream.dropped();
            self.stream = (self.open)(&self.url);
            self.reopen_at = None;
        }
        match self.stream.next(timeout) {
            stream::Next::Frame(f) => {
                if self.format.is_empty() {
                    let info = self.stream.info();
                    (self.format, self.fps) = (info.format, info.fps);
                }
                let frame = UyvyFrame { width: f.width, height: f.height, stride: f.width * 2, data: &f.data };
                sink(RawFrame { frame, fps: self.fps, sender_ts: None, format: &self.format, source_pts_us: f.pts_us });
                self.stream.recycle(f);
                CaptureStatus::Frame
            }
            stream::Next::Timeout => CaptureStatus::Timeout,
            stream::Next::Status(why) => {
                // The next connection may carry a different stream.
                self.format.clear();
                CaptureStatus::Status(why)
            }
            stream::Next::Ended => {
                self.format.clear();
                self.reopen_at = Some(Instant::now() + stream::RETRY);
                CaptureStatus::Status("stream error: the receiver stopped, starting it again".into())
            }
        }
    }

    fn dropped(&self) -> u64 {
        self.dropped_before + self.stream.dropped()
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
            source_pts_us: None,
        });
        CaptureStatus::Frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream receiver that stops (its thread ended) is opened again after
    /// the retry pause, and the new one records.
    #[test]
    fn a_stream_whose_receiver_stopped_is_opened_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static OPENS: AtomicUsize = AtomicUsize::new(0);
        fn open(_: &str) -> stream::Stream {
            OPENS.fetch_add(1, Ordering::Relaxed);
            stream::Stream::fake(3)
        }
        let mut src = StreamSource::with_opener("rtsp://test", open);
        let mut frames = Vec::new();
        let mut ended = 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while frames.len() < 6 && Instant::now() < deadline {
            match src.capture(Duration::from_millis(200), &mut |f| frames.push(f.source_pts_us)) {
                CaptureStatus::Status(s) if s.contains("receiver stopped") => ended += 1,
                _ => {}
            }
        }
        assert_eq!(frames.len(), 6, "frames from both receivers");
        assert_eq!(frames[3], Some(0), "the second receiver starts again: {frames:?}");
        assert!(ended >= 1);
        assert_eq!(OPENS.load(Ordering::Relaxed), 2);
    }

    /// OBS (DistroAV) sends BGRA; the NDI source must record it as UYVY.
    #[test]
    fn ndi_bgra_arrives_as_uyvy() {
        let ndi = match ndi::Ndi::load() {
            Ok(n) => n,
            Err(ndi::NdiError::NotFound { .. }) => {
                eprintln!("NDI runtime not installed, skipping");
                return;
            }
            Err(e) => panic!("{e}"),
        };
        let name = format!("jury-replay-bgra-test-{}", std::process::id());
        let (w, h) = (64usize, 36usize);
        // Left half red, right half blue; alpha half transparent (ignored).
        let mut bgra = vec![0u8; w * 4 * h];
        for (i, p) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = if i % w < w / 2 { [0, 0, 255, 128] } else { [255, 0, 0, 128] };
        }
        let mut tx = ndi::Sender::new(&ndi, &name, false).unwrap();
        let finder = ndi::Finder::new(&ndi).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let full = loop {
            if let Some(s) = finder.sources().into_iter().find(|s| s.name.contains(&name)) {
                break s.name;
            }
            assert!(Instant::now() < deadline, "sender not discovered");
            finder.wait(500);
        };
        let mut src = NdiSource::new(&ndi, &full, "jury-replay-bgra-test-rx").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            tx.send_bgra(w, h, w * 4, &bgra, (30, 1));
            let mut got = None;
            let status = src.capture(Duration::from_millis(100), &mut |raw| {
                // NDI passed it on as BGRA (so this is our conversion).
                assert_eq!(raw.format, "BGRA");
                let f = &raw.frame;
                // A pixel pair well inside each half of the middle row.
                let row = &f.data[h / 2 * f.stride..];
                got = Some((f.width, f.height, row[8..12].to_vec(), row[w * 2 - 12..w * 2 - 8].to_vec()));
            });
            if let CaptureStatus::Unsupported(what) = status {
                panic!("unsupported format {what}");
            }
            if let Some((fw, fh, red, blue)) = got {
                assert_eq!((fw, fh), (w, h));
                // NDI video is lossy: close to BT.709 red and blue (UYVY order).
                let close = |a: &[u8], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 8);
                assert!(close(&red, [102, 63, 240, 63]), "red came out as {red:?}");
                assert!(close(&blue, [240, 32, 118, 32]), "blue came out as {blue:?}");
                break;
            }
            assert!(Instant::now() < deadline, "no frame received");
        }
    }
}
