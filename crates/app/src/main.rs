//! Jury Replay, Phase 2 test build: recording + playback engine + multiview.
//! The full jury screen (big buttons, polished timeline) comes in Phase 3.
//!
//! Sources are synthetic by default, or NDI:
//!   jury-replay                                   four synthetic 1080p30 cameras
//!   jury-replay --ndi "HOST (Cam A)" --ndi ...    up to four named NDI sources
//!   jury-replay --ndi-auto [FILTER]               first four NDI sources found
//!                                                 (names containing FILTER, sorted)
//!   --window 60                                   seconds of footage kept
//!
//! Keys: Enter live · ← or J back 5 s · Space play/pause · S slow motion
//!       , / . frame step · 1–4 enlarge · 0 or Esc all cameras
//! Mouse: click a camera to enlarge · click/drag the timeline · wheel steps frames

mod video;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui;
use playback::{Action, Engine, EngineConfig, EngineInput, Mode, View};
use recorder::{InputConfig, Recorder, RecorderConfig, SourceKind};

const INPUTS: usize = 4;
const SYNTH_LABELS: [&str; INPUTS] = ["Front", "Side left", "Side right", "Overhead"];
/// A live tile shows "No signal" when its source has sent nothing for this long.
const NO_SIGNAL_AFTER: Duration = Duration::from_secs(1);
/// Mouse-wheel distance (points) per frame step.
const WHEEL_STEP: f32 = 24.0;

const LIVE_RED: egui::Color32 = egui::Color32::from_rgb(225, 50, 50);
const REPLAY_AMBER: egui::Color32 = egui::Color32::from_rgb(240, 170, 30);

struct Options {
    inputs: Vec<InputConfig>,
    ndi: Option<ndi::Ndi>,
    window: Duration,
}

struct ReplayApp {
    recorder: Recorder,
    engine: Engine,
    labels: Vec<String>,
    /// Picture id last uploaded per tile.
    uploaded: [Option<u64>; INPUTS],
    enlarged: Option<usize>,
    wheel: f32,
    stats_t: Instant,
    stats_frames: u64,
    stats_prev: Vec<(u64, u64, u64)>,
    ui_fps: f64,
    input_lines: Vec<String>,
}

