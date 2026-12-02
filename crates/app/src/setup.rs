//! Setup mode (DESIGN.md section 3.6): a side panel over the jury screen,
//! opened with the Settings button (optionally behind a PIN).
//!
//! Labels, controls, keys and display settings apply as you change them.
//! Input and buffer changes restart recording (and clear the buffer), so
//! they wait for "Apply now" or the confirmation when leaving setup.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Event, Key, RichText};
use parking_lot::Mutex;

use crate::config::{BACK_RANGE, Config, QUALITY_RANGE, SECONDS_RANGE, SLOW_RATES, SYNTHETIC};
use crate::diag::Health;
use crate::keys::{Command, KeyMap, key_text};
use crate::pipeline::{self, Pipeline};

/// Pause after a wrong PIN, so guessing all PINs takes a while. Not a
/// security measure: the PIN only keeps curious hands out.
const PIN_WAIT: Duration = Duration::from_secs(1);
/// Decode cache per input (playback's default), for the RAM estimate.
const CACHE_MB: f64 = 160.0;

const WARN: Color32 = Color32::from_rgb(240, 168, 30);
const ERROR: Color32 = Color32::from_rgb(235, 90, 90);
const OK: Color32 = Color32::from_rgb(110, 200, 120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Inputs,
    Buffer,
    Controls,
    Display,
    Diagnostics,
}

#[derive(Debug, Default)]
struct PinPrompt {
    text: String,
    /// The last PIN entered was wrong.
    wrong: bool,
    /// No new try before this moment.
    wait_until: Option<Instant>,
    focus: bool,
}

impl PinPrompt {
    fn new() -> Self {
        PinPrompt { focus: true, ..Default::default() }
    }

    fn waiting(&self, now: Instant) -> bool {
        self.wait_until.is_some_and(|t| now < t)
    }

    /// Check the entered PIN. A wrong one clears the field and starts the
    /// short pause; tries during the pause are ignored.
    fn submit(&mut self, pin: &str, now: Instant) -> bool {
        if self.waiting(now) {
            return false;
        }
        if self.text == pin {
            return true;
        }
        self.wrong = true;
        self.text.clear();
        self.wait_until = Some(now + PIN_WAIT);
        false
    }
}

/// What the app should do after drawing setup this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    None,
    /// Restart recording with the draft's inputs and buffer.
    ApplyRecording,
    /// Leave setup and save. `apply` = restart recording first.
    Close { apply: bool },
}

/// What setup needs to show besides its own draft.
pub struct Context<'a> {
    /// The settings recording runs with now.
    pub running: &'a Config,
    pub pipeline: &'a Pipeline,
    pub health: &'a Health,
    pub ndi_info: &'a Result<String, String>,
    pub config_path: &'a Path,
    pub notice: Option<&'a str>,
}

pub struct Setup {
    pub open: bool,
    pub draft: Config,
    pub keymap: KeyMap,
    tab: Tab,
    pin: Option<PinPrompt>,
    capture: Option<Command>,
    note: Option<String>,
    confirm_close: bool,
    sources: Option<Arc<Mutex<Vec<String>>>>,
}

impl Setup {
    pub fn new(cfg: &Config, keymap: &KeyMap) -> Self {
        Setup {
            open: false,
            draft: cfg.clone(),
            keymap: keymap.clone(),
            tab: Tab::Inputs,
            pin: None,
            capture: None,
            note: None,
            confirm_close: false,
            sources: None,
        }
    }

    /// Open setup with a fresh draft of the current settings.
    pub fn open_now(&mut self, cfg: &Config, keymap: &KeyMap, ndi: Option<&ndi::Ndi>) {
        self.open = true;
        self.draft = cfg.clone();
        self.keymap = keymap.clone();
        self.capture = None;
        self.note = None;
        self.confirm_close = false;
        if self.sources.is_none()
            && let Some(ndi) = ndi
        {
            self.sources = Some(watch_sources(ndi.clone()));
        }
    }

    /// The Settings button was pressed. Returns true to open now; with a
    /// PIN set, the PIN prompt opens instead.
    pub fn ask_to_open(&mut self, cfg: &Config) -> bool {
        if self.open || self.pin.is_some() {
            return false;
        }
        if cfg.setup.pin.is_empty() {
            return true;
        }
        self.pin = Some(PinPrompt::new());
        false
    }

