//! UI tests that drive the whole app: the real `ReplayApp` with test
//! cameras (or test streams and NDI senders), without a window
//! (egui_kittest). They click and press keys like the jury and the person
//! setting up do, check what the app did and compare screenshots with the
//! references in `crates/app/tests/snapshots` (one set per OS: fonts and
//! GPUs render slightly differently).
//!
//! - `jury`: the jury screen (buttons, keys, wheel, timeline, enlarging).
//! - `settings`: the settings and everything in them.
//! - `app`: quitting, notices, updates, start-up states.
//! - `streams`: SRT streams and NDI from senders started by the tests.
//!
//! Only with the feature `e2e`, since they need a GPU or a software
//! renderer and take a while; the stream tests need the FFmpeg that ships
//! (SRT), so with `bundled-ffmpeg` (README.md, "Building from source"):
//!
//!   cargo test -p app --release --features e2e,bundled-ffmpeg e2e
//!
//! After an intended change of the screen, write new references with
//! `UPDATE_SNAPSHOTS=1` and look at them before committing.
//! `.github/workflows/e2e.yml` runs them on macOS and Windows.

mod app;
mod jury;
mod settings;
mod streams;

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Modifiers, Pos2, Rect, accesskit::Role};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, Node, SnapshotOptions};
use playback::{Mode, View};

use super::*;

/// The app has global state (language, log), and a running app uses
/// several threads: one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The window size the app opens with.
const SIZE: [f32; 2] = [1920.0, 1080.0];

/// How the app is started.
pub struct Launch {
    pub config: Config,
    pub open_setup: bool,
    pub notice: Option<String>,
    pub ndi: Option<ndi::Ndi>,
    pub dev: bool,
    /// The settings folder; a fresh one by default.
    pub dir: PathBuf,
}

impl Launch {
    /// `cameras` test cameras, in English, with a fresh settings folder.
    pub fn cameras(cameras: usize) -> Launch {
        static RUN: AtomicUsize = AtomicUsize::new(0);
        let n = RUN.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("jury-replay-e2e-{}-{n}", std::process::id()));
        let mut config = Config {
            inputs: (0..cameras).map(|i| InputSlot { source: SYNTHETIC.into(), label: SYNTH_LABELS[i].into(), ..Default::default() }).collect(),
            ..Default::default()
        };
        config.display.language = "en".into();
        config.display.fullscreen = false;
        config.normalize();
        Launch { config, open_setup: false, notice: None, ndi: None, dev: false, dir }
    }

    pub fn start(mut self) -> App {
        let serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(&self.dir).expect("settings folder");
        self.config.normalize();
        i18n::set(i18n::resolve(&self.config.display.language));
        let ndi_info = match &self.ndi {
            Some(n) => Ok(n.version()),
            None => Err("not loaded in the UI tests".into()),
        };
        let opts = Options {
            config_path: self.dir.join("config.toml"),
            config: self.config,
            open_setup: self.open_setup,
            notice: self.notice,
            ndi: self.ndi,
            ndi_info,
            windowed: true,
            dev: self.dev,
        };
        let harness = Harness::builder().with_size(SIZE).wgpu().build_eframe(move |cc| ReplayApp::new(cc, opts).expect("the app starts"));
        App { harness, dir: self.dir, _serial: serial }
    }
}

/// The running app, and what the tests do with it.
pub struct App {
    pub harness: Harness<'static, ReplayApp>,
    pub dir: PathBuf,
    _serial: MutexGuard<'static, ()>,
}

