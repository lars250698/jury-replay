//! jpeg-bench: can this machine keep up with 4 cameras into a JPEG ring buffer?
//!
//! Usage: jpeg-bench [--width 1920] [--height 1080] [--fps 30] [--inputs 4]
//!                   [--seconds 3] [--threads N] [--noise 2.0] [--quality 85]
//!                   [--sample out.jpg]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use codec::{Decoder, Encoder, Scale, Subsampling, UyvyFrame, YuvImage};
use testsrc::Scene;

struct Args {
    width: usize,
    height: usize,
    fps: f64,
    inputs: usize,
    seconds: f64,
    threads: usize,
    noise: f32,
    quality: u8,
    sample: Option<String>,
}

fn parse_args() -> Args {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut a = Args {
        width: 1920,
        height: 1080,
        fps: 30.0,
        inputs: 4,
        seconds: 3.0,
        threads: cores.min(8),
        noise: 2.0,
        quality: 85,
        sample: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| panic!("missing value for {k}"));
        match k.as_str() {
            "--width" => a.width = v().parse().unwrap(),
            "--height" => a.height = v().parse().unwrap(),
            "--fps" => a.fps = v().parse().unwrap(),
            "--inputs" => a.inputs = v().parse().unwrap(),
            "--seconds" => a.seconds = v().parse().unwrap(),
            "--threads" => a.threads = v().parse().unwrap(),
            "--noise" => a.noise = v().parse().unwrap(),
            "--quality" => a.quality = v().parse().unwrap(),
            "--sample" => a.sample = Some(v()),
            "-h" | "--help" => {
                println!("{}", include_str!("main.rs").lines().nth(2).unwrap_or(""));
                std::process::exit(0);
            }
            _ => panic!("unknown argument {k}"),
        }
    }
    a
}

fn ms(d: Duration, n: usize) -> f64 {
    d.as_secs_f64() * 1000.0 / n as f64
}

