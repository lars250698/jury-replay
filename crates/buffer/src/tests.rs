use super::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const S: Duration = Duration::from_secs(1);

/// Deterministic test content: every byte depends on the seq.
fn payload(seq: u64, len: usize) -> Vec<u8> {
    let mut x = seq.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo)
    }
}

#[test]
fn empty_ring() {
    let r = Ring::with_capacity(S, 1000);
    assert!(r.is_empty());
    assert_eq!(r.meta_at(0), None);
    assert_eq!(r.step_from(0, 1), None);
    assert_eq!(r.stats().span(), Duration::ZERO);
}

#[test]
fn lookup_returns_newest_frame_at_or_before_time() {
    let r = Ring::with_capacity(10 * S, 10_000);
    for (i, pts) in [100, 200, 300].into_iter().enumerate() {
        r.push(pts, 1, 1, None, &payload(i as u64, 10)).unwrap();
    }
    assert_eq!(r.meta_at(99), None, "before oldest");
    assert_eq!(r.meta_at(100).unwrap().seq, 0);
    assert_eq!(r.meta_at(199).unwrap().seq, 0);
    assert_eq!(r.meta_at(200).unwrap().seq, 1);
    assert_eq!(r.meta_at(1_000_000).unwrap().seq, 2, "after newest shows newest");
    let mut buf = Vec::new();
    let m = r.read_at(250, &mut buf).unwrap();
    assert_eq!((m.seq, m.pts_us), (1, 200));
    assert_eq!(buf, payload(1, 10));
}

#[test]
fn step_from_moves_by_frames_and_clamps() {
    let r = Ring::with_capacity(10 * S, 10_000);
    for i in 0..5 {
        r.push(i * 20_000, 1, 1, None, &[i as u8; 4]).unwrap();
    }
    // pts 0, 20k, 40k, 60k, 80k -> seq 0..4
    assert_eq!(r.step_from(40_000, -1).unwrap().seq, 1);
    assert_eq!(r.step_from(45_000, 1).unwrap().seq, 3, "between frames: steps from the frame shown");
    assert_eq!(r.step_from(85_000, 1).unwrap().seq, 4, "clamped at newest");
    assert_eq!(r.step_from(0, -3).unwrap().seq, 0, "clamped at oldest");
    assert_eq!(r.step_from(-5, 1).unwrap().seq, 0, "before oldest: first step lands on oldest");
}

#[test]
fn rejects_non_monotonic_and_oversize() {
    let r = Ring::with_capacity(S, 100);
    r.push(10, 1, 1, None, &[1; 10]).unwrap();
    assert_eq!(r.push(10, 1, 1, None, &[1; 10]), Err(PushError::NotMonotonic));
    assert_eq!(r.push(5, 1, 1, None, &[1; 10]), Err(PushError::NotMonotonic));
    assert_eq!(r.push(20, 1, 1, None, &[1; 101]), Err(PushError::TooLarge));
    assert_eq!(r.push(20, 1, 1, None, &[]), Err(PushError::TooLarge));
    let st = r.stats();
    assert_eq!((st.rejected_not_monotonic, st.rejected_too_large, st.frames), (2, 2, 1));
    // Rejected pushes don't consume sequence numbers.
    assert_eq!(r.push(20, 1, 1, None, &[1; 10]), Ok(1));
}

#[test]
fn unallocated_ring_rejects_frames() {
    let r = Ring::new(S);
    assert_eq!(r.push(1, 1, 1, None, &[1]), Err(PushError::TooLarge));
    r.ensure_capacity(10);
    assert_eq!(r.push(1, 1, 1, None, &[1]), Ok(0));
}

#[test]
fn time_window_evicts_oldest() {
    let r = Ring::with_capacity(Duration::from_millis(100), 1 << 20);
    for i in 0..20i64 {
        r.push(i * 20_000, 1, 1, None, &[0; 100]).unwrap(); // 50 fps
    }
    let st = r.stats();
    // Newest is 380 ms; keep pts >= 280 ms -> 280..380 = 6 frames.
    assert_eq!(st.oldest_pts_us, Some(280_000));
    assert_eq!(st.frames, 6);
    assert_eq!(st.evicted_by_time, 14);
    assert_eq!(st.evicted_by_space, 0);
    r.check_invariants();
}