impl Drop for App {
    fn drop(&mut self) {
        self.harness.state_mut().pipeline.recorder.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl App {
    /// `cameras` test cameras, nothing else changed.
    pub fn start(cameras: usize) -> App {
        Launch::cameras(cameras).start()
    }

    pub fn state(&self) -> &ReplayApp {
        self.harness.state()
    }

    /// Three passes: one to react to the input, one to show the result,
    /// one more for parts that size themselves after their first showing
    /// (like the bar about waiting changes in the settings).
    pub fn step(&mut self) {
        for _ in 0..3 {
            self.harness.step();
        }
    }

    /// Lets the app run for `d` of real time: recording and playback run on
    /// the clock, not on the harness's steps.
    pub fn wait(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.harness.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        self.harness.step();
    }

    /// Runs until `done` holds, failing after `timeout`.
    pub fn wait_for(&mut self, what: &str, timeout: Duration, done: impl Fn(&ReplayApp) -> bool) {
        let end = Instant::now() + timeout;
        while !done(self.harness.state()) {
            assert!(Instant::now() < end, "timed out after {timeout:?} waiting for {what}");
            self.harness.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        self.harness.step();
    }

    /// Runs until `done` holds for the screen, failing after `timeout`.
    pub fn wait_until(&mut self, what: &str, timeout: Duration, done: impl Fn(&App) -> bool) {
        let end = Instant::now() + timeout;
        while !done(self) {
            assert!(Instant::now() < end, "timed out after {timeout:?} waiting for {what}");
            self.harness.step();
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Waits until a text containing `part` is on screen.
    pub fn wait_for_text(&mut self, part: &str) {
        self.wait_until(&format!("{part:?} on screen"), Duration::from_secs(10), |a| a.shows_part(part));
    }

    /// Waits until every camera has recorded `d` of footage. On a busy
    /// computer recording falls behind the clock, so a plain wait isn't
    /// enough.
    pub fn wait_for_footage(&mut self, d: Duration) {
        let us = d.as_micros() as i64;
        self.wait_for(&format!("{d:?} of footage"), Duration::from_secs(30), move |app| {
            app.pipeline.recorder.inputs.iter().all(|i| matches!((i.ring.oldest(), i.ring.newest()), (Some(o), Some(n)) if n.pts_us - o.pts_us >= us))
        });
    }

    /// Waits until every running camera has a picture on screen.
    pub fn wait_for_pictures(&mut self) {
        self.wait_for("pictures from all cameras", Duration::from_secs(30), |app| {
            !app.pipeline.slots.is_empty() && app.pipeline.recorder.inputs.iter().all(|i| i.stats.has_signal(Duration::from_secs(1)))
        });
        // A few frames more, so every tile has drawn one.
        self.wait(Duration::from_millis(500));
    }

    /// What playback shows now.
    pub fn view(&mut self) -> View {
        self.harness.state_mut().pipeline.engine.tick()
    }

    pub fn mode(&self) -> Mode {
        self.state().pipeline.engine.mode()
    }

    /// How far behind live the picture is.
    pub fn behind(&mut self) -> Duration {
        self.view().behind.unwrap_or_default()
    }

    /// The control (not a plain text) named `label`; there must be exactly one.
    pub fn find<'a>(&'a self, label: &'a str) -> Node<'a> {
        let mut found: Vec<Node<'_>> = self.harness.query_all_by_label(label).filter(|n| n.accesskit_node().role() != Role::Label).collect();
        match found.len() {
            1 => found.remove(0),
            0 => panic!("no control named {label:?}"),
            n => panic!("{n} controls named {label:?}"),
        }
    }

    /// The `n`th (from 0) of several controls named `label`, in screen order.
    pub fn nth<'a>(&'a self, label: &'a str, n: usize) -> Node<'a> {
        let found: Vec<Node<'_>> = self.harness.query_all_by_label(label).filter(|n| n.accesskit_node().role() != Role::Label).collect();
        assert!(n < found.len(), "only {} controls named {label:?}", found.len());
        found[n]
    }

    /// Is something with this exact text on screen (a text or a control)?
    pub fn shows(&self, text: &str) -> bool {
        self.harness.query_all_by_label(text).next().is_some()
    }

    /// Is a text containing `part` on screen?
    pub fn shows_part(&self, part: &str) -> bool {
        self.harness.query_all_by_label_contains(part).next().is_some()
    }

    pub fn assert_shows(&self, text: &str) {
        assert!(self.shows(text), "{text:?} isn't on screen");
    }

    pub fn assert_hidden(&self, text: &str) {
        assert!(!self.shows(text), "{text:?} is on screen");
    }

    pub fn is_enabled(&self, label: &str) -> bool {
        !self.find(label).accesskit_node().is_disabled()
    }

    pub fn click(&mut self, label: &str) {
        self.find(label).click();
        self.step();
    }

    pub fn click_nth(&mut self, label: &str, n: usize) {
        self.nth(label, n).click();
        self.step();
    }

    /// Clicks a point on the screen.
    pub fn click_at(&mut self, pos: Pos2) {
        self.harness.event(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            self.harness.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        self.step();
    }

    /// Moves the mouse away, so nothing shows its hover state.
    pub fn mouse_away(&mut self) {
        self.harness.event(egui::Event::PointerGone);
        self.step();
    }

    pub fn press(&mut self, key: Key) {
        self.harness.key_press(key);
        self.step();
    }

    /// Turns the mouse wheel by `detents` notches; positive = towards you
    /// (forward in time).
    pub fn wheel(&mut self, detents: f32) {
        self.harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -detents),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        self.step();
    }

    /// Replaces the text in the field named `label` (the `n`th of them).
    pub fn type_into(&mut self, label: &str, n: usize, text: &str) {
        self.nth(label, n).set_text_value_accesskit(text);
        self.step();
    }

    /// Enters `pin` in the PIN prompt.
    pub fn type_pin(&mut self, pin: &str) {
        self.harness.get_by_role(Role::PasswordInput).set_text_value_accesskit(pin);
        self.step();
    }

    /// Sets the number field named `label`.
    pub fn set_number(&mut self, label: &str, value: f64) {
        self.find(label).set_value_accesskit(value);
        self.step();
    }

    /// Opens the `n`th drop-down named `label` and picks `choice`.
    pub fn choose(&mut self, label: &str, n: usize, choice: &str) {
        let combo = self.harness.get_all_by_role_and_label(Role::ComboBox, label).nth(n).unwrap_or_else(|| panic!("no drop-down {label:?} #{n}"));
        combo.click();
        self.step();
        self.click(choice);
    }

    /// Asks to close the window, like its close button or Alt+F4.
    pub fn close_window(&mut self) {
        self.harness.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        self.step();
    }

    /// Clicks the gear.
    pub fn gear(&mut self) {
        self.harness.get_by_role_and_label(Role::Button, i18n::tr("Settings")).click();
        // The PIN prompt fades in, on the clock.
        self.wait(Duration::from_millis(300));
    }

    /// Opens the settings with the gear (no PIN set).
    pub fn open_settings(&mut self) {
        self.gear();
        assert!(self.state().setup.open, "the settings didn't open");
    }

    /// Sets the `n`th number field named `label`.
    pub fn set_nth_number(&mut self, label: &str, n: usize, value: f64) {
        self.nth(label, n).set_value_accesskit(value);
        self.step();
    }

    pub fn rect_of(&self, label: &str) -> Rect {
        self.find(label).rect()
    }

    /// Where the first text or control named `label` is.
    pub fn rect_of_text(&self, label: &str) -> Rect {
        self.harness.query_all_by_label(label).next().unwrap_or_else(|| panic!("no {label:?} on screen")).rect()
    }

    /// What moves on the jury screen: the tiles, the timeline, and the
    /// LIVE badge (its dot breathes).
    pub fn moving_parts(&self) -> Vec<Rect> {
        let mut r: Vec<Rect> = (0..self.state().pipeline.slots.len()).map(|i| self.rect_of(&self.camera(i))).collect();
        r.push(self.rect_of(i18n::tr("Timeline")));
        if let Some(badge) = self.harness.query_all_by_label(i18n::tr("LIVE")).next() {
            r.push(badge.rect());
        }
        r
    }

    /// The name of camera `i` on the jury screen.
    pub fn camera(&self, i: usize) -> String {
        let slot = self.state().pipeline.slots[i];
        format!("{} {}", i18n::trf("Camera {}", &[&(i + 1)]), pipeline::label(&self.state().config, slot))
    }

    /// The screen as rendered, for checks on the pixels. Also saved as
    /// `<name>.png` in the folder `E2E_SCREENSHOTS` names, if set (CI keeps
    /// them).
    pub fn render(&mut self, name: &str) -> image::RgbaImage {
        let img = self.harness.render().expect("render the screen");
        if let Some(dir) = std::env::var_os("E2E_SCREENSHOTS") {
            let dir = PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir);
            let path = dir.join(format!("{name}-{}.png", std::env::consts::OS));
            if let Err(e) = img.save(&path) {
                eprintln!("couldn't save {}: {e}", path.display());
            }
        }
        img
    }

    /// Compares the screen with this OS's reference. `masked` areas
    /// (moving video, clock times) are left out.
    pub fn snapshot(&mut self, name: &str, masked: &[Rect]) {
        self.mouse_away();
        for &r in masked {
            self.harness.mask(r);
        }
        let name = format!("{name}-{}", std::env::consts::OS);
        self.harness.snapshot_options(name, &SnapshotOptions::new().threshold(2.0).max_failed_pixels(200));
    }
}

/// `rects` with `hole` cut out of them: masks that leave a dialog on top
/// of moving parts visible.
pub fn cut(rects: &[Rect], hole: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    for &r in rects {
        if !r.intersects(hole) {
            out.push(r);
            continue;
        }
        let parts = [
            Rect::from_min_max(r.min, egui::pos2(r.max.x, hole.min.y)),
            Rect::from_min_max(egui::pos2(r.min.x, hole.max.y), r.max),
            Rect::from_min_max(egui::pos2(r.min.x, hole.min.y.max(r.min.y)), egui::pos2(hole.min.x, hole.max.y.min(r.max.y))),
            Rect::from_min_max(egui::pos2(hole.max.x, hole.min.y.max(r.min.y)), egui::pos2(r.max.x, hole.max.y.min(r.max.y))),
        ];
        out.extend(parts.into_iter().filter(|p| p.is_positive()));
    }
    out
}

/// How much the pixels inside `r` differ (the standard deviation of their
/// brightness): a picture varies, an empty black tile doesn't.
pub fn variation(img: &image::RgbaImage, r: Rect) -> f64 {
    let (x0, y0) = (r.min.x.max(0.0) as u32, r.min.y.max(0.0) as u32);
    let (x1, y1) = ((r.max.x as u32).min(img.width()), (r.max.y as u32).min(img.height()));
    let mut values = Vec::new();
    for y in (y0..y1).step_by(4) {
        for x in (x0..x1).step_by(4) {
            let p = img.get_pixel(x, y).0;
            values.push((p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0);
        }
    }
    let mean = values.iter().sum::<f64>() / values.len().max(1) as f64;
    (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / values.len().max(1) as f64).sqrt()
}

/// Asserts that every camera tile shows a picture, giving a busy computer
/// a few seconds to get there.
pub fn assert_pictures(app: &mut App, name: &str) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let img = app.render(name);
        let blank: Vec<String> = (0..app.state().pipeline.slots.len())
            .filter_map(|i| {
                let r = app.rect_of(&app.camera(i));
                // The middle of the tile: below the name, clear of the edges.
                let v = variation(&img, Rect::from_center_size(r.center(), r.size() * 0.6));
                (v <= 10.0).then(|| format!("{} (variation {v:.1})", app.camera(i)))
            })
            .collect();
        if blank.is_empty() {
            return;
        }
        assert!(Instant::now() < end, "no picture on {}", blank.join(", "));
        app.wait(Duration::from_millis(200));
    }
}

/// The shared clock that recording and playback run on, µs.
pub fn now_us() -> i64 {
    buffer::clock::now_us()
}

/// Is the pixel at `p` close to `c`?
pub fn color_at(img: &image::RgbaImage, p: Pos2, c: Color32) -> bool {
    let px = img.get_pixel(p.x as u32, p.y as u32).0;
    [c.r(), c.g(), c.b()].iter().zip(px).all(|(&want, got)| want.abs_diff(got) < 40)
}
