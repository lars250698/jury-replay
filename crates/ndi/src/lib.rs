//! Minimal safe wrapper around the NDI 6 runtime.
//!
//! The runtime library is loaded at run time (as the NDI licence requires),
//! so the app builds and starts on machines without NDI and can report a
//! clear error instead.
//!
//! Search order for the library:
//! 1. `JURY_REPLAY_NDI_LIB` (full path to the library file; when set, only
//!    this file is tried)
//! 2. The copy that comes with the app: next to the executable (Windows) or
//!    in the bundle's `Contents/Frameworks` (macOS). NDI asks apps to use
//!    their own copy, so an older NDI installed on the computer can't get
//!    in the way.
//! 3. `NDI_RUNTIME_DIR_V6` + platform library name (set by the NDI runtime installer)
//! 4. Platform defaults (NDI SDK and runtime install locations)
//! 5. The bare library name (system loader search path)

mod sys;

use std::ffi::{CStr, CString};
use std::path::PathBuf;
use std::ptr;
use std::sync::Arc;

pub use sys::{FOURCC_BGRA, FOURCC_BGRX, FOURCC_UYVA, FOURCC_UYVY};

#[derive(Debug, thiserror::Error)]
pub enum NdiError {
    #[error(
        "NDI runtime not found (tried: {tried}). Install the NDI runtime/SDK, \
         or set JURY_REPLAY_NDI_LIB to the library path."
    )]
    NotFound { tried: String },
    #[error("NDI runtime at {path} is missing a symbol: {source}")]
    Symbols { path: String, source: libloading::Error },
    #[error("NDI could not initialise (unsupported CPU?)")]
    InitFailed,
    #[error("NDI could not create the {0}")]
    CreateFailed(&'static str),
    #[error("name contains a NUL byte")]
    BadName,
}

pub type Result<T> = std::result::Result<T, NdiError>;

#[cfg(target_os = "macos")]
const LIB_NAME: &str = "libndi.dylib";
#[cfg(target_os = "windows")]
const LIB_NAME: &str = "Processing.NDI.Lib.x64.dll";
#[cfg(all(unix, not(target_os = "macos")))]
const LIB_NAME: &str = "libndi.so.6";

fn candidates() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = std::env::var_os("JURY_REPLAY_NDI_LIB") {
        return vec![PathBuf::from(p)];
    }
    // The app's own copy (see packaging/README.md).
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        #[cfg(target_os = "macos")]
        v.push(dir.join("../Frameworks").join(LIB_NAME));
        v.push(dir.join(LIB_NAME));
    }
    if let Some(d) = std::env::var_os("NDI_RUNTIME_DIR_V6") {
        v.push(PathBuf::from(d).join(LIB_NAME));
    }
    #[cfg(target_os = "macos")]
    {
        v.push("/Library/NDI SDK for Apple/lib/macOS/libndi.dylib".into());
        v.push("/usr/local/lib/libndi.dylib".into());
    }
    #[cfg(target_os = "windows")]
    {
        // Where the NDI 6 Runtime (also installed by NDI Tools) and the SDK
        // put the library, in case NDI_RUNTIME_DIR_V6 isn't set for this user.
        let pf = std::env::var_os("ProgramFiles").map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from);
        v.push(pf.join(r"NDI\NDI 6 Runtime\v6").join(LIB_NAME));
        v.push(pf.join(r"NDI\NDI 6 SDK\Bin\x64").join(LIB_NAME));
    }
    v.push(LIB_NAME.into());
    v
}

struct Inner {
    api: sys::Api,
    path: String,
    // Keep the library loaded for as long as any handle exists. Declared last so
    // the function pointers above are never used after unload.
    _lib: libloading::Library,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // SAFETY: matched with the successful initialize() in Ndi::load.
        unsafe { (self.api.destroy)() }
    }
}

/// A loaded and initialised NDI runtime. Cheap to clone.
#[derive(Clone)]
pub struct Ndi(Arc<Inner>);

