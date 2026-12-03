//! Lists the capture devices: `cargo run -p capture --example devices`.
//! With `--open`, opens each one and reports the chosen mode and a few frames
//! (asks for camera access on first use).

use std::time::{Duration, Instant};

fn main() {
    let open = std::env::args().any(|a| a == "--open");
    let list = capture::devices();
    if list.is_empty() {
        println!("no capture devices");
    }
    for d in &list {
        println!("{}  [{}]", d.name, d.id);
        if !open {
            continue;
        }
        match capture::Device::open(&d.id) {
            Err(e) => println!("  can't open: {e}"),
            Ok(mut dev) => {
                let m = dev.mode();
                println!("  mode: {}x{} {} {:.2} fps{}", m.width, m.height, m.fourcc_str(), m.fps, if m.compressed { " (compressed)" } else { "" });
                let t = Instant::now();
                let mut n = 0;
                while t.elapsed() < Duration::from_secs(3) {
                    match dev.next(Duration::from_millis(500)) {
                        capture::Next::Frame(f) => {
                            if n == 0 {
                                println!("  first frame after {:?}: {}x{} stride {} {:?}", t.elapsed(), f.width, f.height, f.stride, f.format);
                            }
                            n += 1;
                            dev.recycle(f);
                        }
                        capture::Next::Timeout => {}
                        capture::Next::Lost(e) => {
                            println!("  lost: {e}");
                            break;
                        }
                    }
                }
                println!("  {n} frames in {:.1} s, {} dropped", t.elapsed().as_secs_f64(), dev.dropped());
            }
        }
    }
}
