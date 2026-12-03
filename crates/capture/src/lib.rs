//! Video capture devices on this computer: webcams and HDMI/SDI capture
//! devices that show up as cameras. AVFoundation on macOS, Media Foundation
//! on Windows; elsewhere there are no devices.
//!
//! A [`Device`] picks its mode by itself ([`choose_mode`]): up to 1080p at
//! about 30 fps, uncompressed before MJPEG. The system converts what the
//! device sends to a YUV format ([`PixelFormat`]); [`to_uyvy`] makes UYVY
//! of it for the recorder. Frames arrive on the system's own thread and wait
//! in a short queue; [`Device::next`] takes them from there.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use self::windows as platform;

#[cfg(not(any(target_os = "macos", windows)))]
mod none;
#[cfg(not(any(target_os = "macos", windows)))]
use none as platform;

/// A capture device as the system lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Stable ID: AVFoundation's unique ID on macOS, the device's symbolic
    /// link on Windows (which can change when it moves to another USB port).
    pub id: String,
    /// Name to show, e.g. "Cam Link 4K".
    pub name: String,
}

/// The capture devices connected now, sorted by name.
pub fn devices() -> Vec<DeviceInfo> {
    let mut v = platform::devices();
    v.sort_by_key(|d| d.name.to_lowercase());
    v
}

/// The device to open for a saved choice: by ID, or by name if the ID has
/// changed (and exactly one device has that name).
pub fn find<'a>(list: &'a [DeviceInfo], id: &str, name: &str) -> Option<&'a DeviceInfo> {
    if let Some(d) = list.iter().find(|d| d.id == id) {
        return Some(d);
    }
    let mut by_name = list.iter().filter(|d| !name.is_empty() && d.name == name);
    match (by_name.next(), by_name.next()) {
        (Some(d), None) => Some(d),
        _ => None,
    }
}

/// Layout of a frame's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// Packed 4:2:2, U Y0 V Y1.
    Uyvy,
    /// Packed 4:2:2, Y0 U Y1 V.
    Yuy2,
    /// Planar 4:2:0: a Y plane, then interleaved U V at half height.
    Nv12,
}

/// One captured frame. `data` holds `height` rows of `stride` bytes (for
/// NV12 followed by `height / 2` rows of interleaved chroma, same stride).
pub struct Frame {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub format: PixelFormat,
    pub data: Vec<u8>,
}

/// A mode a device offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// The frame rate this mode would run at.
    pub fps: f64,
    /// The device's own format (FourCC), e.g. "YUY2", "NV12", "MJPG".
    pub fourcc: [u8; 4],
    /// Compressed by the device (MJPEG, H.264): the system decodes it.
    pub compressed: bool,
}

impl Mode {
    pub fn fourcc_str(&self) -> String {
        fourcc_str(self.fourcc)
    }
}

/// "YUY2" from its four bytes; unprintable bytes as '?'.
pub fn fourcc_str(f: [u8; 4]) -> String {
    f.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' }).collect::<String>().trim().to_owned()
}

/// Largest picture chosen when a device offers more (the venue uses 1080p;
/// more would only cost encoding time and memory).
const MAX_PIXELS: u64 = 1920 * 1080;

/// The mode to use: a smooth frame rate first (30 fps rather than 60, which
/// would double the work; at least 24), then the largest picture up to
/// 1080p (the smallest bigger one if there is none), then uncompressed
/// before compressed.
pub fn choose_mode(modes: &[Mode]) -> Option<usize> {
    fn key(m: &Mode) -> (u8, bool, i64, i64, bool) {
        let px = m.width as u64 * m.height as u64;
        let fits = px <= MAX_PIXELS;
        let rate = if m.fps >= 29.0 {
            2
        } else if m.fps >= 24.0 {
            1
        } else {
            0
        };
        let size = if fits { px as i64 } else { -(px as i64) };
        // At 30 fps or more the lowest rate wins; below, the highest.
        let fps = if rate == 2 { -(m.fps * 1000.0) as i64 } else { (m.fps * 1000.0) as i64 };
        (rate, fits, size, fps, !m.compressed)
    }
    modes.iter().enumerate().max_by_key(|(_, m)| key(m)).map(|(i, _)| i)
}

