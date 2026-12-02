//! jr-play: scripted check of the playback engine on real recordings,
//! without the UI. Records, then runs the jury's actions (pause, back,
//! play, slow, step, enlarge, scrub, live) at display rate and reports how
//! fast each one shows the right frames.
//!
//! Usage: jr-play [SOURCES] [--record 8]
//! SOURCES (default: 4 synthetic 1080p30 cameras):
//!   --ndi "HOST (Name)"     an NDI source by name (repeat, up to 4)
//!   --ndi-auto [FILTER]     the first four NDI sources found
//!   --synthetic N           N synthetic cameras

use std::sync::Arc;
use std::time::{Duration, Instant};

use buffer::Ring;
use playback::{Action, Engine, EngineConfig, EngineInput, Mode, Scale, View};
use recorder::{InputConfig, Recorder, RecorderConfig, SourceKind};

const TICK: Duration = Duration::from_micros(16_667); // a 60 Hz display

fn usage(msg: &str) -> ! {
    if !msg.is_empty() {
        eprintln!("error: {msg}\n");
    }
    let doc: String = include_str!("jr-play.rs")
        .lines()
        .take_while(|l| l.starts_with("//!"))
        .map(|l| l.trim_start_matches("//!").trim_start_matches(' ').to_owned() + "\n")
        .collect();
    eprint!("{doc}");
    std::process::exit(if msg.is_empty() { 0 } else { 2 });
}

struct Check {
    failures: Vec<String>,
}

impl Check {
    fn expect(&mut self, ok: bool, what: String) {
        println!("    {} {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.failures.push(what);
        }
    }
}

/// Does every tile show its ring's frame for `pos` (at the wanted scale)?
fn in_sync(rings: &[Arc<Ring>], v: &View, pos: i64, focus: Option<usize>) -> bool {
    rings.iter().zip(&v.tiles).enumerate().all(|(i, (r, p))| {
        let want = r.meta_at(pos).map(|m| m.seq);
        let scale = if focus == Some(i) { Scale::Full } else { Scale::Half };
        match (want, p) {
            (None, None) => true,
            (Some(w), Some(p)) => p.seq == Some(w) && p.scale == scale,
            _ => false,
        }
    })
}

