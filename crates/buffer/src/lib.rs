//! Ring buffer of encoded video frames, one per input.
//!
//! Frames (JPEG bytes) are copied into a preallocated byte arena that is
//! written front to back and wraps around. An index of [`FrameMeta`] entries
//! in arrival order makes frames findable by timestamp. Old frames are
//! evicted when they are older than the time window, or when the arena space
//! they occupy is needed for a new frame, whichever comes first.
//!
//! Concurrency: one writer (the input's encoder thread), any number of
//! readers. A short `RwLock` guards the arena and index; readers copy the
//! bytes they need out under the read lock (a ~250 KB copy takes ~20 µs), so
//! neither side waits noticeably at video frame rates.

pub mod clock;

use std::collections::VecDeque;
use std::time::Duration;

use parking_lot::{RwLock, RwLockUpgradableReadGuard};

/// Metadata of one stored frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMeta {
    /// Sequence number, increasing by one per stored frame.
    pub seq: u64,
    /// Presentation time on the shared clock ([`clock::now_us`]), in µs.
    pub pts_us: i64,
    /// Encoded size in bytes.
    pub len: usize,
    pub width: u32,
    pub height: u32,
    /// Sender's own timestamp (NDI, 100 ns units), if it sent one.
    pub sender_ts: Option<i64>,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    meta: FrameMeta,
    offset: usize,
}

/// Why a frame was not stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushError {
    /// Its timestamp is not after the newest stored frame.
    NotMonotonic,
    /// It is larger than the whole arena (or the arena is not allocated yet).
    TooLarge,
}

/// Counters and fill level, for status displays and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RingStats {
    pub frames: usize,
    pub bytes_used: usize,
    pub capacity_bytes: usize,
    pub oldest_pts_us: Option<i64>,
    pub newest_pts_us: Option<i64>,
    pub evicted_by_time: u64,
    pub evicted_by_space: u64,
    pub rejected_not_monotonic: u64,
    pub rejected_too_large: u64,
}

impl RingStats {
    /// Time span currently held (newest − oldest).
    pub fn span(&self) -> Duration {
        match (self.oldest_pts_us, self.newest_pts_us) {
            (Some(a), Some(b)) => Duration::from_micros((b - a).max(0) as u64),
            _ => Duration::ZERO,
        }
    }
}

struct Inner {
    arena: Vec<u8>,
    entries: VecDeque<Entry>,
    /// Where the next frame would be written (if it fits before the end).
    head: usize,
    next_seq: u64,
    window_us: i64,
    bytes_used: usize,
    evicted_by_time: u64,
    evicted_by_space: u64,
    rejected_not_monotonic: u64,
    rejected_too_large: u64,
}

impl Inner {
    fn front_overlaps(&self, start: usize, end: usize) -> bool {
        self.entries.front().is_some_and(|e| e.offset < end && start < e.offset + e.meta.len)
    }

    fn pop_front(&mut self) {
        if let Some(e) = self.entries.pop_front() {
            self.bytes_used -= e.meta.len;
        }
        if self.entries.is_empty() {
            self.head = 0;
        }
    }

    fn index_of_pts(&self, pts_us: i64) -> Option<usize> {
        // Number of entries with pts <= t; the last of those is the answer.
        let n = self.entries.partition_point(|e| e.meta.pts_us <= pts_us);
        n.checked_sub(1)
    }

    fn index_of_seq(&self, seq: u64) -> Option<usize> {
        let first = self.entries.front()?.meta.seq;
        let i = seq.checked_sub(first)? as usize;
        (i < self.entries.len()).then_some(i)
    }

    fn copy_out(&self, i: usize, out: &mut Vec<u8>) -> FrameMeta {
        let e = self.entries[i];
        out.clear();
        out.extend_from_slice(&self.arena[e.offset..e.offset + e.meta.len]);
        e.meta
    }
}

/// Ring buffer of encoded frames for one input. Share it with `Arc<Ring>`.
pub struct Ring {
    inner: RwLock<Inner>,
}

impl Ring {
    /// Create an empty ring. No memory is allocated until [`Ring::ensure_capacity`].
    pub fn new(window: Duration) -> Self {
        Ring {
            inner: RwLock::new(Inner {
                arena: Vec::new(),
                entries: VecDeque::new(),
                head: 0,
                next_seq: 0,
                window_us: duration_us(window),
                bytes_used: 0,
                evicted_by_time: 0,
                evicted_by_space: 0,
                rejected_not_monotonic: 0,
                rejected_too_large: 0,
            }),
        }
    }

