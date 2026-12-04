//! Network video streams (RTSP, SRT, RTMP) through FFmpeg.
//!
//! A [`Stream`] owns a worker thread that connects to the address, decodes
//! the first video stream and converts each picture to UYVY. When the
//! connection fails or drops, the worker says why and tries again on its
//! own, until the `Stream` is dropped.
//!
//! Jury Replay only receives: it connects to a server or camera (RTSP),
//! a server (RTMP) or an SRT listener such as vMix (SRT in caller mode), or
//! it waits on a port for one sender to call it (SRT in listener mode, for
//! phones and encoders that send to an address; see [`listener_url`]).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ffmpeg_next as ff;

#[cfg(feature = "test-sender")]
pub mod test_sender;

/// Address schemes Jury Replay accepts as stream sources.
pub const SCHEMES: [&str; 3] = ["rtsp", "srt", "rtmp"];

/// Is `s` a stream address (`rtsp://`, `rtsps://`, `srt://`, `rtmp://`, `rtmps://`)?
pub fn is_stream_url(s: &str) -> bool {
    let Some((scheme, rest)) = s.split_once("://") else { return false };
    let scheme = scheme.to_ascii_lowercase();
    !rest.is_empty() && matches!(scheme.as_str(), "rtsp" | "rtsps" | "srt" | "rtmp" | "rtmps")
}

/// The address for waiting on `port` for an SRT sender (listener mode).
pub fn listener_url(port: u16) -> String {
    format!("srt://0.0.0.0:{port}?mode=listener")
}

/// The port of an SRT listener address (see [`listener_url`]), if it is one.
pub fn listener_port(url: &str) -> Option<u16> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("srt") {
        return None;
    }
    let (hostport, query) = rest.split_once('?')?;
    if !query.split('&').any(|kv| kv.eq_ignore_ascii_case("mode=listener")) {
        return None;
    }
    hostport.trim_end_matches('/').rsplit_once(':')?.1.parse().ok().filter(|&p| p > 0)
}

/// The address without user name, password or passphrase, for the log and
/// the screen.
pub fn redact(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_owned() };
    // The user name and password end at an `@`; a password may contain `/`
    // or `?`, an `@` in the query (`?u=a@b`) is not one.
    let at = rest.match_indices('@').map(|(i, _)| i).rfind(|&i| is_userinfo(&rest[..i]));
    let (login, tail) = match at {
        Some(i) => ("***@", &rest[i + 1..]),
        None => ("", rest),
    };
    // Secrets in the query, e.g. an SRT passphrase.
    let tail = match tail.split_once('?') {
        Some((path, query)) => {
            let query: Vec<String> = query
                .split('&')
                .map(|kv| match kv.split_once('=') {
                    Some((k, _)) if SECRET_KEYS.iter().any(|s| k.eq_ignore_ascii_case(s)) => format!("{k}=***"),
                    _ => kv.to_owned(),
                })
                .collect();
            format!("{path}?{}", query.join("&"))
        }
        None => tail.to_owned(),
    };
    format!("{scheme}://{login}{tail}")
}

/// Query parameters whose value is a secret.
const SECRET_KEYS: [&str; 4] = ["passphrase", "password", "pass", "pwd"];

/// Whether the text before an `@` is a user name and password, not a host
/// and path: it has no `/` or `?`, or it starts `user:` where what follows
/// the colon is not a port number.
fn is_userinfo(s: &str) -> bool {
    let end = s.find(['/', '?']).unwrap_or(s.len());
    if end == s.len() {
        return true;
    }
    match s[..end].split_once(':') {
        Some((_, after)) => !after.bytes().all(|b| b.is_ascii_digit()),
        None => false,
    }
}

/// A decoded picture, UYVY, rows packed (`width * 2` bytes each).
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
    /// The picture's presentation time in the stream (µs on the stream's
    /// own clock, not the computer's), if the stream has one. Frames often
    /// arrive in bunches; this says when each was meant to be shown.
    pub pts_us: Option<i64>,
}

