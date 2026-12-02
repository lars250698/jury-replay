//! Phase 0 spike: four synthetic cameras → JPEG encode → decode → GPU multiview.
//!
//! This exercises the full replay-path pipeline (encode + decode per frame)
//! and the wgpu YUV renderer before NDI is available. Click a tile or press
//! 1–4 to enlarge it; 0 or Esc returns to the multiview.

mod video;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use codec::{Decoder, Encoder, Scale, Subsampling, UyvyFrame, YuvImage};
use eframe::egui;
use testsrc::Scene;

const INPUTS: usize = 4;
const FPS: f64 = 50.0;
const LABELS: [&str; INPUTS] = ["Front", "Side left", "Side right", "Overhead"];

/// Latest decoded frame of one source, plus counters for the overlay.
#[derive(Default)]
struct Slot {
    frame: Mutex<Option<(u64, Arc<YuvImage>)>>,
    produced: AtomicU64,
    encode_us: AtomicU64,
    decode_us: AtomicU64,
    jpeg_bytes: AtomicU64,
}

fn now_ms_since_midnight() -> u64 {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    (d.as_millis() % 86_400_000) as u64
}

fn spawn_source(idx: usize, slot: Arc<Slot>, scale: Arc<AtomicU8>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    std::thread::Builder::new()
        .name(format!("source-{}", idx + 1))
        .spawn(move || {
            let mut scene = Scene::new(1920, 1080, idx as u8 + 1);
            let mut enc = Encoder::new(85, Subsampling::S420).unwrap();
            let mut dec = Decoder::new().unwrap();
            let mut uyvy = Vec::new();
            let mut jpeg = Vec::new();
            let period = Duration::from_secs_f64(1.0 / FPS);
            let start = Instant::now();
            let mut n: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                scene.render_uyvy(n, now_ms_since_midnight(), FPS, &mut uyvy);
                let t0 = Instant::now();
                let f = UyvyFrame { width: 1920, height: 1080, stride: 3840, data: &uyvy };
                enc.encode_uyvy(&f, &mut jpeg).unwrap();
                let t1 = Instant::now();
                let s = match scale.load(Ordering::Relaxed) {
                    0 => Scale::Full,
                    _ => Scale::Half,
                };
                let mut img = YuvImage::default();
                dec.decode(&jpeg, s, &mut img).unwrap();
                let t2 = Instant::now();
                slot.encode_us.store((t1 - t0).as_micros() as u64, Ordering::Relaxed);
                slot.decode_us.store((t2 - t1).as_micros() as u64, Ordering::Relaxed);
                slot.jpeg_bytes.store(jpeg.len() as u64, Ordering::Relaxed);
                *slot.frame.lock().unwrap() = Some((n, Arc::new(img)));
                slot.produced.fetch_add(1, Ordering::Relaxed);
                ctx.request_repaint();
                n += 1;
                let next = start + period.mul_f64(n as f64);
                if let Some(wait) = next.checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
        })
        .expect("spawn source thread");
}

struct SpikeApp {
    slots: Vec<Arc<Slot>>,
    /// Per source: 1 = decode at half size (multiview), 0 = full size (enlarged).
    scales: Vec<Arc<AtomicU8>>,
    stop: Arc<AtomicBool>,
    uploaded: [Option<u64>; INPUTS],
    enlarged: Option<usize>,
    stats_t: Instant,
    stats_frames: u64,
    stats_produced: [u64; INPUTS],
    ui_fps: f64,
    src_fps: [f64; INPUTS],
}

