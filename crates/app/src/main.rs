// No console window on Windows (release builds).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Jury Replay: records up to four NDI cameras and lets the jury pause,
//! go back, play in slow motion and step frames on all angles at once.
//!
//! Settings live in a config file and are changed with the gear (bottom
//! right; optionally behind a PIN). On the first start they open by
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
//!   --no-watchdog                don't restart the app after a crash
//! Sources given on the command line replace the configured ones for this
//! run; leaving setup saves them to the config file.
//!
//! Keys (defaults): Enter live · ← or J back · Space play/pause · S slow motion
//!       , / . frame step · 1–4 enlarge · 0 or Esc all cameras

mod config;
mod diag;
#[cfg(all(test, feature = "e2e"))]
mod e2e;
mod fonts;
mod i18n;
mod jog;
mod jury;
mod keys;
mod log;
mod pipeline;
mod setup;
mod update;
mod video;
mod watchdog;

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
use diag::NO_SIGNAL_AFTER;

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
    jog: jog::Jog,
    last_input: Instant,
    fullscreen: bool,
    dev: bool,
    notice: Option<String>,
    /// The quit confirmation is showing.
    confirm_quit: bool,
    /// Quit was confirmed: let the next close request through.
    quit_ok: bool,
    updates: update::Updates,
    /// Keeps the display and the computer awake while the app runs.
    _awake: Option<keepawake::KeepAwake>,
}

impl ReplayApp {
    fn new(cc: &eframe::CreationContext<'_>, opts: Options) -> Result<Self, String> {
        let rs = cc.wgpu_render_state.as_ref().ok_or("wgpu backend required")?;
        video::VideoRenderer::install(rs);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        fonts::install(&cc.egui_ctx);
        let (keymap, warnings) = KeyMap::from_config(&opts.config.keys);
        let mut notice = opts.notice;
        if !warnings.is_empty() {
            notice = Some(i18n::trf("Settings file [keys]: {}", &[&warnings.join("; ")]));
        }
        let pipeline = Pipeline::start(&opts.config, opts.ndi.as_ref(), &cc.egui_ctx);
        log_recording(&opts.config, &pipeline);
        // A meet runs for hours without anyone touching the computer: the
        // display mustn't go dark and the machine mustn't sleep.
        let awake = keepawake::Builder::default()
            .display(true)
            .idle(true)
            .reason("Jury Replay is recording")
            .app_name("Jury Replay")
            .app_reverse_domain("dev.juryreplay.app")
            .create();
        let awake = match awake {
            Ok(a) => Some(a),
            Err(e) => {
                log::warn(format!("couldn't keep the display awake: {e}"));
                None
            }
        };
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
            updates: update::Updates::start(&cc.egui_ctx),
            screen: JuryScreen::default(),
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
            jog: jog::Jog::default(),
            last_input: Instant::now(),
            dev: opts.dev,
            notice,
            confirm_quit: false,
            quit_ok: false,
            _awake: awake,
        })
    }

    fn apply(&mut self, ctx: &egui::Context, a: JuryAction) {
        if std::env::var_os("JR_DEBUG_ACTIONS").is_some() {
            eprintln!("action {a:?} (frame {}, pass {})", ctx.cumulative_frame_nr(), ctx.current_pass_index());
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
                    log::info("settings opened");
                    self.setup.open_now(&self.config, &self.keymap, self.ndi.as_ref());
                }
            }
        }
    }

    /// Settings that apply without restarting recording.
    fn apply_live(&mut self, ctx: &egui::Context, new: Config, keymap: &KeyMap) {
        if new.display.language != self.config.display.language {
            i18n::set(i18n::resolve(&new.display.language));
            log::info(format!("language: {}", new.display.language));
        }
        self.pipeline.engine.set_config(new.playhead());
        self.pipeline.set_delays(&new);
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
        log::info("recording restarted with new settings (buffer cleared)");
        log_recording(&new, &self.pipeline);
        self.health.reset();
        self.screen = JuryScreen::default();
        self.enlarged = None;
        self.running = new.clone();
        self.config = new;
    }

    /// Closing the window (Cmd+Q, Alt+F4, the close button) asks first:
    /// quitting ends recording and loses the footage.
    fn watch_quit(&mut self, ctx: &egui::Context) {
        // Without the default macOS menu (see main), Cmd+Q arrives as a key.
        let cmd_q = cfg!(target_os = "macos") && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Q));
        if (cmd_q || ctx.input(|i| i.viewport().close_requested())) && !self.quit_ok {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.confirm_quit {
                log::info("quit requested, asking for confirmation");
            }
            self.confirm_quit = true;
        }
        if self.confirm_quit {
            match quit_dialog(ctx) {
                Some(true) => {
                    self.quit_ok = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Some(false) => {
                    log::info("quit cancelled");
                    self.confirm_quit = false;
                }
                None => {}
            }
        }
    }

    fn save(&mut self) {
        let mut c = self.config.clone();
        c.keys = self.keymap.to_config();
        match config::save(&self.config_path, &c) {
            Ok(()) => {
                log::info(format!("settings saved to {}", self.config_path.display()));
                self.notice = None;
            }
            Err(e) => {
                log::error(format!("couldn't save the settings: {e}"));
                self.notice = Some(i18n::trf("Couldn't save the settings: {}", &[&e]));
            }
        }
    }
}

