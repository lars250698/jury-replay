//! Jury Replay: records up to four NDI cameras and lets the jury pause,
//! go back, play in slow motion and step frames on all angles at once.
//!
//! Settings live in a config file and are changed with the Settings button
//! (top right; optionally behind a PIN). On the first start they open by
//! themselves.
//!
//! Options (mostly for development):
//!   --config PATH                use this config file instead of the default
//!   --ndi "HOST (Cam A)" ...     use these NDI sources for this run (repeat, up to 4)
//!   --ndi-auto [FILTER]          use the first four NDI sources found (names containing FILTER)
//!   --synthetic [N]              use N generated test cameras (default 4)
//!   --windowed                   run in a window instead of full screen
//!   --setup                      open setup mode at start
//!   --dev                        show developer figures at the bottom
//! Sources given on the command line replace the configured ones for this
//! run; leaving setup saves them to the config file.
//!
//! Keys (defaults): Enter live · ← or J back · Space play/pause · S slow motion
//!       , / . frame step · 1–4 enlarge · 0 or Esc all cameras

mod config;
mod diag;
mod jury;
mod keys;
mod pipeline;
mod setup;
mod video;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use config::{Config, InputSlot, Loaded, SYNTHETIC};
use eframe::egui;
use jury::{CameraInfo, JuryScreen};
use keys::{JuryAction, KeyMap};
use pipeline::Pipeline;
use playback::Mode;
use setup::Setup;

const SYNTH_LABELS: [&str; 4] = ["Front", "Side left", "Side right", "Overhead"];
/// A live tile shows "No signal" when its source has sent nothing for this long.
const NO_SIGNAL_AFTER: Duration = Duration::from_secs(1);

struct Options {
    config_path: PathBuf,
    config: Config,
    open_setup: bool,
    notice: Option<String>,
    ndi: Option<ndi::Ndi>,
    ndi_info: Result<String, String>,
    windowed: bool,
    dev: bool,
}

struct ReplayApp {
    ndi: Option<ndi::Ndi>,
    ndi_info: Result<String, String>,
    config_path: PathBuf,
    /// Settings in effect (labels, controls, keys and display apply live).
    config: Config,
    /// Settings recording was started with.
    running: Config,
    keymap: KeyMap,
    pipeline: Pipeline,
    screen: JuryScreen,
    setup: Setup,
    health: diag::Health,
    enlarged: Option<usize>,
    last_input: Instant,
    fullscreen: bool,
    dev: bool,
    notice: Option<String>,
}

impl ReplayApp {
    fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Result<Self, String> {
        let rs = cc.wgpu_render_state.as_ref().ok_or("wgpu backend required")?;
        video::VideoRenderer::install(rs);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let (keymap, warnings) = KeyMap::from_config(&opts.config.keys);
        let mut notice = opts.notice;
        if !warnings.is_empty() {
            notice = Some(format!("Config [keys]: {}", warnings.join("; ")));
        }
        let pipeline = Pipeline::start(&opts.config, opts.ndi.as_ref(), &cc.egui_ctx);
        // Keep "No signal" and the timeline current even when no frames arrive.
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(250));
                ctx.request_repaint();
            }
        });
        let mut setup = Setup::new(&opts.config, &keymap);
        if opts.open_setup {
            setup.open_now(&opts.config, &keymap, opts.ndi.as_ref());
        }
        Ok(ReplayApp {
            screen: JuryScreen::new(pipeline.slots.len()),
            pipeline,
            ndi: opts.ndi,
            ndi_info: opts.ndi_info,
            config_path: opts.config_path,
            running: opts.config.clone(),
            fullscreen: opts.config.display.fullscreen && !opts.windowed,
            config: opts.config,
            keymap,
            setup,
            health: diag::Health::new(),
            enlarged: None,
            last_input: Instant::now(),
            dev: opts.dev,
            notice,
        })
    }

    fn apply(&mut self, a: JuryAction) {
        if std::env::var_os("JR_DEBUG_ACTIONS").is_some() {
            eprintln!("action {a:?}");
        }
        self.last_input = Instant::now();
        match a {
            JuryAction::Engine(a) => self.pipeline.engine.act(a),
            JuryAction::Enlarge(e) => {
                self.enlarged = e.filter(|&i| i < self.pipeline.slots.len());
                self.pipeline.engine.set_focus(self.enlarged);
            }
            JuryAction::OpenSettings => {
                if self.setup.ask_to_open(&self.config) {
                    self.setup.open_now(&self.config, &self.keymap, self.ndi.as_ref());
                }
            }
        }
    }

    /// Settings that apply without restarting recording.
    fn apply_live(&mut self, ctx: &egui::Context, new: Config, keymap: &KeyMap) {
        self.pipeline.engine.set_config(new.playhead());
        if *keymap != self.keymap {
            self.keymap = keymap.clone();
        }
        if new.display.fullscreen != self.config.display.fullscreen {
            self.fullscreen = new.display.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        self.config = new;
    }

    /// Restart recording with new inputs/buffer settings (clears the buffer).
    fn restart_recording(&mut self, ctx: &egui::Context, new: Config) {
        self.pipeline.recorder.stop();
        self.pipeline = Pipeline::start(&new, self.ndi.as_ref(), ctx);
        self.screen = JuryScreen::new(self.pipeline.slots.len());
        self.enlarged = None;
        self.running = new.clone();
        self.config = new;
    }

    fn save(&mut self) {
        let mut c = self.config.clone();
        c.keys = self.keymap.to_config();
        match config::save(&self.config_path, &c) {
            Ok(()) => self.notice = None,
            Err(e) => self.notice = Some(format!("Couldn't save the settings: {e}")),
        }
    }
}