    /// Draws the PIN prompt while it's open. Returns true when the right PIN
    /// was entered and setup should open.
    pub fn pin_step(&mut self, ctx: &egui::Context, cfg: &Config) -> bool {
        let Some(p) = &mut self.pin else { return false };
        match pin_prompt(ctx, p, &cfg.setup.pin) {
            None => false,
            Some(ok) => {
                self.pin = None;
                ok
            }
        }
    }

    /// Setup or its PIN prompt is on screen (keys belong to it).
    pub fn busy(&self) -> bool {
        self.open || self.pin.is_some()
    }

    pub fn show(&mut self, ui: &mut egui::Ui, cx: &Context<'_>) -> Request {
        let mut req = Request::None;
        self.read_capture(ui);
        let pending = self.draft.recording_key() != cx.running.recording_key();
        egui::Panel::right("setup")
            .exact_size(560.0)
            .resizable(false)
            .frame(egui::Frame::new().fill(Color32::from_rgb(26, 26, 30)).inner_margin(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(RichText::new("Settings").size(26.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_sized([110.0, 34.0], egui::Button::new(RichText::new("Done").size(18.0))).clicked() {
                            if pending {
                                self.confirm_close = true;
                            } else {
                                req = Request::Close { apply: false };
                            }
                        }
                    });
                });
                ui.label(RichText::new("Changes are saved when you leave setup. The jury screen stays usable on the left.").weak());
                if let Some(n) = cx.notice {
                    ui.colored_label(WARN, n);
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    for (t, name) in [
                        (Tab::Inputs, "Inputs"),
                        (Tab::Buffer, "Buffer"),
                        (Tab::Controls, "Controls"),
                        (Tab::Display, "Display"),
                        (Tab::Diagnostics, "Diagnostics"),
                    ] {
                        ui.selectable_value(&mut self.tab, t, RichText::new(name).size(17.0));
                    }
                });
                ui.separator();
                if pending {
                    egui::Frame::new().fill(Color32::from_rgb(60, 48, 20)).corner_radius(6).inner_margin(10).show(ui, |ui| {
                        ui.label(RichText::new("Input or buffer changes are waiting.").color(WARN).strong());
                        ui.label("Applying them restarts recording and clears the buffer.");
                        ui.horizontal(|ui| {
                            if ui.button("Apply now").clicked() {
                                req = Request::ApplyRecording;
                            }
                            if ui.button("Undo these changes").clicked() {
                                self.draft = live_part(&self.draft, cx.running);
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                // Both directions: a widget that is too wide scrolls sideways
                // instead of pushing the panel out of shape.
                egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| match self.tab {
                    Tab::Inputs => self.inputs_tab(ui, cx),
                    Tab::Buffer => self.buffer_tab(ui, cx),
                    Tab::Controls => self.controls_tab(ui),
                    Tab::Display => self.display_tab(ui),
                    Tab::Diagnostics => diagnostics_tab(ui, cx),
                });
            });
        if self.confirm_close {
            let r = egui::Modal::new(egui::Id::unique("confirm-close")).show(ui.ctx(), |ui| {
                ui.set_width(440.0);
                ui.heading("Apply input and buffer changes?");
                ui.label("Applying restarts recording and clears the buffer.");
                ui.add_space(8.0);
                let mut r = None;
                ui.horizontal(|ui| {
                    if ui.button("Apply and close").clicked() {
                        r = Some(Request::Close { apply: true });
                    }
                    if ui.button("Discard them and close").clicked() {
                        r = Some(Request::Close { apply: false });
                    }
                    if ui.button("Keep editing").clicked() {
                        self.confirm_close = false;
                    }
                });
                r
            });
            if let Some(r) = r.inner {
                if r == (Request::Close { apply: false }) {
                    self.draft = live_part(&self.draft, cx.running);
                }
                self.confirm_close = false;
                req = r;
            }
        }
        if matches!(req, Request::Close { .. }) {
            self.open = false;
            self.capture = None;
        }
        req
    }

    fn read_capture(&mut self, ui: &mut egui::Ui) {
        let Some(c) = self.capture else { return };
        let key = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                Event::Key { key, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none() => Some(*key),
                _ => None,
            })
        });
        if let Some(k) = key {
            self.note = Some(match self.keymap.bind(c, k) {
                Some(prev) => format!("{} now does \"{}\" (it was \"{}\").", key_text(k), c.title(), prev.title()),
                None => format!("{} now does \"{}\".", key_text(k), c.title()),
            });
            self.capture = None;
            self.draft.keys = self.keymap.to_config();
            ui.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id)
                }
            });
        }
    }

    fn inputs_tab(&mut self, ui: &mut egui::Ui, cx: &Context<'_>) {
        let found: Vec<String> = self.sources.as_ref().map(|s| s.lock().clone()).unwrap_or_default();
        match cx.ndi_info {
            Ok(_) => ui.label(format!("NDI sources on the network: {} (the list updates by itself)", found.len())),
            Err(e) => ui.colored_label(ERROR, format!("NDI isn't available: {e}. Only test cameras can be used.")),
        };
        ui.add_space(4.0);
        for i in 0..self.draft.inputs.len() {
            egui::Frame::group(ui.style()).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let default_label = {
                    let mut c = self.draft.clone();
                    c.inputs[i].label.clear();
                    pipeline::label(&c, i)
                };
                let slot = &mut self.draft.inputs[i];
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Camera slot {}", i + 1)).strong().size(17.0));
                    ui.checkbox(&mut slot.enabled, "Enabled");
                });
                egui::Grid::new(("slot", i)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    ui.label("Source");
                    let shown = match slot.source.as_str() {
                        "" => "None".to_owned(),
                        SYNTHETIC => "Test camera (generated)".to_owned(),
                        s if found.iter().any(|f| f == s) => s.to_owned(),
                        s => format!("{s} (not on the network)"),
                    };
                    egui::ComboBox::from_id_salt(("source", i)).width(380.0).selected_text(shown).show_ui(ui, |ui| {
                        ui.selectable_value(&mut slot.source, String::new(), "None");
                        ui.selectable_value(&mut slot.source, SYNTHETIC.to_owned(), "Test camera (generated)");
                        for f in &found {
                            ui.selectable_value(&mut slot.source, f.clone(), f);
                        }
                    });
                    ui.end_row();
                    ui.label("Label");
                    ui.add(egui::TextEdit::singleline(&mut slot.label).hint_text(default_label).desired_width(380.0));
                    ui.end_row();
                    ui.label("Sync offset");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut slot.offset_ms).range(0..=5000).suffix(" ms").speed(1.0));
                        ui.label(RichText::new("delay this camera's timing to line it up").weak());
                    });
                    ui.end_row();
                });
                // Status of what's recording in this slot now.
                if let Some(e) = &cx.pipeline.errors[i] {
                    ui.colored_label(ERROR, format!("Not recording: {e}"));
                } else if let Some(cam) = cx.pipeline.camera_of(i) {
                    let h = cx.health.inputs.get(cam).cloned().unwrap_or_default();
                    let signal = cx.pipeline.recorder.inputs[cam].stats.has_signal(Duration::from_secs(1));
                    if signal {
                        ui.colored_label(
                            OK,
                            format!(
                                "Recording: {} · {:.1} fps · {:.0} s in buffer · dropped {}",
                                h.format,
                                h.fps,
                                h.buffer_s,
                                h.queue_drops + h.source_drops
                            ),
                        );
                    } else {
                        ui.colored_label(WARN, format!("No signal ({})", h.format));
                    }
                } else if slot.enabled && !slot.source.is_empty() {
                    ui.label(RichText::new("Starts when you apply the changes.").weak());
                } else {
                    ui.label(RichText::new("Not used.").weak());
                }
            });
            ui.add_space(4.0);
        }
    }

    fn buffer_tab(&mut self, ui: &mut egui::Ui, cx: &Context<'_>) {
        let b = &mut self.draft.buffer;
        egui::Grid::new("buffer").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Buffer length");
            ui.add(egui::DragValue::new(&mut b.seconds).range(SECONDS_RANGE).suffix(" s").speed(1.0));
            ui.end_row();
            ui.label("JPEG quality");
            ui.add(egui::Slider::new(&mut b.jpeg_quality, QUALITY_RANGE));
            ui.end_row();
        });
        ui.label(RichText::new("Higher quality uses more memory per second of footage. 85 is the tested default.").weak());
        ui.add_space(10.0);
        ui.label(RichText::new("Memory estimate").strong());
        let window = Duration::from_secs_f64(b.seconds);
        let mut total = 0.0;
        egui::Grid::new("ram").num_columns(3).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
            ui.label("Camera");
            ui.label("Format used for the estimate");
            ui.label("Buffer + cache");
            ui.end_row();
            for (i, s) in self.draft.inputs.iter().enumerate() {
                if !s.enabled || s.source.is_empty() {
                    continue;
                }
                // The format it's actually recording, else the venue's 1080p30.
                let (w, h, fps, known) = cx
                    .pipeline
                    .camera_of(i)
                    .and_then(|c| cx.health.inputs.get(c))
                    .and_then(|hl| hl.size.map(|(w, h)| (w, h, if hl.sized_fps > 0.0 { hl.sized_fps } else { 30.0 }, true)))
                    .unwrap_or((1920, 1080, 30.0, false));
                let cap = buffer::capacity_for(w, h, fps, window, 0.15).min(4 << 30) as f64 / 1_048_576.0;
                total += cap + CACHE_MB;
                ui.label(format!("{}", i + 1));
                ui.label(format!("{w}×{h} at {fps:.0} fps{}", if known { "" } else { " (assumed)" }));
                ui.label(format!("{:.2} GB", (cap + CACHE_MB) / 1024.0));
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        ui.label(RichText::new(format!("Total ≈ {:.1} GB of RAM", total / 1024.0)).size(18.0).strong());
        ui.label(
            RichText::new(
                "The buffer's memory fills up during the first pass through the window and then stays level. \
                 A source that switches to a higher frame rate grows its buffer automatically.",
            )
            .weak(),
        );
        if let Some(rss) = cx.health.rss_mb {
            ui.label(format!("This program uses {:.1} GB right now.", rss / 1024.0));
        }
    }

    fn controls_tab(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.draft.controls;
        egui::Grid::new("controls").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Back jumps");
            ui.add(egui::DragValue::new(&mut c.back_seconds).range(BACK_RANGE).suffix(" s").speed(0.5));
            ui.end_row();
            ui.label("Slow motion speed");
            ui.horizontal(|ui| {
                for r in SLOW_RATES {
                    ui.radio_value(&mut c.slow_rate, r, format!("{r}×"));
                }
            });
            ui.end_row();
            ui.label("At the live edge");
            ui.checkbox(&mut c.live_at_edge, "Return to live when playback catches up");
            ui.end_row();
            ui.label("When idle");
            ui.horizontal(|ui| {
                let mut on = c.idle_live_seconds > 0.0;
                if ui.checkbox(&mut on, "Return to live after").changed() {
                    c.idle_live_seconds = if on { 120.0 } else { 0.0 };
                }
                if on {
                    ui.add(egui::DragValue::new(&mut c.idle_live_seconds).range(5.0..=3600.0).suffix(" s").speed(1.0));
                    ui.label("without input");
                }
            });
            ui.end_row();
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Keys").strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Reset all keys to defaults").clicked() {
                    self.keymap = KeyMap::default();
                    self.draft.keys = self.keymap.to_config();
                    self.note = Some("All keys are back to their defaults.".into());
                    self.capture = None;
                }
            });
        });
        ui.label(RichText::new("Click a key to remove it, or \"Add key\" and press the new key. Mouse and on-screen buttons always work.").weak());
        if let Some(n) = &self.note {
            ui.colored_label(WARN, n);
        }
        egui::Grid::new("keys").num_columns(2).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
            for c in Command::ALL {
                ui.label(c.title());
                ui.horizontal(|ui| {
                    for k in self.keymap.keys(c).to_vec() {
                        if ui.button(key_text(k)).on_hover_text("Click to remove").clicked() {
                            self.keymap.unbind(c, k);
                            self.draft.keys = self.keymap.to_config();
                        }
                    }
                    if self.capture == Some(c) {
                        ui.colored_label(WARN, "Press a key…");
                        if ui.button("Cancel").clicked() {
                            self.capture = None;
                        }
                    } else if ui.button("Add key").clicked() {
                        self.capture = Some(c);
                        self.note = None;
                    }
                });
                ui.end_row();
            }
        });
        let unbound = self.keymap.unbound();
        if !unbound.is_empty() {
            let names: Vec<String> = unbound.iter().map(|c| c.title()).collect();
            ui.colored_label(WARN, format!("No key: {} (still works with the mouse where there's a button).", names.join(", ")));
        }
    }

    fn display_tab(&mut self, ui: &mut egui::Ui) {
        // One setting per block, hint below it: hints wrap instead of
        // widening the panel.
        let d = &mut self.draft.display;
        let hint = |ui: &mut egui::Ui, t: &str| {
            ui.label(RichText::new(t).weak());
            ui.add_space(10.0);
        };
        ui.checkbox(&mut d.fullscreen, "Full screen");
        hint(ui, "Fill the whole screen. Applies at once.");
        ui.horizontal(|ui| {
            ui.label("Monitor");
            ui.add(egui::DragValue::new(&mut d.monitor).range(0..=8));
        });
        hint(ui, "0 = where the window opens; 1, 2 … in the system's order. Applies at the next start.");
        ui.horizontal(|ui| {
            ui.label("Settings PIN");
            ui.add(egui::TextEdit::singleline(&mut self.draft.setup.pin).desired_width(120.0).char_limit(12));
        });
        hint(ui, "Leave empty for no PIN. Keeps curious hands out; it's not a password.");
        self.draft.setup.pin.retain(|c| c.is_ascii_digit());
    }
}

