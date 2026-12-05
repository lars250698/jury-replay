//! Updates from GitHub Releases. At start-up the app looks for a newer
//! published release; the operator installs it from the settings with one
//! button. Nothing installs by itself: installing restarts the app, and a
//! restart loses the recorded footage, so it must never happen during a meet.
//!
//! Each release carries `latest.json` (written by CI) naming the update file
//! for each system and its signature. The app only installs files signed
//! with the private key that matches `packaging/update-key.pub`.
//!
//! - macOS: the update is the whole app as `.app.tar.gz`; it replaces the
//!   app in place, then the app starts again.
//! - Windows: the update is the installer; it runs without questions, closes
//!   the app and starts the new version.
//!
//! No connection (normal at a venue) just means no update is offered.

use std::sync::Arc;
use std::time::Duration;

use cargo_packager_updater::semver::Version;
use cargo_packager_updater::url::Url;
use cargo_packager_updater::{Config, Update, UpdaterBuilder, WindowsConfig, WindowsUpdateInstallMode};
use eframe::egui;
use parking_lot::Mutex;

use crate::log;

/// The newest published release's manifest. Drafts don't count, so a release
/// reaches the venues only once it is published on GitHub.
const ENDPOINT: &str = "https://github.com/lars250698/jury-replay/releases/latest/download/latest.json";
/// For testing against a local manifest.
const ENDPOINT_ENV: &str = "JURY_REPLAY_UPDATE_URL";
/// Public half of the update signing key (see packaging/README.md). Empty:
/// updates are off in this build.
const PUBKEY: &str = include_str!("../../../packaging/update-key.pub");
/// Wait after start-up before looking, so the cameras come first.
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(20);

/// Only for builds of the update test (packaging/test-update.sh, .ps1),
/// set when building: a throwaway key in place of [`PUBKEY`], so the test
/// can sign its own update. Such a build also installs an update as soon as
/// it finds one, with nobody to press the button. Releases never set it.
const TEST_KEY: Option<&str> = option_env!("JURY_REPLAY_TEST_UPDATE_KEY");
/// Also for the update test: the version this build claims to be, older
/// than the update it is offered.
const TEST_VERSION: Option<&str> = option_env!("JURY_REPLAY_TEST_VERSION");

fn pubkey() -> &'static str {
    TEST_KEY.unwrap_or(PUBKEY).trim()
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Updates can't work here: not set up in this build, or not running
    /// from an installed copy (e.g. `cargo run`). The reason, for the log.
    Off(&'static str),
    Checking,
    UpToDate,
    /// Couldn't look (usually: no internet). Not a problem.
    CheckFailed(String),
    Available { version: String },
    Downloading { version: String, done: u64, total: Option<u64> },
    InstallFailed(String),
    /// Installed; the app is about to start again.
    Restarting,
}

pub struct Updates {
    state: Arc<Mutex<State>>,
    found: Arc<Mutex<Option<Update>>>,
    ctx: egui::Context,
}

impl Updates {
    /// Starts the first check in the background (unless updates are off).
    pub fn start(ctx: &egui::Context) -> Self {
        let initial = match unavailable() {
            Some(why) => {
                log::info(format!("updates: off ({why})"));
                State::Off(why)
            }
            None => {
                if TEST_KEY.is_some() {
                    log::warn("updates: a build for the update test: it installs updates by itself");
                }
                State::Checking
            }
        };
        let u = Updates { state: Arc::new(Mutex::new(initial)), found: Arc::new(Mutex::new(None)), ctx: ctx.clone() };
        if !matches!(u.state(), State::Off(_)) {
            u.spawn_check(FIRST_CHECK_AFTER);
        }
        u
    }

    pub fn state(&self) -> State {
        self.state.lock().clone()
    }

    /// A newer version is waiting to be installed (the gear shows a dot).
    pub fn available(&self) -> bool {
        matches!(self.state(), State::Available { .. } | State::InstallFailed(_))
    }

    /// Look again (the "Check now" button).
    pub fn check(&self) {
        if matches!(self.state(), State::Off(_) | State::Checking | State::Downloading { .. } | State::Restarting) {
            return;
        }
        *self.state.lock() = State::Checking;
        self.spawn_check(Duration::ZERO);
    }

