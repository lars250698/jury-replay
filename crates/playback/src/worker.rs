//! One worker thread per input. In live mode it converts the newest raw
//! frame for display; in replay mode it decodes the requested frame from the
//! ring and then decodes ahead into the cache. Requests are latest-wins:
//! a newer request interrupts the current work list between frames.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use buffer::Ring;
use codec::{Decoder, Scale, Subsampling, YuvImage};
use parking_lot::{Condvar, Mutex};

use crate::{LiveSlot, Notify, Picture};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// Playing: decode the frames after the target.
    Forward,
    /// Paused: decode around the target, alternating after/before.
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Work {
    Live,
    Replay { target: u64, dir: Direction },
}

#[derive(Debug, Clone, Copy)]
struct State {
    generation: u64,
    work: Work,
    scale: Scale,
    stop: bool,
}

/// Shared between the engine (UI thread) and one worker.
pub(crate) struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    pub(crate) cache: Mutex<Cache>,
    pub(crate) live_picture: Mutex<Option<Arc<Picture>>>,
    /// Times the worker restarted after a panic.
    pub(crate) restarts: std::sync::atomic::AtomicU64,
}

impl Shared {
    pub(crate) fn new(cache_bytes: usize) -> Self {
        Shared {
            state: Mutex::new(State { generation: 0, work: Work::Live, scale: Scale::Half, stop: false }),
            wake: Condvar::new(),
            cache: Mutex::new(Cache::new(cache_bytes)),
            restarts: Default::default(),
            live_picture: Mutex::new(None),
        }
    }

    /// Set what the worker should do. Cheap when nothing changed.
    pub(crate) fn request(&self, work: Work, scale: Scale) {
        let mut s = self.state.lock();
        if s.work != work || s.scale != scale {
            s.work = work;
            s.scale = scale;
            s.generation += 1;
            self.wake.notify_one();
        }
    }

    pub(crate) fn stopping(&self) -> bool {
        self.state.lock().stop
    }

    pub(crate) fn stop(&self) {
        self.state.lock().stop = true;
        self.wake.notify_one();
    }

    fn generation(&self) -> u64 {
        self.state.lock().generation
    }
}

fn scale_key(s: Scale) -> u8 {
    match s {
        Scale::Full => 0,
        Scale::Half => 1,
        Scale::Quarter => 2,
    }
}

/// Decoded frames of one input, least recently used evicted first.
pub(crate) struct Cache {
    map: HashMap<(u64, u8), (Arc<Picture>, u64)>,
    bytes: usize,
    budget: usize,
    clock: u64,
    pub(crate) hits: u64,
    pub(crate) misses: u64,
}

impl Cache {
    fn new(budget: usize) -> Self {
        Cache { map: HashMap::new(), bytes: 0, budget, clock: 0, hits: 0, misses: 0 }
    }