fn diagnostics_tab(ui: &mut egui::Ui, cx: &Context<'_>) {
    // Plain wrapping labels: long paths must not widen the panel.
    let row = |ui: &mut egui::Ui, name: &str, value: String| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(name).strong());
            ui.label(value);
        });
    };
    match cx.ndi_info {
        Ok(v) => row(ui, "NDI", v.clone()),
        Err(e) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("NDI").strong());
                ui.colored_label(ERROR, e);
            });
        }
    }
    row(ui, "Memory", cx.health.rss_mb.map_or("not available on this system".into(), |m| format!("{m:.0} MB")));
    row(ui, "Screen updates", format!("{:.0} per second", cx.health.ui_fps));
    row(ui, "Config file", cx.config_path.display().to_string());
    row(ui, "Version", env!("CARGO_PKG_VERSION").to_owned());
    ui.add_space(8.0);
    ui.label(RichText::new("Inputs").strong());
    for (cam, h) in cx.health.inputs.iter().enumerate() {
        let slot = cx.pipeline.slots.get(cam).map_or(0, |s| s + 1);
        egui::Frame::new().fill(Color32::from_rgb(34, 34, 40)).corner_radius(6).inner_margin(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(format!("Camera {} (slot {slot})", cam + 1)).strong());
            let mono = |t: String| RichText::new(t).monospace().size(12.0);
            ui.label(mono(format!("{:.1} fps   encode {:.1} ms   drops: queue {} source {}", h.fps, h.encode_ms, h.queue_drops, h.source_drops)));
            ui.label(mono(format!("buffer {:.1} s   {:.0} of {:.0} MB   cache {:.0} MB", h.buffer_s, h.buffer_mb, h.capacity_mb, h.cache_mb)));
            ui.add(egui::Label::new(mono(h.format.clone())).wrap());
        });
        ui.add_space(4.0);
    }
    if cx.health.inputs.is_empty() {
        ui.label(RichText::new("No inputs are recording.").weak());
    }
}

