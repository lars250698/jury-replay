//! JPEG encode/decode for the replay ring buffer.
//!
//! Frames arrive from NDI as packed UYVY (4:2:2). We split them into planar
//! YUV and hand the planes straight to libjpeg-turbo, so no RGB conversion
//! happens on the CPU. Decoding returns planar YUV too (optionally scaled down
//! by libjpeg-turbo's DCT scaling), and the GPU converts to RGB.

use std::ffi::CStr;
use std::os::raw::c_int;
use std::ptr;

use turbojpeg_sys as tj;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("libjpeg-turbo: {0}")]
    Turbo(String),
    #[error("invalid frame: {0}")]
    InvalidFrame(&'static str),
}

pub type Result<T> = std::result::Result<T, CodecError>;

/// Chroma subsampling of the stored JPEG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subsampling {
    /// Same as the UYVY source: chroma at half horizontal resolution.
    S422,
    /// Chroma at half horizontal and vertical resolution. Smaller and faster.
    S420,
}

impl Subsampling {
    fn tj(self) -> c_int {
        match self {
            Subsampling::S422 => tj::TJSAMP_TJSAMP_422 as c_int,
            Subsampling::S420 => tj::TJSAMP_TJSAMP_420 as c_int,
        }
    }
    fn from_tj(v: c_int) -> Option<Self> {
        match v {
            x if x == tj::TJSAMP_TJSAMP_422 as c_int => Some(Subsampling::S422),
            x if x == tj::TJSAMP_TJSAMP_420 as c_int => Some(Subsampling::S420),
            _ => None,
        }
    }
    /// Chroma plane height for a luma height.
    pub fn chroma_height(self, height: usize) -> usize {
        match self {
            Subsampling::S422 => height,
            Subsampling::S420 => height.div_ceil(2),
        }
    }
}

/// Downscale applied while decoding (libjpeg-turbo DCT scaling: nearly free).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scale {
    Full,
    Half,
    Quarter,
}

impl Scale {
    fn denom(self) -> c_int {
        match self {
            Scale::Full => 1,
            Scale::Half => 2,
            Scale::Quarter => 4,
        }
    }
    pub fn apply(self, dim: usize) -> usize {
        dim.div_ceil(self.denom() as usize)
    }
}

/// A borrowed packed UYVY 4:2:2 frame (byte order U0 Y0 V0 Y1).
#[derive(Debug, Clone, Copy)]
pub struct UyvyFrame<'a> {
    pub width: usize,
    pub height: usize,
    /// Bytes per row (at least `width * 2`).
    pub stride: usize,
    pub data: &'a [u8],
}

impl UyvyFrame<'_> {
    fn validate(&self) -> Result<()> {
        if self.width == 0 || self.height == 0 {
            return Err(CodecError::InvalidFrame("zero size"));
        }
        if !self.width.is_multiple_of(2) {
            return Err(CodecError::InvalidFrame("UYVY width must be even"));
        }
        if self.stride < self.width * 2 {
            return Err(CodecError::InvalidFrame("stride smaller than width * 2"));
        }
        if self.data.len() < self.stride * (self.height - 1) + self.width * 2 {
            return Err(CodecError::InvalidFrame("buffer too small"));
        }
        Ok(())
    }
}

