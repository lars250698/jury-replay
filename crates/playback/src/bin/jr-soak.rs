//! jr-soak: long-run test of recording + playback without the UI (the
//! Phase 5 soak test: a full meet day with 4 streams). Records continuously
//! and, once a minute, does what a jury does after a lift: pause, back, slow
//! motion, frame steps, enlarge a camera, scrub, play, back to live. It
//! measures throughout and writes a CSV line per report interval.
//!
//! At the end it checks: memory levels off (no growth after the buffer has
//! filled), no stalls, no drops, no restarts, cameras stay in sync, every
//! action shows the right frames quickly, and the buffer holds its window.
//!
//! Usage: jr-soak [SOURCES] [--hours 8 | --minutes M] [--window 60]
//!                [--every 60] [--csv soak.csv] [--shared-machine]
//! SOURCES (default: 4 synthetic 1080p30 cameras):
//!   --ndi "HOST (Name)"     an NDI source by name (repeat, up to 4)
//!   --ndi-auto [FILTER]     the first four NDI sources found
//!   --synthetic N           N synthetic cameras
//!   --size WxH              their picture size (default 1920x1080)
//! --every: seconds between report lines (and between "lifts").
//! --shared-machine: for a computer that isn't up to a meet, like a CI
//!   runner. Checks what must hold however fast it is (memory levels off,
//!   no restarts, the buffer holds its window, actions show the right
//!   frames, live pictures don't freeze), with more time for actions and
//!   live pictures, but not the speed checks (dropped frames, how quickly
//!   actions settle, how old live pictures are, sync, slow frames).

use std::fs::File;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use buffer::Ring;
use playback::{Action, Engine, EngineConfig, EngineInput, Mode, Scale, View};
use recorder::{InputConfig, Recorder, RecorderConfig, SourceKind};

const TICK: Duration = Duration::from_micros(16_667); // a 60 Hz display
/// A live tile whose picture doesn't change for this long while its source
/// is sending counts as a stall.
const STALL_AFTER: Duration = Duration::from_secs(1);
/// An action that doesn't show the right frames within this long counts as
/// unsettled.
const SETTLE_WITHIN: Duration = Duration::from_secs(2);
/// On a shared machine, both get this much longer: a busy neighbour can
/// hold a thread back for a moment without anything being wrong.
const SHARED_GRACE: u32 = 5;
/// A tick (one display frame of engine work) taking longer than this is slow.
const SLOW_TICK: Duration = Duration::from_millis(50);

fn usage(msg: &str) -> ! {
    if !msg.is_empty() {
        eprintln!("error: {msg}\n");
    }
    let doc: String = include_str!("jr-soak.rs")
        .lines()
        .take_while(|l| l.starts_with("//!"))
        .map(|l| l.trim_start_matches("//!").trim_start_matches(' ').to_owned() + "\n")
        .collect();
    eprint!("{doc}");
    std::process::exit(if msg.is_empty() { 0 } else { 2 });
}

/// Does every tile show its ring's frame for `pos` (at the wanted scale)?
fn in_sync(rings: &[Arc<Ring>], v: &View, pos: i64, focus: Option<usize>) -> bool {
    rings.iter().zip(&v.tiles).enumerate().all(|(i, (r, p))| {
        let want = r.meta_at(pos);
        let scale = if focus == Some(i) { Scale::Full } else { Scale::Half };
        match (want, p) {
            (None, None) => true,
            (Some(w), Some(p)) if p.seq.is_none() => {
                // Paused on a live picture: the engine keeps it while it is
                // newer than the stored frame and not past the moment shown,
                // i.e. until it is stored, or for good if the encoder had to
                // drop it (a busy computer).
                p.pts_us > w.pts_us && p.pts_us <= pos && p.scale == scale
            }
            (Some(w), Some(p)) => p.seq == Some(w.seq) && p.scale == scale,
            _ => false,
        }
    })
}

/// Figures collected while running; reset after each report line.
#[derive(Default)]
struct Window {
    ticks: u64,
    slow_ticks: u64,
    max_tick: Duration,
    max_live_age_ms: f64,
    max_skew_ms: f64,
    max_settle: Duration,
    unsettled: u64,
    stalls: u64,
}