/// What [`Stream::next`] found.
pub enum Next {
    Frame(Frame),
    Timeout,
    /// Not receiving (yet); the text says why, e.g. "server not reachable".
    Status(String),
    /// The receiving thread has ended (it failed); this stream will deliver
    /// nothing more. Open a new one.
    Ended,
}

/// What the stream is, once connected: e.g. "H.264 RTSP" and 30 fps.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    pub format: String,
    pub fps: f64,
}

enum Msg {
    Frame(Frame),
    Status(String),
}

/// How long to wait before connecting again after a failure.
pub const RETRY: Duration = Duration::from_secs(2);
/// Decoded pictures that may wait to be taken.
const QUEUE: usize = 8;
/// Connecting and reading the first pictures may take this long.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a listener waits before opening its port again.
const LISTEN_RETRY: Duration = Duration::from_millis(300);
/// "No deadline": a listener waits for its sender until stopped.
const WAIT_FOREVER: Duration = Duration::from_secs(100 * 365 * 24 * 3600);
/// No data for this long counts as a lost connection.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// A stream being received. Stops (and joins its thread) when dropped.
pub struct Stream {
    rx: Receiver<Msg>,
    spare_tx: SyncSender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    info: Arc<Mutex<Info>>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    /// Starts receiving from `url`. Returns at once; the first status or
    /// frame arrives through [`Stream::next`].
    pub fn open(url: &str) -> Stream {
        init();
        // Decoded pictures waiting to be taken (about 4 MB each at 1080p):
        // room for the bunches network streams arrive in.
        let (tx, rx) = sync_channel(QUEUE);
        let (spare_tx, spare_rx) = sync_channel(QUEUE + 1);
        let stop = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));
        let info = Arc::new(Mutex::new(Info::default()));
        let worker = Worker { url: url.to_owned(), tx, spare_rx, stop: stop.clone(), dropped: dropped.clone(), info: info.clone() };
        let thread = std::thread::Builder::new().name("stream".into()).spawn(move || worker.run()).ok();
        Stream { rx, spare_tx, stop, dropped, info, thread }
    }

    /// Waits up to `timeout` for the next picture or status change.
    pub fn next(&self, timeout: Duration) -> Next {
        match self.rx.recv_timeout(timeout) {
            Ok(Msg::Frame(f)) => Next::Frame(f),
            Ok(Msg::Status(s)) => Next::Status(s),
            Err(RecvTimeoutError::Timeout) => Next::Timeout,
            // The worker ended (a panic, or it couldn't be started).
            Err(RecvTimeoutError::Disconnected) => Next::Ended,
        }
    }

    /// A stream that delivers `frames` small pictures (with presentation
    /// times) and then ends, as a failed worker would. For tests.
    #[doc(hidden)]
    pub fn fake(frames: usize) -> Stream {
        let (tx, rx) = sync_channel(frames.max(1));
        let (spare_tx, _) = sync_channel(1);
        for i in 0..frames {
            let _ = tx.send(Msg::Frame(Frame { width: 4, height: 2, data: vec![128; 16], pts_us: Some(i as i64 * 40_000) }));
        }
        drop(tx);
        let none = || Arc::new(AtomicU64::new(0));
        Stream { rx, spare_tx, stop: Arc::new(AtomicBool::new(false)), dropped: none(), info: Arc::new(Mutex::new(Info::default())), thread: None }
    }

    /// Hands a frame's buffer back for reuse.
    pub fn recycle(&self, frame: Frame) {
        let _ = self.spare_tx.try_send(frame.data);
    }

    /// Pictures decoded but thrown away because nobody took them in time.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// The current stream's format and rate (empty before the first connection).
    pub fn info(&self) -> Info {
        self.info.lock().map(|i| i.clone()).unwrap_or_default()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // The interrupt callback ends any blocking network call quickly.
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn init() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = ff::init();
        ff::util::log::set_level(ff::util::log::Level::Fatal);
    });
}

struct Worker {
    url: String,
    tx: SyncSender<Msg>,
    spare_rx: Receiver<Vec<u8>>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    info: Arc<Mutex<Info>>,
}