impl eframe::App for ReplayApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // A pass that doesn't end restarts the app (watchdog.rs).
        let _frame_guard = watchdog::frame();
        let ctx = ui.ctx().clone();
        self.watch_quit(&ctx);
        if self.setup.pin_step(&ctx, &self.config) {
            log::info("settings opened (PIN)");
            self.setup.open_now(&self.config, &self.keymap, self.ndi.as_ref());
        }
        // While settings or the PIN prompt are open, keys belong to them.
        if !self.setup.busy() && !self.confirm_quit {
            // Nothing keeps keyboard focus in jury mode, so Space/Enter never
            // "press" a clicked button a second time: keys go only through
            // the key map.
            ui.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id)
                }
            });
            let (events, focused) = ui.input(|i| (i.events.clone(), i.focused));
            for a in self.keymap.actions(&events) {
                self.apply(&ctx, a);
            }
            // The mouse wheel is a jog wheel anywhere in the window, while
            // the window has focus. Stepping back from Live pauses there.
            if focused {
                let frames: i64 = jog::wheel_turns(&events).map(|t| self.jog.turn(t)).sum();
                if frames != 0 {
                    self.apply(&ctx, JuryAction::Engine(playback::Action::Step(frames)));
                }
            }
        }
        if let Some(idle) = self.config.idle_live()
            && self.pipeline.engine.mode() != Mode::Live
            && self.last_input.elapsed() >= idle
            && !self.setup.open
        {
            self.pipeline.engine.act(playback::Action::Live);
        }
        let names: Vec<String> =
            self.pipeline.slots.iter().enumerate().map(|(i, &slot)| format!("Camera {} ({})", i + 1, pipeline::label(&self.config, slot))).collect();
        self.health.update(&self.pipeline.recorder, &self.pipeline.engine, &names);

        if self.setup.open {
            let cx = setup::Context {
                running: &self.running,
                pipeline: &self.pipeline,
                health: &self.health,
                ndi_info: &self.ndi_info,
                config_path: &self.config_path,
                notice: self.notice.as_deref(),
                updates: &self.updates,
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
        // Away from live the timeline moves with the clock (a paused marker
        // drifts left as time goes on): draw every frame so it glides.
        if v.mode != Mode::Live {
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
        // Cameras set to NDI sources can't be received without the runtime.
        let ndi_missing = self.ndi.is_none()
            && self.running.active_inputs().iter().any(|s| config::is_ndi(&s.source));
        let problem = ndi_missing.then(|| {
            i18n::tr("NDI couldn't be loaded, so the cameras can't be received.\nInstall Jury Replay again, then start it again.")
        });
        let settings = jury::ScreenSettings {
            window: self.running.window(),
            back_step: pc.back_step,
            slow_rate: pc.slow_rate,
            settings_button: !self.setup.open,
            update_dot: self.updates.available(),
            problem,
        };
        let keymap = if self.setup.open { &self.setup.keymap } else { &self.keymap };
        let actions = self.screen.show(ui, &v, &cams, self.enlarged, &settings, keymap);
        for a in actions {
            self.apply(&ctx, a);
        }
    }

    fn on_exit(&mut self) {
        log::info(self.health.status_line());
        log::info("quit");
        self.pipeline.recorder.stop();
    }
}

/// Asks whether to really quit. Some(true) = quit, Some(false) = keep
/// running, None = still asking.
fn quit_dialog(ctx: &egui::Context) -> Option<bool> {
    use egui::{Color32, RichText};
    let mut result = None;
    let frame = egui::Frame::new()
        .fill(Color32::from_rgb(30, 30, 34))
        .stroke(egui::Stroke::new(1.0, Color32::from_gray(64)))
        .corner_radius(14)
        .inner_margin(28);
    let modal = egui::Modal::new(egui::Id::unique("quit"))
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(170))
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(i18n::tr("Quit Jury Replay?")).size(26.0).strong().color(Color32::from_gray(235)));
                ui.add_space(6.0);
                ui.label(RichText::new(i18n::tr("Recording stops and the recorded footage is lost.")).size(16.0).color(Color32::from_gray(150)));
                ui.add_space(22.0);
                let button = |text: &str, fill: Color32| {
                    egui::Button::new(RichText::new(text).size(17.0).color(Color32::WHITE)).fill(fill).corner_radius(8).min_size(egui::vec2(150.0, 42.0))
                };
                ui.horizontal(|ui| {
                    let w = 150.0 * 2.0 + ui.spacing().item_spacing.x;
                    ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                    // The safe choice is the prominent one.
                    if ui.add(button(i18n::tr("Keep running"), Color32::from_rgb(52, 110, 210))).clicked() {
                        result = Some(false);
                    }
                    if ui.add(button(i18n::tr("Quit"), Color32::from_rgb(170, 50, 50))).clicked() {
                        result = Some(true);
                    }
                });
            });
        });
    if result.is_none() && modal.should_close() {
        result = Some(false);
    }
    result
}