impl Ndi {
    /// Find, load and initialise the NDI runtime.
    pub fn load() -> Result<Self> {
        let mut tried = Vec::new();
        for path in candidates() {
            let shown = path.display().to_string();
            // SAFETY: loading a native library runs its initialisers; these are
            // the NDI runtime locations, or ones the user configured explicitly.
            let lib = match unsafe { libloading::Library::new(&path) } {
                Ok(l) => l,
                Err(_) => {
                    tried.push(shown);
                    continue;
                }
            };
            // SAFETY: the library is an NDI 6 runtime (by name/location); signatures follow its headers.
            let api = unsafe { sys::Api::load(&lib) }
                .map_err(|source| NdiError::Symbols { path: shown.clone(), source })?;
            // SAFETY: plain C call.
            if !unsafe { (api.initialize)() } {
                return Err(NdiError::InitFailed);
            }
            return Ok(Ndi(Arc::new(Inner { api, path: shown, _lib: lib })));
        }
        Err(NdiError::NotFound { tried: tried.join(", ") })
    }

    /// Path of the runtime library that was loaded.
    pub fn library_path(&self) -> &str {
        &self.0.path
    }

    /// Version string of the runtime, e.g. "NDI SDK APPLE 6.4.0".
    pub fn version(&self) -> String {
        // SAFETY: returns a static NUL-terminated string.
        unsafe { CStr::from_ptr((self.0.api.version)()) }.to_string_lossy().into_owned()
    }

    fn api(&self) -> &sys::Api {
        &self.0.api
    }
}

/// An NDI source on the network.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Source {
    /// Full NDI name, e.g. "STREAM-PC (Front cam)".
    pub name: String,
    pub url: Option<String>,
}

/// Discovers NDI sources on the network (mDNS and discovery server).
pub struct Finder {
    ndi: Ndi,
    inst: sys::find_instance_t,
}

// The find instance may be used from any one thread at a time.
unsafe impl Send for Finder {}

impl Finder {
    pub fn new(ndi: &Ndi) -> Result<Self> {
        let cfg = sys::find_create_t { show_local_sources: true, p_groups: ptr::null(), p_extra_ips: ptr::null() };
        // SAFETY: cfg is valid for the call.
        let inst = unsafe { (ndi.api().find_create_v2)(&cfg) };
        if inst.is_null() {
            return Err(NdiError::CreateFailed("source finder"));
        }
        Ok(Finder { ndi: ndi.clone(), inst })
    }

    /// Wait up to `timeout_ms` for the source list to change. Returns true if it did.
    pub fn wait(&self, timeout_ms: u32) -> bool {
        // SAFETY: valid instance.
        unsafe { (self.ndi.api().find_wait_for_sources)(self.inst, timeout_ms) }
    }

    /// Sources currently known.
    pub fn sources(&self) -> Vec<Source> {
        let mut n = 0u32;
        // SAFETY: valid instance; the returned array stays valid until the next call on this finder.
        let p = unsafe { (self.ndi.api().find_get_current_sources)(self.inst, &mut n) };
        if p.is_null() {
            return Vec::new();
        }
        // SAFETY: p points to n sources.
        let raw = unsafe { std::slice::from_raw_parts(p, n as usize) };
        raw.iter()
            .filter(|s| !s.p_ndi_name.is_null())
            .map(|s| Source {
                // SAFETY: NUL-terminated strings owned by the finder.
                name: unsafe { CStr::from_ptr(s.p_ndi_name) }.to_string_lossy().into_owned(),
                url: (!s.p_url_address.is_null())
                    .then(|| unsafe { CStr::from_ptr(s.p_url_address) }.to_string_lossy().into_owned()),
            })
            .collect()
    }
}