/// When the current network call has to give up, as milliseconds since
/// `base` (shared with FFmpeg's interrupt callback).
struct Deadline {
    base: Instant,
    at_ms: AtomicU64,
}

impl Deadline {
    fn set(&self, d: Duration) {
        self.at_ms.store((self.base.elapsed() + d).as_millis() as u64, Ordering::Relaxed);
    }
    fn passed(&self) -> bool {
        self.base.elapsed().as_millis() as u64 >= self.at_ms.load(Ordering::Relaxed)
    }
}

impl Worker {
    fn run(self) {
        let mut last_status = String::new();
        let listening = listener_port(&self.url);
        // Did the last try fail before any picture? Then its reason stays on
        // the screen (e.g. the port is taken) instead of "waiting" again.
        let mut failed = false;
        while !self.stop.load(Ordering::Relaxed) {
            if let Some(port) = listening.filter(|_| !failed) {
                self.say(&mut last_status, format!("waiting for the sender on port {port}"));
            }
            let (why, got_picture) = self.receive();
            let why = match listening {
                Some(port) if why == ADDR_IN_USE => format!("port {port} is used by another program"),
                _ => why,
            };
            failed = !got_picture;
            if self.stop.load(Ordering::Relaxed) {
                break;
            }
            if got_picture {
                // Pictures replaced the last status on the screen.
                last_status.clear();
            }
            // A listener's connection ends when its sender stops sending.
            let why = if listening.is_some() && got_picture && !why.is_empty() { "the sender stopped".to_owned() } else { why };
            self.say(&mut last_status, why);
            // A listener opens its port again at once: the sender retries.
            let until = Instant::now() + if listening.is_some() && got_picture { LISTEN_RETRY } else { RETRY };
            while Instant::now() < until && !self.stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Passes a status on, unless it is the one shown already.
    fn say(&self, last: &mut String, status: String) {
        if status != *last {
            // A full queue only means the receiver is busy; it reads the
            // status on its next call either way.
            let _ = self.tx.try_send(Msg::Status(status.clone()));
            *last = status;
        }
    }

    /// Connects and receives until something goes wrong; returns why, and
    /// whether any picture arrived.
    fn receive(&self) -> (String, bool) {
        let deadline = Arc::new(Deadline { base: Instant::now(), at_ms: AtomicU64::new(0) });
        // A listener waits for its sender as long as it takes.
        deadline.set(if listener_port(&self.url).is_some() { WAIT_FOREVER } else { OPEN_TIMEOUT });
        let (stop, dl) = (self.stop.clone(), deadline.clone());
        let mut input = match ff::format::input_with_interrupt_and_dictionary(
            &self.url,
            move || stop.load(Ordering::Relaxed) || dl.passed(),
            options(&self.url),
        ) {
            Ok(i) => i,
            Err(e) => return (describe(&e, deadline.passed()), false),
        };
        let Some(video) = input.streams().best(ff::media::Type::Video) else { return ("stream has no video".into(), false) };
        let index = video.index();
        let time_base = video.time_base();
        let rate = video.avg_frame_rate();
        let rate = if rate.denominator() > 0 && rate.numerator() > 0 { rate } else { video.rate() };
        let fps = if rate.denominator() > 0 && rate.numerator() > 0 { usual_rate(f64::from(rate)) } else { 30.0 };
        let mut decoder = match ff::codec::Context::from_parameters(video.parameters()).and_then(|mut c| {
            c.set_threading(ff::threading::Config::kind(ff::threading::Type::Frame));
            c.decoder().video()
        }) {
            Ok(d) => d,
            Err(_) => return (format!("can't decode the video ({})", codec_name(video.parameters().id())), false),
        };
        let format = format!("{} {}", codec_name(decoder.id()), protocol(&self.url));
        if let Ok(mut i) = self.info.lock() {
            *i = Info { format, fps };
        }

        let mut to_uyvy = ToUyvy::new(decoder.id() == ff::codec::Id::MJPEG);
        let mut decoded = ff::frame::Video::empty();
        let mut uyvy = ff::frame::Video::empty();
        let mut got_picture = false;
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return (String::new(), got_picture);
            }
            deadline.set(if got_picture { READ_TIMEOUT } else { OPEN_TIMEOUT });
            let mut packet = ff::Packet::empty();
            match packet.read(&mut input) {
                Ok(()) => {}
                Err(ff::Error::Eof) => return ("stream ended".into(), got_picture),
                Err(e) => return (describe(&e, deadline.passed()), got_picture),
            }
            if packet.stream() != index {
                continue;
            }
            if decoder.send_packet(&packet).is_err() {
                // A damaged packet; the next key frame repairs the picture.
                continue;
            }
            while decoder.receive_frame(&mut decoded).is_ok() {
                match to_uyvy.run(&mut decoded, &mut uyvy) {
                    Ok(Some((w, h))) => {
                        got_picture = true;
                        let pts = decoded.timestamp().and_then(|t| to_us(t, time_base));
                        self.send(&uyvy, w, h, pts);
                    }
                    Ok(None) => {}
                    Err(why) => return (why, got_picture),
                }
            }
        }
    }

