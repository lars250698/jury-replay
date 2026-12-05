use std::time::Instant;

use codec::{Encoder, Subsampling, UyvyFrame};

use super::*;

const MS: i64 = 1000;
const T0: i64 = 1_000_000_000; // arbitrary start on the shared clock

fn jpeg() -> Vec<u8> {
    let (w, h) = (64, 32);
    let uyvy: Vec<u8> = (0..w * h * 2).map(|i| (i * 7 % 200 + 16) as u8).collect();
    let mut out = Vec::new();
    Encoder::new(80, Subsampling::S420)
        .unwrap()
        .encode_uyvy(&UyvyFrame { width: w, height: h, stride: w * 2, data: &uyvy }, &mut out)
        .unwrap();
    out
}

fn live_frame(pts_us: i64) -> Arc<LiveFrame> {
    let (w, h) = (64, 32);
    Arc::new(LiveFrame { pts_us, width: w, height: h, uyvy: vec![128; w * h * 2], fps: 30.0, sender_ts: None })
}

/// A ring with frames every `period` from `start` to `end` (exclusive).
fn ring(start: i64, period: i64, end: i64) -> Arc<Ring> {
    let r = Arc::new(Ring::with_capacity(Duration::from_secs(600), 64 << 20));
    let j = jpeg();
    let mut t = start;
    while t < end {
        r.push(t, 64, 32, None, &j).unwrap();
        t += period;
    }
    r
}

fn input(ring: Arc<Ring>) -> EngineInput {
    EngineInput { ring, live: Arc::new(Mutex::new(None)) }
}

fn engine(inputs: Vec<EngineInput>) -> Engine {
    Engine::new(inputs, EngineConfig::default(), Arc::new(|| {}))
}