/// Tick at display rate until every tile is in sync; returns the time it took.
fn settle(e: &mut Engine, rings: &[Arc<Ring>], focus: Option<usize>) -> Option<Duration> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(2) {
        let v = e.tick();
        if let Some(pos) = v.position
            && in_sync(rings, &v, pos, focus)
        {
            return Some(t.elapsed());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    None
}

fn fps_of(r: &Ring) -> f64 {
    let s = r.stats();
    if s.frames < 2 { 0.0 } else { (s.frames - 1) as f64 / s.span().as_secs_f64() }
}

fn ms(d: Option<Duration>) -> String {
    d.map_or("never".into(), |d| format!("{:.1} ms", d.as_secs_f64() * 1000.0))
}

/// Play for `secs` at display rate. Returns (distinct pictures per second per
/// tile, share of displayed frames that were not yet the right one, display
/// frames per second actually achieved).
fn play_for(e: &mut Engine, rings: &[Arc<Ring>], secs: f64) -> (Vec<f64>, f64, f64) {
    let n = rings.len();
    let mut last = vec![0u64; n];
    let mut changes = vec![0u64; n];
    let (mut ticks, mut stale, mut frames) = (0u64, 0u64, 0u64);
    let t = Instant::now();
    while t.elapsed().as_secs_f64() < secs {
        let v = e.tick();
        frames += 1;
        if let Some(pos) = v.position {
            for (i, p) in v.tiles.iter().enumerate() {
                if let Some(p) = p {
                    if p.id != last[i] {
                        changes[i] += 1;
                        last[i] = p.id;
                    }
                    ticks += 1;
                    if rings[i].meta_at(pos).map(|m| m.seq) != p.seq {
                        stale += 1;
                    }
                }
            }
        }
        std::thread::sleep(TICK);
    }
    let el = t.elapsed().as_secs_f64();
    (changes.iter().map(|&c| c as f64 / el).collect(), stale as f64 / ticks.max(1) as f64, frames as f64 / el)
}

fn main() {
    let mut ndi_names: Vec<String> = vec![];
    let mut ndi_auto: Option<String> = None;
    let mut synthetic = 4usize;
    let mut record = 8.0f64;
    let mut it = std::env::args().skip(1).peekable();
    while let Some(k) = it.next() {
        match k.as_str() {
            "--ndi" => ndi_names.push(it.next().unwrap_or_else(|| usage("--ndi needs a name"))),
            "--ndi-auto" => {
                ndi_auto = Some(match it.peek() {
                    Some(v) if !v.starts_with("--") => it.next().unwrap(),
                    _ => String::new(),
                })
            }
            "--synthetic" => synthetic = it.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage("bad --synthetic")),
            "--record" => record = it.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| usage("bad --record")),
            "-h" | "--help" => usage(""),
            _ => usage(&format!("unknown argument {k}")),
        }
    }
    if record < 7.0 {
        usage("--record must be at least 7 s (Back needs 5 s of footage)");
    }

    let ndi = if !ndi_names.is_empty() || ndi_auto.is_some() {
        Some(ndi::Ndi::load().unwrap_or_else(|e| usage(&e.to_string())))
    } else {
        None
    };
    let mut sources: Vec<SourceKind> = ndi_names.into_iter().map(SourceKind::Ndi).collect();
    if let (Some(f), Some(n)) = (&ndi_auto, &ndi) {
        for name in ndi::discover(n, f, 4, Duration::from_secs(4)).unwrap_or_default() {
            if sources.len() < 4 {
                sources.push(SourceKind::Ndi(name));
            }
        }
        if sources.is_empty() {
            usage("no NDI sources found");
        }
    }
    if sources.is_empty() {
        for cam in 1..=synthetic.clamp(1, 4) as u8 {
            sources.push(SourceKind::Synthetic { width: 1920, height: 1080, fps: 30, camera: cam });
        }
    }
    let inputs: Vec<InputConfig> = sources
        .into_iter()
        .map(|s| InputConfig { label: format!("{s:?}"), source: s, offset: Duration::ZERO })
        .collect();
    for i in &inputs {
        println!("input: {}", i.label);
    }
    let cfg = RecorderConfig { window: Duration::from_secs(60), ..Default::default() };
    let rec = Recorder::start(&cfg, inputs, ndi.as_ref()).unwrap_or_else(|e| usage(&e));
    let rings: Vec<Arc<Ring>> = rec.inputs.iter().map(|i| i.ring.clone()).collect();
    let mut e = Engine::new(rec.inputs.iter().map(EngineInput::from).collect(), EngineConfig::default(), Arc::new(|| {}));
    let mut c = Check { failures: vec![] };

    println!("recording {record:.0} s ...");
    let t = Instant::now();
    while t.elapsed().as_secs_f64() < record {
        e.tick();
        std::thread::sleep(TICK);
    }

    println!("\nlive");
    let v = e.tick();
    let now = buffer::clock::now_us();
    let lat: Vec<String> = v.tiles.iter().map(|p| p.as_ref().map_or("-".into(), |p| format!("{:.0}", (now - p.pts_us) as f64 / 1000.0))).collect();
    c.expect(v.tiles.iter().all(|p| p.as_ref().is_some_and(|p| p.seq.is_none())), format!("all tiles show raw live frames (age ms: {})", lat.join(", ")));

    println!("\npause (Space)");
    let before: Vec<u64> = v.tiles.iter().map(|p| p.as_ref().map_or(0, |p| p.id)).collect();
    let newest_live = v.tiles.iter().flatten().map(|p| p.pts_us).max().unwrap_or(0);
    e.act(Action::PlayPause);
    let v = e.tick();
    c.expect(v.mode == Mode::Paused && v.position == Some(newest_live), "paused on the newest frame that was on screen".into());
    let same = v.tiles.iter().zip(&before).filter(|(p, b)| p.as_ref().is_some_and(|p| p.id == **b)).count();
    let earlier = v.tiles.iter().filter(|p| p.as_ref().is_some_and(|p| p.pts_us < newest_live - 40_000)).count();
    c.expect(earlier == 0, format!("no tile jumps back ({same} of {} keep the very same picture)", v.tiles.len()));

    println!("\nback 5 s (←)");
    let p0 = v.position.unwrap();
    e.act(Action::Back);
    let pos = e.tick().position.unwrap();
    c.expect(pos == p0 - 5_000_000, format!("playhead {:.3} s back", (p0 - pos) as f64 / 1e6));
    let d = settle(&mut e, &rings, None);
    c.expect(d.is_some_and(|d| d < Duration::from_millis(50)), format!("all tiles show that moment after {}", ms(d)));

    println!("\nplay 1× (Space)");
    e.act(Action::PlayPause);
    let src_fps: Vec<f64> = rings.iter().map(|r| fps_of(r)).collect();
    let (rates, stale, disp) = play_for(&mut e, &rings, 3.0);
    let r: Vec<String> = rates.iter().map(|r| format!("{r:.1}")).collect();
    // A tile can't change more often than the source sends or the display draws.
    let ok = rates.iter().zip(&src_fps).all(|(&r, &f)| r > 0.9 * f.min(disp));
    c.expect(ok, format!("new pictures per second per tile: {} (source {:.0} fps, display {disp:.0} Hz)", r.join(", "), src_fps[0]));
    c.expect(stale < 0.05, format!("displayed frames not yet the right one: {:.1} %", stale * 100.0));

    println!("\nslow motion (S)");
    e.act(Action::ToggleSlow);
    let (rates, stale, disp) = play_for(&mut e, &rings, 3.0);
    let r: Vec<String> = rates.iter().map(|r| format!("{r:.1}")).collect();
    let ok = rates.iter().zip(&src_fps).all(|(&r, &f)| {
        let want = (0.5 * f).min(disp);
        (0.85 * want..1.15 * want).contains(&r)
    });
    c.expect(ok, format!("pictures per second per tile at 0.5×: {}", r.join(", ")));
    c.expect(stale < 0.05, format!("not yet the right one: {:.1} %", stale * 100.0));
    e.act(Action::ToggleSlow);

    println!("\nframe steps (, and .), paused");
    e.act(Action::PlayPause);
    settle(&mut e, &rings, None);
    let mut worst = Duration::ZERO;
    let mut ok = true;
    for k in 0..30 {
        let before = e.tick().position.unwrap();
        e.act(Action::Step(if k < 20 { -1 } else { 1 }));
        let after = e.tick().position.unwrap();
        ok &= if k < 20 { after < before } else { after > before };
        match settle(&mut e, &rings, None) {
            Some(d) => worst = worst.max(d),
            None => ok = false,
        }
    }
    c.expect(ok, "every step moves exactly one frame in the right direction".into());
    c.expect(worst < Duration::from_millis(17), format!("slowest step shown after {} (within one display frame)", ms(Some(worst))));

    println!("\nenlarge camera 1 (1)");
    e.set_focus(Some(0));
    let d = settle(&mut e, &rings, Some(0));
    c.expect(d.is_some_and(|d| d < Duration::from_millis(50)), format!("full-size frame after {}", ms(d)));
    e.set_focus(None);
    settle(&mut e, &rings, None);

    println!("\nscrub (drag across the timeline)");
    let b = e.bounds();
    let (o, n) = (b.oldest.unwrap(), b.newest.unwrap());
    let (mut ticks, mut stale) = (0u64, 0u64);
    for k in 0..180 {
        let pos = n - (n - o) * k / 180;
        e.act(Action::Seek(pos));
        let v = e.tick();
        ticks += 1;
        if !in_sync(&rings, &v, v.position.unwrap(), None) {
            stale += 1;
        }
        std::thread::sleep(TICK);
    }
    let d = settle(&mut e, &rings, None);
    println!("    info  display frames showing the exact scrub position: {:.0} %", 100.0 * (ticks - stale) as f64 / ticks as f64);
    c.expect(d.is_some_and(|d| d < Duration::from_millis(50)), format!("after letting go, exact frame after {}", ms(d)));

    println!("\nlive (Enter)");
    e.act(Action::Live);
    let t = Instant::now();
    let mut d = None;
    let mut stale_live = false;
    while t.elapsed() < Duration::from_secs(1) {
        let v = e.tick();
        let fresh = rec.inputs.iter().zip(&v.tiles).all(|(i, p)| {
            let newest = i.live_frame().map_or(0, |f| f.pts_us);
            p.as_ref().is_some_and(|p| p.seq.is_none() && p.pts_us >= newest - 50_000)
        });
        if v.tiles.iter().any(|p| p.as_ref().is_some_and(|p| p.seq.is_none() && !fresh)) {
            stale_live = true;
        }
        if fresh {
            d = Some(t.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    c.expect(d.is_some_and(|d| d < Duration::from_millis(50)), format!("current live pictures on all tiles after {}", ms(d)));
    c.expect(!stale_live, "no old live picture shown on the way".into());

    println!();
    for (i, input) in rec.inputs.iter().enumerate() {
        let s = e.cache_stats(i);
        let enc = &input.stats;
        println!(
            "input {}: cache {:.0} MB, {} hits / {} misses; recorder queue drops {}",
            i + 1,
            s.bytes as f64 / 1_048_576.0,
            s.hits,
            s.misses,
            enc.queue_dropped.load(std::sync::atomic::Ordering::Relaxed)
        );
    }
    drop(e);
    drop(rec);
    if c.failures.is_empty() {
        println!("\nall checks passed");
    } else {
        println!("\n{} check(s) failed", c.failures.len());
        std::process::exit(1);
    }
}