    fn send(&self, pic: &ff::frame::Video, w: usize, h: usize, pts_us: Option<i64>) {
        let mut data = self.spare_rx.try_recv().unwrap_or_default();
        data.clear();
        let (stride, src) = (pic.stride(0), pic.data(0));
        for y in 0..h {
            data.extend_from_slice(&src[y * stride..y * stride + w * 2]);
        }
        match self.tx.try_send(Msg::Frame(Frame { width: w, height: h, data, pts_us })) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }
}

/// A time in `time_base` units as µs, if it can be converted.
fn to_us(t: i64, time_base: ff::Rational) -> Option<i64> {
    let (num, den) = (time_base.numerator() as i128, time_base.denominator() as i128);
    (num > 0 && den > 0).then(|| (t as i128 * num * 1_000_000 / den) as i64)
}

/// FFmpeg options for low delay, per protocol.
fn options(url: &str) -> ff::Dictionary<'static> {
    let mut o = ff::Dictionary::new();
    // Start with the first pictures instead of buffering seconds to analyse.
    o.set("fflags", "nobuffer");
    o.set("flags", "low_delay");
    o.set("probesize", "1000000");
    o.set("analyzeduration", "1000000");
    match protocol(url) {
        // TCP: no lost packets (smeared pictures) on busy networks.
        "RTSP" => o.set("rtsp_transport", "tcp"),
        "RTMP" => o.set("rtmp_live", "live"),
        "SRT" if listener_port(url).is_some() => o.set("mode", "listener"),
        "SRT" => {
            o.set("mode", "caller");
            // Same as vMix's default latency (ms → µs).
            if !url.contains("latency=") {
                o.set("latency", "200000");
            }
        }
        _ => {}
    }
    o
}

/// The common frame rate within 2 % of a measured one (RTMP only gives an
/// estimate, e.g. 30.3), else the value as it is.
fn usual_rate(fps: f64) -> f64 {
    const USUAL: [f64; 8] = [23.976, 24.0, 25.0, 29.97, 30.0, 50.0, 59.94, 60.0];
    USUAL.into_iter().filter(|u| (fps - u).abs() <= u * 0.02).min_by(|a, b| (fps - a).abs().total_cmp(&(fps - b).abs())).unwrap_or(fps)
}

fn protocol(url: &str) -> &'static str {
    let scheme = url.split_once("://").map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default();
    match scheme.as_str() {
        "rtsp" | "rtsps" => "RTSP",
        "srt" => "SRT",
        "rtmp" | "rtmps" => "RTMP",
        _ => "stream",
    }
}

/// Converts decoded pictures to UYVY, BT.709 video range as the display
/// expects: range and colour matrix both.
#[derive(Default)]
struct ToUyvy {
    scaler: Option<Scaler>,
    /// The stream is MJPEG, whose pictures are BT.601 unless they say.
    mjpeg: bool,
    /// Format and size of the last picture converted, if any.
    converted: Option<(ff::format::Pixel, u32, u32)>,
}

