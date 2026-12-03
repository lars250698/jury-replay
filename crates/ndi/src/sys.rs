//! Raw NDI 6 C ABI, transcribed from the NDI SDK headers (v6.4).
//! Only the parts we use. Layouts must match `Processing.NDI.structs.h`,
//! `Processing.NDI.Find.h`, `Processing.NDI.Recv.h` and `Processing.NDI.Send.h`.
//!
//! Those headers, and so the declarations taken from them here, are under
//! the MIT licence (it applies to the headers only, not to the NDI SDK as a
//! whole):
//!
//! Copyright (C) 2023-2026 Vizrt NDI AB. All rights reserved.
//!
//! Permission is hereby granted, free of charge, to any person obtaining a
//! copy of this software and associated documentation files (the
//! "Software"), to deal in the Software without restriction, including
//! without limitation the rights to use, copy, modify, merge, publish,
//! distribute, sublicense, and/or sell copies of the Software, and to permit
//! persons to whom the Software is furnished to do so, subject to the
//! following conditions:
//!
//! The above copyright notice and this permission notice shall be included
//! in all copies or substantial portions of the Software.
//!
//! THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
//! OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
//! MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN
//! NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM,
//! DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//! OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
//! USE OR OTHER DEALINGS IN THE SOFTWARE.

#![allow(non_camel_case_types, dead_code)]

use std::os::raw::{c_char, c_float, c_int, c_void};

pub type find_instance_t = *mut c_void;
pub type recv_instance_t = *mut c_void;
pub type send_instance_t = *mut c_void;