/// Tick at `now` until `cond` holds (workers run on their own threads).
fn wait(e: &mut Engine, now: i64, what: &str, cond: impl Fn(&View) -> bool) -> View {
    let t = Instant::now();
    loop {
        let v = e.tick_at(now);
        if cond(&v) {
            return v;
        }
        assert!(t.elapsed() < Duration::from_secs(3), "timed out waiting for: {what}\n{v:#?}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn rings_of(e: &Engine) -> Vec<Arc<Ring>> {
    e.tiles.iter().map(|t| t.input.ring.clone()).collect()
}

/// Every tile shows exactly the newest frame of its ring at or before `pos`.
fn in_sync(rings: &[Arc<Ring>], v: &View, pos: i64) -> bool {
    rings.iter().zip(&v.tiles).all(|(r, p)| {
        let want = r.meta_at(pos).map(|m| m.seq);
        p.as_ref().map(|p| p.seq) == Some(want).filter(|w| w.is_some()) || (want.is_none() && p.is_none())
    })
}

#[test]
fn every_angle_shows_the_same_moment_at_mixed_frame_rates() {
    // 25, 50 and 60 fps (60 fps ≈ 16.667 ms), each starting at a different phase.
    let rings = [ring(T0 + 3 * MS, 40 * MS, T0 + 4000 * MS), ring(T0 + 11 * MS, 20 * MS, T0 + 4000 * MS), ring(T0, 16_667, T0 + 4000 * MS)];
    let mut e = engine(rings.iter().cloned().map(input).collect());
    let mut rng = 0x9E37_79B9_7F4A_7C15u64;
    for _ in 0..60 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        // Not within the first half second: the playhead stays that far inside.
        let pos = T0 + 550 * MS + (rng % 3_400_000) as i64;
        e.act_at(Action::Seek(pos), T0);
        let rs = rings_of(&e);
        let v = wait(&mut e, T0, "all tiles at the playhead", |v| in_sync(&rs, v, pos));
        for (r, p) in rings.iter().zip(&v.tiles) {
            let p = p.as_ref().unwrap();
            assert!(p.pts_us <= pos, "never shows a frame from after the playhead");
            let next = r.step_from(p.pts_us, 1).unwrap();
            assert!(next.pts_us > pos || next.seq == p.seq.unwrap(), "shows the newest frame at or before it");
        }
        // The pictures differ by less than the slowest input's frame interval.
        let pts: Vec<i64> = v.tiles.iter().map(|p| p.as_ref().unwrap().pts_us).collect();
        assert!(pts.iter().max().unwrap() - pts.iter().min().unwrap() < 40 * MS);
    }
}

#[test]
fn pausing_keeps_the_live_frame_on_screen_then_swaps_in_the_recorded_one() {
    // The ring is one frame behind the live slot, as when the encoder hasn't
    // finished the newest frame yet.
    let r = ring(T0, 33 * MS, T0 + 1000 * MS); // last frame at T0 + 990 ms
    let inp = input(r.clone());
    let newest_live = T0 + 1023 * MS;
    *inp.live.lock() = Some(live_frame(newest_live));
    let mut e = engine(vec![inp]);
    let v = wait(&mut e, T0 + 1030 * MS, "live picture", |v| v.tiles[0].is_some());
    let live = v.tiles[0].clone().unwrap();
    assert_eq!((live.seq, live.pts_us), (None, newest_live));

    e.act_at(Action::PlayPause, T0 + 1030 * MS);
    for _ in 0..20 {
        let v = e.tick_at(T0 + 1040 * MS);
        assert_eq!(v.mode, Mode::Paused);
        assert_eq!(v.position, Some(newest_live), "paused on the moment that was on screen");
        assert_eq!(v.tiles[0].as_ref().unwrap().id, live.id, "same picture, no jump back");
        std::thread::sleep(Duration::from_millis(1));
    }
    // The encoder catches up: the recorded version of the same frame replaces it.
    r.push(newest_live, 64, 32, None, &jpeg()).unwrap();
    let v = wait(&mut e, T0 + 1050 * MS, "decoded frame", |v| v.tiles[0].as_ref().unwrap().seq.is_some());
    assert_eq!(v.tiles[0].as_ref().unwrap().pts_us, newest_live);
}

#[test]
fn going_live_shows_the_newest_raw_frame_at_once() {
    let r = ring(T0, 20 * MS, T0 + 2000 * MS);
    let inp = input(r);
    *inp.live.lock() = Some(live_frame(T0 + 2000 * MS));
    let live = inp.live.clone();
    let mut e = engine(vec![inp]);
    e.act_at(Action::Seek(T0 + 500 * MS), T0);
    wait(&mut e, T0, "replay frame", |v| v.tiles[0].as_ref().is_some_and(|p| p.seq.is_some()));

    *live.lock() = Some(live_frame(T0 + 2020 * MS));
    let t = Instant::now();
    e.act_at(Action::Live, T0);
    let v = wait(&mut e, T0, "live frame", |v| {
        let p = v.tiles[0].as_ref().unwrap();
        assert!(p.seq.is_some() || p.pts_us == T0 + 2020 * MS, "never an old live picture");
        p.seq.is_none()
    });
    assert_eq!(v.mode, Mode::Live);
    assert_eq!(v.tiles[0].as_ref().unwrap().pts_us, T0 + 2020 * MS);
    assert!(t.elapsed() < Duration::from_millis(100), "took {:?}", t.elapsed());
    // And it keeps following the live slot.
    *live.lock() = Some(live_frame(T0 + 2040 * MS));
    wait(&mut e, T0, "next live frame", |v| v.tiles[0].as_ref().unwrap().pts_us == T0 + 2040 * MS);
}

#[test]
fn playback_follows_the_clock_and_returns_to_live_at_the_edge() {
    let r = ring(T0, 20 * MS, T0 + 3000 * MS); // newest at T0 + 2980 ms
    let mut e = engine(vec![input(r.clone())]);
    e.act_at(Action::Seek(T0 + 2000 * MS), T0);
    e.act_at(Action::PlayPause, T0);
    for step in 1..=20 {
        let now = T0 + step * 40 * MS;
        let pos = T0 + 2000 * MS + step * 40 * MS;
        let rs = rings_of(&e);
        let v = wait(&mut e, now, "frame during playback", |v| in_sync(&rs, v, pos));
        assert_eq!((v.mode, v.position), (Mode::Playing, Some(pos)));
    }
    // Slow motion: half the speed from here.
    e.act_at(Action::ToggleSlow, T0 + 800 * MS);
    let v = e.tick_at(T0 + 1000 * MS);
    assert_eq!(v.position, Some(T0 + 2900 * MS));
    e.act_at(Action::ToggleSlow, T0 + 1000 * MS);
    let v = e.tick_at(T0 + 1070 * MS);
    assert_eq!(v.mode, Mode::Playing);
    let v = e.tick_at(T0 + 1080 * MS);
    assert_eq!(v.mode, Mode::Live, "reached the newest frame");
}

#[test]
fn back_and_frame_steps() {
    // 25 fps and 50 fps inputs.
    let slow = ring(T0, 40 * MS, T0 + 20_000 * MS);
    let fast = ring(T0 + 5 * MS, 20 * MS, T0 + 20_000 * MS);
    let a = input(slow.clone());
    *a.live.lock() = Some(live_frame(T0 + 19_960 * MS));
    let mut e = engine(vec![a, input(fast)]);
    wait(&mut e, T0 + 20_000 * MS, "live", |v| v.tiles[0].is_some());

    e.act_at(Action::Back, T0 + 20_000 * MS);
    let v = e.tick_at(T0 + 20_000 * MS);
    assert_eq!((v.mode, v.position), (Mode::Paused, Some(T0 + 14_960 * MS)), "5 s before the live picture");

    // Without focus, a step is one frame of the fastest input (50 fps).
    e.act_at(Action::Step(1), T0);
    assert_eq!(e.tick_at(T0).position, Some(T0 + 14_965 * MS));
    e.act_at(Action::Step(1), T0);
    assert_eq!(e.tick_at(T0).position, Some(T0 + 14_985 * MS));
    e.act_at(Action::Step(-2), T0);
    assert_eq!(e.tick_at(T0).position, Some(T0 + 14_945 * MS));
    // Focused on the 25 fps camera, a step is one of its frames.
    e.set_focus(Some(0));
    e.act_at(Action::Step(1), T0);
    assert_eq!(e.tick_at(T0).position, Some(T0 + 14_960 * MS));
    e.act_at(Action::Step(1), T0);
    assert_eq!(e.tick_at(T0).position, Some(T0 + 15_000 * MS));
    // Each camera decodes on its own worker, so wait for both pictures (the
    // other camera has no live picture to fall back on).
    let v = wait(&mut e, T0, "full-size frame on the focused camera, a picture on the other", |v| {
        v.tiles[0].as_ref().is_some_and(|p| p.scale == Scale::Full && p.seq.is_some())
            && v.tiles[1].as_ref().is_some_and(|p| p.seq.is_some())
    });
    assert_eq!(v.tiles[1].as_ref().unwrap().scale, Scale::Half);
}

#[test]
fn frame_steps_stay_on_one_of_several_cameras_at_the_same_rate() {
    // Two 30 fps cameras whose frames fall 10 ms apart; the second measures a
    // touch faster. Steps follow the first: whole frames, no 10 ms hops.
    let a = ring(T0, 33_333, T0 + 20_000 * MS);
    let b = ring(T0 + 10 * MS, 33_300, T0 + 20_000 * MS);
    let mut e = engine(vec![input(a), input(b)]);
    e.act_at(Action::Seek(T0 + 300 * 33_333), T0); // on one of the first camera's frames
    let mut pos = e.tick_at(T0).position.expect("a position");
    for n in [1, 1, -1, -1, -1] {
        e.act_at(Action::Step(n), T0);
        let next = e.tick_at(T0).position.expect("a position");
        assert!(((next - pos).abs() - 33_333).abs() <= 1, "a step of {n} moved {} µs", next - pos);
        pos = next;
    }
}

#[test]
fn scrubbing_ends_on_the_last_requested_frame() {
    let r = ring(T0, 20 * MS, T0 + 30_000 * MS);
    let mut e = engine(vec![input(r)]);
    let mut pos = T0;
    for k in 0..500 {
        pos = T0 + k * 57 * MS;
        e.act_at(Action::Seek(pos), T0);
        e.tick_at(T0);
    }
    let t = Instant::now();
    let rs = rings_of(&e);
    wait(&mut e, T0, "last scrub position", |v| in_sync(&rs, v, pos));
    assert!(t.elapsed() < Duration::from_millis(200), "took {:?}", t.elapsed());
}

#[test]
fn inputs_without_footage_show_nothing_but_others_work() {
    let early = ring(T0, 20 * MS, T0 + 10_000 * MS);
    let late = ring(T0 + 6000 * MS, 20 * MS, T0 + 10_000 * MS);
    let mut e = engine(vec![input(early), input(late)]);
    e.act_at(Action::Seek(T0 + 1000 * MS), T0);
    let v = wait(&mut e, T0, "early input", |v| v.tiles[0].is_some());
    assert!(v.tiles[1].is_none());
    e.act_at(Action::Seek(T0 + 7000 * MS), T0);
    let rs = rings_of(&e);
    wait(&mut e, T0, "both", |v| in_sync(&rs, v, T0 + 7000 * MS) && v.tiles[1].is_some());
}

#[test]
fn oldest_moment_has_a_frame_on_every_camera_that_started_together() {
    // Cameras that started a few ms apart, plus one connected 6 s later.
    let rings = [ring(T0, 20 * MS, T0 + 9000 * MS), ring(T0 + 7 * MS, 20 * MS, T0 + 9000 * MS), ring(T0 + 12 * MS, 20 * MS, T0 + 9000 * MS), ring(T0 + 6000 * MS, 20 * MS, T0 + 9000 * MS)];
    let mut e = engine(rings.iter().cloned().map(input).collect());
    assert_eq!(e.bounds().oldest, Some(T0 + 12 * MS));
    e.act_at(Action::Seek(T0), T0);
    let v = wait(&mut e, T0, "first three cameras", |v| v.tiles[..3].iter().all(|p| p.is_some()));
    assert!(v.tiles[3].is_none(), "the late camera has nothing yet, and doesn't hold the others back");
}

fn jpeg_sized(w: usize, h: usize) -> Vec<u8> {
    let uyvy: Vec<u8> = (0..w * h * 2).map(|i| (i * 7 % 200 + 16) as u8).collect();
    let mut out = Vec::new();
    Encoder::new(80, Subsampling::S420)
        .unwrap()
        .encode_uyvy(&UyvyFrame { width: w, height: h, stride: w * 2, data: &uyvy }, &mut out)
        .unwrap();
    out
}

#[test]
fn resolution_change_mid_stream_plays_back_and_goes_live() {
    // 2 s at 64×32, then the source switches to 128×64 (vMix output changed).
    let r = Arc::new(Ring::with_capacity(Duration::from_secs(600), 64 << 20));
    let (small, big) = (jpeg_sized(64, 32), jpeg_sized(128, 64));
    let mut t = T0;
    while t < T0 + 4000 * MS {
        let (w, h, j) = if t < T0 + 2000 * MS { (64, 32, &small) } else { (128, 64, &big) };
        r.push(t, w, h, None, j).unwrap();
        t += 40 * MS;
    }
    let inp = input(r);
    let live = inp.live.clone();
    let mut e = engine(vec![inp]);
    let now = T0 + 4000 * MS;
    let width = |v: &View| v.tiles[0].as_ref().map(|p| (p.image.width, p.pts_us));
    // Before the switch, after it, and back again.
    for (pos, small_side) in [(T0 + 1000 * MS, true), (T0 + 3000 * MS, false), (T0 + 1960 * MS, true), (T0 + 2000 * MS, false)] {
        e.act_at(Action::Seek(pos), now);
        let v = wait(&mut e, now, "picture at the seek position", |v| width(v).is_some_and(|(_, p)| p == pos));
        let (w, _) = width(&v).unwrap();
        let full = if small_side { 64 } else { 128 };
        assert!(w == full || w == full / 2, "at {pos}: width {w}, expected {full} (or half)");
    }
    // Live follows a size change of the raw frames too.
    e.act_at(Action::Live, now);
    for (i, (w, h)) in [(64usize, 32usize), (128, 64)].into_iter().enumerate() {
        let pts = now + (i as i64 + 1) * 40 * MS;
        *live.lock() = Some(Arc::new(LiveFrame { pts_us: pts, width: w, height: h, uyvy: vec![128; w * h * 2], fps: 25.0, sender_ts: None }));
        let v = wait(&mut e, pts, "live picture of the new size", |v| v.tiles[0].as_ref().is_some_and(|p| p.pts_us == pts));
        let got = v.tiles[0].as_ref().unwrap().image.width;
        assert!(got == w || got == w / 2, "live width {got} for a {w} wide frame");
    }
}

#[test]
fn sync_offset_delays_a_camera_live_and_in_replay() {
    // Two cameras with identical timing; camera 2 is delayed by 500 ms.
    let (a, b) = (ring(T0, 20 * MS, T0 + 4000 * MS), ring(T0, 20 * MS, T0 + 4000 * MS));
    let (ia, ib) = (input(a.clone()), input(b.clone()));
    let newest_live = T0 + 3990 * MS;
    *ia.live.lock() = Some(live_frame(newest_live));
    *ib.live.lock() = Some(live_frame(newest_live));
    let mut e = engine(vec![ia, ib]);
    e.set_delays(&[Duration::ZERO, Duration::from_millis(500)]);
    let now = T0 + 4000 * MS;

    // Live: camera 1 shows its live picture, camera 2 the frame from 500 ms ago.
    let want = b.meta_at(now - 500 * MS).unwrap().seq;
    let v = wait(&mut e, now, "delayed live picture", |v| {
        v.tiles[0].as_ref().is_some_and(|p| p.seq.is_none()) && v.tiles[1].as_ref().is_some_and(|p| p.seq == Some(want))
    });
    assert_eq!(v.mode, Mode::Live);
    assert_eq!(v.tiles[0].as_ref().unwrap().pts_us, newest_live);

    // Replay: at any moment camera 2 shows what it recorded 500 ms earlier.
    let pos = T0 + 2000 * MS;
    e.act_at(Action::Seek(pos), now);
    let (wa, wb) = (a.meta_at(pos).unwrap().seq, b.meta_at(pos - 500 * MS).unwrap().seq);
    wait(&mut e, now, "both cameras at the playhead", |v| {
        v.tiles[0].as_ref().is_some_and(|p| p.seq == Some(wa)) && v.tiles[1].as_ref().is_some_and(|p| p.seq == Some(wb))
    });

    // The oldest moment leaves room for the delay; changing it applies at once.
    assert_eq!(e.bounds().oldest, Some(T0 + 500 * MS));
    e.set_delays(&[]);
    assert_eq!(e.bounds().oldest, Some(T0));
    wait(&mut e, now, "no delay any more", |v| v.tiles[1].as_ref().is_some_and(|p| p.seq == Some(wa)));
}

/// A ring with a real time window, frames every `period` from `start` to `end`.
fn windowed_ring(window_s: u64, start: i64, period: i64, end: i64) -> Arc<Ring> {
    let r = Arc::new(Ring::with_capacity(Duration::from_secs(window_s), 64 << 20));
    push_frames(&r, start, period, end);
    r
}

fn push_frames(r: &Ring, start: i64, period: i64, end: i64) {
    let j = jpeg();
    let mut t = start;
    while t < end {
        r.push(t, 64, 32, None, &j).unwrap();
        t += period;
    }
}

#[test]
fn a_camera_that_stops_sending_does_not_freeze_or_hold_back_the_others() {
    // 10 s buffer. Camera 1 sends all along; camera 2 stopped at T0 + 5 s and
    // its footage stays (no new frame evicts it).
    let s = 1000 * MS;
    let live = windowed_ring(10, T0, 40 * MS, T0 + 30 * s);
    let stopped = windowed_ring(10, T0, 40 * MS, T0 + 5 * s);
    let mut e = engine(vec![input(live.clone()), input(stopped.clone())]);
    let now = T0 + 30 * s;

    // The oldest moment follows the camera that still sends.
    assert_eq!(e.bounds().oldest, live.oldest().map(|m| m.pts_us));

    // In replay the stopped camera shows nothing, not its last picture.
    e.act_at(Action::Seek(T0 + 25 * s), now);
    let v = wait(&mut e, now, "camera 1's frame", |v| v.tiles[0].is_some());
    assert!(v.tiles[1].is_none(), "camera 2 had no signal at that moment: {:?}", v.tiles[1]);

    // While a camera's own footage lasts, it is shown as before.
    let mut e2 = engine(vec![input(live.clone()), input(windowed_ring(600, T0 + 20 * s, 40 * MS, T0 + 30 * s))]);
    e2.act_at(Action::Seek(T0 + 25 * s), now);
    wait(&mut e2, now, "both cameras", |v| v.tiles.iter().all(|t| t.is_some()));

    // Frame steps on the enlarged, stopped camera never go backwards.
    e.set_focus(Some(1));
    let before = e.tick_at(now).position.unwrap();
    e.act_at(Action::Step(1), now);
    let after = e.tick_at(now).position.unwrap();
    assert!(after >= before, "Step(1) moved back from {before} to {after}");

    // Paused longer than the buffer holds: back to live, as with all cameras sending.
    push_frames(&live, T0 + 30 * s, 40 * MS, T0 + 40 * s);
    let v = e.tick_at(T0 + 40 * s);
    assert_eq!(v.mode, Mode::Live, "the paused moment aged out of camera 1's footage");
}

#[test]
fn with_live_at_oldest_off_playback_goes_on_past_a_stopped_camera() {
    let s = 1000 * MS;
    let live = windowed_ring(10, T0, 40 * MS, T0 + 30 * s);
    let stopped = windowed_ring(10, T0, 40 * MS, T0 + 5 * s);
    let cfg = EngineConfig { playhead: PlayheadConfig { live_at_oldest: false, ..Default::default() }, ..Default::default() };
    let mut e = Engine::new(vec![input(live.clone()), input(stopped)], cfg, Arc::new(|| {}));
    e.act_at(Action::Seek(T0 + 21 * s), T0 + 30 * s);
    push_frames(&live, T0 + 30 * s, 40 * MS, T0 + 40 * s);
    let v = e.tick_at(T0 + 40 * s);
    assert_eq!(v.mode, Mode::Playing, "plays on from the oldest footage");
    assert!(v.position.unwrap() >= live.oldest().unwrap().pts_us);
}

#[test]
fn enlarging_a_camera_paused_on_an_unstored_frame_shows_it_sharp() {
    // The live frame on screen at the pause never made it into the ring.
    let r = ring(T0, 33 * MS, T0 + 1000 * MS);
    let inp = input(r.clone());
    *inp.live.lock() = Some(live_frame(T0 + 1023 * MS));
    let mut e = engine(vec![inp]);
    let v = wait(&mut e, T0 + 1030 * MS, "live picture", |v| v.tiles[0].is_some());
    assert_eq!(v.tiles[0].as_ref().unwrap().scale, Scale::Half);
    e.act_at(Action::PlayPause, T0 + 1030 * MS);
    e.set_focus(Some(0));
    let v = wait(&mut e, T0 + 1040 * MS, "a full-size picture", |v| v.tiles[0].as_ref().is_some_and(|p| p.scale == Scale::Full));
    assert!(v.tiles[0].as_ref().unwrap().seq.is_some(), "the stored frame just before");
}
