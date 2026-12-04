//! Setup mode (DESIGN.md section 3.6): a side panel over the jury screen,
//! opened with the Settings button (optionally behind a PIN).
//!
//! Labels, controls, keys and display settings apply as you change them.
//! Input and buffer changes restart recording (and clear the buffer), so
//! they wait for tr("Apply now") or the confirmation when leaving setup.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Event, Key, RichText};
use parking_lot::Mutex;

use crate::config::{self, BACK_RANGE, Config, QUALITY_RANGE, SECONDS_RANGE, SLOW_RATES, SYNTHETIC};
use crate::diag::Health;
use crate::i18n::{self, num, num_short, tr, trf};
use crate::keys::{Command, KeyMap, key_text};
use crate::pipeline::{self, Pipeline};
use crate::update::{State as UpdateState, Updates};

/// Pause after a wrong PIN, so guessing all PINs takes a while. Not a
/// security measure: the PIN only keeps curious hands out.
const PIN_WAIT: Duration = Duration::from_secs(1);

const WARN: Color32 = Color32::from_rgb(240, 168, 30);
const ERROR: Color32 = Color32::from_rgb(235, 90, 90);
const OK: Color32 = Color32::from_rgb(110, 200, 120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    pub updates: &'a Updates,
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
    /// "Install and restart?" is showing.
    confirm_update: bool,
    sources: Option<Arc<Mutex<Vec<String>>>>,
    /// Capture devices on this computer, kept up to date in the background.
    devices: Option<Arc<Mutex<Vec<capture::DeviceInfo>>>>,
    /// ONVIF IP cameras on the network, looked for in the background.
    ip_cameras: Option<Arc<Mutex<Vec<onvif::Camera>>>>,
    /// Per slot: an IP camera chosen in the list, waiting for its login.
    logins: Vec<Option<Login>>,
    /// Per slot: the stream address being typed, while "Network stream" is
    /// chosen (the source only takes it once it is a valid address).
    stream_text: Vec<Option<String>>,
    /// The background searches (NDI, IP cameras, capture devices) run only
    /// while this is set: while the settings are open.
    searching: Arc<AtomicBool>,
    /// Per search: whether its thread is running.
    search_running: [Arc<AtomicBool>; 3],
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
            confirm_update: false,
            sources: None,
            devices: None,
            stream_text: Vec::new(),
            ip_cameras: None,
            logins: Vec::new(),
            searching: Arc::default(),
            search_running: Default::default(),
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
        // The lists keep what they last found while the settings were closed.
        self.searching.store(true, Ordering::Relaxed);
        let [ndi_running, ip_running, dev_running] = &self.search_running;
        if let Some(ndi) = ndi {
            let list = self.sources.get_or_insert_with(Arc::default).clone();
            watch_sources(ndi.clone(), list, &self.searching, ndi_running);
        }
        let list = self.ip_cameras.get_or_insert_with(Arc::default).clone();
        watch_ip_cameras(list, &self.searching, ip_running);
        let list = self.devices.get_or_insert_with(|| Arc::new(Mutex::new(capture::devices()))).clone();
        watch_devices(list, &self.searching, dev_running);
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
                    ui.heading(RichText::new(tr("Settings")).size(26.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_sized([110.0, 34.0], egui::Button::new(RichText::new(tr("Done")).size(18.0))).clicked() {
                            if pending {
                                self.confirm_close = true;
                            } else {
                                req = Request::Close { apply: false };
                            }
                        }
                    });
                });
                ui.label(RichText::new(tr("Changes are saved when you leave the settings. On the jury screen on the left only the mouse works meanwhile: keys and the jog wheel are off until the settings are closed.")).weak());
                if let Some(n) = cx.notice {
                    ui.colored_label(WARN, n);
                }
                self.update_banner(ui, cx.updates);
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    for (t, name) in [
                        (Tab::Inputs, tr("Inputs")),
                        (Tab::Buffer, tr("Buffer")),
                        (Tab::Controls, tr("Controls")),
                        (Tab::Display, tr("Display")),
                        (Tab::Diagnostics, tr("Diagnostics")),
                    ] {
                        ui.selectable_value(&mut self.tab, t, RichText::new(name).size(17.0));
                    }
                });
                ui.separator();
                // Pending input/buffer changes: a bar at the bottom, so it
                // never pushes the fields being edited around.
                if pending {
                    egui::Panel::bottom("setup-pending")
                        .show_separator_line(false)
                        .frame(egui::Frame::new().inner_margin(egui::Margin { top: 8, ..Default::default() }))
                        .show(ui, |ui| {
                            egui::Frame::new().fill(Color32::from_rgb(60, 48, 20)).corner_radius(6).inner_margin(10).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(tr("Input or buffer changes are waiting.")).color(WARN).strong());
                                ui.label(tr("Applying them restarts recording and clears the buffer."));
                                ui.horizontal(|ui| {
                                    if ui.button(tr("Apply now")).clicked() {
                                        req = Request::ApplyRecording;
                                    }
                                    if ui.button(tr("Undo these changes")).clicked() {
                                        self.draft = live_part(&self.draft, cx.running);
                                    }
                                });
                            });
                        });
                }
                // A fixed id for the tab contents: widgets drawn before them
                // (like the bar above) must not change their ids, or a field
                // being typed in loses its focus.
                let tab = self.tab;
                ui.scope_builder(egui::UiBuilder::new().scope_id(egui::Id::unique(("setup-tab", tab))), |ui| {
                    // Both directions: a widget that is too wide scrolls sideways
                    // instead of pushing the panel out of shape.
                    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| match tab {
                        Tab::Inputs => self.inputs_tab(ui, cx),
                        Tab::Buffer => self.buffer_tab(ui, cx),
                        Tab::Controls => self.controls_tab(ui),
                        Tab::Display => self.display_tab(ui),
                        Tab::Diagnostics => diagnostics_tab(ui, cx),
                    });
                });
            });
        if self.confirm_close {
            let r = egui::Modal::new(egui::Id::unique("confirm-close")).show(ui.ctx(), |ui| {
                ui.set_width(440.0);
                ui.heading(tr("Apply input and buffer changes?"));
                ui.label(tr("Applying restarts recording and clears the buffer."));
                ui.add_space(8.0);
                let mut r = None;
                ui.horizontal(|ui| {
                    if ui.button(tr("Apply and close")).clicked() {
                        r = Some(Request::Close { apply: true });
                    }
                    if ui.button(tr("Discard them and close")).clicked() {
                        r = Some(Request::Close { apply: false });
                    }
                    if ui.button(tr("Keep editing")).clicked() {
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
            self.searching.store(false, Ordering::Relaxed);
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
                Some(prev) => trf("{} now does “{}” (it was “{}”).", &[&key_text(k), &c.title(), &prev.title()]),
                None => trf("{} now does “{}”.", &[&key_text(k), &c.title()]),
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

    /// At the top of the settings while an update is waiting or installing.
    /// Installing restarts the app and loses the footage, so it asks first.
    fn update_banner(&mut self, ui: &mut egui::Ui, updates: &Updates) {
        let state = updates.state();
        if !matches!(state, UpdateState::Available { .. } | UpdateState::Downloading { .. } | UpdateState::InstallFailed(_) | UpdateState::Restarting) {
            self.confirm_update = false;
            return;
        }
        ui.add_space(6.0);
        let blue = crate::jury::UPDATE_BLUE;
        egui::Frame::new().fill(blue.gamma_multiply(0.18)).stroke(egui::Stroke::new(1.0, blue)).corner_radius(8).inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match &state {
                UpdateState::Available { version: text } | UpdateState::InstallFailed(text) => {
                    let failed = matches!(state, UpdateState::InstallFailed(_));
                    if failed {
                        ui.colored_label(ERROR, trf("The update couldn't be installed: {}", &[text]));
                    } else {
                        ui.label(RichText::new(trf("Jury Replay {} is available.", &[text])).size(17.0).strong());
                    }
                    if self.confirm_update {
                        ui.label(tr("Installing restarts Jury Replay. The recorded footage is lost. Don't do it during a meet."));
                        ui.horizontal(|ui| {
                            if ui.button(RichText::new(tr("Install and restart")).strong()).clicked() {
                                self.confirm_update = false;
                                updates.install();
                            }
                            if ui.button(tr("Not now")).clicked() {
                                self.confirm_update = false;
                            }
                        });
                    } else if ui.button(if failed { tr("Try again…") } else { tr("Install update…") }).clicked() {
                        self.confirm_update = true;
                    }
                }
                UpdateState::Downloading { version, done, total } => {
                    ui.label(trf("Downloading Jury Replay {}…", &[version]));
                    let mb = |b: u64| num(b as f64 / 1_000_000.0, 1);
                    match total {
                        Some(t) if *t > 0 => {
                            ui.add(egui::ProgressBar::new(*done as f32 / *t as f32).text(trf("{} of {} MB", &[&mb(*done), &mb(*t)])));
                        }
                        _ => {
                            ui.label(trf("{} MB", &[&mb(*done)]));
                        }
                    }
                }
                UpdateState::Restarting => {
                    ui.label(tr("Installed. Jury Replay starts again…"));
                }
                _ => {}
            }
        });
    }

    fn inputs_tab(&mut self, ui: &mut egui::Ui, cx: &Context<'_>) {
        let found: Vec<String> = self.sources.as_ref().map(|s| s.lock().clone()).unwrap_or_default();
        let devices: Vec<capture::DeviceInfo> = self.devices.as_ref().map(|d| d.lock().clone()).unwrap_or_default();
        let ip_cams: Vec<onvif::Camera> = self.ip_cameras.as_ref().map(|c| c.lock().clone()).unwrap_or_default();
        match cx.ndi_info {
            Ok(_) => ui.label(trf("NDI sources on the network: {} (the list updates by itself)", &[&found.len()])),
            // The error ends with a full stop of its own.
            Err(e) => ui.colored_label(
                ERROR,
                trf("NDI isn't available: {}. Cameras on this computer, network streams and test cameras still work.", &[&e.trim_end_matches('.')]),
            ),
        };
        ui.label(trf("Cameras on this computer: {}", &[&devices.len()]));
        ui.label(trf("IP cameras on the network (ONVIF): {}", &[&ip_cams.len()]));
        // NDI's licence asks for this notice and link where sources are chosen.
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr("NDI® is a registered trademark of Vizrt NDI AB.")).weak());
            ui.hyperlink_to("ndi.video", "https://ndi.video");
        });
        ui.add_space(4.0);
        for i in 0..self.draft.inputs.len() {
            egui::Frame::group(ui.style()).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let default_label = {
                    let mut c = self.draft.clone();
                    c.inputs[i].label.clear();
                    pipeline::label(&c, i)
                };
                // Another slot with the same camera (a device can't feed two)
                // or the same listening port (only one program can wait on it).
                let src = &self.draft.inputs[i].source;
                let exclusive = config::device_id(src).is_some() || stream::listener_port(src).is_some();
                let twin = exclusive
                    .then(|| (0..self.draft.inputs.len()).find(|&j| j != i && self.draft.inputs[j].source == *src))
                    .flatten();
                let listen_port = stream::listener_port(src);
                self.stream_text.resize(self.draft.inputs.len(), None);
                self.logins.resize_with(self.draft.inputs.len(), || None);
                let slot = &mut self.draft.inputs[i];
                let typed = &mut self.stream_text[i];
                let login = &mut self.logins[i];
                // The camera's answer to "Connect": its stream address.
                if let Some(l) = login.as_mut()
                    && let Some(rx) = &l.asking
                {
                    match rx.try_recv() {
                        Ok(Ok(uri)) => {
                            if slot.label.trim().is_empty() {
                                slot.label = l.camera.name.clone();
                            }
                            slot.source = uri.clone();
                            *typed = Some(uri);
                            *login = None;
                        }
                        Ok(Err(e)) => {
                            l.error = Some(e.to_string());
                            l.asking = None;
                        }
                        Err(std::sync::mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(Duration::from_millis(200)),
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => l.asking = None,
                    }
                }
                // Another source was set elsewhere (e.g. undo).
                if !slot.source.is_empty() && login.as_ref().is_some_and(|l| l.asking.is_none()) {
                    *login = None;
                }
                // Follow the source when it changes elsewhere (undo, another choice).
                if listen_port.is_some() {
                    *typed = None;
                } else if stream::is_stream_url(&slot.source) {
                    if typed.as_deref().map(str::trim) != Some(slot.source.as_str()) {
                        *typed = Some(slot.source.clone());
                    }
                } else if !slot.source.is_empty() {
                    *typed = None;
                }
                ui.horizontal(|ui| {
                    ui.label(RichText::new(trf("Camera slot {}", &[&(i + 1)])).strong().size(17.0));
                    ui.checkbox(&mut slot.enabled, tr("Enabled"));
                });
                egui::Grid::new(("slot", i)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                    let source_label = ui.label(tr("Source")).id;
                    let shown = match slot.source.as_str() {
                        _ if login.is_some() => trf("{} (IP camera)", &[&login.as_ref().map(|l| l.camera.name.as_str()).unwrap_or_default()]),
                        _ if listen_port.is_some() => tr("SRT sender (phone, encoder) sends to this computer").to_owned(),
                        _ if typed.is_some() => tr("Network stream (RTSP, SRT, RTMP)").to_owned(),
                        "" => tr("None").to_owned(),
                        SYNTHETIC => tr("Test camera (generated)").to_owned(),
                        s if config::device_id(s).is_some() => {
                            let id = config::device_id(s).unwrap_or_default();
                            match capture::find(&devices, id, &slot.device_name) {
                                Some(d) => d.name.clone(),
                                None if slot.device_name.is_empty() => trf("{} (not connected)", &[&tr("Camera")]),
                                None => trf("{} (not connected)", &[&slot.device_name]),
                            }
                        }
                        s if found.iter().any(|f| f == s) => s.to_owned(),
                        s => trf("{} (not on the network)", &[&s]),
                    };
                    let combo = egui::ComboBox::from_id_salt(("source", i)).width(380.0).selected_text(shown).show_ui(ui, |ui| {
                        if ui.selectable_label(slot.source.is_empty() && typed.is_none() && login.is_none(), tr("None")).clicked() {
                            slot.source.clear();
                            *typed = None;
                            *login = None;
                        }
                        ui.selectable_value(&mut slot.source, SYNTHETIC.to_owned(), tr("Test camera (generated)"));
                        if ui.selectable_label(typed.is_some(), tr("Network stream (RTSP, SRT, RTMP)")).clicked() && typed.is_none() {
                            *typed = Some(String::new());
                            *login = None;
                            slot.source.clear();
                        }
                        let listening = listen_port.is_some();
                        if ui.selectable_label(listening, tr("SRT sender (phone, encoder) sends to this computer")).clicked() && !listening {
                            *typed = None;
                            *login = None;
                            slot.source = stream::listener_url(DEFAULT_LISTEN_PORT + i as u16 + 1);
                        }
                        if !ip_cams.is_empty() {
                            ui.separator();
                            ui.label(RichText::new(tr("IP cameras (ONVIF)")).weak());
                            for c in &ip_cams {
                                let chosen = login.as_ref().is_some_and(|l| l.camera.id == c.id);
                                if ui.selectable_label(chosen, format!("{} · {}", c.name, c.host)).clicked() && !chosen {
                                    *login = Some(Login { camera: c.clone(), user: String::new(), password: String::new(), asking: None, error: None });
                                    *typed = None;
                                    slot.source.clear();
                                }
                            }
                        }
                        if !devices.is_empty() {
                            ui.separator();
                            ui.label(RichText::new(tr("Cameras on this computer")).weak());
                            for d in &devices {
                                let value = format!("{}{}", config::DEVICE_PREFIX, d.id);
                                if ui.selectable_label(slot.source == value, &d.name).clicked() {
                                    slot.source = value;
                                    slot.device_name = d.name.clone();
                                }
                            }
                        }
                        if !found.is_empty() {
                            ui.separator();
                            ui.label(RichText::new(tr("NDI sources")).weak());
                            for f in &found {
                                ui.selectable_value(&mut slot.source, f.clone(), f);
                            }
                        }
                    });
                    // Fields carry their label's name (screen readers, UI tests).
                    combo.response.labelled_by(source_label);
                    if config::device_id(&slot.source).is_none() {
                        slot.device_name.clear();
                    }
                    ui.end_row();
                    if let Some(l) = login.as_mut() {
                        let name = ui.label(tr("User name")).id;
                        ui.add(egui::TextEdit::singleline(&mut l.user).desired_width(200.0)).labelled_by(name);
                        ui.end_row();
                        let name = ui.label(tr("Password")).id;
                        ui.add(egui::TextEdit::singleline(&mut l.password).password(true).desired_width(200.0)).labelled_by(name);
                        ui.end_row();
                        ui.label("");
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                let busy = l.asking.is_some();
                                if ui.add_enabled(!busy, egui::Button::new(tr("Connect"))).clicked() {
                                    let (tx, rx) = std::sync::mpsc::channel();
                                    let (addr, user, pass) = (l.camera.address.clone(), l.user.trim().to_owned(), l.password.clone());
                                    std::thread::spawn(move || {
                                        let _ = tx.send(onvif::stream_address(&addr, &user, &pass));
                                    });
                                    l.asking = Some(rx);
                                    l.error = None;
                                }
                                if busy {
                                    ui.spinner();
                                    ui.label(tr("Asking the camera…"));
                                }
                            });
                            if let Some(e) = &l.error {
                                ui.colored_label(ERROR, i18n::status(e));
                            }
                            ui.label(RichText::new(tr("The camera's login, as set in its web page. Jury Replay then asks it for its video stream.")).weak());
                        });
                        ui.end_row();
                    }
                    if let Some(mut port) = stream::listener_port(&slot.source) {
                        // The port on the label's row; the hint and addresses
                        // below (a grid label sits level with the middle of
                        // its row, so one tall cell would push it down).
                        let name = ui.label(tr("Port")).id;
                        if ui.add(egui::DragValue::new(&mut port).range(1024..=65535).speed(1.0)).labelled_by(name).changed() {
                            slot.source = stream::listener_url(port);
                        }
                        ui.end_row();
                        ui.label("");
                        ui.vertical(|ui| {
                            ui.label(RichText::new(tr("In the sender (e.g. Larix Broadcaster on a phone), enter one of these addresses:")).weak());
                            let addrs = onvif::local_ipv4();
                            if addrs.is_empty() {
                                ui.colored_label(WARN, tr("This computer isn't connected to a network."));
                            }
                            for a in addrs {
                                ui.label(RichText::new(format!("srt://{a}:{port}")).monospace());
                            }
                        });
                        ui.end_row();
                    }
                    if let Some(text) = typed.as_mut() {
                        let name = ui.label(tr("Address")).id;
                        ui.vertical(|ui| {
                            let edit = egui::TextEdit::singleline(text)
                                .hint_text("srt://vmix-pc:9000  ·  rtsp://camera/stream1  ·  rtmp://server/live/key")
                                .desired_width(380.0);
                            if ui.add(edit).labelled_by(name).changed() {
                                let t = text.trim();
                                slot.source = if stream::is_stream_url(t) { t.to_owned() } else { String::new() };
                            }
                            if !text.trim().is_empty() && !stream::is_stream_url(text.trim()) {
                                ui.colored_label(WARN, tr("The address starts with rtsp://, srt:// or rtmp://"));
                            }
                        });
                        ui.end_row();
                    }
                    let name = ui.label(tr("Label")).id;
                    ui.add(egui::TextEdit::singleline(&mut slot.label).hint_text(default_label).desired_width(380.0)).labelled_by(name);
                    ui.end_row();
                    let name = ui.label(tr("Sync offset")).id;
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut slot.offset_ms).range(0..=5000).suffix(" ms").speed(1.0)).labelled_by(name);
                        ui.label(RichText::new(tr("delay this camera's timing to line it up")).weak());
                    });
                    ui.end_row();
                });
                if let Some(j) = twin {
                    if listen_port.is_some() {
                        ui.colored_label(WARN, trf("Slot {} waits on the same port. Give each slot its own port.", &[&(j + 1)]));
                    } else {
                        ui.colored_label(WARN, trf("This camera is also chosen for slot {}. A camera can only feed one slot.", &[&(j + 1)]));
                    }
                }
                // Status of what's recording in this slot now.
                if let Some(e) = &cx.pipeline.errors[i] {
                    ui.colored_label(ERROR, trf("Not recording: {}", &[&i18n::status(e)]));
                } else if let Some(cam) = cx.pipeline.camera_of(i) {
                    let h = cx.health.inputs.get(cam).cloned().unwrap_or_default();
                    let signal = cx.pipeline.recorder.inputs[cam].stats.has_signal(crate::diag::NO_SIGNAL_AFTER);
                    let losses = if h.signal_losses > 0 { trf(" · signal lost {}× so far", &[&h.signal_losses]) } else { String::new() };
                    if signal {
                        ui.colored_label(
                            OK,
                            trf(
                                "Recording: {} · {} fps · {} s in buffer · dropped {}{}",
                                &[&i18n::status(&h.format), &num(h.fps, 1), &num(h.buffer_s, 0), &(h.queue_drops + h.source_drops), &losses],
                            ),
                        );
                    } else {
                        ui.colored_label(WARN, trf("No signal ({}){}", &[&i18n::status(&h.format), &losses]));
                    }
                    if h.restarts > 0 {
                        ui.colored_label(ERROR, trf("Restarted {}× after an internal error; see the log.", &[&h.restarts]));
                    }
                } else if slot.enabled && !slot.source.is_empty() {
                    ui.label(RichText::new(tr("Starts when you apply the changes.")).weak());
                } else {
                    ui.label(RichText::new(tr("Not used.")).weak());
                }
            });
            ui.add_space(4.0);
        }
    }

    fn buffer_tab(&mut self, ui: &mut egui::Ui, cx: &Context<'_>) {
        let b = &mut self.draft.buffer;
        let draft_inputs = self.draft.inputs.iter().filter(|s| s.enabled && !s.source.is_empty()).count();
        egui::Grid::new("buffer").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            let name = ui.label(tr("Buffer length")).id;
            ui.add(egui::DragValue::new(&mut b.seconds).range(SECONDS_RANGE).suffix(" s").speed(1.0)).labelled_by(name);
            ui.end_row();
            let name = ui.label(tr("JPEG quality")).id;
            ui.add(egui::Slider::new(&mut b.jpeg_quality, QUALITY_RANGE)).labelled_by(name);
            ui.end_row();
        });
        ui.label(RichText::new(tr("Higher quality uses more memory per second of footage. 85 is the tested default.")).weak());
        ui.add_space(10.0);
        ui.label(RichText::new(tr("Memory estimate")).strong());
        let window = Duration::from_secs_f64(b.seconds) + playback::BUFFER_HEADROOM;
        // The figures recording and playback really use (see pipeline.rs).
        let rec = crate::pipeline::recorder_config(&self.draft, draft_inputs);
        let mut limited = false;
        let cache_mb = playback::EngineConfig::default().cache_bytes_per_input as f64 / 1_048_576.0;
        let mut total = 0.0;
        egui::Grid::new("ram").num_columns(3).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
            ui.label(tr("Camera"));
            ui.label(tr("Format used for the estimate"));
            ui.label(tr("Buffer + cache"));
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
                let want = buffer::capacity_for(w, h, fps, window, rec.bytes_per_pixel);
                limited |= want > rec.max_bytes_per_input;
                let cap = want.min(rec.max_bytes_per_input) as f64 / 1_048_576.0;
                total += cap + cache_mb;
                ui.label(format!("{}", i + 1));
                ui.label(trf("{}×{} at {} fps{}", &[&w, &h, &num(fps, 0), &if known { "" } else { tr(" (assumed)") }]));
                ui.label(trf("{} GB", &[&num((cap + cache_mb) / 1024.0, 2)]));
                ui.end_row();
            }
        });
        ui.add_space(4.0);
        ui.label(RichText::new(trf("Total ≈ {} GB of RAM", &[&num(total / 1024.0, 1)])).size(18.0).strong());
        if let Some(phys) = recorder::physical_memory_bytes() {
            let phys_gb = phys as f64 / (1u64 << 30) as f64;
            let share = total / 1024.0 / phys_gb;
            if limited {
                ui.colored_label(
                    ERROR,
                    trf(
                        "This computer can't spare the memory for the whole length ({} GB installed): the buffer will hold less than set. Use a shorter buffer or a lower quality.",
                        &[&num(phys_gb, 0)],
                    ),
                );
            } else if share > 0.6 {
                ui.colored_label(WARN, trf("Leaves little memory for anything else ({} GB installed).", &[&num(phys_gb, 0)]));
            } else {
                ui.label(RichText::new(trf("This computer has {} GB.", &[&num(phys_gb, 0)])).weak());
            }
        }
        ui.label(
            RichText::new(tr(
                "The buffer's memory fills up during the first pass through the window and then stays level. A source that switches to a higher frame rate, or pictures that need more room than estimated, grow the buffer automatically (keeping the footage).",
            ))
            .weak(),
        );
        if let Some(rss) = cx.health.rss_mb {
            ui.label(trf("This program uses {} GB right now.", &[&num(rss / 1024.0, 1)]));
        }
    }

    fn controls_tab(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.draft.controls;
        egui::Grid::new("controls").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            let name = ui.label(tr("Jump back / forward")).id;
            ui.add(seconds_value(&mut c.back_seconds, BACK_RANGE, 0.5, 1)).labelled_by(name);
            ui.end_row();
            ui.label(tr("Slow motion speed"));
            ui.horizontal(|ui| {
                for r in SLOW_RATES {
                    ui.radio_value(&mut c.slow_rate, r, format!("{}×", num_short(r)));
                }
            });
            ui.end_row();
            ui.label(tr("At the live edge"));
            ui.checkbox(&mut c.live_at_edge, tr("Return to live when playback catches up"));
            ui.end_row();
            ui.label(tr("At the oldest footage"));
            ui.vertical(|ui| {
                ui.set_max_width(360.0);
                ui.checkbox(&mut c.live_at_oldest, tr("Return to live when the picture drops out of the buffer"));
                ui.add(egui::Label::new(RichText::new(tr("Off: playback goes on from the oldest footage.")).weak()).wrap());
            });
            ui.end_row();
            let idle_label = ui.label(tr("When idle")).id;
            ui.horizontal(|ui| {
                let mut on = c.idle_live_seconds > 0.0;
                if ui.checkbox(&mut on, tr("Return to live after")).changed() {
                    c.idle_live_seconds = if on { 120.0 } else { 0.0 };
                }
                if on {
                    ui.add(seconds_value(&mut c.idle_live_seconds, 5.0..=3600.0, 1.0, 0)).labelled_by(idle_label);
                    ui.label(tr("without input"));
                }
            });
            ui.end_row();
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Keys")).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(tr("Reset all keys to defaults")).clicked() {
                    self.keymap = KeyMap::default();
                    self.draft.keys = self.keymap.to_config();
                    self.note = Some(tr("All keys are back to their defaults.").into());
                    self.capture = None;
                }
            });
        });
        ui.label(RichText::new(tr("Click a key to remove it, or “Add key” and press the new key. Mouse and on-screen buttons always work.")).weak());
        if let Some(n) = &self.note {
            ui.colored_label(WARN, n);
        }
        egui::Grid::new("keys").num_columns(2).spacing([12.0, 6.0]).striped(true).show(ui, |ui| {
            for c in Command::ALL {
                ui.label(c.title());
                ui.horizontal(|ui| {
                    for k in self.keymap.keys(c).to_vec() {
                        if ui.button(key_text(k)).on_hover_text(tr("Click to remove")).clicked() {
                            self.keymap.unbind(c, k);
                            self.draft.keys = self.keymap.to_config();
                        }
                    }
                    if self.capture == Some(c) {
                        ui.colored_label(WARN, tr("Press a key…"));
                        if ui.button(tr("Cancel")).clicked() {
                            self.capture = None;
                        }
                    } else if ui.button(tr("Add key")).clicked() {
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
            ui.colored_label(WARN, trf("No key: {} (still works with the mouse where there's a button).", &[&names.join(", ")]));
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
        ui.horizontal(|ui| {
            let language_label = ui.label(tr("Language")).id;
            let name = |setting: &str| match setting {
                "en" => i18n::native_name(i18n::Lang::En).to_owned(),
                "de" => i18n::native_name(i18n::Lang::De).to_owned(),
                _ => trf("Automatic ({})", &[&i18n::native_name(i18n::system())]),
            };
            egui::ComboBox::from_id_salt("language").selected_text(name(&d.language)).show_ui(ui, |ui| {
                for s in i18n::SETTINGS {
                    ui.selectable_value(&mut d.language, s.to_owned(), name(s));
                }
            })
            .response
            .labelled_by(language_label);
        });
        hint(ui, tr("Automatic follows the system language. Applies at once."));
        ui.checkbox(&mut d.fullscreen, tr("Full screen"));
        hint(ui, tr("Fill the whole screen. Applies at once."));
        ui.horizontal(|ui| {
            let name = ui.label(tr("Monitor")).id;
            ui.add(egui::DragValue::new(&mut d.monitor).range(0..=8)).labelled_by(name);
        });
        hint(ui, tr("0 = where the window opens; 1, 2 … in the system's order. Applies at the next start."));
        ui.horizontal(|ui| {
            let name = ui.label(tr("Settings PIN")).id;
            ui.add(egui::TextEdit::singleline(&mut self.draft.setup.pin).desired_width(120.0).char_limit(12)).labelled_by(name);
        });
        hint(ui, tr("Leave empty for no PIN. Keeps curious hands out; it's not a password."));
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
        Ok(v) => row(ui, tr("NDI"), v.clone()),
        Err(e) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("NDI")).strong());
                ui.colored_label(ERROR, e);
            });
        }
    }
    row(ui, tr("Memory"), cx.health.rss_mb.map_or(tr("not available on this system").into(), |m| format!("{m:.0} MB")));
    row(
        ui,
        tr("CPU"),
        cx.health.cpu_pct.map_or(tr("not available on this system").into(), |c| trf("{} % of {} cores", &[&num(c, 0), &cx.health.cores])),
    );
    row(ui, tr("Screen updates"), trf("{} per second", &[&num(cx.health.ui_fps, 0)]));
    row(ui, tr("Config file"), cx.config_path.display().to_string());
    row(ui, tr("Version"), env!("CARGO_PKG_VERSION").to_owned());
    let updates = cx.updates.state();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tr("Updates")).strong());
        ui.label(match &updates {
            UpdateState::Off(_) => tr("not available in this copy").to_owned(),
            UpdateState::Checking => tr("checking…").to_owned(),
            UpdateState::UpToDate => tr("up to date").to_owned(),
            UpdateState::CheckFailed(_) => tr("couldn't check (no internet connection?)").to_owned(),
            UpdateState::Available { version } => trf("version {} is available (see the top of the settings)", &[version]),
            UpdateState::Downloading { .. } => tr("downloading…").to_owned(),
            UpdateState::InstallFailed(e) => trf("installing failed: {}", &[e]),
            UpdateState::Restarting => tr("starting again…").to_owned(),
        });
        if matches!(updates, UpdateState::UpToDate | UpdateState::CheckFailed(_)) && ui.button(tr("Check now")).clicked() {
            cx.updates.check();
        }
    });
    match crate::log::path() {
        Some(p) => {
            row(ui, tr("Log file"), p.display().to_string());
            if ui.button(tr("Show the log folder")).clicked()
                && let Some(dir) = p.parent()
            {
                open_folder(dir);
            }
        }
        None => row(ui, tr("Log file"), tr("none (couldn't create one; see the terminal output)").into()),
    }
    ui.add_space(8.0);
    ui.label(RichText::new(tr("Inputs")).strong());
    for (cam, h) in cx.health.inputs.iter().enumerate() {
        let slot = cx.pipeline.slots.get(cam).map_or(0, |s| s + 1);
        egui::Frame::new().fill(Color32::from_rgb(34, 34, 40)).corner_radius(6).inner_margin(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(trf("Camera {} (slot {})", &[&(cam + 1), &slot])).strong());
            let mono = |t: String| RichText::new(t).monospace().size(12.0);
            ui.label(mono(trf(
                "{} fps   encode {} ms   drops: queue {} source {}   thinned {}",
                &[&num(h.fps, 1), &num(h.encode_ms, 1), &h.queue_drops, &h.source_drops, &h.thinned],
            )));
            ui.label(mono(trf(
                "buffer {} s   {} of {} MB   cache {} MB",
                &[&num(h.buffer_s, 1), &num(h.buffer_mb, 0), &num(h.capacity_mb, 0), &num(h.cache_mb, 0)],
            )));
            ui.add(egui::Label::new(mono(i18n::status(&h.format))).wrap());
            let signal = if h.has_signal { tr("signal ok") } else { tr("NO SIGNAL") };
            ui.label(mono(trf("{}   lost {}×   buffer grown {}×   encode errors {}", &[&signal, &h.signal_losses, &h.buffer_grown, &h.encode_errors])));
            if h.window_s > 0.0 && h.buffer_s < h.window_s * 0.97 {
                ui.label(mono(trf("holds {} of {} s (still filling, or the buffer is full)", &[&num(h.buffer_s, 1), &num(h.window_s, 0)])));
            }
            if h.restarts > 0 {
                ui.colored_label(ERROR, trf("restarted {}× after internal errors; last: {}", &[&h.restarts, &h.last_error.as_deref().unwrap_or("?")]));
            }
        });
        ui.add_space(4.0);
    }
    if cx.health.inputs.is_empty() {
        ui.label(RichText::new(tr("No inputs are recording.")).weak());
    }
}