fn main() {
    let a = parse_args();
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    println!("jury-replay jpeg-bench");
    println!(
        "machine: {} logical cores · {} · {}",
        cores,
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!(
        "scenario: {} inputs × {}x{} @ {} fps, sensor noise σ={}\n",
        a.inputs, a.width, a.height, a.fps, a.noise
    );

    // One second of distinct frames per input, generated up front.
    let n_frames = a.fps.round() as usize;
    let mut frames: Vec<Vec<u8>> = Vec::with_capacity(n_frames * a.inputs);
    for cam in 1..=a.inputs as u8 {
        let mut scene = Scene::new(a.width, a.height, cam);
        scene.noise = a.noise;
        for i in 0..n_frames {
            let mut buf = Vec::new();
            scene.render_uyvy(i as u64, 12 * 3_600_000 + (i as f64 * 1000.0 / a.fps) as u64, a.fps, &mut buf);
            frames.push(buf);
        }
    }
    let frames = Arc::new(frames);
    let frame = |i: usize| UyvyFrame {
        width: a.width,
        height: a.height,
        stride: a.width * 2,
        data: &frames[i % frames.len()],
    };

    if let Some(path) = &a.sample {
        let mut enc = Encoder::new(90, Subsampling::S422).unwrap();
        let mut jpeg = Vec::new();
        enc.encode_uyvy(&frame(n_frames / 3), &mut jpeg).unwrap();
        std::fs::write(path, &jpeg).unwrap();
        println!("wrote sample frame to {path}\n");
    }

    // --- Single-thread latency per configuration ---------------------------------
    println!("single thread, per frame:");
    println!("  {:<12} {:>9} {:>10} {:>10} {:>10} {:>10}", "config", "size KB", "encode ms", "dec full", "dec 1/2", "dec 1/4");
    let configs = [
        (75, Subsampling::S420),
        (85, Subsampling::S420),
        (85, Subsampling::S422),
        (95, Subsampling::S422),
    ];
    let mut chosen_size = 0.0;
    let sample_n = frames.len().min(100);
    for (q, sub) in configs {
        let mut enc = Encoder::new(q, sub).unwrap();
        let mut jpegs = Vec::with_capacity(sample_n);
        let t = Instant::now();
        for i in 0..sample_n {
            let mut out = Vec::new();
            enc.encode_uyvy(&frame(i), &mut out).unwrap();
            jpegs.push(out);
        }
        let enc_ms = ms(t.elapsed(), sample_n);
        let size_kb = jpegs.iter().map(|j| j.len()).sum::<usize>() as f64 / sample_n as f64 / 1024.0;
        let mut dec = Decoder::new().unwrap();
        let mut img = YuvImage::default();
        let mut dec_ms = [0.0; 3];
        for (k, s) in [Scale::Full, Scale::Half, Scale::Quarter].into_iter().enumerate() {
            let t = Instant::now();
            for j in &jpegs {
                dec.decode(j, s, &mut img).unwrap();
            }
            dec_ms[k] = ms(t.elapsed(), jpegs.len());
        }
        let name = format!("q{} {}", q, if sub == Subsampling::S420 { "4:2:0" } else { "4:2:2" });
        println!(
            "  {:<12} {:>9.0} {:>10.2} {:>10.2} {:>10.2} {:>10.2}",
            name, size_kb, enc_ms, dec_ms[0], dec_ms[1], dec_ms[2]
        );
        if q == a.quality && sub == Subsampling::S420 {
            chosen_size = size_kb;
        }
    }
    if chosen_size == 0.0 {
        let mut enc = Encoder::new(a.quality, Subsampling::S420).unwrap();
        let mut out = Vec::new();
        let mut total = 0;
        for i in 0..sample_n {
            enc.encode_uyvy(&frame(i), &mut out).unwrap();
            total += out.len();
        }
        chosen_size = total as f64 / sample_n as f64 / 1024.0;
    }

    // --- Multi-thread throughput at the chosen quality ----------------------------
    let need = a.fps * a.inputs as f64;
    println!(
        "\nthroughput with {} threads at q{} 4:2:0 (need {:.0} frames/s for {} inputs × {} fps):",
        a.threads, a.quality, need, a.inputs, a.fps
    );

    let encode_fps = run_parallel(a.threads, a.seconds, {
        let frames = frames.clone();
        let (w, h, q) = (a.width, a.height, a.quality);
        move |tid, stop: &AtomicBool, count: &AtomicU64| {
            let mut enc = Encoder::new(q, Subsampling::S420).unwrap();
            let mut out = Vec::new();
            let mut i = tid * 7;
            while !stop.load(Ordering::Relaxed) {
                let f = UyvyFrame { width: w, height: h, stride: w * 2, data: &frames[i % frames.len()] };
                enc.encode_uyvy(&f, &mut out).unwrap();
                count.fetch_add(1, Ordering::Relaxed);
                i += 1;
            }
        }
    });

    let jpegs: Arc<Vec<Vec<u8>>> = Arc::new({
        let mut enc = Encoder::new(a.quality, Subsampling::S420).unwrap();
        (0..frames.len())
            .map(|i| {
                let mut out = Vec::new();
                enc.encode_uyvy(&frame(i), &mut out).unwrap();
                out
            })
            .collect()
    });
    let mut decode_fps = [0.0; 2];
    for (k, scale) in [Scale::Full, Scale::Half].into_iter().enumerate() {
        decode_fps[k] = run_parallel(a.threads, a.seconds, {
            let jpegs = jpegs.clone();
            move |tid, stop: &AtomicBool, count: &AtomicU64| {
                let mut dec = Decoder::new().unwrap();
                let mut img = YuvImage::default();
                let mut i = tid * 7;
                while !stop.load(Ordering::Relaxed) {
                    dec.decode(&jpegs[i % jpegs.len()], scale, &mut img).unwrap();
                    count.fetch_add(1, Ordering::Relaxed);
                    i += 1;
                }
            }
        });
    }

    let verdict = |fps: f64, need: f64| {
        if fps >= need * 2.0 {
            "OK, plenty of headroom"
        } else if fps >= need * 1.25 {
            "OK"
        } else if fps >= need {
            "tight"
        } else {
            "TOO SLOW"
        }
    };
    println!("  encode (recording):        {:>7.0} frames/s  ×{:.1} of need  {}", encode_fps, encode_fps / need, verdict(encode_fps, need));
    println!("  decode full (enlarged cam): {:>6.0} frames/s  ×{:.1} of need  {}", decode_fps[0], decode_fps[0] / a.fps, verdict(decode_fps[0], a.fps));
    println!("  decode 1/2 (multiview):    {:>7.0} frames/s  ×{:.1} of need  {}", decode_fps[1], decode_fps[1] / need, verdict(decode_fps[1], need));
    println!(
        "  (replay decoding runs while recording continues, so encode + decode 1/2 share the CPU:\n   combined load ≈ {:.0}% of {} threads)",
        100.0 * (need / encode_fps + need / decode_fps[1]),
        a.threads
    );

    // --- Memory for the ring buffer --------------------------------------------------
    println!("\nring buffer RAM at q{} 4:2:0 (~{:.0} KB/frame):", a.quality, chosen_size);
    for secs in [30.0, 60.0, 120.0, 300.0] {
        let gb = chosen_size * 1024.0 * a.fps * a.inputs as f64 * secs / 1e9;
        println!("  {:>4.0} s  ≈ {:>5.1} GB", secs, gb);
    }
}

/// Run `work` on `threads` threads for `seconds`, return total operations per second.
fn run_parallel<F>(threads: usize, seconds: f64, work: F) -> f64
where
    F: Fn(usize, &AtomicBool, &AtomicU64) + Send + Sync + 'static,
{
    let work = Arc::new(work);
    let stop = Arc::new(AtomicBool::new(false));
    let count = Arc::new(AtomicU64::new(0));
    // Warm up briefly so caches and clocks settle, then measure.
    let handles: Vec<_> = (0..threads)
        .map(|tid| {
            let (work, stop, count) = (work.clone(), stop.clone(), count.clone());
            std::thread::spawn(move || work(tid, &stop, &count))
        })
        .collect();
    std::thread::sleep(Duration::from_millis(300));
    let c0 = count.load(Ordering::Relaxed);
    let t0 = Instant::now();
    std::thread::sleep(Duration::from_secs_f64(seconds));
    let c1 = count.load(Ordering::Relaxed);
    let el = t0.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    for h in handles {
        h.join().unwrap();
    }
    (c1 - c0) as f64 / el
}
