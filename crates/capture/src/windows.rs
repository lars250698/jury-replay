//! Windows: Media Foundation. A source reader on its own thread (COM objects
//! stay on the thread that made them) reads frames and hands them over. The
//! reader converts compressed modes (MJPEG) to YUY2 or NV12.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::core::{GUID, Interface, PWSTR};

use crate::{DeviceInfo, Error, Mode, PixelFormat, Shared, choose_mode, frame_len};

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// HRESULT of ERROR_SHARING_VIOLATION: another program has the device.
const SHARING_VIOLATION: i32 = 0x8007_0020_u32 as i32;

/// COM for the current thread, released when dropped (if we started it).
struct Com(bool);

impl Com {
    fn init() -> Com {
        // SAFETY: plain COM initialisation. A thread already in another mode
        // (the UI thread) answers RPC_E_CHANGED_MODE; Media Foundation works
        // there too, and we must not uninitialise what we didn't start.
        let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        static START: Once = Once::new();
        // SAFETY: once per process; never shut down (cheap, and devices can
        // be listed or opened at any time).
        START.call_once(|| unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        });
        Com(ok)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: pairs the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

fn map_err(e: &windows::core::Error) -> Error {
    let code = e.code();
    if code == E_ACCESSDENIED {
        Error::AccessDenied
    } else if code.0 == SHARING_VIOLATION || code == MF_E_HW_MFT_FAILED_START_STREAMING || code == MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED {
        Error::InUse
    } else if code == MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED {
        Error::NotConnected
    } else {
        Error::Other(format!("{} ({:#010X})", e.message().trim(), code.0 as u32))
    }
}

/// The video capture devices, as activation objects.
fn activates() -> windows::core::Result<Vec<IMFActivate>> {
    // SAFETY: Media Foundation's documented enumeration; the array it
    // allocates is emptied and freed here.
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(windows::core::Error::empty)?;
        attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFEnumDeviceSources(&attrs, &mut array, &mut count)?;
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if let Some(a) = (*array.add(i)).take() {
                out.push(a);
            }
        }
        CoTaskMemFree(Some(array as *const _));
        Ok(out)
    }
}