    /// Create a ring with an arena of `capacity_bytes`.
    pub fn with_capacity(window: Duration, capacity_bytes: usize) -> Self {
        let r = Ring::new(window);
        r.ensure_capacity(capacity_bytes);
        r
    }

    /// Make the arena at least `bytes` large. Growing keeps every stored frame:
    /// they are copied, oldest first, to the start of the new arena. The
    /// memory is zero-initialised lazily by the OS, so resident memory grows
    /// only as frames are written. Never shrinks.
    ///
    /// Readers keep reading during the copy (a full 4 GB arena takes over a
    /// second): it holds an upgradable lock, which shuts out only other
    /// writers, and takes the exclusive lock just to swap in the new arena.
    /// While the old and the new arena both exist, memory holds both.
    pub fn ensure_capacity(&self, bytes: usize) {
        if self.inner.read().arena.len() >= bytes {
            return;
        }
        let mut new_arena = vec![0u8; bytes];
        let g = self.inner.upgradable_read();
        if g.arena.len() >= bytes {
            return;
        }
        let mut offsets = Vec::with_capacity(g.entries.len());
        let mut at = 0;
        for e in &g.entries {
            let len = e.meta.len;
            new_arena[at..at + len].copy_from_slice(&g.arena[e.offset..e.offset + len]);
            offsets.push(at);
            at += len;
        }
        // Nothing changed meanwhile: the upgradable lock kept writers out.
        let mut g = RwLockUpgradableReadGuard::upgrade(g);
        for (e, offset) in g.entries.iter_mut().zip(offsets) {
            e.offset = offset;
        }
        // The old arena is freed after the lock is released.
        let _old = std::mem::replace(&mut g.arena, new_arena);
        g.head = at;
        drop(g);
    }

    pub fn capacity(&self) -> usize {
        self.inner.read().arena.len()
    }

    /// Change the time window. Shrinking it evicts on the next push.
    pub fn set_window(&self, window: Duration) {
        self.inner.write().window_us = duration_us(window);
    }

    pub fn window(&self) -> Duration {
        Duration::from_micros(self.inner.read().window_us.max(0) as u64)
    }

    /// Drop all frames (keeps the arena).
    pub fn clear(&self) {
        let mut g = self.inner.write();
        g.entries.clear();
        g.head = 0;
        g.bytes_used = 0;
    }

    /// Store one encoded frame. Returns its sequence number.
    pub fn push(
        &self,
        pts_us: i64,
        width: u32,
        height: u32,
        sender_ts: Option<i64>,
        data: &[u8],
    ) -> Result<u64, PushError> {
        let mut g = self.inner.write();
        let len = data.len();
        let cap = g.arena.len();
        if len == 0 || len > cap {
            g.rejected_too_large += 1;
            return Err(PushError::TooLarge);
        }
        if g.entries.back().is_some_and(|e| pts_us <= e.meta.pts_us) {
            g.rejected_not_monotonic += 1;
            return Err(PushError::NotMonotonic);
        }

        // Claim space at `head`, or wrap to 0 if it doesn't fit before the end.
        // Entries are laid out in arrival order going forward from the oldest,
        // so anything we overwrite is at the front of the index.
        let mut start = g.head;
        if start + len > cap {
            // Bytes from head to the end are abandoned: evict whatever lives there.
            while g.front_overlaps(start, cap) {
                g.pop_front();
                g.evicted_by_space += 1;
            }
            start = 0;
        }
        while g.front_overlaps(start, start + len) {
            g.pop_front();
            g.evicted_by_space += 1;
        }
        // pop_front resets head to 0 when the ring empties; we already chose `start`.

        g.arena[start..start + len].copy_from_slice(data);
        let seq = g.next_seq;
        g.next_seq += 1;
        g.entries.push_back(Entry { meta: FrameMeta { seq, pts_us, len, width, height, sender_ts }, offset: start });
        g.bytes_used += len;
        g.head = start + len;

        // Time window: keep frames no older than newest − window.
        let cutoff = pts_us.saturating_sub(g.window_us);
        while g.entries.len() > 1 && g.entries.front().is_some_and(|e| e.meta.pts_us < cutoff) {
            g.pop_front();
            g.evicted_by_time += 1;
        }
        Ok(seq)
    }

    /// Evict frames older than `now_us − window`, also when no new frame
    /// arrives (`push` only evicts by the newest frame). A source that stopped
    /// then loses its footage on schedule instead of keeping it until it
    /// sends again. May leave the ring empty.
    pub fn expire(&self, now_us: i64) {
        let mut g = self.inner.write();
        let cutoff = now_us.saturating_sub(g.window_us);
        while g.entries.front().is_some_and(|e| e.meta.pts_us < cutoff) {
            g.pop_front();
            g.evicted_by_time += 1;
        }
    }