/// Copies `f` into `out` as tightly packed UYVY.
pub fn to_uyvy(f: &Frame, out: &mut Vec<u8>) {
    let (w, h, stride) = (f.width & !1, f.height, f.stride);
    out.clear();
    out.resize(w * 2 * h, 0);
    match f.format {
        PixelFormat::Uyvy => {
            for y in 0..h {
                out[y * w * 2..(y + 1) * w * 2].copy_from_slice(&f.data[y * stride..y * stride + w * 2]);
            }
        }
        PixelFormat::Yuy2 => {
            for y in 0..h {
                let src = &f.data[y * stride..y * stride + w * 2];
                let dst = &mut out[y * w * 2..(y + 1) * w * 2];
                for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
                    d.copy_from_slice(&[s[1], s[0], s[3], s[2]]);
                }
            }
        }
        PixelFormat::Nv12 => {
            let chroma = &f.data[stride * h..];
            for y in 0..h {
                let luma = &f.data[y * stride..y * stride + w];
                let uv = &chroma[(y / 2) * stride..(y / 2) * stride + w];
                let dst = &mut out[y * w * 2..(y + 1) * w * 2];
                for x in 0..w / 2 {
                    dst[x * 4] = uv[x * 2];
                    dst[x * 4 + 1] = luma[x * 2];
                    dst[x * 4 + 2] = uv[x * 2 + 1];
                    dst[x * 4 + 3] = luma[x * 2 + 1];
                }
            }
        }
    }
}

/// Bytes a frame of this layout needs.
pub(crate) fn frame_len(format: PixelFormat, stride: usize, height: usize) -> usize {
    match format {
        PixelFormat::Uyvy | PixelFormat::Yuy2 => stride * height,
        PixelFormat::Nv12 => stride * height + stride * height.div_ceil(2),
    }
}

/// Why a device couldn't be opened, or stopped. The texts are shown to the
/// operator (the app translates them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NotConnected,
    AccessDenied,
    InUse,
    /// The device offers nothing we can record.
    NoUsableMode,
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConnected => f.write_str("camera not connected"),
            Error::AccessDenied => f.write_str(ACCESS_DENIED),
            Error::InUse => f.write_str("camera in use by another program"),
            Error::NoUsableMode => f.write_str("camera offers no usable picture format"),
            Error::Other(e) => write!(f, "camera error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// Where to give the app camera access, per system.
#[cfg(target_os = "macos")]
const ACCESS_DENIED: &str = "no access to the camera (allow Jury Replay in System Settings → Privacy & Security → Camera)";
#[cfg(windows)]
const ACCESS_DENIED: &str = "no access to the camera (allow desktop apps in Settings → Privacy & security → Camera)";
#[cfg(not(any(target_os = "macos", windows)))]
const ACCESS_DENIED: &str = "no access to the camera";

/// What [`Device::next`] found.
pub enum Next {
    Frame(Frame),
    Timeout,
    /// The device stopped (unplugged, taken by another program, …). Open it
    /// again to go on.
    Lost(Error),
}

/// What the system's capture thread sends. (macOS notices a lost device in
/// [`Device::next`] instead.)
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum Msg {
    Frame(Frame),
    Lost(Error),
}

/// Shared between a [`Device`] and the system's capture callback: the frame
/// queue, spare buffers and the drop counter.
pub(crate) struct Shared {
    tx: SyncSender<Msg>,
    spare: Mutex<Vec<Vec<u8>>>,
    dropped: AtomicU64,
}

impl Shared {
    /// Hands over a frame: `fill` writes `len` bytes into a (reused) buffer.
    /// If the queue is full the frame is dropped and counted.
    pub(crate) fn deliver(&self, width: usize, height: usize, stride: usize, format: PixelFormat, fill: impl FnOnce(&mut [u8])) {
        let len = frame_len(format, stride, height);
        let mut data = self.spare.lock().map(|mut s| s.pop()).ok().flatten().unwrap_or_default();
        data.resize(len, 0);
        fill(&mut data);
        match self.tx.try_send(Msg::Frame(Frame { width, height, stride, format, data })) {
            Ok(()) => {}
            Err(TrySendError::Full(Msg::Frame(f))) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                self.recycle(f.data);
            }
            Err(_) => {}
        }
    }

    /// Reports that the device stopped (once is enough; later reports wait).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) fn lost(&self, e: Error) {
        let _ = self.tx.try_send(Msg::Lost(e));
    }

    /// A frame the system dropped (AVFoundation reports these; Media
    /// Foundation doesn't).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(crate) fn count_drop(&self) {
        self.dropped.fetch_add(1, Ordering::Relaxed);
    }

    fn recycle(&self, data: Vec<u8>) {
        if let Ok(mut s) = self.spare.lock()
            && s.len() < 4
        {
            s.push(data);
        }
    }
}

