//! The static FFmpeg from vcpkg (Windows installers, `static` feature) uses
//! Windows libraries that ffmpeg-sys-next doesn't link: Schannel TLS
//! (crypt32, ncrypt), OpenSSL for SRT (advapi32, crypt32) and the Media
//! Foundation encoders (mfuuid, strmiids). Without them only linking fails,
//! so `cargo check`/clippy pass and tests/builds don't.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let static_ffmpeg = std::env::var_os("CARGO_FEATURE_STATIC").is_some();
    if windows && static_ffmpeg {
        for lib in ["crypt32", "ncrypt", "advapi32", "mfuuid", "strmiids"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