/// Discover sources whose name contains `filter` (empty = all). Waits until
/// `max` matches are seen or `timeout` passes. Returns names sorted.
pub fn discover(ndi: &Ndi, filter: &str, max: usize, timeout: std::time::Duration) -> Result<Vec<String>> {
    let finder = Finder::new(ndi)?;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let mut found: Vec<String> =
            finder.sources().into_iter().map(|s| s.name).filter(|n| n.contains(filter)).collect();
        if found.len() >= max || std::time::Instant::now() >= deadline {
            found.sort();
            found.truncate(max);
            return Ok(found);
        }
        finder.wait(250);
    }
}

impl Drop for Finder {
    fn drop(&mut self) {
        // SAFETY: instance created by find_create_v2, destroyed once.
        unsafe { (self.ndi.api().find_destroy)(self.inst) }
    }
}

/// Receives video from one NDI source, addressed by name.
///
/// NDI resolves the name itself and reconnects automatically when the source
/// goes away and comes back, so a receiver can be created before its source
/// exists.
pub struct Receiver {
    ndi: Ndi,
    inst: sys::recv_instance_t,
    source: String,
}

unsafe impl Send for Receiver {}

/// What `Receiver::capture` returned.
pub enum Capture<'a> {
    Video(VideoFrame<'a>),
    /// Nothing arrived within the timeout.
    Timeout,
    /// Connection or source settings changed; no frame.
    Changed,
    /// The connection was lost.
    Error,
}

impl Receiver {
    /// `recv_name` is how this receiver shows up to the sender (e.g. "Jury Replay 1").
    pub fn new(ndi: &Ndi, source_name: &str, recv_name: &str) -> Result<Self> {
        let src = CString::new(source_name).map_err(|_| NdiError::BadName)?;
        let me = CString::new(recv_name).map_err(|_| NdiError::BadName)?;
        let cfg = sys::recv_create_v3_t {
            source_to_connect_to: sys::source_t { p_ndi_name: src.as_ptr(), p_url_address: ptr::null() },
            color_format: sys::RECV_COLOR_FORMAT_UYVY_BGRA,
            bandwidth: sys::RECV_BANDWIDTH_VIDEO_ONLY_HIGHEST,
            allow_video_fields: false,
            p_ndi_recv_name: me.as_ptr(),
        };
        // SAFETY: cfg and its strings are valid for the call (NDI copies them).
        let inst = unsafe { (ndi.api().recv_create_v3)(&cfg) };
        if inst.is_null() {
            return Err(NdiError::CreateFailed("receiver"));
        }
        Ok(Receiver { ndi: ndi.clone(), inst, source: source_name.to_owned() })
    }

    pub fn source_name(&self) -> &str {
        &self.source
    }

    /// Wait up to `timeout_ms` for the next video frame.
    pub fn capture(&mut self, timeout_ms: u32) -> Capture<'_> {
        let mut f = sys::video_frame_v2_t::zeroed();
        // SAFETY: valid instance; only the video pointer is requested.
        let t = unsafe {
            (self.ndi.api().recv_capture_v3)(self.inst, &mut f, ptr::null_mut(), ptr::null_mut(), timeout_ms)
        };
        match t {
            sys::FRAME_TYPE_VIDEO => Capture::Video(VideoFrame { rx: self, raw: f }),
            sys::FRAME_TYPE_NONE => Capture::Timeout,
            sys::FRAME_TYPE_ERROR => Capture::Error,
            _ => Capture::Changed,
        }
    }

    /// Number of active connections to the source (0 or 1).
    pub fn connections(&self) -> i32 {
        // SAFETY: valid instance.
        unsafe { (self.ndi.api().recv_get_no_connections)(self.inst) }
    }

    /// (total, dropped) video frames since the receiver was created.
    pub fn video_stats(&self) -> (i64, i64) {
        let mut total = sys::recv_performance_t::default();
        let mut dropped = sys::recv_performance_t::default();
        // SAFETY: valid instance and out-pointers.
        unsafe { (self.ndi.api().recv_get_performance)(self.inst, &mut total, &mut dropped) };
        (total.video_frames, dropped.video_frames)
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        // SAFETY: created by recv_create_v3, destroyed once; all frames borrow &mut self so are freed.
        unsafe { (self.ndi.api().recv_destroy)(self.inst) }
    }
}