    pub(crate) fn get(&mut self, seq: u64, scale: Scale) -> Option<Arc<Picture>> {
        self.clock += 1;
        let c = self.clock;
        match self.map.get_mut(&(seq, scale_key(scale))) {
            Some((p, used)) => {
                *used = c;
                self.hits += 1;
                Some(p.clone())
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    /// Any scale of this frame, without counting it as a hit (a stand-in
    /// while the right scale decodes).
    pub(crate) fn any(&self, seq: u64) -> Option<Arc<Picture>> {
        [Scale::Full, Scale::Half, Scale::Quarter]
            .into_iter()
            .find_map(|s| self.map.get(&(seq, scale_key(s))).map(|(p, _)| p.clone()))
    }

    fn contains(&self, seq: u64, scale: Scale) -> bool {
        self.map.contains_key(&(seq, scale_key(scale)))
    }

    fn insert(&mut self, p: Arc<Picture>) {
        let Some(seq) = p.seq else { return };
        self.clock += 1;
        let key = (seq, scale_key(p.scale));
        self.bytes += p.bytes();
        if let Some((old, _)) = self.map.insert(key, (p, self.clock)) {
            self.bytes -= old.bytes();
        }
        while self.bytes > self.budget && self.map.len() > 1 {
            let (&k, _) = self.map.iter().filter(|(k, _)| **k != key).min_by_key(|(_, (_, used))| *used).unwrap();
            let (old, _) = self.map.remove(&k).unwrap();
            self.bytes -= old.bytes();
        }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Sequence numbers to decode for a request, target first.
fn work_list(target: u64, dir: Direction, ahead: usize) -> Vec<u64> {
    let mut v = vec![target];
    for k in 1..=ahead as u64 {
        v.push(target + k);
        if dir == Direction::Both && target >= k {
            v.push(target - k);
        }
    }
    v
}

pub(crate) fn run(shared: Arc<Shared>, ring: Arc<Ring>, live: LiveSlot, ahead: usize, notify: Notify) {
    let mut dec = Decoder::new().expect("JPEG decoder");
    let mut jpeg = Vec::new();
    let mut last_live: Option<(i64, Scale)> = None;
    let mut done_generation = u64::MAX;
    loop {
        let st = *shared.state.lock();
        if st.stop {
            return;
        }
        match st.work {
            Work::Live => {
                done_generation = u64::MAX;
                let frame = live.lock().clone();
                if let Some(f) = frame
                    && last_live != Some((f.pts_us, st.scale))
                {
                    last_live = Some((f.pts_us, st.scale));
                    let mut img = YuvImage::default();
                    let ok = match st.scale {
                        Scale::Full => img.from_uyvy(&f.as_uyvy(), Subsampling::S422),
                        _ => img.from_uyvy_half(&f.as_uyvy()),
                    };
                    if ok.is_ok() {
                        let p = Picture { id: next_id(), pts_us: f.pts_us, seq: None, scale: st.scale, image: img };
                        *shared.live_picture.lock() = Some(Arc::new(p));
                        notify();
                    }
                }
                // New live frames are polled; a mode change wakes us at once.
                let mut s = shared.state.lock();
                if s.generation == st.generation && !s.stop {
                    shared.wake.wait_for(&mut s, Duration::from_millis(2));
                }
            }
            Work::Replay { target, dir } => {
                if done_generation != st.generation {
                    let mut finished = true;
                    for seq in work_list(target, dir, ahead) {
                        if shared.generation() != st.generation {
                            finished = false;
                            break;
                        }
                        if shared.cache.lock().contains(seq, st.scale) {
                            continue;
                        }
                        let Some(meta) = ring.read_seq(seq, &mut jpeg) else { continue };
                        let mut img = YuvImage::default();
                        if dec.decode(&jpeg, st.scale, &mut img).is_err() {
                            continue;
                        }
                        let p = Picture { id: next_id(), pts_us: meta.pts_us, seq: Some(seq), scale: st.scale, image: img };
                        shared.cache.lock().insert(Arc::new(p));
                        if seq == target {
                            notify();
                        }
                    }
                    if finished {
                        done_generation = st.generation;
                    }
                }
                let mut s = shared.state.lock();
                if s.generation == st.generation && !s.stop {
                    // While playing, frames ahead may not exist yet: look again soon.
                    let wait = if dir == Direction::Forward { 10 } else { 100 };
                    if shared.wake.wait_for(&mut s, Duration::from_millis(wait)).timed_out() {
                        done_generation = u64::MAX;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(seq: u64, bytes: usize) -> Arc<Picture> {
        let image = YuvImage { width: bytes, height: 1, y: vec![0; bytes], ..Default::default() };
        Arc::new(Picture { id: next_id(), pts_us: seq as i64, seq: Some(seq), scale: Scale::Half, image })
    }

    #[test]
    fn cache_evicts_least_recently_used() {
        let mut c = Cache::new(300);
        c.insert(pic(1, 100));
        c.insert(pic(2, 100));
        c.insert(pic(3, 100));
        assert!(c.get(1, Scale::Half).is_some());
        c.insert(pic(4, 100));
        assert!(c.get(2, Scale::Half).is_none(), "2 was least recently used");
        assert!(c.get(1, Scale::Half).is_some());
        assert!(c.get(4, Scale::Half).is_some());
        assert!(c.bytes() <= 300);
        // A frame bigger than the budget is still kept (alone).
        c.insert(pic(5, 1000));
        assert!(c.get(5, Scale::Half).is_some());
        assert!(c.get(4, Scale::Full).is_none());
    }

    #[test]
    fn work_list_order() {
        assert_eq!(work_list(10, Direction::Forward, 3), vec![10, 11, 12, 13]);
        assert_eq!(work_list(10, Direction::Both, 4), vec![10, 11, 9, 12, 8, 13, 7, 14, 6]);
        assert_eq!(work_list(0, Direction::Both, 2), vec![0, 1, 2]);
    }
}