pub const fn fourcc(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

pub const FOURCC_UYVY: u32 = fourcc(b'U', b'Y', b'V', b'Y');
pub const FOURCC_UYVA: u32 = fourcc(b'U', b'Y', b'V', b'A');
pub const FOURCC_BGRA: u32 = fourcc(b'B', b'G', b'R', b'A');
pub const FOURCC_BGRX: u32 = fourcc(b'B', b'G', b'R', b'X');

pub const FRAME_TYPE_NONE: c_int = 0;
pub const FRAME_TYPE_VIDEO: c_int = 1;
pub const FRAME_TYPE_ERROR: c_int = 4;
pub const FRAME_TYPE_STATUS_CHANGE: c_int = 100;
pub const FRAME_TYPE_SOURCE_CHANGE: c_int = 101;

pub const FRAME_FORMAT_PROGRESSIVE: c_int = 1;

pub const RECV_BANDWIDTH_VIDEO_ONLY_HIGHEST: c_int = 101;
pub const RECV_COLOR_FORMAT_UYVY_BGRA: c_int = 1;

pub const SEND_TIMECODE_SYNTHESIZE: i64 = i64::MAX;
pub const RECV_TIMESTAMP_UNDEFINED: i64 = i64::MAX;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct source_t {
    pub p_ndi_name: *const c_char,
    /// Union with the deprecated `p_ip_address`; same layout.
    pub p_url_address: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct video_frame_v2_t {
    pub xres: c_int,
    pub yres: c_int,
    pub fourcc: u32,
    pub frame_rate_n: c_int,
    pub frame_rate_d: c_int,
    pub picture_aspect_ratio: c_float,
    pub frame_format_type: c_int,
    pub timecode: i64,
    pub p_data: *mut u8,
    /// Union with `data_size_in_bytes` (compressed formats only).
    pub line_stride_in_bytes: c_int,
    pub p_metadata: *const c_char,
    pub timestamp: i64,
}

impl video_frame_v2_t {
    pub fn zeroed() -> Self {
        // SAFETY: all-zero is a valid value for this plain C struct.
        unsafe { std::mem::zeroed() }
    }
}

#[repr(C)]
pub struct find_create_t {
    pub show_local_sources: bool,
    pub p_groups: *const c_char,
    pub p_extra_ips: *const c_char,
}

#[repr(C)]
pub struct recv_create_v3_t {
    pub source_to_connect_to: source_t,
    pub color_format: c_int,
    pub bandwidth: c_int,
    pub allow_video_fields: bool,
    pub p_ndi_recv_name: *const c_char,
}

#[repr(C)]
#[derive(Default)]
pub struct recv_performance_t {
    pub video_frames: i64,
    pub audio_frames: i64,
    pub metadata_frames: i64,
}

#[repr(C)]
pub struct send_create_t {
    pub p_ndi_name: *const c_char,
    pub p_groups: *const c_char,
    pub clock_video: bool,
    pub clock_audio: bool,
}

/// Function table resolved from the runtime library.
pub struct Api {
    pub initialize: unsafe extern "C" fn() -> bool,
    pub destroy: unsafe extern "C" fn(),
    pub version: unsafe extern "C" fn() -> *const c_char,

    pub find_create_v2: unsafe extern "C" fn(*const find_create_t) -> find_instance_t,
    pub find_destroy: unsafe extern "C" fn(find_instance_t),
    pub find_get_current_sources: unsafe extern "C" fn(find_instance_t, *mut u32) -> *const source_t,
    pub find_wait_for_sources: unsafe extern "C" fn(find_instance_t, u32) -> bool,

    pub recv_create_v3: unsafe extern "C" fn(*const recv_create_v3_t) -> recv_instance_t,
    pub recv_destroy: unsafe extern "C" fn(recv_instance_t),
    pub recv_capture_v3: unsafe extern "C" fn(
        recv_instance_t,
        *mut video_frame_v2_t,
        *mut c_void,
        *mut c_void,
        u32,
    ) -> c_int,
    pub recv_free_video_v2: unsafe extern "C" fn(recv_instance_t, *const video_frame_v2_t),
    pub recv_get_no_connections: unsafe extern "C" fn(recv_instance_t) -> c_int,
    pub recv_get_performance:
        unsafe extern "C" fn(recv_instance_t, *mut recv_performance_t, *mut recv_performance_t),

    pub send_create: unsafe extern "C" fn(*const send_create_t) -> send_instance_t,
    pub send_destroy: unsafe extern "C" fn(send_instance_t),
    pub send_send_video_v2: unsafe extern "C" fn(send_instance_t, *const video_frame_v2_t),
    pub send_get_no_connections: unsafe extern "C" fn(send_instance_t, u32) -> c_int,
}

impl Api {
    /// Resolve every symbol from `lib`.
    ///
    /// # Safety
    /// `lib` must be a genuine NDI 6 runtime, so the signatures above are correct.
    pub unsafe fn load(lib: &libloading::Library) -> Result<Self, libloading::Error> {
        macro_rules! sym {
            ($name:literal) => {
                *unsafe { lib.get(concat!($name, "\0").as_bytes())? }
            };
        }
        Ok(Api {
            initialize: sym!("NDIlib_initialize"),
            destroy: sym!("NDIlib_destroy"),
            version: sym!("NDIlib_version"),
            find_create_v2: sym!("NDIlib_find_create_v2"),
            find_destroy: sym!("NDIlib_find_destroy"),
            find_get_current_sources: sym!("NDIlib_find_get_current_sources"),
            find_wait_for_sources: sym!("NDIlib_find_wait_for_sources"),
            recv_create_v3: sym!("NDIlib_recv_create_v3"),
            recv_destroy: sym!("NDIlib_recv_destroy"),
            recv_capture_v3: sym!("NDIlib_recv_capture_v3"),
            recv_free_video_v2: sym!("NDIlib_recv_free_video_v2"),
            recv_get_no_connections: sym!("NDIlib_recv_get_no_connections"),
            recv_get_performance: sym!("NDIlib_recv_get_performance"),
            send_create: sym!("NDIlib_send_create"),
            send_destroy: sym!("NDIlib_send_destroy"),
            send_send_video_v2: sym!("NDIlib_send_send_video_v2"),
            send_get_no_connections: sym!("NDIlib_send_get_no_connections"),
        })
    }
}

#[cfg(test)]
mod layout {
    use super::*;
    use std::mem::{offset_of, size_of};

    // Expected values for 64-bit targets (macOS arm64/x64, Windows x64).
    #[test]
    fn struct_layouts_match_c() {
        assert_eq!(size_of::<source_t>(), 16);
        assert_eq!(offset_of!(video_frame_v2_t, timecode), 32);
        assert_eq!(offset_of!(video_frame_v2_t, p_data), 40);
        assert_eq!(offset_of!(video_frame_v2_t, line_stride_in_bytes), 48);
        assert_eq!(offset_of!(video_frame_v2_t, p_metadata), 56);
        assert_eq!(offset_of!(video_frame_v2_t, timestamp), 64);
        assert_eq!(size_of::<video_frame_v2_t>(), 72);
        assert_eq!(offset_of!(recv_create_v3_t, color_format), 16);
        assert_eq!(offset_of!(recv_create_v3_t, allow_video_fields), 24);
        assert_eq!(offset_of!(recv_create_v3_t, p_ndi_recv_name), 32);
        assert_eq!(size_of::<send_create_t>(), 24);
        assert_eq!(size_of::<find_create_t>(), 24);
    }
}
