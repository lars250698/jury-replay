//! The jury screen: buttons, keys, wheel, timeline, enlarging, and how it
//! looks.

use std::time::Duration;

use eframe::egui::{Key, Rect, pos2};
use playback::Mode;

use super::{App, Launch, assert_pictures, color_at, now_us};
use crate::i18n::{self, Lang};
use crate::jury::REPLAY_AMBER;

/// Test cameras with a 1 s jump, so a few seconds of recording are enough.
fn short_jumps(cameras: usize) -> App {
    let mut l = Launch::cameras(cameras);
    l.config.controls.back_seconds = 1.0;
    let mut app = l.start();
    app.wait_for_pictures();
    app.wait_for_footage(Duration::from_secs(4));
    app
}

/// 1 s on the shared clock, µs.
const SECOND: i64 = 1_000_000;

/// Playback position on the shared clock, µs.
fn position(app: &mut App) -> i64 {
    app.view().position.expect("a position away from live")
}

#[test]
fn shows_all_cameras_live() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    assert_eq!(app.mode(), Mode::Live);
    assert_pictures(&mut app, "all-cameras-live");
    // Nothing is ahead of live.
    assert!(!app.is_enabled("Forward 5 s"));
    assert!(app.is_enabled("Back 5 s"));
}

#[test]
fn pause_back_play_and_live_with_the_buttons() {
    let mut app = short_jumps(4);
    app.click("Pause");
    assert_eq!(app.mode(), Mode::Paused);
    // Positions, not the distance to live: live moves on meanwhile.
    let p0 = position(&mut app);
    app.click("Back 1 s");
    app.click("Back 1 s");
    assert_eq!(app.mode(), Mode::Paused);
    assert_eq!(position(&mut app), p0 - 2 * SECOND, "two jumps back");
    app.click("Forward 1 s");
    assert_eq!(position(&mut app), p0 - SECOND, "a jump forward");
    app.click("Play");
    assert_eq!(app.mode(), Mode::Playing);
    assert_pictures(&mut app, "playing");
    app.click("Live");
    assert_eq!(app.mode(), Mode::Live);
}

#[test]
fn the_keys_do_the_same() {
    let mut app = short_jumps(4);
    app.press(Key::Space);
    assert_eq!(app.mode(), Mode::Paused);
    let p0 = position(&mut app);
    app.press(Key::ArrowLeft);
    app.press(Key::J);
    assert_eq!(position(&mut app), p0 - 2 * SECOND, "← and J");
    app.press(Key::ArrowRight);
    assert_eq!(position(&mut app), p0 - SECOND, "→");
    app.press(Key::Space);
    assert_eq!(app.mode(), Mode::Playing);
    app.press(Key::S);
    assert!(app.view().slow, "S didn't start slow motion");
    app.press(Key::Enter);
    assert_eq!(app.mode(), Mode::Live);
}

#[test]
fn slow_motion_plays_at_half_speed() {
    let mut app = short_jumps(4);
    app.click("Pause");
    app.click("Back 1 s");
    app.click("Back 1 s");
    // Paused, slow motion waits for Play.
    app.click("Slow motion 0.5×");
    assert_eq!(app.mode(), Mode::Paused);
    app.click("Play");
    let v = app.view();
    assert_eq!(v.mode, Mode::Playing);
    assert!(v.slow);
    // Against the time that really passed: a busy computer may take
    // longer than asked for between the two readings.
    let (t0, p0) = (now_us(), position(&mut app));
    app.wait(Duration::from_secs(2));
    let (t1, p1) = (now_us(), position(&mut app));
    let rate = (p1 - p0) as f64 / (t1 - t0) as f64;
    assert!((0.45..=0.55).contains(&rate), "slow motion ran at {rate:.2}× ({} µs in {} µs)", p1 - p0, t1 - t0);
    // S again: normal speed.
    app.press(Key::S);
    assert!(!app.view().slow);
    assert_eq!(app.mode(), Mode::Playing);
}