struct Totals {
    slow_ticks: u64,
    max_tick: Duration,
    max_live_age_ms: f64,
    max_skew_ms: f64,
    max_settle: Duration,
    unsettled: u64,
    stalls: u64,
    lifts: u64,
}

struct Soak {
    rec: Recorder,
    rings: Vec<Arc<Ring>>,
    e: Engine,
    w: Window,
    /// Per tile: picture id on screen and since when (for stall detection).
    last_change: Vec<(u64, Instant)>,
    rng: u64,
    stall_after: Duration,
    settle_within: Duration,
}

impl Soak {
    fn rand(&mut self, n: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng % n.max(1)
    }

    /// One display frame: tick the engine and measure.
    fn tick(&mut self) -> View {
        let t = Instant::now();
        let v = self.e.tick();
        let d = t.elapsed();
        self.w.ticks += 1;
        self.w.max_tick = self.w.max_tick.max(d);
        if d > SLOW_TICK {
            self.w.slow_ticks += 1;
        }
        let now = buffer::clock::now_us();
        if v.mode == Mode::Live {
            for (i, p) in v.tiles.iter().enumerate() {
                let signal = self.rec.inputs[i].stats.has_signal(Duration::from_millis(500));
                if let Some(p) = p {
                    // Only raw live frames: right after going live a tile keeps
                    // the replay picture until the first live one is ready.
                    if p.seq.is_none() {
                        self.w.max_live_age_ms = self.w.max_live_age_ms.max((now - p.pts_us) as f64 / 1000.0);
                    }
                    if p.id != self.last_change[i].0 {
                        self.last_change[i] = (p.id, Instant::now());
                    } else if signal && self.last_change[i].1.elapsed() > self.stall_after {
                        self.w.stalls += 1;
                        eprintln!("stall: camera {} shows the same live picture for {:?}", i + 1, self.last_change[i].1.elapsed());
                        self.last_change[i].1 = Instant::now();
                    }
                }
            }
            // Cameras in sync: newest stored frames close together.
            let newest: Vec<i64> = self.rings.iter().filter_map(|r| r.newest().map(|m| m.pts_us)).collect();
            if newest.len() == self.rings.len() && newest.len() > 1 {
                let (lo, hi) = (newest.iter().min().unwrap(), newest.iter().max().unwrap());
                self.w.max_skew_ms = self.w.max_skew_ms.max((hi - lo) as f64 / 1000.0);
            }
        } else {
            for (i, p) in v.tiles.iter().enumerate() {
                self.last_change[i] = (p.as_ref().map_or(0, |p| p.id), Instant::now());
            }
        }
        v
    }

