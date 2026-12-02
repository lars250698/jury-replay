//! jr-record: headless recorder. Records up to four inputs into ring buffers
//! and prints health every few seconds. For soak tests and checking a
//! venue's cameras without the UI.
//!
//! Usage: jr-record [SOURCES] [--window 60] [--quality 85] [--seconds 0]
//!                  [--report 2] [--verify] [--offset-ms 0,0,0,0]
//! SOURCES (default: 4 synthetic 1080p30 cameras):
//!   --ndi "HOST (Name)"     an NDI source by name (repeat, up to 4)
//!   --ndi-auto [FILTER]     the first four NDI sources found (names containing FILTER)
//!   --synthetic N           N synthetic cameras
//! --seconds 0 runs until Ctrl+C. --verify decodes random stored frames at
//! every report to check the buffer's content.

use std::time::{Duration, Instant};


use codec::{Decoder, Scale, YuvImage};
use recorder::{InputConfig, Recorder, RecorderConfig, SourceKind};
use std::sync::atomic::Ordering;

const MAX_INPUTS: usize = 4;

struct Args {
    ndi: Vec<String>,
    ndi_auto: Option<String>,
    synthetic: Option<usize>,
    window: f64,
    quality: u8,
    seconds: f64,
    report: f64,
    verify: bool,
    offsets_ms: Vec<u64>,
}

fn usage(msg: &str) -> ! {
    if !msg.is_empty() {
        eprintln!("error: {msg}\n");
    }
    let doc: String = include_str!("jr-record.rs")
        .lines()
        .take_while(|l| l.starts_with("//!"))
        .map(|l| l.trim_start_matches("//!").trim_start_matches(' ').to_owned() + "\n")
        .collect();
    eprint!("{doc}");
    std::process::exit(if msg.is_empty() { 0 } else { 2 });
}

fn parse() -> Args {
    let mut a = Args {
        ndi: vec![],
        ndi_auto: None,
        synthetic: None,
        window: 60.0,
        quality: 85,
        seconds: 0.0,
        report: 2.0,
        verify: false,
        offsets_ms: vec![],
    };
    let mut it = std::env::args().skip(1).peekable();
    while let Some(k) = it.next() {
        let mut val = |name: &str| it.next().unwrap_or_else(|| usage(&format!("{name} needs a value")));
        match k.as_str() {
            "--ndi" => a.ndi.push(val("--ndi")),
            "--ndi-auto" => {
                a.ndi_auto = Some(match it.peek() {
                    Some(v) if !v.starts_with("--") => it.next().unwrap(),
                    _ => String::new(),
                })
            }
            "--synthetic" => a.synthetic = Some(val("--synthetic").parse().unwrap_or_else(|_| usage("bad --synthetic"))),
            "--window" => a.window = val("--window").parse().unwrap_or_else(|_| usage("bad --window")),
            "--quality" => a.quality = val("--quality").parse().unwrap_or_else(|_| usage("bad --quality")),
            "--seconds" => a.seconds = val("--seconds").parse().unwrap_or_else(|_| usage("bad --seconds")),
            "--report" => a.report = val("--report").parse().unwrap_or_else(|_| usage("bad --report")),
            "--verify" => a.verify = true,
            "--offset-ms" => {
                a.offsets_ms = val("--offset-ms")
                    .split(',')
                    .map(|s| s.trim().parse().unwrap_or_else(|_| usage("bad --offset-ms")))
                    .collect()
            }
            "-h" | "--help" => usage(""),
            _ => usage(&format!("unknown argument {k}")),
        }
    }
    if a.window <= 0.0 || a.report <= 0.0 {
        usage("--window and --report must be positive");
    }
    a
}

/// Resident memory of this process in bytes (current where the OS tells us, else peak).
fn rss_bytes() -> Option<u64> {
    #[cfg(target_os = "macos")]
    unsafe {
        let mut info: libc::proc_taskinfo = std::mem::zeroed();
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        let n = libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, &mut info as *mut _ as *mut libc::c_void, size);
        if n == size {
            return Some(info.pti_resident_size);
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut ru) == 0 {
            return Some(ru.ru_maxrss as u64 * 1024);
        }
    }
    None
}

fn mb(b: usize) -> f64 {
    b as f64 / 1_048_576.0
}