/// Open a folder in Finder / Explorer.
fn open_folder(dir: &Path) {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(cmd).arg(dir).spawn() {
        crate::log::warn(format!("couldn't open {}: {e}", dir.display()));
    }
}

/// Runs a background search on its own thread while `wanted` is set.
/// `body` searches as long as `go()` says so, then returns; the thread then
/// ends. Starting it again while its thread still runs starts no second one.
fn spawn_search(name: &str, wanted: &Arc<AtomicBool>, running: &Arc<AtomicBool>, body: impl Fn(&dyn Fn() -> bool) + Send + 'static) {
    if running.swap(true, Ordering::AcqRel) {
        return;
    }
    let (wanted, alive) = (wanted.clone(), running.clone());
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        let go = || wanted.load(Ordering::Relaxed);
        loop {
            body(&go);
            alive.store(false, Ordering::Release);
            // Reopened just now: carry on, unless a new thread took over.
            if !(go() && !alive.swap(true, Ordering::AcqRel)) {
                return;
            }
        }
    });
    if let Err(e) = spawned {
        running.store(false, Ordering::Release);
        crate::log::warn(format!("couldn't start the {name} search: {e}"));
    }
}

/// Waits `d`, or less once `go()` turns false.
fn pause(go: &dyn Fn() -> bool, d: Duration) {
    let until = Instant::now() + d;
    while go() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100).min(until - Instant::now()));
    }
}