/// An open capture device. Closes when dropped.
pub struct Device {
    rx: Receiver<Msg>,
    shared: Arc<Shared>,
    mode: Mode,
    // Last, so the queue is gone before the system's session stops.
    _inner: platform::Inner,
}

impl Device {
    /// Opens the device with this ID and starts capturing in the chosen
    /// mode. On macOS the first use asks the user for camera access; until
    /// it is given, the device sends black frames.
    pub fn open(id: &str) -> Result<Device, Error> {
        // A few frames of slack: the recorder takes them at once.
        let (tx, rx) = sync_channel(3);
        let shared = Arc::new(Shared { tx, spare: Mutex::new(Vec::new()), dropped: AtomicU64::new(0) });
        let (inner, mode) = platform::open(id, shared.clone())?;
        Ok(Device { rx, shared, mode, _inner: inner })
    }

    /// The mode it runs in.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Waits up to `timeout` for the next frame.
    pub fn next(&mut self, timeout: Duration) -> Next {
        match self.rx.recv_timeout(timeout) {
            Ok(Msg::Frame(f)) => Next::Frame(f),
            Ok(Msg::Lost(e)) => Next::Lost(e),
            Err(RecvTimeoutError::Timeout) => match self._inner.check() {
                Ok(()) => Next::Timeout,
                Err(e) => Next::Lost(e),
            },
            Err(RecvTimeoutError::Disconnected) => Next::Lost(Error::Other("capture stopped".into())),
        }
    }

    /// Gives a frame's buffer back for reuse.
    pub fn recycle(&self, f: Frame) {
        self.shared.recycle(f.data);
    }

    /// Frames dropped so far (by the system, or because the queue was full).
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(width: u32, height: u32, fps: f64, fourcc: &[u8; 4], compressed: bool) -> Mode {
        Mode { width, height, fps, fourcc: *fourcc, compressed }
    }

    #[test]
    fn chooses_1080p30_uncompressed_when_offered() {
        let modes = [
            mode(640, 480, 30.0, b"YUY2", false),
            mode(1920, 1080, 60.0, b"NV12", false),
            mode(1920, 1080, 30.0, b"MJPG", true),
            mode(1920, 1080, 30.0, b"NV12", false),
            mode(3840, 2160, 30.0, b"NV12", false),
        ];
        assert_eq!(choose_mode(&modes), Some(3));
    }