impl eframe::App for ReplayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.setup.pin_step(&ctx, &self.config) {
            self.setup.open_now(&self.config, &self.keymap, self.ndi.as_ref());
        }
        // While settings or the PIN prompt are open, keys belong to them.
        if !self.setup.busy() {
            // Nothing keeps keyboard focus in jury mode, so Space/Enter never
            // "press" a clicked button a second time: keys go only through
            // the key map.
            ui.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id)
                }
            });
            let events = ui.input(|i| i.events.clone());
            for a in self.keymap.actions(&events) {
                self.apply(a);
            }
        }
        if let Some(idle) = self.config.idle_live()
            && self.pipeline.engine.mode() != Mode::Live
            && self.last_input.elapsed() >= idle
            && !self.setup.open
        {
            self.pipeline.engine.act(playback::Action::Live);
        }
        self.health.update(&self.pipeline.recorder, &self.pipeline.engine);

        if self.setup.open {
            let cx = setup::Context {
                running: &self.running,
                pipeline: &self.pipeline,
                health: &self.health,
                ndi_info: &self.ndi_info,
                config_path: &self.config_path,
                notice: self.notice.as_deref(),
            };
            let req = self.setup.show(ui, &cx);
            let live = setup::live_part(&self.setup.draft, &self.running);
            let keymap = self.setup.keymap.clone();
            self.apply_live(&ctx, live, &keymap);
            match req {
                setup::Request::None => {}
                setup::Request::ApplyRecording => self.restart_recording(&ctx, self.setup.draft.clone()),
                setup::Request::Close { apply } => {
                    if apply {
                        self.restart_recording(&ctx, self.setup.draft.clone());
                    }
                    self.save();
                }
            }
        }

        let v = self.pipeline.engine.tick();
        if v.mode == Mode::Playing {
            ctx.request_repaint();
        }
        if self.dev {
            egui::Panel::bottom("dev").show(ui, |ui| {
                ui.label(egui::RichText::new(format!("UI {:.0} fps", self.health.ui_fps)).monospace().size(11.0).weak());
                for (i, h) in self.health.inputs.iter().enumerate() {
                    ui.label(egui::RichText::new(h.line(i + 1)).monospace().size(11.0).weak());
                }
            });
        }
        let cams: Vec<CameraInfo> = self
            .pipeline
            .slots
            .iter()
            .zip(&self.pipeline.recorder.inputs)
            .map(|(&slot, input)| CameraInfo {
                label: pipeline::label(&self.config, slot),
                has_signal: input.stats.has_signal(NO_SIGNAL_AFTER),
            })
            .collect();
        let pc = self.pipeline.engine.config();
        let settings = jury::ScreenSettings { window: self.running.window(), back_step: pc.back_step, slow_rate: pc.slow_rate, settings_button: !self.setup.open };
        let keymap = if self.setup.open { &self.setup.keymap } else { &self.keymap };
        let actions = self.screen.show(ui, &v, &cams, self.enlarged, &settings, keymap);
        for a in actions {
            self.apply(a);
        }
    }

    fn on_exit(&mut self) {
        self.pipeline.recorder.stop();
    }
}