/// Owned planar YUV image (tightly packed planes, stride == plane width).
#[derive(Debug, Clone, Default)]
pub struct YuvImage {
    pub width: usize,
    pub height: usize,
    pub chroma_width: usize,
    pub chroma_height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl YuvImage {
    fn resize(&mut self, width: usize, height: usize, cw: usize, ch: usize) {
        self.width = width;
        self.height = height;
        self.chroma_width = cw;
        self.chroma_height = ch;
        self.y.resize(width * height, 0);
        self.u.resize(cw * ch, 0);
        self.v.resize(cw * ch, 0);
    }

    /// Split a UYVY frame into planes, optionally averaging chroma rows for 4:2:0.
    pub fn from_uyvy(&mut self, src: &UyvyFrame<'_>, sub: Subsampling) -> Result<()> {
        src.validate()?;
        let (w, h) = (src.width, src.height);
        let cw = w / 2;
        let ch = sub.chroma_height(h);
        self.resize(w, h, cw, ch);

        for row in 0..h {
            let s = &src.data[row * src.stride..row * src.stride + w * 2];
            let y = &mut self.y[row * w..(row + 1) * w];
            for (i, px) in s.as_chunks::<4>().0.iter().enumerate() {
                y[2 * i] = px[1];
                y[2 * i + 1] = px[3];
            }
        }
        match sub {
            Subsampling::S422 => {
                for row in 0..h {
                    let s = &src.data[row * src.stride..row * src.stride + w * 2];
                    let u = &mut self.u[row * cw..(row + 1) * cw];
                    let v = &mut self.v[row * cw..(row + 1) * cw];
                    for (i, px) in s.as_chunks::<4>().0.iter().enumerate() {
                        u[i] = px[0];
                        v[i] = px[2];
                    }
                }
            }
            Subsampling::S420 => {
                for crow in 0..ch {
                    let r0 = 2 * crow;
                    let r1 = (r0 + 1).min(h - 1);
                    let s0 = &src.data[r0 * src.stride..r0 * src.stride + w * 2];
                    let s1 = &src.data[r1 * src.stride..r1 * src.stride + w * 2];
                    let u = &mut self.u[crow * cw..(crow + 1) * cw];
                    let v = &mut self.v[crow * cw..(crow + 1) * cw];
                    for (i, (a, b)) in s0.as_chunks::<4>().0.iter().zip(s1.as_chunks::<4>().0).enumerate() {
                        u[i] = ((a[0] as u16 + b[0] as u16 + 1) >> 1) as u8;
                        v[i] = ((a[2] as u16 + b[2] as u16 + 1) >> 1) as u8;
                    }
                }
            }
        }
        Ok(())
    }

    /// Half-size planes from a UYVY frame (2×2 box filter), for showing a
    /// live frame in a multiview tile without converting the full frame.
    /// The result is 4:2:2-shaped: chroma is half the (halved) width.
    pub fn from_uyvy_half(&mut self, src: &UyvyFrame<'_>) -> Result<()> {
        src.validate()?;
        let (w, h) = (src.width, src.height);
        let (hw, hh) = (w / 2, h.div_ceil(2));
        let cw = hw.div_ceil(2);
        self.resize(hw, hh, cw, hh);
        let pairs = w / 2; // UYVY macropixels per row
        for orow in 0..hh {
            let r0 = 2 * orow;
            let r1 = (r0 + 1).min(h - 1);
            let s0 = &src.data[r0 * src.stride..r0 * src.stride + w * 2];
            let s1 = &src.data[r1 * src.stride..r1 * src.stride + w * 2];
            let (a, b) = (s0.as_chunks::<4>().0, s1.as_chunks::<4>().0);
            let y = &mut self.y[orow * hw..(orow + 1) * hw];
            for (i, out) in y.iter_mut().enumerate() {
                // Output pixel i covers source pixels 2i, 2i+1 = macropixel i.
                let (p, q) = (&a[i], &b[i]);
                *out = ((p[1] as u16 + p[3] as u16 + q[1] as u16 + q[3] as u16 + 2) >> 2) as u8;
            }
            let u = &mut self.u[orow * cw..(orow + 1) * cw];
            let v = &mut self.v[orow * cw..(orow + 1) * cw];
            for c in 0..cw {
                let (m0, m1) = (2 * c, (2 * c + 1).min(pairs - 1));
                let sum = |k: usize| a[m0][k] as u16 + a[m1][k] as u16 + b[m0][k] as u16 + b[m1][k] as u16;
                u[c] = ((sum(0) + 2) >> 2) as u8;
                v[c] = ((sum(2) + 2) >> 2) as u8;
            }
        }
        Ok(())
    }

    /// Pack back into UYVY (4:2:2 only). Used by test sources and tests.
    pub fn to_uyvy(&self, out: &mut Vec<u8>) {
        assert_eq!(self.chroma_height, self.height, "to_uyvy needs 4:2:2 planes");
        let (w, h, cw) = (self.width, self.height, self.chroma_width);
        out.resize(w * 2 * h, 0);
        for row in 0..h {
            let d = &mut out[row * w * 2..(row + 1) * w * 2];
            for i in 0..w / 2 {
                d[4 * i] = self.u[row * cw + i];
                d[4 * i + 1] = self.y[row * w + 2 * i];
                d[4 * i + 2] = self.v[row * cw + i];
                d[4 * i + 3] = self.y[row * w + 2 * i + 1];
            }
        }
    }
}

/// BT.709 video-range coefficients (what the GPU converts back from), as
/// 16.16 fixed point: Y from R, G, B; Cb and Cr from R, G, B.
const fn fix(x: f64) -> i32 {
    (x * 65536.0 + if x < 0.0 { -0.5 } else { 0.5 }) as i32
}
const KR: f64 = 0.2126;
const KB: f64 = 0.0722;
const KG: f64 = 1.0 - KR - KB;
const Y_RGB: [i32; 3] = [fix(219.0 / 255.0 * KR), fix(219.0 / 255.0 * KG), fix(219.0 / 255.0 * KB)];
const CB_RGB: [i32; 3] = [
    fix(-224.0 / 255.0 * KR / (2.0 * (1.0 - KB))),
    fix(-224.0 / 255.0 * KG / (2.0 * (1.0 - KB))),
    fix(224.0 / 255.0 * 0.5),
];
const CR_RGB: [i32; 3] = [
    fix(224.0 / 255.0 * 0.5),
    fix(-224.0 / 255.0 * KG / (2.0 * (1.0 - KR))),
    fix(-224.0 / 255.0 * KB / (2.0 * (1.0 - KR))),
];

/// Converts packed BGRA or BGRX (as NDI delivers senders with an alpha
/// channel, e.g. OBS) to tightly packed UYVY, BT.709 video range. Alpha is
/// ignored. Each chroma sample is the average of its two pixels. An odd last
/// column is dropped, like the other UYVY conversions.
pub fn bgra_to_uyvy(width: usize, height: usize, stride: usize, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let w = width & !1;
    if w == 0 || height == 0 {
        return Err(CodecError::InvalidFrame("zero size"));
    }
    if stride < width * 4 || data.len() < stride * (height - 1) + width * 4 {
        return Err(CodecError::InvalidFrame("BGRA buffer too short"));
    }
    out.clear();
    out.resize(w * 2 * height, 0);
    let luma = |b: i32, g: i32, r: i32| ((Y_RGB[0] * r + Y_RGB[1] * g + Y_RGB[2] * b + (16 << 16) + (1 << 15)) >> 16) as u8;
    for row in 0..height {
        let src = &data[row * stride..row * stride + w * 4];
        let dst = &mut out[row * w * 2..(row + 1) * w * 2];
        for (d, p) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<8>().0) {
            let (b0, g0, r0) = (p[0] as i32, p[1] as i32, p[2] as i32);
            let (b1, g1, r1) = (p[4] as i32, p[5] as i32, p[6] as i32);
            // Sums of the two pixels: the 17th bit halves them.
            let (b, g, r) = (b0 + b1, g0 + g1, r0 + r1);
            let cb = (CB_RGB[0] * r + CB_RGB[1] * g + CB_RGB[2] * b + (128 << 17) + (1 << 16)) >> 17;
            let cr = (CR_RGB[0] * r + CR_RGB[1] * g + CR_RGB[2] * b + (128 << 17) + (1 << 16)) >> 17;
            *d = [cb as u8, luma(b0, g0, r0), cr as u8, luma(b1, g1, r1)];
        }
    }
    Ok(())
}

