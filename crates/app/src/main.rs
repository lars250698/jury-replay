//! Phase 0 spike: up to four video sources → JPEG encode → decode → GPU multiview.
//!
//! Sources are synthetic by default, or NDI:
//!   jury-replay                                   four synthetic cameras
//!   jury-replay --ndi "HOST (Cam A)" --ndi ...    up to four named NDI sources
//!   jury-replay --ndi-auto [FILTER]               first four NDI sources found
//!                                                 (names containing FILTER, sorted)
//!
//! Every frame goes through the replay path (JPEG encode + decode) so the
//! spike measures the real per-frame cost. Click a tile or press 1–4 to
//! enlarge it; 0 or Esc returns to the multiview.

mod video;

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use codec::{Decoder, Encoder, Scale, Subsampling, UyvyFrame, YuvImage};
use eframe::egui;
use testsrc::Scene;

const INPUTS: usize = 4;
const SYNTH_FPS: f64 = 30.0;
const SYNTH_LABELS: [&str; INPUTS] = ["Front", "Side left", "Side right", "Overhead"];
/// A tile shows "No signal" when its source has sent nothing for this long.
const NO_SIGNAL_AFTER: Duration = Duration::from_secs(1);

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

fn since_start_ms() -> u64 {
    START.elapsed().as_millis() as u64
}

/// What feeds one tile.
#[derive(Clone)]
enum SourceSpec {
    Synthetic,
    Ndi(String),
    None,
}

/// Latest decoded frame of one source, plus counters for the overlay.
#[derive(Default)]
struct Slot {
    frame: Mutex<Option<(u64, Arc<YuvImage>)>>,
    label: Mutex<String>,
    /// Format line, e.g. "1920x1080 UYVY 30/1".
    info: Mutex<String>,
    /// `since_start_ms()` of the last frame; 0 = never.
    last_frame_ms: AtomicU64,
    produced: AtomicU64,
    dropped: AtomicU64,
    encode_us: AtomicU64,
    decode_us: AtomicU64,
    jpeg_bytes: AtomicU64,
}

/// Encode to JPEG and decode again, as the replay path will, then publish.
struct Pipeline {
    enc: Encoder,
    dec: Decoder,
    jpeg: Vec<u8>,
    n: u64,
}

impl Pipeline {
    fn new() -> Self {
        Pipeline {
            enc: Encoder::new(85, Subsampling::S420).expect("JPEG encoder"),
            dec: Decoder::new().expect("JPEG decoder"),
            jpeg: Vec::new(),
            n: 0,
        }
    }

    fn process(&mut self, f: &UyvyFrame<'_>, scale: &AtomicU8, slot: &Slot, ctx: &egui::Context) {
        let t0 = Instant::now();
        if let Err(e) = self.enc.encode_uyvy(f, &mut self.jpeg) {
            eprintln!("encode failed: {e}");
            return;
        }
        let t1 = Instant::now();
        let s = if scale.load(Ordering::Relaxed) == 0 { Scale::Full } else { Scale::Half };
        let mut img = YuvImage::default();
        if let Err(e) = self.dec.decode(&self.jpeg, s, &mut img) {
            eprintln!("decode failed: {e}");
            return;
        }
        let t2 = Instant::now();
        slot.encode_us.store((t1 - t0).as_micros() as u64, Ordering::Relaxed);
        slot.decode_us.store((t2 - t1).as_micros() as u64, Ordering::Relaxed);
        slot.jpeg_bytes.store(self.jpeg.len() as u64, Ordering::Relaxed);
        *slot.frame.lock().unwrap() = Some((self.n, Arc::new(img)));
        slot.last_frame_ms.store(since_start_ms().max(1), Ordering::Relaxed);
        slot.produced.fetch_add(1, Ordering::Relaxed);
        self.n += 1;
        ctx.request_repaint();
    }
}

fn spawn_synthetic(idx: usize, slot: Arc<Slot>, scale: Arc<AtomicU8>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    *slot.label.lock().unwrap() = SYNTH_LABELS[idx].to_owned();
    *slot.info.lock().unwrap() = "synthetic 1920x1080 30/1".to_owned();
    std::thread::Builder::new()
        .name(format!("synth-{}", idx + 1))
        .spawn(move || {
            let mut scene = Scene::new(1920, 1080, idx as u8 + 1);
            let mut pipe = Pipeline::new();
            let mut uyvy = Vec::new();
            let period = Duration::from_secs_f64(1.0 / SYNTH_FPS);
            let start = Instant::now();
            let mut n: u64 = 0;
            while !stop.load(Ordering::Relaxed) {
                let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
                scene.render_uyvy(n, (wall.as_millis() % 86_400_000) as u64, SYNTH_FPS, &mut uyvy);
                let f = UyvyFrame { width: 1920, height: 1080, stride: 3840, data: &uyvy };
                pipe.process(&f, &scale, &slot, &ctx);
                n += 1;
                if let Some(wait) = (start + period.mul_f64(n as f64)).checked_duration_since(Instant::now()) {
                    std::thread::sleep(wait);
                }
            }
        })
        .expect("spawn source thread");
}

