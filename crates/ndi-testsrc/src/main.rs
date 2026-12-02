//! ndi-testsrc: sends synthetic camera feeds as NDI sources.
//!
//! Usage: ndi-testsrc [--count 4] [--width 1920] [--height 1080] [--fps 30]
//!                    [--prefix "JR Test"] [--noise 2.0] [--offset-ms 0,0,0,0]
//!
//! Each source is named "<prefix> <n> (<label>)" and shows a moving barbell
//! with the camera number, frame counter and wall-clock time burned in. The
//! clock lets you check sync and latency across inputs by eye. --offset-ms
//! delays individual cameras on purpose, to test the per-input sync offset.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use testsrc::Scene;

const LABELS: [&str; 4] = ["Front", "Side left", "Side right", "Overhead"];

struct Args {
    count: usize,
    width: usize,
    height: usize,
    fps: u32,
    prefix: String,
    noise: f32,
    offsets_ms: Vec<u64>,
}

fn parse_args() -> Args {
    let mut a = Args {
        count: 4,
        width: 1920,
        height: 1080,
        fps: 30,
        prefix: "JR Test".into(),
        noise: 2.0,
        offsets_ms: Vec::new(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| exit_usage(&format!("missing value for {k}")));
        match k.as_str() {
            "--count" => a.count = v().parse().unwrap_or_else(|_| exit_usage("bad --count")),
            "--width" => a.width = v().parse().unwrap_or_else(|_| exit_usage("bad --width")),
            "--height" => a.height = v().parse().unwrap_or_else(|_| exit_usage("bad --height")),
            "--fps" => a.fps = v().parse().unwrap_or_else(|_| exit_usage("bad --fps")),
            "--prefix" => a.prefix = v(),
            "--noise" => a.noise = v().parse().unwrap_or_else(|_| exit_usage("bad --noise")),
            "--offset-ms" => {
                a.offsets_ms = v().split(',').map(|s| s.trim().parse().unwrap_or_else(|_| exit_usage("bad --offset-ms"))).collect()
            }
            "-h" | "--help" => exit_usage(""),
            _ => exit_usage(&format!("unknown argument {k}")),
        }
    }
    if a.count == 0 || a.count > 8 || !a.width.is_multiple_of(2) || a.width < 64 || a.height < 64 || a.fps == 0 {
        exit_usage("invalid size, count (1–8) or fps");
    }
    a
}

fn exit_usage(msg: &str) -> ! {
    if !msg.is_empty() {
        eprintln!("error: {msg}\n");
    }
    let doc: String = include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim_start().to_owned() + "\n").collect();
    eprint!("{doc}");
    std::process::exit(if msg.is_empty() { 0 } else { 2 });
}

fn wall_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn main() {
    let a = parse_args();
    let ndi = match ndi::Ndi::load() {
        Ok(n) => n,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    println!("{} ({})", ndi.version(), ndi.library_path());
    println!("sending {} × {}x{} @ {} fps. Ctrl+C to stop.", a.count, a.width, a.height, a.fps);

    let sent: Vec<Arc<AtomicU64>> = (0..a.count).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let conns: Vec<Arc<AtomicU64>> = (0..a.count).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let mut names = Vec::new();

    for i in 0..a.count {
        let label = LABELS.get(i).copied().unwrap_or("Extra");
        let name = format!("{} {} ({})", a.prefix, i + 1, label);
        names.push(name.clone());
        let (ndi, sent, conns) = (ndi.clone(), sent[i].clone(), conns[i].clone());
        let (w, h, fps, noise) = (a.width, a.height, a.fps, a.noise);
        let offset = a.offsets_ms.get(i).copied().unwrap_or(0);
        std::thread::Builder::new()
            .name(format!("send-{}", i + 1))
            .spawn(move || {
                let mut tx = ndi::Sender::new(&ndi, &name, true).expect("create NDI sender");
                let mut scene = Scene::new(w, h, i as u8 + 1);
                scene.noise = noise;
                let mut buf = Vec::new();
                let mut n: u64 = 0;
                let mut last_conn_check = Instant::now();
                loop {
                    // The burned-in clock shows when the frame was "shot"; an offset
                    // makes this camera show an older moment, like a slower camera.
                    let shot_ms = wall_ms().saturating_sub(offset);
                    scene.render_uyvy(n, shot_ms % 86_400_000, fps as f64, &mut buf);
                    // clock_video = true: this call paces us to the frame rate.
                    tx.send_uyvy(w, h, w * 2, &buf, (fps as i32, 1), Some(shot_ms as i64 * 10_000));
                    sent.fetch_add(1, Ordering::Relaxed);
                    n += 1;
                    if last_conn_check.elapsed() > Duration::from_secs(1) {
                        conns.store(tx.connections(0).max(0) as u64, Ordering::Relaxed);
                        last_conn_check = Instant::now();
                    }
                }
            })
            .expect("spawn sender thread");
    }

    for n in &names {
        println!("  {n}");
    }
    let mut prev: Vec<u64> = vec![0; a.count];
    let mut t = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let el = t.elapsed().as_secs_f64();
        t = Instant::now();
        let line: Vec<String> = (0..a.count)
            .map(|i| {
                let s = sent[i].load(Ordering::Relaxed);
                let fps = (s - prev[i]) as f64 / el;
                prev[i] = s;
                format!("{}: {:.1} fps, {} rx", i + 1, fps, conns[i].load(Ordering::Relaxed))
            })
            .collect();
        println!("{}", line.join("  |  "));
    }
}