struct Handle(tj::tjhandle);

impl Handle {
    fn new(kind: c_int) -> Result<Self> {
        // SAFETY: plain constructor; null is checked.
        let h = unsafe { tj::tj3Init(kind) };
        if h.is_null() {
            return Err(CodecError::Turbo(last_error(ptr::null_mut())));
        }
        Ok(Handle(h))
    }
    fn set(&self, param: c_int, value: c_int) -> Result<()> {
        // SAFETY: handle is valid for the lifetime of self.
        if unsafe { tj::tj3Set(self.0, param, value) } != 0 {
            return Err(self.err());
        }
        Ok(())
    }
    fn get(&self, param: c_int) -> c_int {
        // SAFETY: handle is valid.
        unsafe { tj::tj3Get(self.0, param) }
    }
    fn err(&self) -> CodecError {
        CodecError::Turbo(last_error(self.0))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: handle came from tj3Init and is destroyed once.
        unsafe { tj::tj3Destroy(self.0) }
    }
}

// A handle is used by one thread at a time; libjpeg-turbo handles are not shared state.
unsafe impl Send for Handle {}

fn last_error(h: tj::tjhandle) -> String {
    // SAFETY: tj3GetErrorStr returns a valid NUL-terminated static/thread-local string.
    unsafe { CStr::from_ptr(tj::tj3GetErrorStr(h)) }
        .to_string_lossy()
        .into_owned()
}