#[test]
fn shrinking_window_applies_on_next_push() {
    let r = Ring::with_capacity(10 * S, 1 << 20);
    for i in 0..100i64 {
        r.push(i * 10_000, 1, 1, None, &[0; 10]).unwrap();
    }
    assert_eq!(r.len(), 100);
    r.set_window(Duration::from_millis(50));
    r.push(100 * 10_000, 1, 1, None, &[0; 10]).unwrap();
    assert_eq!(r.stats().oldest_pts_us, Some(950_000));
}

#[test]
fn space_eviction_wraps_and_keeps_data_intact() {
    // 1000-byte arena, 300-byte frames: at most 3 fit.
    let r = Ring::with_capacity(100 * S, 1000);
    let mut buf = Vec::new();
    for seq in 0..20u64 {
        assert_eq!(r.push(seq as i64, 1, 1, None, &payload(seq, 300)), Ok(seq));
        r.check_invariants();
        let st = r.stats();
        assert!(st.frames <= 3);
        // Every retained frame reads back exactly.
        let oldest = r.oldest().unwrap().seq;
        for s in oldest..=seq {
            let m = r.read_seq(s, &mut buf).unwrap();
            assert_eq!(m.seq, s);
            assert_eq!(buf, payload(s, 300), "corrupted frame {s}");
        }
        assert!(r.read_seq(oldest.wrapping_sub(1), &mut buf).is_none() || oldest == 0);
    }
    assert!(r.stats().evicted_by_space > 0);
}

#[test]
fn frame_exactly_filling_the_arena() {
    let r = Ring::with_capacity(100 * S, 100);
    for seq in 0..5u64 {
        r.push(seq as i64, 1, 1, None, &payload(seq, 100)).unwrap();
        r.check_invariants();
        assert_eq!(r.len(), 1);
    }
    let mut buf = Vec::new();
    r.read_seq(4, &mut buf).unwrap();
    assert_eq!(buf, payload(4, 100));
}

/// Random frame sizes and timing against a reference model of every push.
#[test]
fn randomized_against_model() {
    for seed in 1..=40u64 {
        let mut rng = Rng(seed * 7919);
        let cap = rng.range(500, 20_000) as usize;
        let window_us = rng.range(1_000, 200_000) as i64;
        let r = Ring::with_capacity(Duration::from_micros(window_us as u64), cap);
        let max_len = (cap / 3).max(1);
        let mut pts = 0i64;
        let mut lens = Vec::new();
        let mut ptss = Vec::new();
        let mut buf = Vec::new();
        for _ in 0..600 {
            pts += rng.range(1, 30_000) as i64;
            let len = rng.range(1, max_len as u64 + 1) as usize;
            let seq = lens.len() as u64;
            assert_eq!(r.push(pts, 1, 1, None, &payload(seq, len)), Ok(seq));
            lens.push(len);
            ptss.push(pts);
            r.check_invariants();

            // Retained frames are a contiguous suffix ending at the newest push.
            let st = r.stats();
            let oldest = r.oldest().unwrap().seq;
            assert_eq!(r.newest().unwrap().seq, seq);
            assert_eq!(st.frames as u64, seq - oldest + 1);
            // Time window respected (the newest frame is always kept).
            assert!(st.frames == 1 || ptss[oldest as usize] >= pts - window_us);
            // Space respected.
            assert!(st.bytes_used <= cap);
            // Not evicting needlessly: the frame just before the oldest was
            // either too old, or keeping it would have needed more space than a
            // wrap can leave free (at most one frame's worth is wasted at the end).
            if oldest > 0 {
                let prev = (oldest - 1) as usize;
                let too_old = ptss[prev] < pts - window_us;
                let space_bound = st.bytes_used + lens[prev] + max_len > cap;
                assert!(too_old || space_bound, "seed {seed}: needless eviction of {prev}");
            }
            // Spot-check content of a few retained frames.
            for _ in 0..3 {
                let s = rng.range(oldest, seq + 1);
                let m = r.read_seq(s, &mut buf).unwrap();
                assert_eq!(buf, payload(s, lens[s as usize]), "seed {seed}: frame {s} corrupted");
                assert_eq!(m.pts_us, ptss[s as usize]);
                // Lookup by time finds the same frame.
                assert_eq!(r.meta_at(m.pts_us).unwrap().seq, s);
            }
        }
    }
}

