//! Real network sources, started by the tests on this computer: an SRT
//! stream (both ways round: the app calling a sender like vMix, and a
//! sender calling the app like a phone) and an NDI sender.
//!
//! The SRT sender pushes a 4 s H.264 clip (`tests/fixtures`) in a loop.
//! NDI needs the NDI runtime: without it the NDI test passes with a note,
//! unless `E2E_REQUIRE_NDI` is set (CI sets it where NDI is installed).

use std::time::Duration;

use eframe::egui::Key;
use playback::Mode;
use stream::test_sender::Sender;

use super::{App, Launch, assert_pictures};

/// 4 s of 960×540 H.264 at 30 fps, MPEG-TS.
const CLIP: &[u8] = include_bytes!("../../tests/fixtures/h264-960x540-30fps.ts");
const CLIP_SECONDS: f64 = 4.0;

/// A UDP port nothing uses right now (SRT runs over UDP).
fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0").and_then(|s| s.local_addr()).expect("a free port").port()
}

/// The app with one camera slot set to `source`.
fn app_with(source: String) -> App {
    let mut l = Launch::cameras(0);
    l.config.inputs[0].source = source;
    l.config.inputs[0].label = "Stream".into();
    l.start()
}

/// The stream arrived as sent: its size, a picture, and replay works on it.
fn check_stream(app: &mut App, name: &str) {
    app.wait_for_pictures();
    app.wait_for("the stream's size", Duration::from_secs(5), |a| a.health.inputs.first().and_then(|h| h.size) == Some((960, 540)));
    assert_pictures(app, name);
    app.wait_for_footage(Duration::from_secs(3));
    app.press(Key::Space);
    app.press(Key::ArrowLeft);
    assert_eq!(app.mode(), Mode::Paused);
    assert!(app.behind() > Duration::from_secs(1), "couldn't go back in the stream's footage");
    app.press(Key::Enter);
}

#[test]
fn srt_from_a_sender_the_app_calls() {
    // Like vMix: the sender waits, the app calls it.
    let port = free_port();
    let _sender = Sender::start(&format!("srt://127.0.0.1:{port}?mode=listener"), CLIP.to_vec(), CLIP_SECONDS);
    let mut app = app_with(format!("srt://127.0.0.1:{port}"));
    check_stream(&mut app, "srt-caller");
}

#[test]
fn srt_from_a_sender_that_calls_the_app() {
    // Like a phone with Larix: the app waits, the sender calls it.
    let port = free_port();
    let mut app = app_with(stream::listener_url(port));
    let _sender = Sender::start(&format!("srt://127.0.0.1:{port}"), CLIP.to_vec(), CLIP_SECONDS);
    check_stream(&mut app, "srt-listener");
}

#[test]
fn a_stream_that_stops_and_comes_back() {
    let port = free_port();
    let url = format!("srt://127.0.0.1:{port}?mode=listener");
    let sender = Sender::start(&url, CLIP.to_vec(), CLIP_SECONDS);
    let mut app = app_with(format!("srt://127.0.0.1:{port}"));
    app.wait_for_pictures();
    sender.stop().expect("the sender ran");
    app.wait_for("no signal after the sender stopped", Duration::from_secs(10), |a| {
        !a.pipeline.recorder.inputs[0].stats.has_signal(crate::diag::NO_SIGNAL_AFTER)
    });
    app.render("srt-no-signal");
    // The sender starts again: the app reconnects by itself.
    let _again = Sender::start(&url, CLIP.to_vec(), CLIP_SECONDS);
    app.wait_for("the picture back after the sender restarted", Duration::from_secs(20), |a| {
        a.pipeline.recorder.inputs[0].stats.has_signal(Duration::from_secs(1))
    });
    assert!(app.state().health.inputs[0].signal_losses >= 1, "the loss wasn't counted");
}

#[test]
fn ndi_from_a_sender_on_this_computer() {
    let ndi = match ndi::Ndi::load() {
        Ok(n) => n,
        Err(e) => {
            assert!(std::env::var_os("E2E_REQUIRE_NDI").is_none(), "NDI is required here but couldn't be loaded: {e}");
            eprintln!("NDI isn't installed, skipping: {e}");
            return;
        }
    };
    let name = format!("jury-replay-e2e-{}", std::process::id());
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sender = {
        let (ndi, name, stop) = (ndi.clone(), name.clone(), stop.clone());
        std::thread::spawn(move || {
            let (w, h) = (640usize, 360usize);
            let mut tx = ndi::Sender::new(&ndi, &name, true).expect("an NDI sender");
            let mut frame = vec![0u8; w * 2 * h];
            let mut n = 0usize;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                // A moving gradient: U Y V Y.
                for (i, px) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let x = (i * 2) % w;
                    let y = (i * 2) / w;
                    px.copy_from_slice(&[128, ((x + y + n * 4) % 220 + 16) as u8, 128, ((x + y + 1 + n * 4) % 220 + 16) as u8]);
                }
                tx.send_uyvy(w, h, w * 2, &frame, (30, 1), None);
                n += 1;
            }
        })
    };
    let full = ndi::discover(&ndi, &name, 1, Duration::from_secs(10)).expect("NDI discovery").into_iter().next().expect("the test sender on the network");
    let mut l = Launch::cameras(0);
    l.config.inputs[0].source = full;
    l.ndi = Some(ndi);
    let mut app = l.start();
    app.wait_for_pictures();
    app.wait_for("the sender's size", Duration::from_secs(5), |a| a.health.inputs.first().and_then(|h| h.size) == Some((640, 360)));
    assert_pictures(&mut app, "ndi");
    drop(app);
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sender.join().expect("the NDI sender");
}