/// A received video frame. The data is NDI-owned and freed on drop.
pub struct VideoFrame<'a> {
    rx: &'a Receiver,
    raw: sys::video_frame_v2_t,
}

impl VideoFrame<'_> {
    pub fn width(&self) -> usize {
        self.raw.xres.max(0) as usize
    }
    pub fn height(&self) -> usize {
        self.raw.yres.max(0) as usize
    }
    pub fn fourcc(&self) -> u32 {
        self.raw.fourcc
    }
    pub fn fourcc_str(&self) -> String {
        self.raw.fourcc.to_le_bytes().iter().map(|b| *b as char).collect()
    }
    pub fn stride(&self) -> usize {
        self.raw.line_stride_in_bytes.max(0) as usize
    }
    /// Frame rate as a fraction (e.g. 50/1, 60000/1001).
    pub fn frame_rate(&self) -> (i32, i32) {
        (self.raw.frame_rate_n, self.raw.frame_rate_d)
    }
    /// Sender timecode in 100 ns units (may be synthesised).
    pub fn timecode(&self) -> i64 {
        self.raw.timecode
    }
    /// Sender timestamp in 100 ns units since the Unix epoch, if the sender set one.
    pub fn timestamp(&self) -> Option<i64> {
        (self.raw.timestamp != sys::RECV_TIMESTAMP_UNDEFINED && self.raw.timestamp != 0).then_some(self.raw.timestamp)
    }
    /// The first plane of pixel data: `stride * height` bytes. For UYVA this is the
    /// UYVY plane (the alpha plane follows it and is ignored).
    pub fn data(&self) -> &[u8] {
        if self.raw.p_data.is_null() {
            return &[];
        }
        // SAFETY: NDI guarantees stride*height bytes for uncompressed formats while the frame is held.
        unsafe { std::slice::from_raw_parts(self.raw.p_data, self.stride() * self.height()) }
    }
    /// True if the first plane is packed UYVY (UYVY, or UYVA whose first plane is UYVY).
    pub fn is_uyvy(&self) -> bool {
        self.raw.fourcc == sys::FOURCC_UYVY || self.raw.fourcc == sys::FOURCC_UYVA
    }
}

impl Drop for VideoFrame<'_> {
    fn drop(&mut self) {
        // SAFETY: frame came from recv_capture_v3 on this receiver and is freed once.
        unsafe { (self.rx.ndi.api().recv_free_video_v2)(self.rx.inst, &self.raw) }
    }
}

/// Sends video as an NDI source.
pub struct Sender {
    ndi: Ndi,
    inst: sys::send_instance_t,
}

unsafe impl Send for Sender {}

impl Sender {
    /// With `clock_video`, `send_uyvy` blocks to pace frames at the stated frame rate.
    pub fn new(ndi: &Ndi, name: &str, clock_video: bool) -> Result<Self> {
        let n = CString::new(name).map_err(|_| NdiError::BadName)?;
        let cfg = sys::send_create_t { p_ndi_name: n.as_ptr(), p_groups: ptr::null(), clock_video, clock_audio: false };
        // SAFETY: cfg valid for the call (NDI copies the name).
        let inst = unsafe { (ndi.api().send_create)(&cfg) };
        if inst.is_null() {
            return Err(NdiError::CreateFailed("sender"));
        }
        Ok(Sender { ndi: ndi.clone(), inst })
    }

    /// Send one progressive UYVY frame. `timestamp_100ns` is put in the frame's
    /// timestamp field (None lets NDI fill it in). Returns after NDI has copied the data.
    pub fn send_uyvy(
        &mut self,
        width: usize,
        height: usize,
        stride: usize,
        data: &[u8],
        frame_rate: (i32, i32),
        timestamp_100ns: Option<i64>,
    ) {
        assert!(data.len() >= stride * height, "UYVY buffer too small");
        self.send(sys::FOURCC_UYVY, width, height, stride, data, frame_rate, timestamp_100ns);
    }

