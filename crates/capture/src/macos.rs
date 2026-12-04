//! macOS: AVFoundation. The session delivers frames on its own dispatch
//! queue, converted by the system to UYVY ('2vuy'), whatever the device sends.

use std::sync::Arc;

use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAuthorizationStatus, AVCaptureConnection, AVCaptureDevice, AVCaptureDeviceFormat, AVCaptureDeviceInput, AVCaptureOutput,
    AVCaptureSession, AVCaptureVideoDataOutput, AVCaptureVideoDataOutputSampleBufferDelegate, AVMediaTypeMuxed, AVMediaTypeVideo,
};
use objc2_core_foundation::CFString;
use objc2_core_media::{CMSampleBuffer, CMTime, CMVideoFormatDescriptionGetDimensions};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_422YpCbCr8,
};
use objc2_foundation::{NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString};

use crate::{DeviceInfo, Error, Mode, PixelFormat, Shared, choose_mode};

define_class!(
    // SAFETY: NSObject has no subclassing requirements; no Drop.
    #[unsafe(super(NSObject))]
    #[name = "JuryReplayCaptureDelegate"]
    #[ivars = Arc<Shared>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl AVCaptureVideoDataOutputSampleBufferDelegate for Delegate {
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn did_output(&self, _output: &AVCaptureOutput, sample: &CMSampleBuffer, _connection: &AVCaptureConnection) {
            deliver(self.ivars(), sample);
        }

        #[unsafe(method(captureOutput:didDropSampleBuffer:fromConnection:))]
        fn did_drop(&self, _output: &AVCaptureOutput, _sample: &CMSampleBuffer, _connection: &AVCaptureConnection) {
            self.ivars().count_drop();
        }
    }
);

impl Delegate {
    fn new(shared: Arc<Shared>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(shared);
        // SAFETY: NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }
}

/// Copies the frame out of the sample buffer (which must go back to the
/// system quickly).
fn deliver(shared: &Shared, sample: &CMSampleBuffer) {
    // SAFETY: a video data output's sample buffers carry a pixel buffer.
    let Some(image) = (unsafe { sample.image_buffer() }) else { return };
    let pb = &*image;
    if CVPixelBufferGetPixelFormatType(pb) != kCVPixelFormatType_422YpCbCr8 {
        return;
    }
    // SAFETY: locked for reading while we copy; unlocked below.
    if unsafe { CVPixelBufferLockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) } != 0 {
        return;
    }
    let (w, h, stride) = (CVPixelBufferGetWidth(pb), CVPixelBufferGetHeight(pb), CVPixelBufferGetBytesPerRow(pb));
    let base = CVPixelBufferGetBaseAddress(pb) as *const u8;
    if !base.is_null() && w > 0 && h > 0 {
        // SAFETY: a locked, non-planar pixel buffer holds `stride * h` bytes.
        let src = unsafe { std::slice::from_raw_parts(base, stride * h) };
        shared.deliver(w, h, stride, PixelFormat::Uyvy, |dst| dst.copy_from_slice(src));
    }
    // SAFETY: locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(pb, CVPixelBufferLockFlags::ReadOnly) };
}

/// The running session. Stopped when dropped.
pub(crate) struct Inner {
    session: Retained<AVCaptureSession>,
    output: Retained<AVCaptureVideoDataOutput>,
    device: Retained<AVCaptureDevice>,
    _delegate: Retained<Delegate>,
    _queue: DispatchRetained<DispatchQueue>,
}

// SAFETY: the session, output and device are only used from the thread that
// owns the `Device` (one at a time); AVFoundation allows configuring and
// starting/stopping a session from any thread. Frames arrive on our own
// serial queue and only touch `Shared`, which is thread-safe.
unsafe impl Send for Inner {}

impl Inner {
    /// Still capturing? (A device that was unplugged stops sending without
    /// telling the output.)
    pub(crate) fn check(&self) -> Result<(), Error> {
        // SAFETY: plain property reads.
        unsafe {
            if !self.device.isConnected() {
                return Err(Error::NotConnected);
            }
            if !self.session.isRunning() {
                return Err(Error::Other("capture stopped".into()));
            }
        }
        Ok(())
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // SAFETY: stopping a session and removing the delegate are allowed at
        // any time; stopRunning waits until no more frames are delivered.
        unsafe {
            self.session.stopRunning();
            self.output.setSampleBufferDelegate_queue(None, None);
        }
    }
}

fn media_types() -> Vec<&'static objc2_av_foundation::AVMediaType> {
    // SAFETY: framework constants.
    unsafe { [AVMediaTypeVideo, AVMediaTypeMuxed].into_iter().flatten().collect() }
}

pub(crate) fn devices() -> Vec<DeviceInfo> {
    let mut out: Vec<DeviceInfo> = Vec::new();
    for media in media_types() {
        // The discovery session needs a device type per kind of device (and
        // `External` only exists from macOS 14); this lists them all.
        // SAFETY: plain class method.
        #[allow(deprecated)]
        let list = unsafe { AVCaptureDevice::devicesWithMediaType(media) };
        for d in list.iter() {
            // SAFETY: plain property reads.
            let (id, name) = unsafe { (d.uniqueID().to_string(), d.localizedName().to_string()) };
            if !out.iter().any(|o| o.id == id) {
                out.push(DeviceInfo { id, name });
            }
        }
    }
    out
}