    #[test]
    fn a_smooth_rate_beats_a_bigger_picture() {
        // USB 2 webcams: uncompressed 1080p only at 5 fps, MJPEG at 30.
        let modes = [mode(1920, 1080, 5.0, b"YUY2", false), mode(1280, 720, 30.0, b"YUY2", false), mode(1920, 1080, 30.0, b"MJPG", true)];
        assert_eq!(choose_mode(&modes), Some(2));
        // Without MJPEG: 720p30 before 1080p5.
        assert_eq!(choose_mode(&modes[..2]), Some(1));
        // 25 fps (PAL capture) is fine; 60 only if nothing slower is smooth.
        let modes = [mode(1920, 1080, 25.0, b"UYVY", false), mode(1920, 1080, 60.0, b"UYVY", false)];
        assert_eq!(choose_mode(&modes), Some(1));
        let modes = [mode(1920, 1080, 25.0, b"UYVY", false), mode(1920, 1080, 15.0, b"UYVY", false)];
        assert_eq!(choose_mode(&modes), Some(0));
    }

    #[test]
    fn only_4k_offered_takes_the_smallest() {
        let modes = [mode(4096, 2160, 30.0, b"NV12", false), mode(3840, 2160, 30.0, b"NV12", false)];
        assert_eq!(choose_mode(&modes), Some(1));
        assert_eq!(choose_mode(&[]), None);
    }

    #[test]
    fn converts_to_uyvy() {
        // 2×2 pixels, stride with padding.
        let yuy2 = Frame { width: 2, height: 2, stride: 6, format: PixelFormat::Yuy2, data: vec![10, 20, 11, 30, 0, 0, 12, 21, 13, 31, 0, 0] };
        let mut out = Vec::new();
        to_uyvy(&yuy2, &mut out);
        assert_eq!(out, [20, 10, 30, 11, 21, 12, 31, 13]);
        let uyvy = Frame { width: 2, height: 2, stride: 6, format: PixelFormat::Uyvy, data: vec![1, 2, 3, 4, 0, 0, 5, 6, 7, 8, 0, 0] };
        to_uyvy(&uyvy, &mut out);
        assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
        // NV12: Y plane (stride 4), then one chroma row shared by both lines.
        let nv12 = Frame { width: 2, height: 2, stride: 4, format: PixelFormat::Nv12, data: vec![10, 11, 0, 0, 12, 13, 0, 0, 100, 200, 0, 0] };
        to_uyvy(&nv12, &mut out);
        assert_eq!(out, [100, 10, 200, 11, 100, 12, 200, 13]);
        assert_eq!(frame_len(PixelFormat::Nv12, 4, 2), 12);
    }

    #[test]
    fn finds_by_id_then_by_unique_name() {
        let list = vec![
            DeviceInfo { id: "a".into(), name: "Cam Link 4K".into() },
            DeviceInfo { id: "b".into(), name: "USB Camera".into() },
            DeviceInfo { id: "c".into(), name: "USB Camera".into() },
        ];
        assert_eq!(find(&list, "b", "whatever").map(|d| &d.id[..]), Some("b"));
        assert_eq!(find(&list, "moved", "Cam Link 4K").map(|d| &d.id[..]), Some("a"));
        assert_eq!(find(&list, "moved", "USB Camera"), None, "two with that name: don't guess");
        assert_eq!(find(&list, "moved", ""), None);
    }

    #[test]
    fn full_queue_drops_and_counts() {
        let (tx, rx) = sync_channel(1);
        let s = Shared { tx, spare: Mutex::new(Vec::new()), dropped: AtomicU64::new(0) };
        s.deliver(2, 1, 4, PixelFormat::Uyvy, |b| b.copy_from_slice(&[1, 2, 3, 4]));
        s.deliver(2, 1, 4, PixelFormat::Uyvy, |b| b.copy_from_slice(&[5, 6, 7, 8]));
        assert_eq!(s.dropped.load(Ordering::Relaxed), 1);
        assert_eq!(s.spare.lock().unwrap().len(), 1, "the dropped frame's buffer is kept");
        match rx.try_recv() {
            Ok(Msg::Frame(f)) => assert_eq!(f.data, [1, 2, 3, 4]),
            _ => panic!("expected the first frame"),
        }
        assert_eq!(fourcc_str(*b"MJPG"), "MJPG");
        assert_eq!(fourcc_str(*b"2vuy"), "2vuy");
    }
}