    /// Send one progressive BGRA frame, as senders with an alpha channel do
    /// (e.g. OBS). For tests; otherwise like [`Sender::send_uyvy`].
    pub fn send_bgra(&mut self, width: usize, height: usize, stride: usize, data: &[u8], frame_rate: (i32, i32)) {
        assert!(data.len() >= stride * height, "BGRA buffer too small");
        self.send(sys::FOURCC_BGRA, width, height, stride, data, frame_rate, None);
    }

    #[allow(clippy::too_many_arguments)]
    fn send(
        &mut self,
        fourcc: u32,
        width: usize,
        height: usize,
        stride: usize,
        data: &[u8],
        frame_rate: (i32, i32),
        timestamp_100ns: Option<i64>,
    ) {
        let f = sys::video_frame_v2_t {
            xres: width as i32,
            yres: height as i32,
            fourcc,
            frame_rate_n: frame_rate.0,
            frame_rate_d: frame_rate.1,
            picture_aspect_ratio: width as f32 / height as f32,
            frame_format_type: sys::FRAME_FORMAT_PROGRESSIVE,
            timecode: sys::SEND_TIMECODE_SYNTHESIZE,
            p_data: data.as_ptr() as *mut u8,
            line_stride_in_bytes: stride as i32,
            p_metadata: ptr::null(),
            timestamp: timestamp_100ns.unwrap_or(0),
        };
        // SAFETY: synchronous send; NDI reads `data` only during the call.
        unsafe { (self.ndi.api().send_send_video_v2)(self.inst, &f) }
    }

    /// Number of receivers connected (waits up to `timeout_ms` for at least one).
    pub fn connections(&self, timeout_ms: u32) -> i32 {
        // SAFETY: valid instance.
        unsafe { (self.ndi.api().send_get_no_connections)(self.inst, timeout_ms) }
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        // SAFETY: created by send_create, destroyed once.
        unsafe { (self.ndi.api().send_destroy)(self.inst) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the NDI runtime installed; skipped (passes) when it isn't found.
    #[test]
    fn send_and_receive_loopback() {
        let ndi = match Ndi::load() {
            Ok(n) => n,
            Err(NdiError::NotFound { .. }) => {
                eprintln!("NDI runtime not installed, skipping");
                return;
            }
            Err(e) => panic!("{e}"),
        };
        eprintln!("loaded {} from {}", ndi.version(), ndi.library_path());

        let name = format!("jury-replay-test-{}", std::process::id());
        let (w, h) = (64usize, 36usize);
        let mut frame = vec![0u8; w * 2 * h];
        for (i, b) in frame.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let mut tx = Sender::new(&ndi, &name, false).unwrap();

        let finder = Finder::new(&ndi).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let full = loop {
            if let Some(s) = finder.sources().into_iter().find(|s| s.name.contains(&name)) {
                break s.name;
            }
            assert!(std::time::Instant::now() < deadline, "sender not discovered");
            finder.wait(500);
        };

        let mut rx = Receiver::new(&ndi, &full, "jury-replay-test-rx").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            tx.send_uyvy(w, h, w * 2, &frame, (50, 1), None);
            if let Capture::Video(f) = rx.capture(100) {
                assert_eq!((f.width(), f.height()), (w, h));
                assert!(f.is_uyvy(), "got {}", f.fourcc_str());
                assert_eq!(f.frame_rate(), (50, 1));
                // NDI video is lossy (SpeedHQ), so compare closeness, row by row
                // (the receive stride may be padded).
                let mut diff = 0u64;
                for r in 0..h {
                    let got = &f.data()[r * f.stride()..r * f.stride() + w * 2];
                    let want = &frame[r * w * 2..(r + 1) * w * 2];
                    diff += got.iter().zip(want).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>();
                }
                let mean = diff as f64 / (w * 2 * h) as f64;
                assert!(mean < 6.0, "received frame too different: mean abs diff {mean:.2}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no frame received");
        }
    }
}