/// What a format can be used as, and the frame duration to set for it.
fn mode_of(format: &AVCaptureDeviceFormat) -> Option<(Mode, CMTime)> {
    // SAFETY: plain property reads and CoreMedia getters on valid objects.
    unsafe {
        let desc = format.formatDescription();
        let dims = CMVideoFormatDescriptionGetDimensions(&desc);
        let sub = desc.media_sub_type().to_be_bytes();
        // Closest rate to 30 fps any range allows, and its duration.
        let mut best: Option<(f64, CMTime)> = None;
        for r in format.videoSupportedFrameRateRanges().iter() {
            let (min, max) = (r.minFrameRate(), r.maxFrameRate());
            let (fps, dur) = if max <= 30.0 + 0.01 {
                (max, r.minFrameDuration())
            } else if min >= 30.0 - 0.01 {
                (min, r.maxFrameDuration())
            } else {
                (30.0, CMTime::new(1, 30))
            };
            if best.is_none_or(|(b, _)| (fps - 30.0).abs() < (b - 30.0).abs()) {
                best = Some((fps, dur));
            }
        }
        let (fps, dur) = best?;
        if dims.width <= 0 || dims.height <= 0 {
            return None;
        }
        let compressed = matches!(&sub, b"dmb1" | b"jpeg" | b"avc1" | b"hvc1" | b"apcn" | b"apch");
        Some((Mode { width: dims.width as u32, height: dims.height as u32, fps, fourcc: sub, compressed }, dur))
    }
}

pub(crate) fn open(id: &str, shared: Arc<Shared>) -> Result<(Inner, Mode), Error> {
    // SAFETY: every call below is a plain AVFoundation call on objects we
    // own, made in the order Apple documents (configure, then start).
    unsafe {
        if let Some(video) = AVMediaTypeVideo {
            let status = AVCaptureDevice::authorizationStatusForMediaType(video);
            if status == AVAuthorizationStatus::Denied || status == AVAuthorizationStatus::Restricted {
                return Err(Error::AccessDenied);
            }
            // Not asked yet: creating the input below asks the user.
        }
        let device = AVCaptureDevice::deviceWithUniqueID(&NSString::from_str(id)).ok_or(Error::NotConnected)?;
        let formats: Vec<_> = device.formats().iter().filter_map(|f| mode_of(&f).map(|(m, d)| (f, m, d))).collect();
        let modes: Vec<Mode> = formats.iter().map(|(_, m, _)| *m).collect();
        let (format, mode, duration) = formats.into_iter().nth(choose_mode(&modes).ok_or(Error::NoUsableMode)?).ok_or(Error::NoUsableMode)?;

        let input = AVCaptureDeviceInput::deviceInputWithDevice_error(&device).map_err(|e| {
            if device.isInUseByAnotherApplication() {
                Error::InUse
            } else {
                Error::Other(e.localizedDescription().to_string())
            }
        })?;
        let session = AVCaptureSession::new();
        session.beginConfiguration();
        if !session.canAddInput(&input) {
            session.commitConfiguration();
            return Err(Error::Other("the system won't capture from this device".into()));
        }
        session.addInput(&input);

        let output = AVCaptureVideoDataOutput::new();
        output.setAlwaysDiscardsLateVideoFrames(true);
        // Let the system convert whatever the device sends to UYVY.
        let key: &NSString = &*(kCVPixelBufferPixelFormatTypeKey as *const CFString as *const NSString);
        let value = NSNumber::numberWithUnsignedInt(kCVPixelFormatType_422YpCbCr8);
        let settings = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[&**value]);
        output.setVideoSettings(Some(&settings));
        let delegate = Delegate::new(shared);
        let queue = DispatchQueue::new("dev.juryreplay.capture", None);
        output.setSampleBufferDelegate_queue(Some(ProtocolObject::from_ref(&*delegate)), Some(&queue));
        if !session.canAddOutput(&output) {
            session.commitConfiguration();
            return Err(Error::Other("the system won't capture from this device".into()));
        }
        session.addOutput(&output);

        // The chosen format and a fixed frame rate (after adding the input,
        // or the session would choose for itself).
        if device.lockForConfiguration().is_ok() {
            device.setActiveFormat(&format);
            device.setActiveVideoMinFrameDuration(duration);
            device.setActiveVideoMaxFrameDuration(duration);
            device.unlockForConfiguration();
        }
        session.commitConfiguration();
        session.startRunning();
        if !session.isRunning() {
            return Err(if device.isInUseByAnotherApplication() { Error::InUse } else { Error::Other("couldn't start capturing".into()) });
        }
        Ok((Inner { session, output, device, _delegate: delegate, _queue: queue }, mode))
    }
}