fn string(a: &IMFActivate, key: &GUID) -> Option<String> {
    // SAFETY: the string is allocated by Media Foundation and freed here.
    unsafe {
        let mut p = PWSTR::null();
        let mut len = 0u32;
        a.GetAllocatedString(key, &mut p, &mut len).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

pub(crate) fn devices() -> Vec<DeviceInfo> {
    let _com = Com::init();
    activates()
        .unwrap_or_default()
        .iter()
        .filter_map(|a| {
            let id = string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK)?;
            let name = string(a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_else(|| id.clone());
            Some(DeviceInfo { id, name })
        })
        .collect()
}

/// The FourCC of a video subtype GUID (its first four bytes).
fn fourcc(sub: &GUID) -> [u8; 4] {
    sub.data1.to_le_bytes()
}

fn pixel_format(sub: &GUID) -> Option<PixelFormat> {
    match *sub {
        s if s == MFVideoFormat_UYVY => Some(PixelFormat::Uyvy),
        s if s == MFVideoFormat_YUY2 => Some(PixelFormat::Yuy2),
        s if s == MFVideoFormat_NV12 => Some(PixelFormat::Nv12),
        _ => None,
    }
}

/// What a native media type offers.
fn mode_of(t: &IMFMediaType) -> Option<Mode> {
    // SAFETY: attribute reads on a valid media type.
    unsafe {
        let sub = t.GetGUID(&MF_MT_SUBTYPE).ok()?;
        let size = t.GetUINT64(&MF_MT_FRAME_SIZE).ok()?;
        let rate = t.GetUINT64(&MF_MT_FRAME_RATE).ok()?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        let (num, den) = ((rate >> 32) as u32, rate as u32);
        if width == 0 || height == 0 || num == 0 || den == 0 {
            return None;
        }
        let compressed = sub == MFVideoFormat_MJPG || sub == MFVideoFormat_H264 || sub == MFVideoFormat_HEVC;
        Some(Mode { width, height, fps: num as f64 / den as f64, fourcc: fourcc(&sub), compressed })
    }
}

/// The reader's output now: format, size and row stride.
fn output_of(reader: &IMFSourceReader) -> Result<(PixelFormat, usize, usize, usize), Error> {
    // SAFETY: attribute reads on the reader's current type.
    unsafe {
        let t = reader.GetCurrentMediaType(STREAM).map_err(|e| map_err(&e))?;
        let sub = t.GetGUID(&MF_MT_SUBTYPE).map_err(|e| map_err(&e))?;
        let format = pixel_format(&sub).ok_or(Error::NoUsableMode)?;
        let size = t.GetUINT64(&MF_MT_FRAME_SIZE).map_err(|e| map_err(&e))?;
        let (w, h) = ((size >> 32) as usize, size as u32 as usize);
        let packed = if format == PixelFormat::Nv12 { w } else { w * 2 };
        let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|s| (s as i32).unsigned_abs() as usize).unwrap_or(packed).max(packed);
        Ok((format, w, h, stride))
    }
}

/// Opens the device and sets it up: returns the reader and the mode.
fn setup(id: &str) -> Result<(IMFSourceReader, Mode), Error> {
    let list = activates().map_err(|e| map_err(&e))?;
    let act = list.iter().find(|a| string(a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK).as_deref() == Some(id)).ok_or(Error::NotConnected)?;
    // SAFETY: Media Foundation's documented setup of a source reader.
    unsafe {
        let source: IMFMediaSource = act.ActivateObject().map_err(|e| map_err(&e))?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1).map_err(|e| map_err(&e))?;
        let attrs = attrs.ok_or(Error::Other("no attributes".into()))?;
        // Lets the reader decode MJPEG and convert to YUY2/NV12.
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1).map_err(|e| map_err(&e))?;
        let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs).map_err(|e| map_err(&e))?;

        let mut natives = Vec::new();
        for i in 0.. {
            match reader.GetNativeMediaType(STREAM, i) {
                Ok(t) => {
                    if let Some(m) = mode_of(&t) {
                        natives.push((t, m));
                    }
                }
                Err(e) if e.code() == MF_E_NO_MORE_TYPES => break,
                Err(e) => return Err(map_err(&e)),
            }
        }
        // The best mode first; if the device or the reader can't do it (no
        // decoder or converter for that format), the next best.
        while let Some(i) = choose_mode(&natives.iter().map(|(_, m)| *m).collect::<Vec<_>>()) {
            let (native, mode) = natives.swap_remove(i);
            if use_mode(&reader, &native) {
                reader.SetStreamSelection(STREAM, true).map_err(|e| map_err(&e))?;
                return Ok((reader, mode));
            }
        }
        Err(Error::NoUsableMode)
    }
}

/// Runs the device in `native` and, unless it already sends a format we
/// take, has the reader convert to one. False if either fails.
fn use_mode(reader: &IMFSourceReader, native: &IMFMediaType) -> bool {
    // SAFETY: media type calls on a valid reader and types.
    unsafe {
        if reader.SetCurrentMediaType(STREAM, None, native).is_err() {
            return false;
        }
        match native.GetGUID(&MF_MT_SUBTYPE) {
            Ok(sub) if pixel_format(&sub).is_some() => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
        [MFVideoFormat_YUY2, MFVideoFormat_NV12].iter().any(|want| {
            let Ok(t) = MFCreateMediaType() else { return false };
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).is_ok()
                && t.SetGUID(&MF_MT_SUBTYPE, want).is_ok()
                && reader.SetCurrentMediaType(STREAM, None, &t).is_ok()
        })
    }
}