/// The moment `n` frames from `pts` in camera 1's recording (negative =
/// back). Frames aren't always 1/30 s apart: on a busy computer the
/// recording drops frames the encoder can't keep up with.
fn frames_from(app: &mut App, pts: i64, n: i64) -> i64 {
    app.state().pipeline.recorder.inputs[0].ring.step_from(pts, n).expect("recorded frames").pts_us
}

#[test]
fn frame_steps_with_the_keys() {
    // One camera: it alone sets what "one frame" is.
    let mut app = short_jumps(1);
    // Back a bit first: at the live edge there's nothing to step forward to.
    app.press(Key::Space);
    app.press(Key::ArrowLeft);
    // The first step lands on a frame; from there each is one recorded frame.
    app.press(Key::Period);
    let p0 = position(&mut app);
    app.press(Key::Period);
    let p1 = position(&mut app);
    assert!(p1 > p0, "a step forward didn't move forward");
    assert_eq!(p1, frames_from(&mut app, p0, 1), "a step forward didn't land on the next frame");
    app.press(Key::Comma);
    app.press(Key::Comma);
    let p2 = position(&mut app);
    assert_eq!(p2, frames_from(&mut app, p1, -2), "two steps back didn't land two frames back");
    assert_eq!(app.mode(), Mode::Paused);
}

#[test]
fn the_wheel_steps_frames() {
    let mut app = short_jumps(1);
    // Wheel up, away from you: back in time, which pauses.
    app.wheel(-1.0);
    assert_eq!(app.mode(), Mode::Paused);
    assert!(app.behind() < Duration::from_millis(500), "one notch went {:?} back", app.behind());
    let start = position(&mut app);
    app.wheel(-3.0);
    let p0 = position(&mut app);
    assert_eq!(p0, frames_from(&mut app, start, -3), "three notches back didn't land three frames back");
    app.wheel(2.0);
    let p1 = position(&mut app);
    assert_eq!(p1, frames_from(&mut app, p0, 2), "two notches forward didn't land two frames on");
}

#[test]
fn the_timeline_jumps_to_where_it_is_clicked() {
    let mut app = short_jumps(4);
    let r = app.rect_of(i18n::tr("Timeline"));
    // The track spans the buffer length (60 s), inset by 8 points.
    let (x0, x1) = (r.left() + 8.0, r.right() - 8.0);
    let x = x1 - (x1 - x0) * 2.0 / 60.0;
    // 2 s before the moment of the click, which lies between these two.
    app.step();
    let before = now_us();
    app.click_at(pos2(x, r.top() + 15.0));
    let after = now_us();
    assert_eq!(app.mode(), Mode::Paused);
    let p = position(&mut app);
    // A point on the track is about 30 ms: a little leeway either side.
    assert!((before - 2 * SECOND - 300_000..=after - 2 * SECOND + 300_000).contains(&p), "clicked 2 s back, got {} ms before the click", (before - p) / 1000);
}

#[test]
fn enlarge_a_camera_by_click_and_by_key() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    let name = app.camera(1);
    let small = app.rect_of(&name);
    app.click(&name);
    assert_eq!(app.state().enlarged, Some(1));
    app.wait(Duration::from_millis(600)); // the zoom
    let big = app.rect_of(&name);
    assert!(big.area() > small.area() * 3.0, "enlarged {small:?} -> {big:?}");
    app.render("enlarged");
    // A click on the enlarged camera goes back.
    app.click(&name);
    assert_eq!(app.state().enlarged, None);
    for (key, cam) in [(Key::Num1, 0), (Key::Num3, 2), (Key::Num4, 3), (Key::Num2, 1)] {
        app.press(key);
        assert_eq!(app.state().enlarged, Some(cam), "{key:?}");
    }
    app.press(Key::Escape);
    assert_eq!(app.state().enlarged, None);
    app.press(Key::Num3);
    app.press(Key::Num0);
    assert_eq!(app.state().enlarged, None);
}