impl ToUyvy {
    fn new(mjpeg: bool) -> Self {
        ToUyvy { mjpeg, ..Default::default() }
    }

    /// `Ok(None)` skips a picture that can't be shown (too small, or one
    /// conversion failed); `Err` says why no picture can be converted.
    /// Fills in the picture's colour space where the stream didn't say.
    fn run(&mut self, decoded: &mut ff::frame::Video, out: &mut ff::frame::Video) -> Result<Option<(usize, usize)>, String> {
        use ff::util::color::{Range, Space};
        let (w, h, fmt) = (decoded.width(), decoded.height(), decoded.format());
        if w < 2 || h == 0 {
            return Ok(None);
        }
        if matches!(decoded.color_space(), Space::Unspecified | Space::Reserved) {
            decoded.set_color_space(source_space(self.mjpeg, h));
        }
        if self.scaler.is_none() {
            self.scaler = Some(Scaler::new().ok_or("can't convert the picture")?);
        }
        let Some(s) = self.scaler.as_mut() else { return Ok(None) };
        let ow = w & !1;
        if out.format() != ff::format::Pixel::UYVY422 || out.width() != ow || out.height() != h {
            *out = ff::frame::Video::new(ff::format::Pixel::UYVY422, ow, h);
        }
        out.set_color_range(Range::MPEG);
        out.set_color_space(Space::BT709);
        // Only the matrix changes: converting the primaries as well would
        // map the gamut through linear light, which costs precision and is
        // not what the display does with any other source.
        out.set_color_primaries(decoded.color_primaries());
        out.set_color_transfer_characteristic(decoded.color_transfer_characteristic());
        let key = (fmt, w, h);
        if s.run(decoded, out) {
            self.converted = Some(key);
            Ok(Some((ow as usize, h as usize)))
        } else if self.converted != Some(key) {
            // Not even the first picture of this kind: it never will be.
            Err(format!("can't convert the picture ({fmt:?})"))
        } else {
            Ok(None)
        }
    }
}

/// The colour space of pictures that don't say: BT.601 for standard
/// definition and MJPEG (JPEG's own), BT.709 for HD.
fn source_space(mjpeg: bool, height: u32) -> ff::util::color::Space {
    use ff::util::color::Space;
    if mjpeg || height <= 576 { Space::SMPTE170M } else { Space::BT709 }
}

/// An FFmpeg scaler to UYVY. It takes everything from the frames
/// themselves: format, size, range and colour space, and converts both range
/// and colour matrix (`sws_scale_frame`). The older `sws_scale` converts
/// neither between YUV formats in FFmpeg 9 unless the range is set before
/// setting up, and never the matrix, so BT.601 pictures looked off and
/// full-range cameras too contrasty.
struct Scaler {
    ctx: *mut ff::ffi::SwsContext,
}

// SAFETY: the context is used by one thread at a time (owned, &mut to run).
unsafe impl Send for Scaler {}

impl Scaler {
    fn new() -> Option<Self> {
        // SAFETY: a fresh context, freed if setting its option fails, and by
        // Drop otherwise.
        unsafe {
            let ctx = ff::ffi::sws_alloc_context();
            if ctx.is_null() {
                return None;
            }
            // No scaling happens (only chroma resampling): the quickest way.
            let flags = ff::software::scaling::Flags::POINT.bits() as i64;
            if ff::ffi::av_opt_set_int(ctx.cast(), c"sws_flags".as_ptr(), flags, 0) < 0 {
                ff::ffi::sws_freeContext(ctx);
                return None;
            }
            Some(Scaler { ctx })
        }
    }