/// Reads frames until stopped or the device goes away.
fn read_loop(reader: &IMFSourceReader, shared: &Shared, stop: &AtomicBool) {
    let Ok((mut format, mut w, mut h, mut stride)) = output_of(reader) else {
        shared.lost(Error::NoUsableMode);
        return;
    };
    while !stop.load(Ordering::Relaxed) {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        // SAFETY: synchronous read; returns at the next frame or error.
        if let Err(e) = unsafe { reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample)) } {
            shared.lost(map_err(&e));
            return;
        }
        if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
            shared.lost(Error::NotConnected);
            return;
        }
        if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
            match output_of(reader) {
                Ok(o) => (format, w, h, stride) = o,
                Err(e) => {
                    shared.lost(e);
                    return;
                }
            }
        }
        let Some(sample) = sample else { continue };
        // SAFETY: the buffer is locked while we copy and unlocked after.
        unsafe {
            let Ok(buf) = sample.ConvertToContiguousBuffer() else { continue };
            let len = frame_len(format, stride, h);
            // Lock2DSize also says how long the buffer is, so a short one
            // (or rows padded differently than the media type says) is
            // never read past its end.
            if let Ok(b2) = buf.cast::<IMF2DBuffer2>() {
                let (mut p, mut pitch, mut start, mut size) = (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
                if b2.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut p, &mut pitch, &mut start, &mut size).is_ok() {
                    // Bottom-up rows don't happen with YUV; skip if they do.
                    let fits = !p.is_null() && pitch > 0 && fits_in(start as usize, size as usize, p as usize, frame_len(format, pitch as usize, h));
                    if fits {
                        let pitch = pitch as usize;
                        let src = std::slice::from_raw_parts(p, frame_len(format, pitch, h));
                        shared.deliver(w, h, pitch, format, |dst| dst.copy_from_slice(src));
                    }
                    let _ = b2.Unlock2D();
                    if fits {
                        continue;
                    }
                    // Otherwise try the plain lock below, which checks too.
                }
            }
            let (mut p, mut cur) = (std::ptr::null_mut(), 0u32);
            if buf.Lock(&mut p, None, Some(&mut cur)).is_ok() {
                if !p.is_null() && cur as usize >= len {
                    let src = std::slice::from_raw_parts(p, len);
                    shared.deliver(w, h, stride, format, |dst| dst.copy_from_slice(src));
                }
                let _ = buf.Unlock();
            }
        }
    }
}

/// Whether `need` bytes from address `from` lie within the buffer of `size`
/// bytes at `start`.
fn fits_in(start: usize, size: usize, from: usize, need: usize) -> bool {
    from >= start && (from - start).checked_add(need).is_some_and(|end| end <= size)
}

/// The reading thread. Stopped (and waited for, so the device is free again)
/// when dropped.
pub(crate) struct Inner {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Inner {
    /// The reading thread reports a lost device itself.
    pub(crate) fn check(&self) -> Result<(), Error> {
        Ok(())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            // A read returns at the next frame; don't hang on a stuck device.
            let until = Instant::now() + Duration::from_secs(2);
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

pub(crate) fn open(id: &str, shared: Arc<Shared>) -> Result<(Inner, Mode), Error> {
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (id, stop2) = (id.to_owned(), stop.clone());
    let thread = std::thread::Builder::new()
        .name("capture-device".into())
        .spawn(move || {
            let _com = Com::init();
            match setup(&id) {
                Ok((reader, mode)) => {
                    let _ = tx.send(Ok(mode));
                    read_loop(&reader, &shared, &stop2);
                }
                Err(e) => {
                    let _ = tx.send(Err(e));
                }
            }
        })
        .map_err(|e| Error::Other(e.to_string()))?;
    let mut inner = Inner { stop, thread: Some(thread) };
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(mode)) => Ok((inner, mode)),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            // Hung while opening: give up on it. Its thread stops by itself
            // should it get there after all.
            inner.stop.store(true, Ordering::Relaxed);
            inner.thread.take();
            Err(Error::Other("the device didn't respond".into()))
        }
    }
}

#[cfg(test)]
mod buffer_tests {
    use super::fits_in;

    #[test]
    fn a_frame_must_fit_in_the_locked_buffer() {
        assert!(fits_in(1000, 100, 1000, 100));
        assert!(!fits_in(1000, 100, 1000, 101), "one byte short");
        assert!(fits_in(1000, 100, 1010, 90), "rows start inside the buffer");
        assert!(!fits_in(1000, 100, 1010, 91));
        assert!(!fits_in(1000, 100, 990, 10), "rows start before the buffer");
        assert!(!fits_in(1000, 100, 1000, usize::MAX));
    }
}