/// JPEG encoder. One per worker thread.
pub struct Encoder {
    h: Handle,
    sub: Subsampling,
    planes: YuvImage,
}

impl Encoder {
    pub fn new(quality: u8, sub: Subsampling) -> Result<Self> {
        let h = Handle::new(tj::TJINIT_TJINIT_COMPRESS as c_int)?;
        h.set(tj::TJPARAM_TJPARAM_QUALITY as c_int, quality.clamp(1, 100) as c_int)?;
        h.set(tj::TJPARAM_TJPARAM_SUBSAMP as c_int, sub.tj())?;
        h.set(tj::TJPARAM_TJPARAM_NOREALLOC as c_int, 1)?;
        h.set(tj::TJPARAM_TJPARAM_FASTDCT as c_int, 1)?;
        Ok(Encoder { h, sub, planes: YuvImage::default() })
    }

    pub fn subsampling(&self) -> Subsampling {
        self.sub
    }

    /// Encode a UYVY frame, replacing the contents of `out` with the JPEG.
    pub fn encode_uyvy(&mut self, src: &UyvyFrame<'_>, out: &mut Vec<u8>) -> Result<()> {
        let mut planes = std::mem::take(&mut self.planes);
        let r = planes
            .from_uyvy(src, self.sub)
            .and_then(|_| self.encode_planes(&planes, out));
        self.planes = planes;
        r
    }

    /// Encode planar YUV whose layout matches this encoder's subsampling.
    pub fn encode_planes(&mut self, img: &YuvImage, out: &mut Vec<u8>) -> Result<()> {
        if img.width == 0 || img.height == 0 {
            return Err(CodecError::InvalidFrame("zero size"));
        }
        if img.chroma_height != self.sub.chroma_height(img.height)
            || img.chroma_width != img.width.div_ceil(2)
        {
            return Err(CodecError::InvalidFrame("plane layout does not match subsampling"));
        }
        // libjpeg-turbo reads whole planes of these sizes: shorter buffers
        // would make it read past their end.
        let chroma = img.chroma_width * img.chroma_height;
        if img.y.len() < img.width * img.height || img.u.len() < chroma || img.v.len() < chroma {
            return Err(CodecError::InvalidFrame("plane buffers smaller than the image"));
        }
        let (w, h) = (img.width as c_int, img.height as c_int);
        // SAFETY: pure size computation.
        let cap = unsafe { tj::tj3JPEGBufSize(w, h, self.sub.tj()) } as usize;
        out.clear();
        out.reserve(cap);
        let planes = [img.y.as_ptr(), img.u.as_ptr(), img.v.as_ptr()];
        let strides = [img.width as c_int, img.chroma_width as c_int, img.chroma_width as c_int];
        let mut buf = out.as_mut_ptr();
        let mut size = cap as tj::size_t;
        // SAFETY: planes/strides describe valid buffers of the declared size; NOREALLOC
        // is set, so libjpeg-turbo writes at most `cap` bytes into `out`'s allocation.
        let rc = unsafe {
            tj::tj3CompressFromYUVPlanes8(
                self.h.0,
                planes.as_ptr(),
                w,
                strides.as_ptr(),
                h,
                &mut buf,
                &mut size,
            )
        };
        if rc != 0 {
            return Err(self.h.err());
        }
        debug_assert_eq!(buf, out.as_mut_ptr());
        // SAFETY: libjpeg-turbo initialised `size` bytes (size <= cap).
        unsafe { out.set_len(size as usize) };
        Ok(())
    }
}

/// Header fields of a stored JPEG.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegInfo {
    pub width: usize,
    pub height: usize,
    pub subsampling: Subsampling,
}

/// JPEG decoder. One per worker thread.
pub struct Decoder {
    h: Handle,
}

impl Decoder {
    pub fn new() -> Result<Self> {
        // FASTDCT is set per decode (see `decode`).
        let h = Handle::new(tj::TJINIT_TJINIT_DECOMPRESS as c_int)?;
        h.set(tj::TJPARAM_TJPARAM_FASTUPSAMPLE as c_int, 1)?;
        Ok(Decoder { h })
    }