/// Keeps a list of NDI source names up to date in the background.
fn watch_sources(ndi: ndi::Ndi, out: Arc<Mutex<Vec<String>>>, wanted: &Arc<AtomicBool>, running: &Arc<AtomicBool>) {
    spawn_search("ndi-sources", wanted, running, move |go| {
        let Ok(finder) = ndi::Finder::new(&ndi) else { return };
        while go() {
            let mut names: Vec<String> = finder.sources().into_iter().map(|s| s.name).collect();
            names.sort();
            *out.lock() = names;
            finder.wait(1000);
        }
    });
}

/// Keeps the list of capture devices on this computer up to date in the
/// background (it changes when one is plugged in or out).
/// Slot n's SRT listener waits on this port + n by default (9001…9004).
const DEFAULT_LISTEN_PORT: u16 = 9000;

/// An IP camera picked in a slot's source list: its login, and the request
/// for its stream address once "Connect" is pressed.
struct Login {
    camera: onvif::Camera,
    user: String,
    password: String,
    asking: Option<std::sync::mpsc::Receiver<Result<String, onvif::Error>>>,
    error: Option<String>,
}

/// Looks for ONVIF cameras every 10 s (each search takes 2 s).
fn watch_ip_cameras(out: Arc<Mutex<Vec<onvif::Camera>>>, wanted: &Arc<AtomicBool>, running: &Arc<AtomicBool>) {
    spawn_search("ip-cameras", wanted, running, move |go| {
        while go() {
            let found = onvif::discover(Duration::from_secs(2));
            *out.lock() = found;
            pause(go, Duration::from_secs(8));
        }
    });
}