    /// Average time between stored frames (µs), once there are two.
    pub fn frame_interval_us(&self) -> Option<i64> {
        let g = self.inner.read();
        let (first, last) = (g.entries.front()?, g.entries.back()?);
        let n = g.entries.len() as i64 - 1;
        (n > 0).then(|| (last.meta.pts_us - first.meta.pts_us) / n)
    }

    /// Metadata of the frame shown at time `pts_us`: the newest frame with
    /// `pts <= pts_us`. `None` if `pts_us` is before the oldest frame.
    pub fn meta_at(&self, pts_us: i64) -> Option<FrameMeta> {
        let g = self.inner.read();
        g.index_of_pts(pts_us).map(|i| g.entries[i].meta)
    }

    /// Copy out the frame shown at `pts_us` (see [`Ring::meta_at`]).
    pub fn read_at(&self, pts_us: i64, out: &mut Vec<u8>) -> Option<FrameMeta> {
        let g = self.inner.read();
        let i = g.index_of_pts(pts_us)?;
        Some(g.copy_out(i, out))
    }

    /// Copy out the frame with sequence number `seq`, if still stored.
    pub fn read_seq(&self, seq: u64, out: &mut Vec<u8>) -> Option<FrameMeta> {
        let g = self.inner.read();
        let i = g.index_of_seq(seq)?;
        Some(g.copy_out(i, out))
    }

    /// The frame `steps` frames after (positive) or before (negative) the frame
    /// shown at `pts_us`, clamped to what is stored. Used for frame stepping.
    pub fn step_from(&self, pts_us: i64, steps: i64) -> Option<FrameMeta> {
        let g = self.inner.read();
        if g.entries.is_empty() {
            return None;
        }
        let base = g.index_of_pts(pts_us).map(|i| i as i64).unwrap_or(-1);
        let i = (base + steps).clamp(0, g.entries.len() as i64 - 1) as usize;
        Some(g.entries[i].meta)
    }

    pub fn oldest(&self) -> Option<FrameMeta> {
        self.inner.read().entries.front().map(|e| e.meta)
    }

    pub fn newest(&self) -> Option<FrameMeta> {
        self.inner.read().entries.back().map(|e| e.meta)
    }

    pub fn len(&self) -> usize {
        self.inner.read().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn stats(&self) -> RingStats {
        let g = self.inner.read();
        RingStats {
            frames: g.entries.len(),
            bytes_used: g.bytes_used,
            capacity_bytes: g.arena.len(),
            oldest_pts_us: g.entries.front().map(|e| e.meta.pts_us),
            newest_pts_us: g.entries.back().map(|e| e.meta.pts_us),
            evicted_by_time: g.evicted_by_time,
            evicted_by_space: g.evicted_by_space,
            rejected_not_monotonic: g.rejected_not_monotonic,
            rejected_too_large: g.rejected_too_large,
        }
    }

    /// Check internal invariants (tests and debug builds).
    #[doc(hidden)]
    pub fn check_invariants(&self) {
        let g = self.inner.read();
        let cap = g.arena.len();
        let mut sum = 0;
        let mut prev: Option<&Entry> = None;
        for e in &g.entries {
            assert!(e.offset + e.meta.len <= cap, "entry beyond arena");
            if let Some(p) = prev {
                assert_eq!(e.meta.seq, p.meta.seq + 1, "seq gap");
                assert!(e.meta.pts_us > p.meta.pts_us, "pts not increasing");
            }
            sum += e.meta.len;
            prev = Some(e);
        }
        assert_eq!(sum, g.bytes_used, "bytes_used mismatch");
        // No two stored frames may overlap in the arena.
        let mut spans: Vec<(usize, usize)> = g.entries.iter().map(|e| (e.offset, e.offset + e.meta.len)).collect();
        spans.sort_unstable();
        for w in spans.windows(2) {
            assert!(w[0].1 <= w[1].0, "overlapping frames {:?} {:?}", w[0], w[1]);
        }
    }
}

fn duration_us(d: Duration) -> i64 {
    d.as_micros().min(i64::MAX as u128) as i64
}

/// Arena size for a time window, from resolution, frame rate and a JPEG size
/// budget in bytes per pixel (q85 4:2:0 measured ~0.11 B/px on noisy synthetic 1080p).
pub fn capacity_for(width: u32, height: u32, fps: f64, window: Duration, bytes_per_pixel: f64) -> usize {
    let per_frame = width as f64 * height as f64 * bytes_per_pixel;
    (per_frame * fps * window.as_secs_f64()).ceil() as usize
}

#[cfg(test)]
mod tests;