    fn idle(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.tick();
            std::thread::sleep(TICK);
        }
    }

    /// Act, then tick until every tile shows the right frame.
    fn act_and_settle(&mut self, a: Action, focus: Option<usize>) {
        self.e.act(a);
        let t = Instant::now();
        while t.elapsed() < self.settle_within {
            let v = self.tick();
            match v.position {
                Some(pos) if in_sync(&self.rings, &v, pos, focus) => {
                    self.w.max_settle = self.w.max_settle.max(t.elapsed());
                    return;
                }
                None => return, // went live
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        self.w.unsettled += 1;
        eprintln!("action {a:?} didn't show the right frames within {:?}", self.settle_within);
    }

    /// What a jury does after a lift (takes about 20 s).
    fn lift(&mut self) {
        let n = self.rings.len();
        self.act_and_settle(Action::PlayPause, None);
        self.act_and_settle(Action::Back, None);
        self.e.act(Action::ToggleSlow);
        self.e.act(Action::PlayPause);
        self.idle(Duration::from_secs(4));
        self.e.act(Action::ToggleSlow);
        self.act_and_settle(Action::PlayPause, None);
        let cam = self.rand(n as u64) as usize;
        self.e.set_focus(Some(cam));
        for _ in 0..5 {
            self.act_and_settle(Action::Step(-1), Some(cam));
        }
        for _ in 0..3 {
            self.act_and_settle(Action::Step(1), Some(cam));
        }
        self.e.set_focus(None);
        // Scrub to a random moment within the stored footage.
        let b = self.e.bounds();
        if let (Some(o), Some(nw)) = (b.oldest, b.newest) {
            let pos = o + self.rand((nw - o).max(1) as u64) as i64;
            self.act_and_settle(Action::Seek(pos), None);
        }
        self.e.act(Action::PlayPause);
        self.idle(Duration::from_secs(2));
        self.e.act(Action::Live);
        self.idle(Duration::from_secs(1));
    }
}

fn main() {
    let mut ndi_names: Vec<String> = vec![];
    let mut ndi_auto: Option<String> = None;
    let mut synthetic = 4usize;
    let mut run = Duration::from_secs(8 * 3600);
    let mut window = 60u64;
    let mut every = 60u64;
    let mut csv_path = "soak.csv".to_owned();
    let mut size = (1920usize, 1080usize);
    let mut shared = false;
    let mut it = std::env::args().skip(1).peekable();
    while let Some(k) = it.next() {
        let mut num = |what: &str| it.next().and_then(|v| v.parse::<f64>().ok()).unwrap_or_else(|| usage(&format!("bad {what}")));
        match k.as_str() {
            "--hours" => run = Duration::from_secs_f64(num("--hours") * 3600.0),
            "--minutes" => run = Duration::from_secs_f64(num("--minutes") * 60.0),
            "--window" => window = num("--window") as u64,
            "--every" => every = (num("--every") as u64).max(30),
            "--synthetic" => synthetic = num("--synthetic") as usize,
            "--csv" => csv_path = it.next().unwrap_or_else(|| usage("--csv needs a path")),
            "--size" => {
                let v = it.next().unwrap_or_default();
                size = v
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                    .filter(|&(w, h): &(usize, usize)| w >= 16 && h >= 16 && w % 2 == 0)
                    .unwrap_or_else(|| usage(&format!("bad --size {v:?} (like 1280x720)")));
            }
            "--shared-machine" => shared = true,
            "--ndi" => ndi_names.push(it.next().unwrap_or_else(|| usage("--ndi needs a name"))),
            "--ndi-auto" => {
                ndi_auto = Some(match it.peek() {
                    Some(v) if !v.starts_with("--") => it.next().unwrap(),
                    _ => String::new(),
                })
            }
            "-h" | "--help" => usage(""),
            _ => usage(&format!("unknown argument {k}")),
        }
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
            sources.push(SourceKind::Synthetic { width: size.0, height: size.1, fps: 30, camera: cam });
        }
    }
    let inputs: Vec<InputConfig> =
        sources.into_iter().map(|s| InputConfig { label: format!("{s:?}"), source: s }).collect();
    for i in &inputs {
        println!("input: {}", i.label);
    }
    let n = inputs.len();
    let cfg = RecorderConfig { window: Duration::from_secs(window), ..Default::default() };
    let rec = Recorder::start(&cfg, inputs, ndi.as_ref()).unwrap_or_else(|e| usage(&e));
    let rings: Vec<Arc<Ring>> = rec.inputs.iter().map(|i| i.ring.clone()).collect();
    let e = Engine::new(rec.inputs.iter().map(EngineInput::from).collect(), EngineConfig::default(), Arc::new(|| {}));
    let grace = if shared { SHARED_GRACE } else { 1 };
    let mut s = Soak {
        rec,
        rings,
        e,
        w: Window::default(),
        last_change: vec![(0, Instant::now()); n],
        rng: 0x9E37_79B9_7F4A_7C15,
        stall_after: STALL_AFTER * grace,
        settle_within: SETTLE_WITHIN * grace,
    };

    let mut csv = File::create(&csv_path).unwrap_or_else(|e| usage(&format!("{csv_path}: {e}")));
    let mut head = "elapsed_s,mem_mb,cpu_pct,max_tick_ms,slow_ticks,max_live_age_ms,max_skew_ms,max_settle_ms,unsettled,stalls".to_owned();
    for i in 1..=n {
        head += &format!(",c{i}_fps,c{i}_span_s,c{i}_used_mb,c{i}_cap_mb,c{i}_queue_drops,c{i}_ndi_drops,c{i}_restarts,c{i}_cache_mb");
    }
    writeln!(csv, "{head}").unwrap();
    println!(
        "soak: {} input(s), {:.1} h, window {window} s, report every {every} s, CSV {csv_path}{}",
        n,
        run.as_secs_f64() / 3600.0,
        if shared { ", shared machine (no speed checks)" } else { "" }
    );

    let start = Instant::now();
    let cores = std::thread::available_parallelism().map_or(1, |c| c.get()) as f64;
    let mut last_cpu = recorder::process_cpu_time();
    let mut last_report = Instant::now();
    let mut last_captured = vec![0u64; n];
    let mut rss: Vec<(f64, f64)> = vec![]; // (elapsed s, MB)
    let mut tot = Totals {
        slow_ticks: 0,
        max_tick: Duration::ZERO,
        max_live_age_ms: 0.0,
        max_skew_ms: 0.0,
        max_settle: Duration::ZERO,
        unsettled: 0,
        stalls: 0,
        lifts: 0,
    };
    // The first lift once there's enough footage for Back.
    let mut next_lift = Instant::now() + Duration::from_secs(10);
    while start.elapsed() < run {
        if Instant::now() >= next_lift {
            s.lift();
            tot.lifts += 1;
            next_lift = Instant::now() + Duration::from_secs(every);
        }
        s.tick();
        std::thread::sleep(TICK);
        if last_report.elapsed() >= Duration::from_secs(every) {
            let el = last_report.elapsed().as_secs_f64();
            last_report = Instant::now();
            let cpu = recorder::process_cpu_time();
            let cpu_pct = match (cpu, last_cpu) {
                (Some(c), Some(p)) => (c - p).as_secs_f64() / el / cores * 100.0,
                _ => f64::NAN,
            };
            last_cpu = cpu;
            let rss_mb = recorder::process_memory_bytes().map_or(f64::NAN, |b| b as f64 / 1_048_576.0);
            let t = start.elapsed().as_secs_f64();
            rss.push((t, rss_mb));
            let w = std::mem::take(&mut s.w);
            let mut line = format!(
                "{t:.0},{rss_mb:.0},{cpu_pct:.1},{:.1},{},{:.0},{:.1},{:.1},{},{}",
                w.max_tick.as_secs_f64() * 1000.0,
                w.slow_ticks,
                w.max_live_age_ms,
                w.max_skew_ms,
                w.max_settle.as_secs_f64() * 1000.0,
                w.unsettled,
                w.stalls
            );
            let mut human = format!(
                "{:>7.1} min  mem {:>5.0} MB  cpu {:>4.1} %  tick ≤{:>5.1} ms  live age ≤{:>4.0} ms  skew ≤{:>4.1} ms  settle ≤{:>5.1} ms  stalls {}",
                t / 60.0,
                rss_mb,
                cpu_pct,
                w.max_tick.as_secs_f64() * 1000.0,
                w.max_live_age_ms,
                w.max_skew_ms,
                w.max_settle.as_secs_f64() * 1000.0,
                w.stalls
            );
            for (i, input) in s.rec.inputs.iter().enumerate() {
                let st = &input.stats;
                let cap = st.captured.load(Ordering::Relaxed);
                let fps = (cap - last_captured[i]) as f64 / el;
                last_captured[i] = cap;
                let rs = input.ring.stats();
                let restarts = st.restarts.load(Ordering::Relaxed) + s.e.cache_stats(i).restarts;
                line += &format!(
                    ",{fps:.2},{:.1},{:.0},{:.0},{},{},{restarts},{:.0}",
                    rs.span().as_secs_f64(),
                    rs.bytes_used as f64 / 1_048_576.0,
                    rs.capacity_bytes as f64 / 1_048_576.0,
                    st.queue_dropped.load(Ordering::Relaxed),
                    st.source_dropped.load(Ordering::Relaxed),
                    s.e.cache_stats(i).bytes as f64 / 1_048_576.0
                );
                human += &format!("  | C{} {fps:.1} fps {:.0} s", i + 1, rs.span().as_secs_f64());
            }
            writeln!(csv, "{line}").unwrap();
            let _ = csv.flush();
            println!("{human}");
            tot.slow_ticks += w.slow_ticks;
            tot.max_tick = tot.max_tick.max(w.max_tick);
            tot.max_live_age_ms = tot.max_live_age_ms.max(w.max_live_age_ms);
            tot.max_skew_ms = tot.max_skew_ms.max(w.max_skew_ms);
            tot.max_settle = tot.max_settle.max(w.max_settle);
            tot.unsettled += w.unsettled;
            tot.stalls += w.stalls;
        }
    }

    // Verdict.
    println!("\nsummary after {:.2} h, {} lifts", start.elapsed().as_secs_f64() / 3600.0, tot.lifts);
    let mut fails = vec![];
    // `speed`: how fast, only judged on a computer that is up to a meet.
    let mut check = |ok: bool, what: String, speed: bool| {
        if speed && shared {
            println!("  --   {what} (not judged on a shared machine)");
            return;
        }
        println!("  {} {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            fails.push(what);
        }
    };
    // Memory: after the buffer has filled (window + 2 min), the highest
    // sample of the first half against the highest of the second. Peaks,
    // not single samples: the system can take memory back for a moment
    // (macOS compresses it), and such a dip isn't where the app stands.
    let warm = window as f64 + 120.0;
    let after: Vec<f64> = rss.iter().filter(|(t, _)| *t >= warm).map(|(_, mb)| *mb).collect();
    if after.len() >= 2 {
        let (early, late) = after.split_at(after.len() / 2);
        let peak = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
        let (first, last) = (peak(early), peak(late));
        let growth = last - first;
        check(
            growth <= first * 0.05 + 100.0,
            format!("memory levels off: at most {first:.0} MB after the buffer filled, {last:.0} MB later ({growth:+.0} MB)"),
            false,
        );
    } else {
        println!("  --   memory: run too short to judge (needs window + 2 min + two report intervals)");
    }
    check(tot.stalls == 0, format!("no live picture froze for {:?} ({})", s.stall_after, tot.stalls), false);
    check(tot.unsettled == 0, format!("every action showed the right frames within {:?} ({} didn't)", s.settle_within, tot.unsettled), false);
    check(tot.max_settle < Duration::from_millis(500), format!("slowest action settled in {:.1} ms", tot.max_settle.as_secs_f64() * 1000.0), true);
    check(tot.max_live_age_ms < 250.0, format!("live pictures at most {:.0} ms old", tot.max_live_age_ms), true);
    check(tot.max_skew_ms < 100.0, format!("cameras within {:.1} ms of each other", tot.max_skew_ms), true);
    check(tot.slow_ticks == 0, format!("no display frame needed more than 50 ms of engine work ({} did, slowest {:.1} ms)", tot.slow_ticks, tot.max_tick.as_secs_f64() * 1000.0), true);
    for (i, input) in s.rec.inputs.iter().enumerate() {
        let st = &input.stats;
        let (cap, q, src) = (st.captured.load(Ordering::Relaxed), st.queue_dropped.load(Ordering::Relaxed), st.source_dropped.load(Ordering::Relaxed));
        let restarts = st.restarts.load(Ordering::Relaxed) + s.e.cache_stats(i).restarts;
        let span = input.ring.stats().span().as_secs_f64();
        check(q + src == 0, format!("C{}: no dropped frames ({q} encoder, {src} NDI of {cap})", i + 1), true);
        check(restarts == 0, format!("C{}: no restarts after internal errors ({restarts})", i + 1), false);
        if start.elapsed().as_secs() > window {
            check(span >= window as f64 * 0.97, format!("C{}: buffer holds {span:.1} of {window} s", i + 1), false);
        }
    }
    s.rec.stop();
    if fails.is_empty() {
        println!("\nPASS");
    } else {
        println!("\nFAIL: {} check(s)", fails.len());
        std::process::exit(1);
    }
}