fn spawn_ndi(
    idx: usize,
    ndi: ndi::Ndi,
    source: String,
    slot: Arc<Slot>,
    scale: Arc<AtomicU8>,
    stop: Arc<AtomicBool>,
    ctx: egui::Context,
) {
    *slot.label.lock().unwrap() = source.clone();
    *slot.info.lock().unwrap() = "connecting".to_owned();
    std::thread::Builder::new()
        .name(format!("ndi-{}", idx + 1))
        .spawn(move || {
            let mut rx = match ndi::Receiver::new(&ndi, &source, &format!("Jury Replay {}", idx + 1)) {
                Ok(r) => r,
                Err(e) => {
                    *slot.info.lock().unwrap() = format!("error: {e}");
                    return;
                }
            };
            let mut pipe = Pipeline::new();
            let mut last_stats = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                match rx.capture(200) {
                    ndi::Capture::Video(f) => {
                        if !f.is_uyvy() {
                            *slot.info.lock().unwrap() = format!("unsupported format {}", f.fourcc_str());
                            continue;
                        }
                        let (n, d) = f.frame_rate();
                        let info = format!("{}x{} {} {}/{}", f.width(), f.height(), f.fourcc_str(), n, d);
                        let uy = UyvyFrame { width: f.width(), height: f.height(), stride: f.stride(), data: f.data() };
                        pipe.process(&uy, &scale, &slot, &ctx);
                        if last_stats.elapsed() > Duration::from_secs(1) {
                            *slot.info.lock().unwrap() = info;
                        }
                    }
                    ndi::Capture::Timeout | ndi::Capture::Changed => {}
                    ndi::Capture::Error => {
                        *slot.info.lock().unwrap() = "connection lost, retrying".to_owned();
                    }
                }
                if last_stats.elapsed() > Duration::from_secs(1) {
                    let (_, dropped) = rx.video_stats();
                    slot.dropped.store(dropped.max(0) as u64, Ordering::Relaxed);
                    last_stats = Instant::now();
                }
            }
        })
        .expect("spawn NDI thread");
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
    fn new(cc: &eframe::CreationContext<'_>, specs: Vec<SourceSpec>, ndi: Option<ndi::Ndi>) -> Self {
        let rs = cc.wgpu_render_state.as_ref().expect("wgpu backend required");
        video::VideoRenderer::install(rs);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let stop = Arc::new(AtomicBool::new(false));
        let slots: Vec<_> = (0..INPUTS).map(|_| Arc::new(Slot::default())).collect();
        let scales: Vec<_> = (0..INPUTS).map(|_| Arc::new(AtomicU8::new(1))).collect();
        for (i, spec) in specs.into_iter().enumerate().take(INPUTS) {
            let (slot, scale, stop, ctx) = (slots[i].clone(), scales[i].clone(), stop.clone(), cc.egui_ctx.clone());
            match spec {
                SourceSpec::Synthetic => spawn_synthetic(i, slot, scale, stop, ctx),
                SourceSpec::Ndi(name) => {
                    spawn_ndi(i, ndi.clone().expect("NDI loaded"), name, slot, scale, stop, ctx)
                }
                SourceSpec::None => *slot.label.lock().unwrap() = "(not configured)".to_owned(),
            }
        }
        // Keep "No signal" overlays up to date even when no frames arrive.
        let ctx = cc.egui_ctx.clone();
        let stop2 = stop.clone();
        std::thread::spawn(move || {
            while !stop2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(250));
                ctx.request_repaint();
            }
        });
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
            s.store(if e == Some(i) { 0 } else { 1 }, Ordering::Relaxed);
        }
    }

    fn tile(&mut self, ui: &mut egui::Ui, idx: usize, rect: egui::Rect) {
        let rect = video::fit_16_9(rect.shrink(3.0));
        let resp = ui.interact(rect, ui.scope_id().with(("tile", idx)), egui::Sense::click());
        if resp.clicked() {
            self.set_enlarged(if self.enlarged == Some(idx) { None } else { Some(idx) });
        }
        let slot = &self.slots[idx];
        let latest = slot.frame.lock().unwrap().clone();
        let has_frame = latest.is_some();
        let frame = match latest {
            Some((n, img)) if self.uploaded[idx] != Some(n) => {
                self.uploaded[idx] = Some(n);
                Some(img)
            }
            _ => None,
        };
        let last = slot.last_frame_ms.load(Ordering::Relaxed);
        let no_signal = last == 0 || since_start_ms().saturating_sub(last) > NO_SIGNAL_AFTER.as_millis() as u64;

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, egui::Color32::BLACK);
        if has_frame {
            painter.add(egui_wgpu::Callback::new_paint_callback(
                rect,
                video::TileCallback { tile: idx, frame, dim: 1.0 },
            ));
        }
        if no_signal {
            // Dim the last frame and say so.
            painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(170));
            let red = egui::Color32::from_rgb(235, 80, 80);
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, "No signal", egui::FontId::proportional(28.0), red);
            painter.rect_stroke(rect, 0.0, egui::Stroke::new(2.0, red), egui::StrokeKind::Inside);
        }
        let label = format!("{}  {}", idx + 1, slot.label.lock().unwrap());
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
            ui.label(egui::RichText::new(format!("UI {:.0} fps", self.ui_fps)).monospace().size(12.0));
            for i in 0..INPUTS {
                let sl = &self.slots[i];
                let s = format!(
                    "C{}  {:>4.1} fps  enc {:.1} ms  dec {:.1} ms  {:>3} KB  dropped {}  · {}",
                    i + 1,
                    self.src_fps[i],
                    sl.encode_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    sl.decode_us.load(Ordering::Relaxed) as f64 / 1000.0,
                    sl.jpeg_bytes.load(Ordering::Relaxed) / 1024,
                    sl.dropped.load(Ordering::Relaxed),
                    sl.info.lock().unwrap(),
                );
                ui.label(egui::RichText::new(s).monospace().size(12.0));
            }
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