#[test]
fn ensure_capacity_never_shrinks() {
    let r = Ring::with_capacity(S, 100);
    r.push(1, 1, 1, None, &[1; 50]).unwrap();
    r.ensure_capacity(50);
    assert_eq!((r.len(), r.capacity()), (1, 100));
}

#[test]
fn growing_keeps_footage_even_when_wrapped() {
    // Fill a small arena until it has wrapped several times, then grow it.
    let r = Ring::with_capacity(100 * S, 1000);
    for seq in 0..10u64 {
        r.push(seq as i64, 1, 1, None, &payload(seq, 300)).unwrap();
    }
    let before = r.stats();
    let oldest = r.oldest().unwrap().seq;
    r.ensure_capacity(5000);
    r.check_invariants();
    assert_eq!(r.capacity(), 5000);
    assert_eq!(r.stats().frames, before.frames, "no frames lost");
    let mut buf = Vec::new();
    for s in oldest..10 {
        r.read_seq(s, &mut buf).unwrap();
        assert_eq!(buf, payload(s, 300), "frame {s} damaged by growing");
    }
    // Keeps working afterwards and now holds more.
    for seq in 10..25u64 {
        r.push(seq as i64, 1, 1, None, &payload(seq, 300)).unwrap();
        r.check_invariants();
    }
    assert_eq!(r.stats().frames, 16, "5000 / 300 = 16 frames fit");
    for s in r.oldest().unwrap().seq..25 {
        r.read_seq(s, &mut buf).unwrap();
        assert_eq!(buf, payload(s, 300));
    }
}

#[test]
fn capacity_estimate() {
    // 1080p50, 60 s, 0.11 B/px: 228 KB/frame × 3000 frames ≈ 684 MB.
    let c = capacity_for(1920, 1080, 50.0, Duration::from_secs(60), 0.11);
    assert!((680_000_000..690_000_000).contains(&c), "{c}");
}

/// One writer at full speed, several readers reading random frames by time;
/// every byte read must match what was written for that seq.
#[test]
fn concurrent_readers_never_see_torn_frames() {
    let r = Arc::new(Ring::with_capacity(Duration::from_millis(500), 64 * 1024));
    let stop = Arc::new(AtomicBool::new(false));
    let len_of = |seq: u64| 1000 + (seq as usize * 7919) % 9000;

    let readers: Vec<_> = (0..4)
        .map(|t| {
            let (r, stop) = (r.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut rng = Rng(t + 11);
                let mut buf = Vec::new();
                let mut reads = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let Some(newest) = r.newest() else { continue };
                    let back = rng.range(0, 600_000) as i64;
                    if let Some(m) = r.read_at(newest.pts_us - back, &mut buf) {
                        assert_eq!(buf.len(), len_of(m.seq));
                        assert_eq!(buf, payload(m.seq, m.len), "torn read of frame {}", m.seq);
                        reads += 1;
                    }
                }
                reads
            })
        })
        .collect();

    for seq in 0..20_000u64 {
        r.push(seq as i64 * 1000, 1, 1, None, &payload(seq, len_of(seq))).unwrap();
    }
    stop.store(true, Ordering::Relaxed);
    let total: u64 = readers.into_iter().map(|h| h.join().unwrap()).sum();
    assert!(total > 1000, "readers made too few reads ({total})");
    r.check_invariants();
}

#[test]
fn expire_evicts_without_a_new_frame() {
    let r = Ring::with_capacity(2 * S, 1 << 16);
    for i in 0..10 {
        r.push(i * 100_000, 8, 8, None, &payload(i as u64, 100)).unwrap();
    }
    assert_eq!(r.frame_interval_us(), Some(100_000));
    // Nothing older than now − 2 s yet.
    r.expire(2_500_000);
    assert_eq!(r.oldest().unwrap().pts_us, 500_000);
    r.check_invariants();
    // The source stopped long ago: everything goes, and pushing works again.
    r.expire(10_000_000);
    assert!(r.is_empty());
    assert_eq!(r.frame_interval_us(), None);
    r.push(10_000_000, 8, 8, None, &payload(99, 100)).unwrap();
    r.check_invariants();
    assert_eq!(r.stats().evicted_by_time, 10);
}
