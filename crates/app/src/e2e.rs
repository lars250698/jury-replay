//! UI tests that drive the whole app: the real `ReplayApp` with test
//! cameras, without a window (egui_kittest). They click and press keys like
//! the jury does, check what the app did and compare screenshots with the
//! references in `crates/app/tests/snapshots` (one set per OS: fonts and
//! GPUs render slightly differently).
//!
//! Only with the feature `e2e`, since they need a GPU or a software
//! renderer and take a while:
//!
//!   cargo test -p app --features e2e e2e
//!
//! After an intended change of the screen, write new references with
//! `UPDATE_SNAPSHOTS=1` and look at them before committing.
//! `.github/workflows/e2e.yml` runs them on macOS and Windows.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use eframe::egui::{Key, Rect};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, SnapshotOptions};
use playback::Mode;

use super::*;

/// The app has global state (language, log), and a running app uses
/// several threads: one test at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The window size the app opens with.
const SIZE: [f32; 2] = [1600.0, 1000.0];

/// The running app plus what it needs.
struct App {
    harness: Harness<'static, ReplayApp>,
    dir: PathBuf,
    _serial: std::sync::MutexGuard<'static, ()>,
}

impl Drop for App {
    fn drop(&mut self) {
        self.harness.state_mut().pipeline.recorder.stop();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl App {
    /// The app with `cameras` test cameras, in English, with its own empty
    /// settings folder.
    fn start(cameras: usize) -> Self {
        let serial = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        static RUN: AtomicUsize = AtomicUsize::new(0);
        let n = RUN.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("jury-replay-e2e-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("settings folder");
        let mut config = Config {
            inputs: (0..cameras)
                .map(|i| InputSlot { source: SYNTHETIC.into(), label: SYNTH_LABELS[i].into(), ..Default::default() })
                .collect(),
            ..Default::default()
        };
        config.display.language = "en".into();
        config.display.fullscreen = false;
        config.normalize();
        i18n::set(i18n::Lang::En);
        let opts = Options {
            config_path: dir.join("config.toml"),
            config,
            open_setup: false,
            notice: None,
            ndi: None,
            ndi_info: Err("not loaded in the UI tests".into()),
            windowed: true,
            dev: false,
        };
        let harness = Harness::builder()
            .with_size(SIZE)
            .wgpu()
            .build_eframe(move |cc| ReplayApp::new(cc, opts).expect("the app starts"));
        App { harness, dir, _serial: serial }
    }

    /// Lets the app run for `d` of real time: recording and playback run on
    /// the clock, not on the harness's steps.
    fn wait(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while Instant::now() < end {
            self.harness.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        self.harness.step();
    }

    /// Runs until `done` holds, failing after `timeout`.
    fn wait_for(&mut self, what: &str, timeout: Duration, done: impl Fn(&ReplayApp) -> bool) {
        let end = Instant::now() + timeout;
        while !done(self.harness.state()) {
            assert!(Instant::now() < end, "timed out after {timeout:?} waiting for {what}");
            self.harness.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        self.harness.step();
    }

    /// Waits until every camera has a picture on screen.
    fn wait_for_pictures(&mut self) {
        self.wait_for("pictures from all cameras", Duration::from_secs(20), |app| {
            !app.pipeline.slots.is_empty() && app.pipeline.recorder.inputs.iter().all(|i| i.stats.has_signal(Duration::from_secs(1)))
        });
        // A few frames more, so every tile has drawn one.
        self.wait(Duration::from_millis(500));
    }

    fn mode(&self) -> Mode {
        self.harness.state().pipeline.engine.mode()
    }

    fn click(&mut self, label: &str) {
        self.harness.get_by_label(label).click();
        self.harness.step();
        self.harness.step();
    }

    fn press(&mut self, key: Key) {
        self.harness.key_press(key);
        self.harness.step();
        self.harness.step();
    }

    fn rect_of(&self, label: &str) -> Rect {
        self.harness.get_by_label(label).rect()
    }

    /// The screen as rendered, for checks on the pixels. Also saved as
    /// `<name>.png` in the folder `E2E_SCREENSHOTS` names, if set (CI keeps
    /// them when a run fails).
    fn render(&mut self, name: &str) -> image::RgbaImage {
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
    fn snapshot(&mut self, name: &str, masked: &[Rect]) {
        for &r in masked {
            self.harness.mask(r);
        }
        let name = format!("{name}-{}", std::env::consts::OS);
        self.harness.snapshot_options(name, &SnapshotOptions::new().threshold(2.0).max_failed_pixels(200));
    }
}

/// How much the pixels inside `r` differ (the standard deviation of their
/// brightness): a picture varies, an empty black tile doesn't.
fn variation(img: &image::RgbaImage, r: Rect) -> f64 {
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

fn camera(i: usize) -> String {
    format!("Camera {} {}", i + 1, SYNTH_LABELS[i])
}

#[test]
fn shows_all_cameras_live() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    assert_eq!(app.mode(), Mode::Live);
    let img = app.render("all-cameras-live");
    for i in 0..4 {
        let r = app.rect_of(&camera(i));
        // The middle of the tile: below the name, clear of the edges.
        let inner = Rect::from_center_size(r.center(), r.size() * 0.6);
        let v = variation(&img, inner);
        assert!(v > 10.0, "{} shows no picture (variation {v:.1})", camera(i));
    }
}

#[test]
fn pause_back_and_live() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    app.wait(Duration::from_secs(3));

    app.click("Pause");
    assert_eq!(app.mode(), Mode::Paused);

    // Back by the key: still paused, further behind.
    let before = app.harness.state_mut().pipeline.engine.tick().behind.unwrap_or_default();
    app.press(Key::ArrowLeft);
    let after = app.harness.state_mut().pipeline.engine.tick().behind.unwrap_or_default();
    assert_eq!(app.mode(), Mode::Paused);
    assert!(after >= before + Duration::from_millis(1500), "back went from {before:?} to {after:?}");

    app.click("Play");
    assert_eq!(app.mode(), Mode::Playing);

    app.render("playing");
    app.click("Live");
    assert_eq!(app.mode(), Mode::Live);
}

#[test]
fn enlarge_a_camera_and_back() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    let small = app.rect_of(&camera(1));
    app.click(&camera(1));
    assert_eq!(app.harness.state().enlarged, Some(1));
    app.wait(Duration::from_millis(600)); // the zoom animation
    let big = app.rect_of(&camera(1));
    assert!(big.area() > small.area() * 3.0, "enlarged {small:?} -> {big:?}");
    app.render("enlarged");
    app.press(Key::Escape);
    assert_eq!(app.harness.state().enlarged, None);
}

#[test]
fn jury_screen_looks_right() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    // Moving pictures and the clock times under the timeline change all
    // the time; the rest of the screen mustn't.
    let mut masked: Vec<Rect> = (0..4).map(|i| app.rect_of(&camera(i))).collect();
    masked.push(app.rect_of("Timeline"));
    app.snapshot("jury-live", &masked);
}
