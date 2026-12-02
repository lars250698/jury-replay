//! Jury Replay: records up to four NDI cameras and lets the jury pause,
//! go back, play in slow motion and step frames on all angles at once.
//!
//! Sources are synthetic by default, or NDI:
//!   jury-replay                                   four synthetic 1080p30 cameras
//!   jury-replay --ndi "HOST (Cam A)" --ndi ...    up to four named NDI sources
//!   jury-replay --ndi-auto [FILTER]               first four NDI sources found
//!                                                 (names containing FILTER, sorted)
//! Options:
//!   --window 60          seconds of footage kept
//!   --windowed           run in a window instead of full screen
//!   --idle-live N        return to live after N seconds without input (off by default)
//!   --dev                show developer figures at the bottom
//!
//! Keys: Enter live · ← or J back 5 s · Space play/pause · S slow motion
//!       , / . frame step · 1–4 enlarge · 0 or Esc all cameras
//! Mouse: buttons · click a camera to enlarge · click/drag the timeline ·
//!        wheel steps frames in replay

mod jury;
mod keys;
mod video;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui;
use jury::{CameraInfo, JuryScreen};
use keys::JuryAction;
use playback::{Engine, EngineConfig, EngineInput, Mode};
use recorder::{InputConfig, Recorder, RecorderConfig, SourceKind};

const INPUTS: usize = 4;
const SYNTH_LABELS: [&str; INPUTS] = ["Front", "Side left", "Side right", "Overhead"];
/// A live tile shows "No signal" when its source has sent nothing for this long.
const NO_SIGNAL_AFTER: Duration = Duration::from_secs(1);

struct Options {
    inputs: Vec<InputConfig>,
    ndi: Option<ndi::Ndi>,
    window: Duration,
    windowed: bool,
    idle_live: Option<Duration>,
    dev: bool,
}

struct ReplayApp {
    recorder: Recorder,
    engine: Engine,
    screen: JuryScreen,
    labels: Vec<String>,
    enlarged: Option<usize>,
    window: Duration,
    idle_live: Option<Duration>,
    last_input: Instant,
    dev: Option<DevStats>,
}

impl ReplayApp {
    fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Result<Self, String> {
        let rs = cc.wgpu_render_state.as_ref().ok_or("wgpu backend required")?;
        video::VideoRenderer::install(rs);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let labels: Vec<String> = opts.inputs.iter().map(|i| i.label.clone()).collect();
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
            screen: JuryScreen::new(n),
            labels,
            enlarged: None,
            window: opts.window,
            idle_live: opts.idle_live,
            last_input: Instant::now(),
            dev: opts.dev.then(|| DevStats::new(n)),
        })
    }

    fn apply(&mut self, a: JuryAction) {
        if std::env::var_os("JR_DEBUG_ACTIONS").is_some() {
            eprintln!("action {a:?}");
        }
        self.last_input = Instant::now();
        match a {
            JuryAction::Engine(a) => self.engine.act(a),
            JuryAction::Enlarge(e) => {
                self.enlarged = e.filter(|&i| i < self.recorder.inputs.len());
                self.engine.set_focus(self.enlarged);
            }
        }
    }
}

impl eframe::App for ReplayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Nothing keeps keyboard focus, so Space/Enter never "press" a
        // clicked button a second time: keys go only through the key table.
        ui.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id)
            }
        });
        let events = ui.input(|i| i.events.clone());
        for a in keys::actions(&events) {
            self.apply(a);
        }
        if let Some(idle) = self.idle_live
            && self.engine.mode() != Mode::Live
            && self.last_input.elapsed() >= idle
        {
            self.engine.act(playback::Action::Live);
        }

        let v = self.engine.tick();
        if v.mode == Mode::Playing {
            ui.ctx().request_repaint();
        }
        if let Some(dev) = &mut self.dev {
            dev.update(&self.recorder, &self.engine);
            egui::Panel::bottom("dev").show(ui, |ui| dev.show(ui));
        }
        let cams: Vec<CameraInfo> = self
            .recorder
            .inputs
            .iter()
            .zip(&self.labels)
            .map(|(i, l)| CameraInfo { label: l.clone(), has_signal: i.stats.has_signal(NO_SIGNAL_AFTER) })
            .collect();
        let pc = self.engine.config();
        let settings = jury::ScreenSettings { window: self.window, back_step: pc.back_step, slow_rate: pc.slow_rate };
        let actions = self.screen.show(ui, &v, &cams, self.enlarged, &settings);
        for a in actions {
            self.apply(a);
        }
    }

    fn on_exit(&mut self) {
        self.recorder.stop();
    }
}

/// Developer figures (`--dev`); moves to setup mode in Phase 4.
struct DevStats {
    t: Instant,
    frames: u64,
    prev: Vec<(u64, u64, u64)>,
    ui_fps: f64,
    lines: Vec<String>,
}

impl DevStats {
    fn new(n: usize) -> Self {
        DevStats { t: Instant::now(), frames: 0, prev: vec![(0, 0, 0); n], ui_fps: 0.0, lines: vec![String::new(); n] }
    }

    fn update(&mut self, rec: &Recorder, engine: &Engine) {
        self.frames += 1;
        let el = self.t.elapsed().as_secs_f64();
        if el < 1.0 {
            return;
        }
        self.ui_fps = self.frames as f64 / el;
        for (i, input) in rec.inputs.iter().enumerate() {
            let s = &input.stats;
            let (cap, enc, enc_us) =
                (s.captured.load(Ordering::Relaxed), s.encoded.load(Ordering::Relaxed), s.encode_us_total.load(Ordering::Relaxed));
            let (pc, pe, pu) = self.prev[i];
            let rs = input.ring.stats();
            let c = engine.cache_stats(i);
            self.lines[i] = format!(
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
            self.prev[i] = (cap, enc, enc_us);
        }
        self.frames = 0;
        self.t = Instant::now();
    }

    fn show(&self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new(format!("UI {:.0} fps", self.ui_fps)).monospace().size(11.0).weak());
        for l in &self.lines {
            ui.label(egui::RichText::new(l).monospace().size(11.0).weak());
        }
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
    let (mut windowed, mut dev, mut idle_live) = (false, false, None);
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
            "--windowed" => windowed = true,
            "--dev" => dev = true,
            "--idle-live" => {
                let s: f64 = it.next().and_then(|v| v.parse().ok()).ok_or("--idle-live needs seconds")?;
                idle_live = (s > 0.0).then(|| Duration::from_secs_f64(s));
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
        return Ok(Options { inputs, ndi: None, window, windowed, idle_live, dev });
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
    Ok(Options { inputs, ndi: Some(ndi), window, windowed, idle_live, dev })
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
            .with_title("Jury Replay")
            .with_inner_size([1600.0, 1000.0])
            .with_min_inner_size([960.0, 640.0])
            .with_fullscreen(!opts.windowed),
        ..Default::default()
    };
    eframe::run_native(
        "jury-replay",
        options,
        Box::new(move |cc| Ok(Box::new(ReplayApp::new(cc, opts).map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?))),
    )
}