/// Parse the command line into four tile specs (and an NDI runtime if needed).
fn configure() -> Result<(Vec<SourceSpec>, Option<ndi::Ndi>), String> {
    let mut named = Vec::new();
    let mut auto: Option<String> = None;
    let mut it = std::env::args().skip(1).peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ndi" => named.push(it.next().ok_or("--ndi needs a source name")?),
            "--ndi-auto" => {
                let filter = match it.peek() {
                    Some(v) if !v.starts_with("--") => it.next().unwrap(),
                    _ => String::new(),
                };
                auto = Some(filter);
            }
            "-h" | "--help" => {
                let doc: String = include_str!("main.rs")
                    .lines()
                    .take_while(|l| l.starts_with("//!"))
                    .map(|l| l.trim_start_matches("//!").trim_start().to_owned() + "\n")
                    .collect();
                print!("{doc}");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other} (try --help)")),
        }
    }
    if named.is_empty() && auto.is_none() {
        return Ok((vec![SourceSpec::Synthetic; INPUTS], None));
    }
    let ndi = ndi::Ndi::load().map_err(|e| e.to_string())?;
    eprintln!("{} ({})", ndi.version(), ndi.library_path());
    if let Some(filter) = auto {
        let found = ndi::discover(&ndi, &filter, INPUTS, Duration::from_secs(4)).map_err(|e| e.to_string())?;
        eprintln!("found {} NDI source(s){}:", found.len(), if filter.is_empty() { String::new() } else { format!(" matching {filter:?}") });
        for n in &found {
            eprintln!("  {n}");
        }
        for n in found {
            if named.len() < INPUTS && !named.contains(&n) {
                named.push(n);
            }
        }
    }
    if named.len() > INPUTS {
        return Err(format!("at most {INPUTS} sources"));
    }
    let mut specs: Vec<SourceSpec> = named.into_iter().map(SourceSpec::Ndi).collect();
    specs.resize(INPUTS, SourceSpec::None);
    Ok((specs, Some(ndi)))
}

fn main() -> eframe::Result {
    LazyLock::force(&START);
    let (specs, ndi) = match configure() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Jury Replay (Phase 0 spike)")
            .with_inner_size([1600.0, 950.0]),
        ..Default::default()
    };
    eframe::run_native("jury-replay", options, Box::new(move |cc| Ok(Box::new(SpikeApp::new(cc, specs, ndi)))))
}