impl SpikeApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let rs = cc.wgpu_render_state.as_ref().expect("wgpu backend required");
        video::VideoRenderer::install(rs);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let stop = Arc::new(AtomicBool::new(false));
        let slots: Vec<_> = (0..INPUTS).map(|_| Arc::new(Slot::default())).collect();
        let scales: Vec<_> = (0..INPUTS).map(|_| Arc::new(AtomicU8::new(1))).collect();
        for i in 0..INPUTS {
            spawn_source(i, slots[i].clone(), scales[i].clone(), stop.clone(), cc.egui_ctx.clone());
        }
        SpikeApp {
            slots,
            scales,
            stop,
            uploaded: [None; INPUTS],
            enlarged: None,
            stats_t: Instant::now(),
            stats_frames: 0,
            stats_produced: [0; INPUTS],
            ui_fps: 0.0,
            src_fps: [0.0; INPUTS],
        }
    }

    fn set_enlarged(&mut self, e: Option<usize>) {
        self.enlarged = e;
        for (i, s) in self.scales.iter().enumerate() {
            let full = e == Some(i);
            s.store(if full { 0 } else { 1 }, Ordering::Relaxed);
        }
    }

    fn tile(&mut self, ui: &mut egui::Ui, idx: usize, rect: egui::Rect) {
        let rect = video::fit_16_9(rect.shrink(3.0));
        let resp = ui.interact(rect, ui.scope_id().with(("tile", idx)), egui::Sense::click());
        if resp.clicked() {
            self.set_enlarged(if self.enlarged == Some(idx) { None } else { Some(idx) });
        }
        let latest = self.slots[idx].frame.lock().unwrap().clone();
        let frame = match latest {
            Some((n, img)) if self.uploaded[idx] != Some(n) => {
                self.uploaded[idx] = Some(n);
                Some(img)
            }
            _ => None,
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, egui::Color32::BLACK);
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            video::TileCallback { tile: idx, frame, dim: 1.0 },
        ));
        let label = format!("{}  {}", idx + 1, LABELS[idx]);
        let galley = painter.layout_no_wrap(label, egui::FontId::proportional(18.0), egui::Color32::WHITE);
        let bg = egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 8.0), galley.size() + egui::vec2(12.0, 6.0));
        painter.rect_filled(bg, 4.0, egui::Color32::from_black_alpha(160));
        painter.galley(bg.min + egui::vec2(6.0, 3.0), galley, egui::Color32::WHITE);
    }

    fn update_stats(&mut self) {
        self.stats_frames += 1;
        let el = self.stats_t.elapsed().as_secs_f64();
        if el >= 1.0 {
            self.ui_fps = self.stats_frames as f64 / el;
            for i in 0..INPUTS {
                let p = self.slots[i].produced.load(Ordering::Relaxed);
                self.src_fps[i] = (p - self.stats_produced[i]) as f64 / el;
                self.stats_produced[i] = p;
            }
            self.stats_frames = 0;
            self.stats_t = Instant::now();
        }
    }
}

impl eframe::App for SpikeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.update_stats();
        let keys = [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4];
        for (i, k) in keys.iter().enumerate() {
            if ui.input(|inp| inp.key_pressed(*k)) {
                self.set_enlarged(Some(i));
            }
        }
        if ui.input(|i| i.key_pressed(egui::Key::Num0) || i.key_pressed(egui::Key::Escape)) {
            self.set_enlarged(None);
        }

        egui::Panel::bottom("stats").show(ui, |ui| {
            let mut s = format!("UI {:.0} fps   ", self.ui_fps);
            for i in 0..INPUTS {
                let sl = &self.slots[i];
                s += &format!(
                    "| C{} {:.0} fps  enc {:.1} ms  dec {:.1} ms  {} KB  ",
                    i + 1,
                    self.src_fps[i],
                    sl.encode_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    sl.decode_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    sl.jpeg_bytes.load(Ordering::Relaxed) / 1024
                );
            }
            ui.label(egui::RichText::new(s).monospace().size(12.0));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            let area = ui.available_rect_before_wrap();
            match self.enlarged {
                Some(i) => self.tile(ui, i, area),
                None => {
                    // Fit the whole 2×2 grid as one 16:9 block so tiles stay together.
                    let area = video::fit_16_9(area);
                    let half = area.size() / 2.0;
                    for i in 0..INPUTS {
                        let off = egui::vec2((i % 2) as f32 * half.x, (i / 2) as f32 * half.y);
                        self.tile(ui, i, egui::Rect::from_min_size(area.min + off, half));
                    }
                }
            }
        });
    }

    fn on_exit(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Jury Replay (Phase 0 spike)")
            .with_inner_size([1600.0, 950.0]),
        ..Default::default()
    };
    eframe::run_native("jury-replay", options, Box::new(|cc| Ok(Box::new(SpikeApp::new(cc)))))
}