fn configure() -> Result<Options, String> {
    let mut config_path = config::default_path();
    let mut named: Vec<String> = Vec::new();
    let mut auto: Option<String> = None;
    let mut synthetic: Option<usize> = None;
    let (mut windowed, mut dev, mut open_setup) = (false, false, false);
    let mut it = std::env::args().skip(1).peekable();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config_path = PathBuf::from(it.next().ok_or("--config needs a path")?),
            "--ndi" => named.push(it.next().ok_or("--ndi needs a source name")?),
            "--ndi-auto" => {
                let filter = match it.peek() {
                    Some(v) if !v.starts_with("--") => it.next().unwrap(),
                    _ => String::new(),
                };
                auto = Some(filter);
            }
            "--synthetic" => {
                let n = match it.peek().and_then(|v| v.parse::<usize>().ok()) {
                    Some(n) => {
                        it.next();
                        n
                    }
                    None => 4,
                };
                synthetic = Some(n.clamp(1, config::MAX_INPUTS));
            }
            "--windowed" => windowed = true,
            "--dev" => dev = true,
            "--setup" => open_setup = true,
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

    let (mut config, mut notice) = match config::load(&config_path) {
        Loaded::Ok(c) => (c, None),
        Loaded::Missing(c) => {
            open_setup = true;
            (c, Some("First start: choose the cameras, then press Done.".to_owned()))
        }
        Loaded::Broken(c, e) => {
            open_setup = true;
            (c, Some(format!("The settings file couldn't be read, so defaults are used: {e}")))
        }
    };

    let (ndi, ndi_info) = match ndi::Ndi::load() {
        Ok(n) => {
            let info = format!("{} ({})", n.version(), n.library_path());
            (Some(n), Ok(info))
        }
        Err(e) => (None, Err(e.to_string())),
    };

    // Command-line sources replace the configured ones for this run.
    if let Some(filter) = &auto {
        let n = ndi.as_ref().ok_or_else(|| format!("--ndi-auto: {}", ndi_info.clone().unwrap_err()))?;
        let found = ndi::discover(n, filter, config::MAX_INPUTS, Duration::from_secs(4)).map_err(|e| e.to_string())?;
        eprintln!("found {} NDI source(s)", found.len());
        for f in found {
            if named.len() < config::MAX_INPUTS && !named.contains(&f) {
                named.push(f);
            }
        }
        if named.is_empty() {
            return Err("no NDI sources found".into());
        }
    }
    let cli_inputs: Option<Vec<InputSlot>> = if !named.is_empty() {
        Some(named.into_iter().map(|n| InputSlot { source: n, ..Default::default() }).collect())
    } else {
        synthetic.map(|n| {
            (0..n).map(|i| InputSlot { source: SYNTHETIC.into(), label: SYNTH_LABELS[i].into(), ..Default::default() }).collect()
        })
    };
    if let Some(inputs) = cli_inputs {
        if inputs.len() > config::MAX_INPUTS {
            return Err(format!("at most {} sources", config::MAX_INPUTS));
        }
        config.inputs = inputs;
        config.normalize();
        if notice.is_none() {
            notice = Some("Inputs come from the command line for this run. Leaving setup saves them.".to_owned());
        }
        // A command-line run with a fresh config shouldn't stop at setup.
        open_setup = open_setup && std::env::args().any(|a| a == "--setup");
    }
    Ok(Options { config_path, config, open_setup, notice, ndi, ndi_info, windowed, dev })
}

fn main() -> eframe::Result {
    let opts = match configure() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    let fullscreen = opts.config.display.fullscreen && !opts.windowed;
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Jury Replay")
        .with_inner_size([1600.0, 1000.0])
        .with_min_inner_size([960.0, 640.0])
        .with_fullscreen(fullscreen);
    if fullscreen && opts.config.display.monitor > 0 {
        viewport = viewport.with_monitor(opts.config.display.monitor - 1);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "jury-replay",
        options,
        Box::new(move |cc| Ok(Box::new(ReplayApp::new(cc, opts).map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?))),
    )
}