fn main() {
    let a = parse();
    let ndi_needed = !a.ndi.is_empty() || a.ndi_auto.is_some();
    let ndi = if ndi_needed {
        match ndi::Ndi::load() {
            Ok(n) => {
                println!("{} ({})", n.version(), n.library_path());
                Some(n)
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    let mut sources: Vec<SourceKind> = a.ndi.iter().cloned().map(SourceKind::Ndi).collect();
    if let (Some(filter), Some(n)) = (&a.ndi_auto, &ndi) {
        let found = ndi::discover(n, filter, MAX_INPUTS, Duration::from_secs(4)).unwrap_or_default();
        if found.is_empty() {
            eprintln!("no NDI sources found{}", if filter.is_empty() { String::new() } else { format!(" matching {filter:?}") });
            std::process::exit(1);
        }
        for name in found {
            if sources.len() < MAX_INPUTS && !sources.contains(&SourceKind::Ndi(name.clone())) {
                sources.push(SourceKind::Ndi(name));
            }
        }
    }
    if sources.is_empty() {
        for cam in 1..=a.synthetic.unwrap_or(4).min(8) as u8 {
            sources.push(SourceKind::Synthetic { width: 1920, height: 1080, fps: 30, camera: cam });
        }
    }
    if sources.len() > MAX_INPUTS {
        usage("at most 4 sources");
    }

    let cfg = RecorderConfig { window: Duration::from_secs_f64(a.window), jpeg_quality: a.quality, ..Default::default() };
    let inputs: Vec<InputConfig> = sources
        .into_iter()
        .enumerate()
        .map(|(i, s)| InputConfig {
            label: match &s {
                SourceKind::Ndi(n) => n.clone(),
                SourceKind::Synthetic { camera, .. } => format!("synthetic {camera}"),
            },
            source: s,
            offset: Duration::from_millis(a.offsets_ms.get(i).copied().unwrap_or(0)),
        })
        .collect();

    println!("recording {} input(s), window {:.0} s, JPEG q{}:", inputs.len(), a.window, a.quality);
    for (i, ic) in inputs.iter().enumerate() {
        println!("  {}: {}{}", i + 1, ic.label, if ic.offset.is_zero() { String::new() } else { format!(" (offset {} ms)", ic.offset.as_millis()) });
    }

    let mut rec = match Recorder::start(&cfg, inputs, ndi.as_ref()) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    let started = Instant::now();
    let n = rec.inputs.len();
    let mut prev_captured = vec![0u64; n];
    let mut prev_encoded = vec![0u64; n];
    let mut prev_enc_us = vec![0u64; n];
    let mut prev_space_evictions = vec![0u64; n];
    let mut verify_ok = 0u64;
    let mut verify_fail = 0u64;
    let mut dec = Decoder::new().expect("decoder");
    let mut img = YuvImage::default();
    let mut jpeg = Vec::new();
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut t = Instant::now();

    loop {
        std::thread::sleep(Duration::from_secs_f64(a.report));
        let el = t.elapsed().as_secs_f64();
        t = Instant::now();
        let mut total_used = 0usize;
        let mut total_cap = 0usize;
        println!(
            "\n[{:>6.0} s]  {:<3} {:>6} {:>6} {:>6} {:>6} {:>7} {:>6} {:>13} {:>7}  format",
            started.elapsed().as_secs_f64(),
            "in",
            "cap/s",
            "enc/s",
            "enc ms",
            "q drop",
            "src drp",
            "frames",
            "MB used/cap",
            "span s"
        );
        for (i, input) in rec.inputs.iter().enumerate() {
            let s = &input.stats;
            let cap = s.captured.load(Ordering::Relaxed);
            let enc = s.encoded.load(Ordering::Relaxed);
            let enc_us = s.encode_us_total.load(Ordering::Relaxed);
            let d_enc = enc - prev_encoded[i];
            let rs = input.ring.stats();
            total_used += rs.bytes_used;
            total_cap += rs.capacity_bytes;
            let mut flags = String::new();
            if !s.has_signal(Duration::from_secs(1)) {
                flags += "  NO SIGNAL";
            }
            if rs.evicted_by_space > prev_space_evictions[i] {
                flags += "  WINDOW LIMITED BY MEMORY";
            }
            prev_space_evictions[i] = rs.evicted_by_space;
            let thinned = s.rate_skipped.load(Ordering::Relaxed);
            if thinned > 0 {
                flags += &format!("  thinned {thinned} (over max fps)");
            }
            let sized = s.sized_for_mfps.load(Ordering::Relaxed) as f64 / 1000.0;
            println!(
                "             {:<3} {:>6.1} {:>6.1} {:>6.2} {:>6} {:>7} {:>6} {:>6.0}/{:<6.0} {:>7.1}  {}, sized for {:.0} fps{}",
                i + 1,
                (cap - prev_captured[i]) as f64 / el,
                d_enc as f64 / el,
                if d_enc > 0 { (enc_us - prev_enc_us[i]) as f64 / d_enc as f64 / 1000.0 } else { 0.0 },
                s.queue_dropped.load(Ordering::Relaxed),
                s.source_dropped.load(Ordering::Relaxed),
                rs.frames,
                mb(rs.bytes_used),
                mb(rs.capacity_bytes),
                rs.span().as_secs_f64(),
                s.format.lock(),
                sized,
                flags,
            );
            prev_captured[i] = cap;
            prev_encoded[i] = enc;
            prev_enc_us[i] = enc_us;

            if let (true, Some(o), Some(nw)) = (a.verify, rs.oldest_pts_us, rs.newest_pts_us) {
                for _ in 0..5 {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    let pts = o + (rng % ((nw - o).max(1) as u64)) as i64;
                    // None means the frame was evicted between stats() and read: fine.
                    if let Some(m) = input.ring.read_at(pts, &mut jpeg) {
                        match dec.decode(&jpeg, Scale::Quarter, &mut img) {
                            Ok(info) if info.width as u32 == m.width && info.height as u32 == m.height => verify_ok += 1,
                            _ => verify_fail += 1,
                        }
                    }
                }
            }
        }
        let rss = rss_bytes().map(|b| format!("{:.0} MB", b as f64 / 1_048_576.0)).unwrap_or_else(|| "n/a".into());
        print!("             total buffer {:.0}/{:.0} MB, process RSS {}", mb(total_used), mb(total_cap), rss);
        if a.verify {
            print!(", verify {verify_ok} ok / {verify_fail} failed");
        }
        println!();

        if a.seconds > 0.0 && started.elapsed().as_secs_f64() >= a.seconds {
            break;
        }
    }
    rec.stop();
    if a.verify && verify_fail > 0 {
        eprintln!("verification failures: {verify_fail}");
        std::process::exit(1);
    }
}
