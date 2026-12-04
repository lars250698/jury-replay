//! Receives a stream for a few seconds and prints what arrived:
//! `cargo run -p stream --example probe -- rtsp://cam/stream1 [seconds]`
use std::time::{Duration, Instant};

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(url) = args.next() else {
        eprintln!("usage: probe <rtsp|srt|rtmp address> [seconds]");
        std::process::exit(2);
    };
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    let s = stream::Stream::open(&url);
    let (t0, mut n, mut first) = (Instant::now(), 0u64, None);
    while t0.elapsed() < Duration::from_secs(secs) {
        match s.next(Duration::from_millis(200)) {
            stream::Next::Frame(f) => {
                if first.is_none() {
                    first = Some(t0.elapsed());
                    println!("first picture after {:?}: {}x{} {:?}", t0.elapsed(), f.width, f.height, s.info());
                }
                n += 1;
                s.recycle(f);
            }
            stream::Next::Status(why) => println!("{:>6.1} s  {why}", t0.elapsed().as_secs_f64()),
            stream::Next::Timeout => {}
            stream::Next::Ended => {
                println!("the receiving thread ended");
                break;
            }
        }
    }
    if let Some(f) = first {
        let span = t0.elapsed() - f;
        println!("{n} pictures, {:.1} fps, {} dropped", n as f64 / span.as_secs_f64(), s.dropped());
    }
}