/// Keeps the list of capture devices on this computer up to date (it
/// changes when one is plugged in or out).
fn watch_devices(out: Arc<Mutex<Vec<capture::DeviceInfo>>>, wanted: &Arc<AtomicBool>, running: &Arc<AtomicBool>) {
    spawn_search("capture-devices", wanted, running, move |go| {
        while go() {
            *out.lock() = capture::devices();
            pause(go, Duration::from_secs(2));
        }
    });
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
                ui.label(RichText::new(tr("Settings")).size(26.0).strong().color(Color32::from_gray(235)));
                ui.add_space(4.0);
                ui.label(RichText::new(tr("Enter the PIN to open the settings.")).size(16.0).color(Color32::from_gray(150)));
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
                    (true, true) => (tr("Wrong PIN. One moment …"), WARN),
                    (true, false) => (tr("Wrong PIN. Try again."), ERROR),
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
                    if ui.add(button(tr("Cancel"), Color32::from_gray(58))).clicked() {
                        result = Some(false);
                    }
                    let open = ui.add_enabled(!waiting && !p.text.is_empty(), button(tr("Open"), Color32::from_rgb(52, 110, 210)));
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
    }
    c.buffer = running.buffer.clone();
    c
}

/// A seconds field that shows and accepts the decimal comma in German.
fn seconds_value(v: &mut f64, range: std::ops::RangeInclusive<f64>, speed: f64, decimals: usize) -> egui::DragValue<'_> {
    egui::DragValue::new(v)
        .range(range)
        .speed(speed)
        .suffix(" s")
        .custom_formatter(move |x, _| num(x, decimals))
        .custom_parser(|t| t.trim().trim_end_matches('s').trim().replace(',', ".").parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The searches stop while the settings are closed, start again when they
    /// open, and never run twice.
    #[test]
    fn searches_run_only_while_the_settings_are_open() {
        use std::sync::atomic::AtomicUsize;
        let (wanted, running) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicBool::new(false)));
        let rounds = Arc::new(AtomicUsize::new(0));
        let (alive, most_alive) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let start = || {
            let (rounds, alive, most_alive) = (rounds.clone(), alive.clone(), most_alive.clone());
            spawn_search("test", &wanted, &running, move |go| {
                let n = alive.fetch_add(1, Ordering::SeqCst) + 1;
                most_alive.fetch_max(n, Ordering::SeqCst);
                while go() {
                    rounds.fetch_add(1, Ordering::SeqCst);
                    pause(go, Duration::from_millis(20));
                }
                alive.fetch_sub(1, Ordering::SeqCst);
            });
        };
        let wait = |what: &dyn Fn() -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            while !what() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        start();
        start(); // opened twice: still one thread
        wait(&|| rounds.load(Ordering::SeqCst) >= 3);
        // Closed: the thread ends and nothing more is done.
        wanted.store(false, Ordering::SeqCst);
        wait(&|| !running.load(Ordering::SeqCst));
        assert!(!running.load(Ordering::SeqCst), "the search thread ended");
        let after_close = rounds.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(rounds.load(Ordering::SeqCst), after_close, "no work while closed");
        // Opened again: searching again.
        wanted.store(true, Ordering::SeqCst);
        start();
        wait(&|| rounds.load(Ordering::SeqCst) >= after_close + 3);
        assert!(rounds.load(Ordering::SeqCst) >= after_close + 3);
        // Closing and opening quickly in a row still leaves one thread.
        for _ in 0..20 {
            wanted.store(false, Ordering::SeqCst);
            wanted.store(true, Ordering::SeqCst);
            start();
        }
        std::thread::sleep(Duration::from_millis(100));
        wanted.store(false, Ordering::SeqCst);
        wait(&|| !running.load(Ordering::SeqCst));
        assert_eq!(most_alive.load(Ordering::SeqCst), 1, "never two at once");
    }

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
        draft.inputs[0].offset_ms = 120;
        draft.buffer.seconds = 120.0;
        draft.controls.back_seconds = 10.0;
        let live = live_part(&draft, &running);
        assert_eq!(live.inputs[0].source, "A");
        assert_eq!(live.inputs[0].label, "Front");
        assert_eq!(live.inputs[0].offset_ms, 120, "sync offsets apply at once");
        assert_eq!(live.buffer.seconds, 60.0);
        assert_eq!(live.controls.back_seconds, 10.0);
    }
}