/// What recording runs with, for the log.
fn log_recording(cfg: &Config, p: &Pipeline) {
    log::info(format!("buffer {:.0} s, JPEG quality {}", cfg.buffer.seconds, cfg.buffer.jpeg_quality));
    for (i, slot) in cfg.inputs.iter().enumerate() {
        if slot.source.is_empty() || !slot.enabled {
            continue;
        }
        let state = match (&p.errors[i], p.camera_of(i)) {
            (Some(e), _) => format!("FAILED: {e}"),
            (None, Some(cam)) => format!("camera {}", cam + 1),
            (None, None) => "not running".into(),
        };
        log::info(format!(
            "slot {}: {} = \"{}\", offset {} ms: {state}",
            i + 1,
            if slot.source == SYNTHETIC {
                "test camera".to_owned()
            } else if let Some(id) = config::device_id(&slot.source) {
                format!("camera on this computer {id}")
            } else if stream::is_stream_url(&slot.source) {
                format!("stream {}", stream::redact(&slot.source))
            } else {
                format!("NDI {}", slot.source)
            },
            pipeline::label(cfg, i),
            slot.offset_ms
        ));
    }
    if p.slots.is_empty() {
        log::warn("no cameras are recording");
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
            "--no-watchdog" => {}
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

    let loaded = config::load(&config_path);
    // The language first: the notices below are shown in it.
    let cfg_lang = match &loaded {
        Loaded::Ok(c) | Loaded::Missing(c) | Loaded::Broken(c, _) => c.display.language.clone(),
    };
    i18n::set(i18n::resolve(&cfg_lang));
    let (mut config, mut notice) = match loaded {
        Loaded::Ok(c) => (c, None),
        Loaded::Missing(c) => {
            open_setup = true;
            (c, Some(i18n::tr("First start: choose the cameras, then press Done.").to_owned()))
        }
        Loaded::Broken(c, e) => {
            open_setup = true;
            (c, Some(i18n::trf("The settings file couldn't be read, so defaults are used: {}", &[&e])))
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
            notice = Some(i18n::tr("Inputs come from the command line for this run. Leaving the settings saves them.").to_owned());
        }
        // A command-line run with a fresh config shouldn't stop at setup.
        open_setup = open_setup && std::env::args().any(|a| a == "--setup");
    }
    Ok(Options { config_path, config, open_setup, notice, ndi, ndi_info, windowed, dev })
}

fn main() -> eframe::Result {
    // Normally this process only watches the app (a child of itself) and
    // starts it again after a crash.
    if let watchdog::Role::Exit(code) = watchdog::role() {
        std::process::exit(code);
    }
    log::install_panic_hook();
    watchdog::start_heartbeat();
    let mut opts = match configure() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(watchdog::EXIT_USAGE);
        }
    };
    let log_dir = opts.config_path.parent().map(|d| d.join("logs")).unwrap_or_else(|| PathBuf::from("logs"));
    match log::init(&log_dir) {
        Ok(p) => log::info(format!("Jury Replay {} started ({} {}), log {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH, p.display())),
        Err(e) => log::warn(format!("Jury Replay {} started without a log file: {e}", env!("CARGO_PKG_VERSION"))),
    }
    log::info(format!("config {}", opts.config_path.display()));
    match &opts.ndi_info {
        Ok(v) => log::info(format!("NDI {v}")),
        Err(e) => log::warn(format!("NDI not available: {e}")),
    }
    if let Some((n, why)) = watchdog::restarted() {
        log::error(format!("restarted after the previous run ended unexpectedly ({why}); restart {n} (recording starts anew)"));
        opts.notice = Some(i18n::tr("Jury Replay was restarted after an internal error. Footage from before is lost; the log has the details.").to_owned());
    }
    if let Some(n) = &opts.notice {
        log::info(format!("notice: {n}"));
    }
    let fullscreen = opts.config.display.fullscreen && !opts.windowed;
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Jury Replay")
        .with_inner_size([1600.0, 1000.0])
        .with_min_inner_size([960.0, 640.0])
        // Window / taskbar icon (packaging/make-icons.swift draws it).
        .with_icon(egui::IconData { rgba: include_bytes!("../assets/icon-64.rgba").to_vec(), width: 64, height: 64 })
        .with_fullscreen(fullscreen);
    if fullscreen && opts.config.display.monitor > 0 {
        viewport = viewport.with_monitor(opts.config.display.monitor - 1);
    }
    let options = eframe::NativeOptions {
        viewport,
        // No default macOS menu: its Quit (Cmd+Q) and Hide (Cmd+H) would end
        // or hide the app without asking. Cmd+Q is handled as a key instead.
        event_loop_builder: Some(Box::new(|_builder| {
            #[cfg(target_os = "macos")]
            {
                use winit::platform::macos::EventLoopBuilderExtMacOS;
                _builder.with_default_menu(false);
            }
        })),
        ..Default::default()
    };
    eframe::run_native(
        "jury-replay",
        options,
        Box::new(move |cc| Ok(Box::new(ReplayApp::new(cc, opts).map_err(|e| -> Box<dyn std::error::Error + Send + Sync> { e.into() })?))),
    )
}