    pub fn info(&mut self, jpeg: &[u8]) -> Result<JpegInfo> {
        // SAFETY: jpeg slice is valid for reads of its length.
        if unsafe { tj::tj3DecompressHeader(self.h.0, jpeg.as_ptr(), jpeg.len() as tj::size_t) } != 0 {
            return Err(self.h.err());
        }
        let sub = Subsampling::from_tj(self.h.get(tj::TJPARAM_TJPARAM_SUBSAMP as c_int))
            .ok_or(CodecError::InvalidFrame("unsupported JPEG subsampling"))?;
        Ok(JpegInfo {
            width: self.h.get(tj::TJPARAM_TJPARAM_JPEGWIDTH as c_int) as usize,
            height: self.h.get(tj::TJPARAM_TJPARAM_JPEGHEIGHT as c_int) as usize,
            subsampling: sub,
        })
    }

    /// Decode to planar YUV at the given scale, reusing `out`'s buffers.
    pub fn decode(&mut self, jpeg: &[u8], scale: Scale, out: &mut YuvImage) -> Result<JpegInfo> {
        let info = self.info(jpeg)?;
        // The fast IDCT only at full size. libjpeg-turbo before 3.2.1 (the
        // version built from source on Windows) used it for scaled decoding
        // too and got the chroma of 4:2:0 images wrong at 1/2: colours came
        // out about four times too strong. 3.2.1 ignores it when scaling.
        self.h.set(tj::TJPARAM_TJPARAM_FASTDCT as c_int, (scale == Scale::Full) as c_int)?;
        let sf = tj::tjscalingfactor { num: 1, denom: scale.denom() };
        // SAFETY: handle valid; 1/1, 1/2, 1/4 are supported scaling factors.
        if unsafe { tj::tj3SetScalingFactor(self.h.0, sf) } != 0 {
            return Err(self.h.err());
        }
        let sub = info.subsampling.tj();
        let w = scale.apply(info.width);
        let h = scale.apply(info.height);
        // SAFETY: pure size computations.
        let (cw, ch) = unsafe {
            (
                tj::tj3YUVPlaneWidth(1, w as c_int, sub) as usize,
                tj::tj3YUVPlaneHeight(1, h as c_int, sub) as usize,
            )
        };
        out.resize(w, h, cw, ch);
        let mut planes = [out.y.as_mut_ptr(), out.u.as_mut_ptr(), out.v.as_mut_ptr()];
        let mut strides = [w as c_int, cw as c_int, cw as c_int];
        // SAFETY: planes are sized for the scaled image and the given strides.
        let rc = unsafe {
            tj::tj3DecompressToYUVPlanes8(
                self.h.0,
                jpeg.as_ptr(),
                jpeg.len() as tj::size_t,
                planes.as_mut_ptr(),
                strides.as_mut_ptr(),
            )
        };
        if rc != 0 {
            return Err(self.h.err());
        }
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_size_from_uyvy_averages_2x2() {
        for (w, h) in [(16usize, 8usize), (18, 7), (1920, 1080)] {
            let src = test_uyvy(w, h);
            let f = UyvyFrame { width: w, height: h, stride: w * 2, data: &src };
            let mut full = YuvImage::default();
            full.from_uyvy(&f, Subsampling::S422).unwrap();
            let mut half = YuvImage::default();
            half.from_uyvy_half(&f).unwrap();
            assert_eq!((half.width, half.height), (w / 2, h.div_ceil(2)));
            assert_eq!((half.chroma_width, half.chroma_height), ((w / 2).div_ceil(2), h.div_ceil(2)));
            for oy in 0..half.height {
                let (r0, r1) = (2 * oy, (2 * oy + 1).min(h - 1));
                for ox in 0..half.width {
                    let s = full.y[r0 * w + 2 * ox] as i32 + full.y[r0 * w + 2 * ox + 1] as i32
                        + full.y[r1 * w + 2 * ox] as i32 + full.y[r1 * w + 2 * ox + 1] as i32;
                    assert!((half.y[oy * half.width + ox] as i32 - s / 4).abs() <= 1);
                }
                for oc in 0..half.chroma_width {
                    let (c0, c1) = (2 * oc, (2 * oc + 1).min(w / 2 - 1));
                    let cw = w / 2;
                    let s = full.u[r0 * cw + c0] as i32 + full.u[r0 * cw + c1] as i32
                        + full.u[r1 * cw + c0] as i32 + full.u[r1 * cw + c1] as i32;
                    assert!((half.u[oy * half.chroma_width + oc] as i32 - s / 4).abs() <= 1);
                }
            }
        }
    }

    #[test]
    fn bgra_converts_to_bt709_video_range() {
        // BGRA pixel pairs, so each pair shares its chroma unmixed.
        let px = |b: u8, g: u8, r: u8| [b, g, r, 255, b, g, r, 255];
        let mut out = Vec::new();
        for (bgr, uyvy) in [
            ((255, 255, 255), [128, 235, 128, 235]),
            ((0, 0, 0), [128, 16, 128, 16]),
            // The test pattern's plates (testsrc), defined in BT.709.
            ((0, 0, 255), [102, 63, 240, 63]),
            ((255, 0, 0), [240, 32, 118, 32]),
        ] {
            bgra_to_uyvy(2, 1, 8, &px(bgr.0, bgr.1, bgr.2), &mut out).unwrap();
            assert_eq!(out, uyvy, "BGR {bgr:?}");
        }
    }

    #[test]
    fn bgra_shares_chroma_and_skips_padding() {
        // Row 1: white | black; row 2: red | red. Stride 12 (4 bytes padding).
        let data = [
            255, 255, 255, 0, 0, 0, 0, 0, 9, 9, 9, 9, //
            0, 0, 255, 0, 0, 0, 255, 0, 9, 9, 9, 9,
        ];
        let mut out = Vec::new();
        bgra_to_uyvy(2, 2, 12, &data, &mut out).unwrap();
        assert_eq!(out, [128, 235, 128, 16, 102, 63, 240, 63]);
        // An odd width drops the last column; short buffers are refused.
        bgra_to_uyvy(3, 1, 12, &data[..12], &mut out).unwrap();
        assert_eq!(out, [128, 235, 128, 16]);
        // The last row needs no padding after it: 12 + 8 bytes is enough.
        assert!(bgra_to_uyvy(2, 2, 12, &data[..20], &mut out).is_ok());
        assert!(bgra_to_uyvy(2, 2, 12, &data[..19], &mut out).is_err());
        assert!(bgra_to_uyvy(2, 1, 4, &data, &mut out).is_err());
    }

    fn test_uyvy(w: usize, h: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * 2 * h];
        for row in 0..h {
            for i in 0..w / 2 {
                let o = row * w * 2 + i * 4;
                v[o] = (64 + (i * 128 / (w / 2))) as u8;
                v[o + 1] = (16 + ((2 * i + row) % 220)) as u8;
                v[o + 2] = (64 + (row * 128 / h)) as u8;
                v[o + 3] = (16 + ((2 * i + 1 + row) % 220)) as u8;
            }
        }
        v
    }

    fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
        a.iter().zip(b).map(|(x, y)| (*x as i32 - *y as i32).abs() as f64).sum::<f64>()
            / a.len() as f64
    }

    #[test]
    fn roundtrip_422_full_scale() {
        let (w, h) = (320, 180);
        let src = test_uyvy(w, h);
        let frame = UyvyFrame { width: w, height: h, stride: w * 2, data: &src };
        let mut enc = Encoder::new(95, Subsampling::S422).unwrap();
        let mut jpeg = Vec::new();
        enc.encode_uyvy(&frame, &mut jpeg).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);

        let mut dec = Decoder::new().unwrap();
        let mut img = YuvImage::default();
        let info = dec.decode(&jpeg, Scale::Full, &mut img).unwrap();
        assert_eq!((info.width, info.height, info.subsampling), (w, h, Subsampling::S422));
        assert_eq!((img.width, img.height, img.chroma_width, img.chroma_height), (w, h, w / 2, h));

        let mut back = Vec::new();
        img.to_uyvy(&mut back);
        assert!(mean_abs_diff(&src, &back) < 3.0, "too lossy at q95");
    }

    #[test]
    fn scaled_decode_dimensions() {
        let (w, h) = (1920, 1080);
        let src = test_uyvy(w, h);
        let frame = UyvyFrame { width: w, height: h, stride: w * 2, data: &src };
        let mut enc = Encoder::new(80, Subsampling::S420).unwrap();
        let mut jpeg = Vec::new();
        enc.encode_uyvy(&frame, &mut jpeg).unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut img = YuvImage::default();
        dec.decode(&jpeg, Scale::Half, &mut img).unwrap();
        assert_eq!((img.width, img.height, img.chroma_width, img.chroma_height), (960, 540, 480, 270));
        dec.decode(&jpeg, Scale::Quarter, &mut img).unwrap();
        assert_eq!((img.width, img.height), (480, 270));
    }

    /// Scaled decoding keeps the colours: each chroma sample at 1/2 (1/4)
    /// matches the average of the 2×2 (4×4) full-size samples it covers.
    /// libjpeg-turbo before 3.2.1 got 4:2:0 chroma wrong at 1/2 with the
    /// fast IDCT (colours about four times too strong).
    #[test]
    fn scaled_decode_keeps_the_colours() {
        let (w, h) = (1920, 1080);
        let src = test_uyvy(w, h);
        let frame = UyvyFrame { width: w, height: h, stride: w * 2, data: &src };
        let mut enc = Encoder::new(85, Subsampling::S420).unwrap();
        let mut jpeg = Vec::new();
        enc.encode_uyvy(&frame, &mut jpeg).unwrap();
        let mut dec = Decoder::new().unwrap();
        let mut full = YuvImage::default();
        dec.decode(&jpeg, Scale::Full, &mut full).unwrap();
        for (scale, f) in [(Scale::Half, 2), (Scale::Quarter, 4)] {
            let mut small = YuvImage::default();
            dec.decode(&jpeg, scale, &mut small).unwrap();
            for (name, a, b) in [("Cb", &full.u, &small.u), ("Cr", &full.v, &small.v)] {
                let mut diff = 0.0;
                for y in 0..small.chroma_height {
                    for x in 0..small.chroma_width {
                        let mut sum = 0u32;
                        for dy in 0..f {
                            for dx in 0..f {
                                sum += a[(y * f + dy) * full.chroma_width + x * f + dx] as u32;
                            }
                        }
                        let avg = sum as f64 / (f * f) as f64;
                        diff += (avg - b[y * small.chroma_width + x] as f64).abs();
                    }
                }
                let mean = diff / (small.chroma_width * small.chroma_height) as f64;
                assert!(mean < 3.0, "{name} at {scale:?} differs from full size by {mean:.1} on average");
            }
        }
        // And decoding at full size again still works (FASTDCT is per decode).
        let mut again = YuvImage::default();
        dec.decode(&jpeg, Scale::Full, &mut again).unwrap();
        assert_eq!(again.u, full.u);
    }

    #[test]
    fn respects_stride_padding() {
        let (w, h, stride) = (64, 16, 64 * 2 + 32);
        let tight = test_uyvy(w, h);
        let mut padded = vec![0xAAu8; stride * h];
        for r in 0..h {
            padded[r * stride..r * stride + w * 2].copy_from_slice(&tight[r * w * 2..(r + 1) * w * 2]);
        }
        let mut a = YuvImage::default();
        let mut b = YuvImage::default();
        a.from_uyvy(&UyvyFrame { width: w, height: h, stride: w * 2, data: &tight }, Subsampling::S422).unwrap();
        b.from_uyvy(&UyvyFrame { width: w, height: h, stride, data: &padded }, Subsampling::S422).unwrap();
        assert_eq!((a.y, a.u, a.v), (b.y, b.u, b.v));
    }

    #[test]
    fn rejects_bad_frames() {
        let mut img = YuvImage::default();
        let d = vec![0u8; 10];
        assert!(img.from_uyvy(&UyvyFrame { width: 3, height: 1, stride: 6, data: &d }, Subsampling::S422).is_err());
        assert!(img.from_uyvy(&UyvyFrame { width: 8, height: 2, stride: 16, data: &d }, Subsampling::S422).is_err());
    }

    #[test]
    fn encode_planes_rejects_short_buffers() {
        let mut enc = Encoder::new(85, Subsampling::S420).unwrap();
        let mut out = Vec::new();
        let ok = YuvImage {
            width: 64,
            height: 32,
            chroma_width: 32,
            chroma_height: 16,
            y: vec![128; 64 * 32],
            u: vec![128; 32 * 16],
            v: vec![128; 32 * 16],
        };
        assert!(enc.encode_planes(&ok, &mut out).is_ok());
        let short = YuvImage { v: vec![128; 10], ..ok.clone() };
        assert!(enc.encode_planes(&short, &mut out).is_err());
        let empty = YuvImage { y: Vec::new(), ..ok };
        assert!(enc.encode_planes(&empty, &mut out).is_err());
    }
}