impl ReplayApp {
    fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Result<Self, String> {
        let rs = cc.wgpu_render_state.as_ref().ok_or("wgpu backend required")?;
        video::VideoRenderer::install(rs);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let labels = opts.inputs.iter().map(|i| i.label.clone()).collect();
        let cfg = RecorderConfig { window: opts.window, ..Default::default() };
        let recorder = Recorder::start(&cfg, opts.inputs, opts.ndi.as_ref())?;
        let ctx = cc.egui_ctx.clone();
        let engine = Engine::new(
            recorder.inputs.iter().map(EngineInput::from).collect(),
            EngineConfig::default(),
            Arc::new(move || ctx.request_repaint()),
        );
        // Keep "No signal" and the timeline current even when no frames arrive.
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                ctx.request_repaint();
            }
        });
        let n = recorder.inputs.len();
        Ok(ReplayApp {
            recorder,
            engine,
            labels,
            uploaded: [None; INPUTS],
            enlarged: None,
            wheel: 0.0,
            stats_t: Instant::now(),
            stats_frames: 0,
            stats_prev: vec![(0, 0, 0); n],
            ui_fps: 0.0,
            input_lines: vec![String::new(); n],
        })
    }

    fn set_enlarged(&mut self, e: Option<usize>) {
        self.enlarged = e.filter(|&i| i < INPUTS);
        self.engine.set_focus(self.enlarged);
    }

    fn handle_input(&mut self, ui: &egui::Ui) {
        let (actions, enlarge, scroll) = ui.input(|i| {
            let mut a = Vec::new();
            let mut enlarge = None;
            let p = |k| i.key_pressed(k);
            if p(egui::Key::Enter) {
                a.push(Action::Live);
            }
            if p(egui::Key::ArrowLeft) || p(egui::Key::J) {
                a.push(Action::Back);
            }
            if p(egui::Key::Space) {
                a.push(Action::PlayPause);
            }
            if p(egui::Key::S) {
                a.push(Action::ToggleSlow);
            }
            if p(egui::Key::Comma) {
                a.push(Action::Step(-1));
            }
            if p(egui::Key::Period) {
                a.push(Action::Step(1));
            }
            for (n, k) in [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4].into_iter().enumerate() {
                if p(k) {
                    enlarge = Some(Some(n));
                }
            }
            if p(egui::Key::Num0) || p(egui::Key::Escape) {
                enlarge = Some(None);
            }
            (a, enlarge, i.smooth_scroll_delta().y)
        });
        for a in actions {
            self.engine.act(a);
        }
        if let Some(e) = enlarge {
            self.set_enlarged(e);
        }
        // Wheel steps frames once in replay (up = back in time).
        if self.engine.mode() != Mode::Live && scroll != 0.0 {
            self.wheel += scroll;
            while self.wheel.abs() >= WHEEL_STEP {
                let dir = -self.wheel.signum();
                self.engine.act(Action::Step(dir as i64));
                self.wheel += dir * WHEEL_STEP;
            }
        } else {
            self.wheel = 0.0;
        }
    }

    fn status_bar(&self, ui: &mut egui::Ui, v: &View) {
        ui.horizontal(|ui| {
            let (text, color) = match v.mode {
                Mode::Live => ("● LIVE".to_owned(), LIVE_RED),
                Mode::Paused | Mode::Playing => {
                    let b = v.behind.unwrap_or_default().as_secs_f64();
                    let state = if v.mode == Mode::Paused { "❚❚" } else { "▶" };
                    (format!("{state} REPLAY  −{:02}:{:04.1}", (b / 60.0) as u64, b % 60.0), REPLAY_AMBER)
                }
            };
            ui.label(egui::RichText::new(text).size(30.0).strong().color(color));
            if v.slow {
                ui.add_space(24.0);
                let rate = self.engine.config().slow_rate;
                ui.label(egui::RichText::new(format!("SLOW {rate}×")).size(24.0).strong().color(egui::Color32::BLACK).background_color(REPLAY_AMBER));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(egui::RichText::new("Enter live · ← back 5 s · Space play/pause · S slow · , . step · 1–4 enlarge").size(14.0).weak());
            });
        });
    }

    /// Timeline from the oldest footage to now. Click or drag to scrub.
    fn timeline(&mut self, ui: &mut egui::Ui, v: &View) {
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 44.0), egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let bar = rect.shrink2(egui::vec2(8.0, 12.0));
        painter.rect_filled(bar, 4.0, egui::Color32::from_gray(45));
        let Some(oldest) = v.bounds.oldest else { return };
        let span = (v.now - oldest).max(1) as f32;
        let x_of = |pts: i64| bar.left() + bar.width() * ((pts - oldest) as f32 / span).clamp(0.0, 1.0);
        // Stored footage.
        if let Some(newest) = v.bounds.newest {
            let filled = egui::Rect::from_x_y_ranges(bar.left()..=x_of(newest), bar.y_range());
            painter.rect_filled(filled, 4.0, egui::Color32::from_gray(80));
        }
        let (x, color) = match v.position {
            Some(p) => (x_of(p), REPLAY_AMBER),
            None => (bar.right(), LIVE_RED),
        };
        painter.rect_filled(egui::Rect::from_center_size(egui::pos2(x, bar.center().y), egui::vec2(6.0, rect.height() - 6.0)), 2.0, color);
        let secs = (v.now - oldest) as f64 / 1e6;
        let font = egui::FontId::proportional(12.0);
        painter.text(rect.left_bottom() + egui::vec2(8.0, -1.0), egui::Align2::LEFT_BOTTOM, format!("{secs:.0} s ago"), font.clone(), egui::Color32::GRAY);
        painter.text(rect.right_bottom() + egui::vec2(-8.0, -1.0), egui::Align2::RIGHT_BOTTOM, "now", font, egui::Color32::GRAY);

        if (resp.clicked() || resp.dragged())
            && let Some(p) = resp.interact_pointer_pos()
        {
            let frac = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0) as f64;
            self.engine.act(Action::Seek(oldest + (frac * span as f64) as i64));
        }
    }

    fn tile(&mut self, ui: &mut egui::Ui, idx: usize, rect: egui::Rect, v: &View) {
        let rect = video::fit_16_9(rect.shrink(3.0));
        let resp = ui.interact(rect, ui.scope_id().with(("tile", idx)), egui::Sense::click());
        if resp.clicked() {
            self.set_enlarged(if self.enlarged == Some(idx) { None } else { Some(idx) });
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, egui::Color32::BLACK);
        let input = self.recorder.inputs.get(idx);
        let picture = v.tiles.get(idx).cloned().flatten();
        if let Some(p) = &picture {
            let upload = (self.uploaded[idx] != Some(p.id)).then(|| p.clone());
            self.uploaded[idx] = Some(p.id);
            painter.add(egui_wgpu::Callback::new_paint_callback(rect, video::TileCallback { tile: idx, frame: upload, dim: 1.0 }));
        }
        let message = match input {
            None => Some("Not configured"),
            Some(i) if v.mode == Mode::Live && !i.stats.has_signal(NO_SIGNAL_AFTER) => Some("No signal"),
            Some(_) if picture.is_none() && v.mode != Mode::Live => Some("No footage at this time"),
            _ => None,
        };
        let mode_color = if v.mode == Mode::Live { LIVE_RED } else { REPLAY_AMBER };
        let border = if message.is_some() { egui::Color32::from_gray(90) } else { mode_color };
        if let Some(m) = message {
            if picture.is_some() {
                painter.rect_filled(rect, 0.0, egui::Color32::from_black_alpha(170));
            }
            painter.text(rect.center(), egui::Align2::CENTER_CENTER, m, egui::FontId::proportional(28.0), egui::Color32::from_gray(200));
        }
        painter.rect_stroke(rect, 0.0, egui::Stroke::new(3.0, border), egui::StrokeKind::Inside);
        let label = format!("{}  {}", idx + 1, self.labels.get(idx).map_or("", |s| s.as_str()));
        let galley = painter.layout_no_wrap(label, egui::FontId::proportional(18.0), egui::Color32::WHITE);
        let bg = egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 8.0), galley.size() + egui::vec2(12.0, 6.0));
        painter.rect_filled(bg, 4.0, egui::Color32::from_black_alpha(160));
        painter.galley(bg.min + egui::vec2(6.0, 3.0), galley, egui::Color32::WHITE);
    }

    /// Developer figures (hidden in jury mode from Phase 3 on).
    fn update_stats(&mut self) {
        self.stats_frames += 1;
        let el = self.stats_t.elapsed().as_secs_f64();
        if el < 1.0 {
            return;
        }
        self.ui_fps = self.stats_frames as f64 / el;
        for (i, input) in self.recorder.inputs.iter().enumerate() {
            let s = &input.stats;
            let (cap, enc, enc_us) =
                (s.captured.load(Ordering::Relaxed), s.encoded.load(Ordering::Relaxed), s.encode_us_total.load(Ordering::Relaxed));
            let (pc, pe, pu) = self.stats_prev[i];
            let rs = input.ring.stats();
            let c = self.engine.cache_stats(i);
            self.input_lines[i] = format!(
                "C{}  {:>4.1} fps  enc {:.1} ms  drops q{} src{}  buffer {:>4.1} s {:>4.0} MB  cache {:>3.0} MB  · {}",
                i + 1,
                (cap - pc) as f64 / el,
                if enc > pe { (enc_us - pu) as f64 / (enc - pe) as f64 / 1000.0 } else { 0.0 },
                s.queue_dropped.load(Ordering::Relaxed),
                s.source_dropped.load(Ordering::Relaxed),
                rs.span().as_secs_f64(),
                rs.bytes_used as f64 / 1_048_576.0,
                c.bytes as f64 / 1_048_576.0,
                s.format.lock(),
            );
            self.stats_prev[i] = (cap, enc, enc_us);
        }
        self.stats_frames = 0;
        self.stats_t = Instant::now();
    }
}