    /// Converts `src` into `dst` (UYVY, allocated, with its range and colour
    /// space set). False if FFmpeg refused.
    fn run(&mut self, src: &ff::frame::Video, dst: &mut ff::frame::Video) -> bool {
        // SAFETY: both frames are valid and allocated; FFmpeg only reads src
        // and writes into dst's existing buffers.
        unsafe { ff::ffi::sws_scale_frame(self.ctx, dst.as_mut_ptr(), src.as_ptr()) >= 0 }
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        // SAFETY: allocated by sws_alloc_context, freed once.
        unsafe { ff::ffi::sws_freeContext(self.ctx) }
    }
}

fn codec_name(id: ff::codec::Id) -> String {
    match id {
        ff::codec::Id::H264 => "H.264".into(),
        ff::codec::Id::HEVC => "HEVC".into(),
        ff::codec::Id::MJPEG => "MJPEG".into(),
        ff::codec::Id::MPEG2VIDEO => "MPEG-2".into(),
        ff::codec::Id::MPEG4 => "MPEG-4".into(),
        ff::codec::Id::AV1 => "AV1".into(),
        other => format!("{other:?}"),
    }
}

/// Placeholder status for a port that is taken (the worker adds the port).
const ADDR_IN_USE: &str = "port is used by another program";

fn addr_in_use(errno: i32) -> bool {
    // FFmpeg passes the C library's errno; on Windows (MSVC) EADDRINUSE is
    // 100, not the WinSock code std knows.
    std::io::Error::from_raw_os_error(errno).kind() == std::io::ErrorKind::AddrInUse || (cfg!(windows) && errno == 100)
}