    /// Pretends a state, for the UI tests.
    #[cfg(all(test, feature = "e2e"))]
    pub fn set_state(&self, s: State) {
        *self.state.lock() = s;
    }

    fn spawn_check(&self, delay: Duration) {
        let (state, found, ctx) = (self.state.clone(), self.found.clone(), self.ctx.clone());
        spawn("update-check", move || {
            std::thread::sleep(delay);
            let next = match look() {
                Ok(Some(update)) => {
                    log::info(format!("updates: version {} is available", update.version));
                    let version = update.version.clone();
                    *found.lock() = Some(update.clone());
                    if TEST_KEY.is_some() {
                        install(update, state, ctx);
                        return;
                    }
                    State::Available { version }
                }
                Ok(None) => {
                    log::info("updates: up to date");
                    State::UpToDate
                }
                Err(e) => {
                    log::info(format!("updates: couldn't check ({e})"));
                    State::CheckFailed(e)
                }
            };
            *state.lock() = next;
            ctx.request_repaint();
        });
    }

    /// Download, check the signature, install and start again. Ends this
    /// process when it works; on failure the state says why.
    pub fn install(&self) {
        let Some(update) = self.found.lock().clone() else { return };
        if !self.available() {
            return;
        }
        install(update, self.state.clone(), self.ctx.clone());
    }
}

/// Download, check the signature, install and start again (see
/// [`Updates::install`]).
fn install(update: Update, state: Arc<Mutex<State>>, ctx: egui::Context) {
    let version = update.version.clone();
    *state.lock() = State::Downloading { version: version.clone(), done: 0, total: None };
    spawn("update-install", move || {
        log::info(format!("updates: installing version {version}"));
        let progress = |chunk: usize, total: Option<u64>| {
            if let State::Downloading { done, total: t, .. } = &mut *state.lock() {
                *done += chunk as u64;
                *t = total;
            }
            ctx.request_repaint();
        };
        // Windows: this starts the installer and ends the process.
        let result = update.download_and_install_extended(progress, || {});
        match result {
            Ok(()) => {
                log::info(format!("updates: version {version} installed, starting again"));
                *state.lock() = State::Restarting;
                ctx.request_repaint();
                crate::watchdog::restart();
            }
            Err(e) => {
                log::warn(format!("updates: installing failed: {e}"));
                *state.lock() = State::InstallFailed(e.to_string());
                ctx.request_repaint();
            }
        }
    });
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log::warn(format!("updates: couldn't start a thread: {e}"));
    }
}

/// Why updates can't work here, if they can't.
fn unavailable() -> Option<&'static str> {
    if pubkey().is_empty() {
        return Some("no update key in this build");
    }
    if !cfg!(any(target_os = "macos", target_os = "windows")) {
        return Some("only on macOS and Windows");
    }
    // Only an installed copy may replace itself: a development build would
    // replace its build folder (macOS) or install over the real copy.
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let installed = if cfg!(target_os = "macos") {
        dir.ends_with("Contents/MacOS") && dir.parent()?.parent()?.extension().is_some_and(|e| e == "app")
    } else {
        dir.join("uninstall.exe").is_file()
    };
    (!installed).then_some("not an installed copy")
}

fn look() -> Result<Option<Update>, String> {
    let endpoint = std::env::var(ENDPOINT_ENV).unwrap_or_else(|_| ENDPOINT.to_owned());
    let endpoint = Url::parse(&endpoint).map_err(|e| format!("bad address {endpoint}: {e}"))?;
    let current = Version::parse(TEST_VERSION.unwrap_or(env!("CARGO_PKG_VERSION"))).map_err(|e| e.to_string())?;
    let config = Config {
        endpoints: vec![endpoint],
        pubkey: pubkey().to_owned(),
        // Passive: a progress bar only, no questions; it closes the running
        // app and starts the new one ("/P /R").
        windows: Some(WindowsConfig { install_mode: Some(WindowsUpdateInstallMode::Passive), ..Default::default() }),
    };
    let updater = UpdaterBuilder::new(current, config).timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
    updater.check().map_err(|e| e.to_string())
}