impl eframe::App for ReplayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.update_stats();
        self.handle_input(ui);
        let v = self.engine.tick();
        if v.mode == Mode::Playing {
            ui.ctx().request_repaint();
        }

        egui::Panel::top("status").show(ui, |ui| self.status_bar(ui, &v));
        egui::Panel::bottom("stats").show(ui, |ui| {
            ui.label(egui::RichText::new(format!("UI {:.0} fps", self.ui_fps)).monospace().size(11.0).weak());
            for l in &self.input_lines {
                ui.label(egui::RichText::new(l).monospace().size(11.0).weak());
            }
        });
        egui::Panel::bottom("timeline").show(ui, |ui| self.timeline(ui, &v));
        egui::CentralPanel::default().show(ui, |ui| {
            let area = ui.available_rect_before_wrap();
            match self.enlarged {
                Some(i) => self.tile(ui, i, area, &v),
                None => {
                    // Fit the whole 2×2 grid as one 16:9 block so tiles stay together.
                    let area = video::fit_16_9(area);
                    let half = area.size() / 2.0;
                    for i in 0..INPUTS {
                        let off = egui::vec2((i % 2) as f32 * half.x, (i / 2) as f32 * half.y);
                        self.tile(ui, i, egui::Rect::from_min_size(area.min + off, half), &v);
                    }
                }
            }
        });
    }

    fn on_exit(&mut self) {
        self.recorder.stop();
    }
}