/// Keeps a list of NDI source names up to date in the background.
fn watch_sources(ndi: ndi::Ndi) -> Arc<Mutex<Vec<String>>> {
    let list = Arc::new(Mutex::new(Vec::new()));
    let out = list.clone();
    std::thread::Builder::new()
        .name("ndi-sources".into())
        .spawn(move || {
            let Ok(finder) = ndi::Finder::new(&ndi) else { return };
            loop {
                let mut names: Vec<String> = finder.sources().into_iter().map(|s| s.name).collect();
                names.sort();
                *out.lock() = names;
                finder.wait(1000);
            }
        })
        .expect("spawn NDI source watcher");
    list
}

/// Returns Some(true) when the PIN was right, Some(false) when the prompt
/// was closed (Cancel, Esc or a click outside), None while it's still open.
fn pin_prompt(ctx: &egui::Context, p: &mut PinPrompt, pin: &str) -> Option<bool> {
    let now = Instant::now();
    let waiting = p.waiting(now);
    if let Some(t) = p.wait_until {
        if waiting {
            ctx.request_repaint_after(t - now);
        } else {
            // Pause over: ready for the next try.
            p.wait_until = None;
            p.focus = true;
        }
    }
    let mut result = None;
    let frame = egui::Frame::new()
        .fill(Color32::from_rgb(30, 30, 34))
        .stroke(egui::Stroke::new(1.0, Color32::from_gray(64)))
        .corner_radius(14)
        .inner_margin(28);
    let modal = egui::Modal::new(egui::Id::unique("settings-pin"))
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(170))
        .show(ctx, |ui| {
            ui.set_width(340.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Settings").size(26.0).strong().color(Color32::from_gray(235)));
                ui.add_space(4.0);
                ui.label(RichText::new("Enter the PIN to open the settings.").size(16.0).color(Color32::from_gray(150)));
                ui.add_space(18.0);
                let field = egui::TextEdit::singleline(&mut p.text)
                    .password(true)
                    .char_limit(12)
                    .font(egui::FontId::proportional(34.0))
                    .align(egui::Align2::CENTER_CENTER)
                    .margin(egui::Margin::symmetric(12, 10))
                    .desired_width(220.0);
                let r = ui.add_enabled(!waiting, field);
                if p.focus && !waiting {
                    r.request_focus();
                    p.focus = false;
                }
                p.text.retain(|c| c.is_ascii_digit());
                ui.add_space(8.0);
                // Always the same height, so the dialog doesn't jump.
                let (msg, color) = match (p.wrong, waiting) {
                    (true, true) => ("Wrong PIN. One moment …", WARN),
                    (true, false) => ("Wrong PIN. Try again.", ERROR),
                    _ => (" ", Color32::TRANSPARENT),
                };
                ui.label(RichText::new(msg).size(16.0).color(color));
                ui.add_space(18.0);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let button = |text: &str, fill: Color32| {
                    egui::Button::new(RichText::new(text).size(17.0).color(Color32::WHITE)).fill(fill).corner_radius(8).min_size(egui::vec2(140.0, 42.0))
                };
                ui.horizontal(|ui| {
                    // Two buttons, centred under the field.
                    let w = 140.0 * 2.0 + ui.spacing().item_spacing.x;
                    ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                    if ui.add(button("Cancel", Color32::from_gray(58))).clicked() {
                        result = Some(false);
                    }
                    let open = ui.add_enabled(!waiting && !p.text.is_empty(), button("Open", Color32::from_rgb(52, 110, 210)));
                    if (open.clicked() || enter) && p.submit(pin, Instant::now()) {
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

/// The settings that apply at once while editing: everything in the draft
/// except what needs a recording restart, which is taken from `running`.
/// Also how "undo input and buffer changes" works.
pub fn live_part(draft: &Config, running: &Config) -> Config {
    let mut c = draft.clone();
    for (d, r) in c.inputs.iter_mut().zip(&running.inputs) {
        d.source = r.source.clone();
        d.enabled = r.enabled;
        d.offset_ms = r.offset_ms;
    }
    c.buffer = running.buffer.clone();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_pin_pauses_briefly_and_never_locks_out() {
        let mut p = PinPrompt::new();
        let t0 = Instant::now();
        for i in 0..10u64 {
            // However many wrong tries: each costs only the short pause.
            let t = t0 + PIN_WAIT * (i as u32);
            p.text = "0000".into();
            assert!(!p.submit("1234", t));
            assert!(p.waiting(t) && p.text.is_empty());
        }
        let t = t0 + PIN_WAIT * 10;
        p.text = "1234".into();
        assert!(!p.submit("1234", t - Duration::from_millis(1)), "ignored during the pause");
        assert!(p.submit("1234", t));
    }

    #[test]
    fn live_part_keeps_recording_settings() {
        let mut running = Config::default();
        running.inputs[0].source = "A".into();
        let mut draft = running.clone();
        draft.inputs[0].source = "B".into();
        draft.inputs[0].label = "Front".into();
        draft.buffer.seconds = 120.0;
        draft.controls.back_seconds = 10.0;
        let live = live_part(&draft, &running);
        assert_eq!(live.inputs[0].source, "A");
        assert_eq!(live.inputs[0].label, "Front");
        assert_eq!(live.buffer.seconds, 60.0);
        assert_eq!(live.controls.back_seconds, 10.0);
    }
}