#[test]
fn replay_shows_an_amber_frame() {
    let mut app = short_jumps(4);
    let r = app.rect_of(&app.camera(0));
    // The frame runs round all tiles, left of the first one somewhere.
    let amber_left_of_tile = |img: &image::RgbaImage| (1..40).any(|dx| color_at(img, pos2(r.left() - dx as f32, r.center().y), REPLAY_AMBER));
    let live = app.render("live-frame");
    assert!(!amber_left_of_tile(&live), "an amber frame while live");
    app.click("Pause");
    app.wait(Duration::from_millis(400)); // it fades in
    let paused = app.render("replay-frame");
    assert!(amber_left_of_tile(&paused), "no amber frame in replay");
}

#[test]
fn back_to_live_when_idle() {
    let mut l = Launch::cameras(2);
    l.config.controls.idle_live_seconds = 5.0;
    let mut app = l.start();
    app.wait_for_pictures();
    app.click("Pause");
    let paused = std::time::Instant::now();
    app.wait_for("live after 5 s idle", Duration::from_secs(20), |a| a.pipeline.engine.mode() == Mode::Live);
    // Not too early: when it went live, at least the 5 s had passed.
    let idle = paused.elapsed();
    assert!(idle >= Duration::from_millis(4900), "went live after {idle:?} idle");
}

#[test]
fn a_jump_to_the_live_edge_goes_live() {
    let mut app = short_jumps(2);
    app.click("Pause");
    app.click("Back 1 s");
    app.click("Back 1 s");
    app.click("Play");
    assert_eq!(app.mode(), Mode::Playing);
    // Playing at 1× keeps its distance to live; jumps forward reach it.
    app.wait(Duration::from_millis(500));
    for _ in 0..3 {
        if app.mode() != Mode::Live {
            app.press(Key::ArrowRight);
        }
    }
    assert_eq!(app.mode(), Mode::Live, "jumping forward past the newest picture didn't go live");
}

#[test]
fn looks_right_live() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    // Moving pictures and the timeline change all the time; the rest of
    // the screen mustn't.
    let masked = app.moving_parts();
    app.snapshot("jury-live", &masked);
}

/// One app per test: egui_kittest wants a test's snapshots in one place.
fn looks_right_with(n: usize) {
    let mut app = App::start(n);
    app.wait_for_pictures();
    assert_pictures(&mut app, &format!("{n}-cameras"));
    let masked = app.moving_parts();
    app.snapshot(&format!("jury-{n}-cameras"), &masked);
}

#[test]
fn looks_right_with_one_camera() {
    looks_right_with(1);
}

#[test]
fn looks_right_with_two_cameras() {
    looks_right_with(2);
}

#[test]
fn looks_right_without_cameras() {
    let mut app = App::start(0);
    app.wait(Duration::from_millis(300));
    assert!(app.state().pipeline.slots.is_empty());
    let timeline = app.rect_of(i18n::tr("Timeline"));
    app.snapshot("jury-no-cameras", &[timeline]);
}

#[test]
fn says_when_ndi_is_missing() {
    let mut l = Launch::cameras(0);
    l.config.inputs[0].source = "VMIX (Output 1)".into();
    let mut app = l.start();
    app.wait(Duration::from_millis(300));
    assert!(app.state().pipeline.slots.is_empty());
    let timeline = app.rect_of(i18n::tr("Timeline"));
    app.snapshot("jury-ndi-missing", &[timeline]);
}

#[test]
fn speaks_german() {
    let mut l = Launch::cameras(4);
    l.config.display.language = "de".into();
    let mut app = l.start();
    assert_eq!(i18n::lang(), Lang::De);
    app.wait_for_pictures();
    for label in ["Live", "5 s zurück", "5 s vor", "Pause", "Einstellungen", "Zeitleiste", "Kamera 1 Front"] {
        assert!(app.shows(label), "no {label:?} on the German screen");
    }
    app.press(Key::Space);
    app.assert_shows("Abspielen");
    app.press(Key::Enter);
    let masked: Vec<Rect> = app.moving_parts();
    app.snapshot("jury-german", &masked);
}