/// "HOST (Front cam)" → "Front cam".
fn short_name(ndi_name: &str) -> String {
    match (ndi_name.find('('), ndi_name.rfind(')')) {
        (Some(a), Some(b)) if b > a => ndi_name[a + 1..b].to_owned(),
        _ => ndi_name.to_owned(),
    }
}

fn configure() -> Result<Options, String> {
    let mut named = Vec::new();
    let mut auto: Option<String> = None;
    let mut window = Duration::from_secs(60);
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
            "--window" => {
                let s: f64 = it.next().and_then(|v| v.parse().ok()).ok_or("--window needs seconds")?;
                if s <= 0.0 {
                    return Err("--window must be positive".into());
                }
                window = Duration::from_secs_f64(s);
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
        let inputs = (0..INPUTS)
            .map(|i| InputConfig {
                label: SYNTH_LABELS[i].to_owned(),
                source: SourceKind::Synthetic { width: 1920, height: 1080, fps: 30, camera: i as u8 + 1 },
                offset: Duration::ZERO,
            })
            .collect();
        return Ok(Options { inputs, ndi: None, window });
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
    if named.is_empty() {
        return Err("no NDI sources".into());
    }
    if named.len() > INPUTS {
        return Err(format!("at most {INPUTS} sources"));
    }
    let inputs = named
        .into_iter()
        .map(|n| InputConfig { label: short_name(&n), source: SourceKind::Ndi(n), offset: Duration::ZERO })
        .collect();
    Ok(Options { inputs, ndi: Some(ndi), window })
}

fn main() -> eframe::Result {
    let opts = match configure() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Jury Replay (Phase 2 test build)")
            .with_inner_size([1600.0, 1000.0]),
        ..Default::default()
    };
    eframe::run_native(
        "jury-replay",
        options,
        Box::new(move |cc| Ok(Box::new(ReplayApp::new(cc, opts).map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?))),
    )
}