/// A plain description of why receiving stopped.
fn describe(e: &ff::Error, timed_out: bool) -> String {
    use ff::Error as E;
    match e {
        E::Exit if timed_out => "no answer from the server".into(),
        E::Other { errno } if timed_out && *errno == ff::util::error::ETIMEDOUT => "no answer from the server".into(),
        E::Other { errno } if *errno == ff::util::error::ETIMEDOUT => "no answer from the server".into(),
        E::Other { errno }
            if [ff::util::error::ECONNREFUSED, ff::util::error::EHOSTUNREACH, ff::util::error::ENETUNREACH].contains(errno) =>
        {
            "server not reachable".into()
        }
        // FFmpeg says only "input/output error" for an unknown host name, a
        // stream name the server doesn't have, an SRT passphrase that doesn't
        // match, nobody listening on an SRT port, …
        E::Other { errno } if *errno == ff::util::error::EIO => {
            "can't connect (check the address and that the sender is running)".into()
        }
        E::Other { errno } if addr_in_use(*errno) => ADDR_IN_USE.into(),
        E::HttpNotFound | E::StreamNotFound => "stream not found on the server".into(),
        E::HttpUnauthorized | E::HttpForbidden => "the server wants a user name and password".into(),
        E::ProtocolNotFound => "this kind of address isn't supported".into(),
        E::InvalidData => "the server sent something that isn't a video stream".into(),
        E::Eof => "stream ended".into(),
        other => format!("stream error: {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16×2 picture: left half black, right half white, neutral colour.
    fn black_white(fmt: ff::format::Pixel, range: ff::util::color::Range, (black, white): (u16, u16)) -> ff::frame::Video {
        let (w, h) = (16, 2);
        let mut f = ff::frame::Video::new(fmt, w, h);
        f.set_color_range(range);
        // Range only: a picture this small counts as SD, BT.601, otherwise.
        // (FFmpeg's BT.601 to BT.709 for 10-bit loses about 2 of 219 steps
        // at white; 10-bit streams come from HD cameras, which are BT.709.)
        f.set_color_space(ff::util::color::Space::BT709);
        let ten_bit = fmt == ff::format::Pixel::YUV420P10LE;
        let mid = if ten_bit { 512 } else { 128 };
        for plane in 0..3 {
            let (stride, pw) = (f.stride(plane), f.plane_width(plane) as usize);
            for y in 0..f.plane_height(plane) as usize {
                for x in 0..pw {
                    let v = if plane > 0 { mid } else if x < pw / 2 { black } else { white };
                    let row = &mut f.data_mut(plane)[y * stride..];
                    if ten_bit {
                        row[2 * x..2 * x + 2].copy_from_slice(&v.to_le_bytes());
                    } else {
                        row[x] = v as u8;
                    }
                }
            }
        }
        f
    }

    #[test]
    fn every_range_becomes_video_range_uyvy() {
        use ff::format::Pixel as P;
        use ff::util::color::Range as R;
        ff::init().unwrap();
        for (fmt, range, levels) in [
            (P::YUV420P, R::MPEG, (16, 235)),
            (P::YUV420P, R::JPEG, (0, 255)),
            // FFmpeg's own label for full range: converted once, not twice.
            (P::YUVJ420P, R::JPEG, (0, 255)),
            (P::YUV420P10LE, R::MPEG, (64, 940)),
            (P::YUV420P10LE, R::JPEG, (0, 1023)),
        ] {
            let mut to_uyvy = ToUyvy::default();
            let mut out = ff::frame::Video::empty();
            let size = to_uyvy.run(&mut black_white(fmt, range, levels), &mut out).unwrap();
            assert_eq!(size, Some((16, 2)));
            let row = out.data(0);
            // UYVY: U Y V Y; first pair black, last pair white.
            let (black, white) = (&row[0..4], &row[28..32]);
            let near = |a: &[u8], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1);
            assert!(near(black, [128, 16, 128, 16]), "{fmt:?} {range:?}: black is {black:?}");
            assert!(near(white, [128, 235, 128, 235]), "{fmt:?} {range:?}: white is {white:?}");
        }
    }

    /// A flat colour in `space`, limited range.
    fn flat(space: ff::util::color::Space, height: u32, yuv: [u8; 3]) -> ff::frame::Video {
        let mut f = ff::frame::Video::new(ff::format::Pixel::YUV420P, 16, height);
        f.set_color_range(ff::util::color::Range::MPEG);
        f.set_color_space(space);
        for (p, v) in yuv.into_iter().enumerate() {
            f.data_mut(p).fill(v);
        }
        f
    }

    #[test]
    fn bt601_pictures_get_bt709_colours() {
        use ff::util::color::Space as S;
        ff::init().unwrap();
        // Red: Y U V in BT.601 is 81 90 240, in BT.709 63 102 240.
        let (red601, red709) = ([81, 90, 240], [63u8, 102, 240]);
        for (mjpeg, space, height, src, want, what) in [
            (false, S::SMPTE170M, 2, red601, red709, "BT.601 by label"),
            (false, S::BT470BG, 1080, red601, red709, "BT.601 (PAL) by label"),
            (false, S::BT709, 2, red709, red709, "BT.709 stays"),
            (false, S::Unspecified, 576, red601, red709, "SD without a label"),
            (true, S::Unspecified, 1080, red601, red709, "MJPEG without a label"),
            (false, S::Unspecified, 1080, red709, red709, "HD without a label"),
        ] {
            let mut out = ff::frame::Video::empty();
            ToUyvy::new(mjpeg).run(&mut flat(space, height, src), &mut out).unwrap();
            let px = &out.data(0)[0..4]; // U Y V Y
            let got = [px[1], px[0], px[2]];
            assert!(got.iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 2), "{what}: {got:?}, want {want:?}");
        }
    }

    #[test]
    fn stream_urls_are_recognised() {
        assert!(is_stream_url("rtsp://cam.local:554/stream1"));
        assert!(is_stream_url("SRT://10.0.0.5:9000"));
        assert!(is_stream_url("rtmp://server/live/key"));
        assert!(is_stream_url("rtmps://server/live/key"));
        assert!(!is_stream_url("rtsp://"));
        assert!(!is_stream_url("http://server/stream"));
        assert!(!is_stream_url("VMIX (Output 1)"));
        assert!(!is_stream_url("device:0x1234"));
    }

    #[test]
    fn passwords_are_hidden() {
        assert_eq!(redact("rtsp://admin:secret@cam/stream1"), "rtsp://***@cam/stream1");
        assert_eq!(redact("rtsp://cam/stream1?u=a@b"), "rtsp://cam/stream1?u=a@b");
        assert_eq!(redact("srt://10.0.0.5:9000"), "srt://10.0.0.5:9000");
        assert_eq!(redact("rtmp://u:p@server/live/key"), "rtmp://***@server/live/key");
        // Passwords with / or ? in them.
        assert_eq!(redact("rtsp://admin:se/cr?et@cam/stream1"), "rtsp://***@cam/stream1");
        assert_eq!(redact("rtsp://admin:p@ss@cam:554/stream1"), "rtsp://***@cam:554/stream1");
        // An @ in the query after a port is not a login.
        assert_eq!(redact("rtsp://cam:554/stream1?u=a@b"), "rtsp://cam:554/stream1?u=a@b");
        assert_eq!(redact("rtsp://user@cam/s"), "rtsp://***@cam/s");
        // Secrets in the query.
        assert_eq!(redact("srt://host:9000?passphrase=secret1234"), "srt://host:9000?passphrase=***");
        assert_eq!(
            redact("srt://host:9000?latency=200000&Passphrase=x&mode=caller"),
            "srt://host:9000?latency=200000&Passphrase=***&mode=caller"
        );
        assert_eq!(redact("rtsp://cam/s?user=a&PWD=b"), "rtsp://cam/s?user=a&PWD=***");
        assert_eq!(redact("rtsp://u:p@cam/s?password=x"), "rtsp://***@cam/s?password=***");
        assert_eq!(redact("not a url"), "not a url");
    }

    #[test]
    fn options_follow_the_protocol() {
        assert_eq!(options("rtsp://cam/s").get("rtsp_transport"), Some("tcp"));
        assert_eq!(options("srt://h:9000").get("mode"), Some("caller"));
        assert_eq!(options("srt://h:9000").get("latency"), Some("200000"));
        assert_eq!(options("srt://h:9000?latency=500000").get("latency"), None);
        assert_eq!(options("rtmp://s/live/k").get("rtmp_live"), Some("live"));
        assert_eq!(options(&listener_url(9001)).get("mode"), Some("listener"));
    }

    #[test]
    fn listener_addresses() {
        assert_eq!(listener_url(9001), "srt://0.0.0.0:9001?mode=listener");
        assert_eq!(listener_port(&listener_url(9001)), Some(9001));
        assert_eq!(listener_port("srt://:9002?latency=200000&mode=listener"), Some(9002));
        assert_eq!(listener_port("srt://vmix:9000"), None);
        assert_eq!(listener_port("srt://vmix:9000?mode=caller"), None);
        assert_eq!(listener_port("rtsp://cam:554/x?mode=listener"), None);
        assert!(is_stream_url(&listener_url(9001)));
    }

    #[test]
    fn estimated_rates_snap_to_the_usual_ones() {
        assert_eq!(usual_rate(30.303), 30.0);
        assert_eq!(usual_rate(29.97), 29.97);
        assert_eq!(usual_rate(25.2), 25.0);
        assert_eq!(usual_rate(59.9), 59.94);
        assert_eq!(usual_rate(12.0), 12.0);
    }

    #[test]
    fn an_unreachable_server_says_so_and_stops_quickly() {
        // Nothing listens on port 9 of this computer.
        let s = Stream::open("rtsp://127.0.0.1:9/none");
        let t0 = Instant::now();
        let status = loop {
            match s.next(Duration::from_millis(500)) {
                Next::Status(why) => break why,
                _ if t0.elapsed() > Duration::from_secs(15) => panic!("no status"),
                _ => {}
            }
        };
        // On Windows FFmpeg doesn't see the refused connection and waits for
        // the open timeout instead.
        if cfg!(windows) {
            assert!(["server not reachable", "no answer from the server"].contains(&status.as_str()), "{status}");
        } else {
            assert_eq!(status, "server not reachable");
        }
        let t1 = Instant::now();
        drop(s);
        assert!(t1.elapsed() < Duration::from_secs(1), "dropping took {:?}", t1.elapsed());
    }
}

