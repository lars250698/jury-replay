//! Configuration file (TOML) in the platform config directory:
//! `~/Library/Application Support/jury-replay/config.toml` on macOS,
//! `%APPDATA%\jury-replay\config.toml` on Windows.
//!
//! Every field has a default, so a missing, partial or older file still
//! loads. Unknown fields are ignored.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const MAX_INPUTS: usize = 4;
/// `source` value for a generated test camera (no NDI needed).
pub const SYNTHETIC: &str = "synthetic";
/// `source` prefix for a capture device on this computer: "device:<id>".
pub const DEVICE_PREFIX: &str = "device:";

/// The device ID of a `source` value that names a capture device.
pub fn device_id(source: &str) -> Option<&str> {
    source.strip_prefix(DEVICE_PREFIX)
}

/// Does this `source` value name an NDI source? (Not a test camera, a
/// capture device or a network stream address like "srt://…".)
pub fn is_ndi(source: &str) -> bool {
    !source.is_empty() && source != SYNTHETIC && device_id(source).is_none() && !stream::is_stream_url(source)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub inputs: Vec<InputSlot>,
    pub buffer: BufferConfig,
    pub controls: ControlsConfig,
    /// Action name → keys, e.g. `back = ["ArrowLeft", "J"]`. Missing actions
    /// keep their default keys.
    pub keys: BTreeMap<String, Vec<String>>,
    pub display: DisplayConfig,
    pub setup: SetupConfig,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSlot {
    /// NDI source name ("HOST (Name)"), "synthetic", "device:<id>" for a
    /// capture device on this computer, or empty for none.
    pub source: String,
    /// A capture device's name: shown while it's unplugged, and used to find
    /// it again if its ID changes (on Windows, another USB port).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub device_name: String,
    /// Name the jury sees, e.g. "Front".
    pub label: String,
    pub enabled: bool,
    /// Subtracted from this camera's arrival times to line it up with the others.
    pub offset_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BufferConfig {
    pub seconds: f64,
    pub jpeg_quality: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlsConfig {
    pub back_seconds: f64,
    pub slow_rate: f64,
    /// Return to live when playback reaches the live edge.
    pub live_at_edge: bool,
    /// Return to live when the footage on screen drops out of the buffer
    /// (off: playback goes on from the oldest footage).
    pub live_at_oldest: bool,
    /// Return to live after this many seconds without input; 0 = never.
    pub idle_live_seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayConfig {
    pub fullscreen: bool,
    /// Monitor for full screen, counted from 1 in the system's order; 0 = the
    /// one the window opens on. Takes effect at the next start.
    pub monitor: usize,
    /// UI language: "auto" (follow the system), "en" or "de".
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SetupConfig {
    /// Asked for when entering setup mode; empty = no PIN. Stored as plain
    /// text: it keeps curious hands out, it is not a security boundary.
    pub pin: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            inputs: (0..MAX_INPUTS).map(|_| InputSlot::default()).collect(),
            buffer: BufferConfig::default(),
            controls: ControlsConfig::default(),
            keys: BTreeMap::new(),
            display: DisplayConfig::default(),
            setup: SetupConfig::default(),
        }
    }
}

impl Default for InputSlot {
    fn default() -> Self {
        InputSlot { source: String::new(), device_name: String::new(), label: String::new(), enabled: true, offset_ms: 0 }
    }
}

impl Default for BufferConfig {
    fn default() -> Self {
        BufferConfig { seconds: 60.0, jpeg_quality: 85 }
    }
}

impl Default for ControlsConfig {
    fn default() -> Self {
        ControlsConfig { back_seconds: 5.0, slow_rate: 0.5, live_at_edge: true, live_at_oldest: true, idle_live_seconds: 0.0 }
    }
}

impl Default for DisplayConfig {
    fn default() -> Self {
        DisplayConfig { fullscreen: true, monitor: 0, language: crate::i18n::AUTO.to_owned() }
    }
}

/// Allowed ranges; values outside are clamped on load.
pub const SECONDS_RANGE: std::ops::RangeInclusive<f64> = 10.0..=600.0;
pub const QUALITY_RANGE: std::ops::RangeInclusive<u8> = 50..=95;
pub const BACK_RANGE: std::ops::RangeInclusive<f64> = 1.0..=30.0;
pub const SLOW_RATES: [f64; 3] = [0.25, 0.5, 0.75];

impl Config {
    /// Fix up anything out of range or missing (always 4 input slots).
    pub fn normalize(&mut self) {
        self.inputs.resize_with(MAX_INPUTS, InputSlot::default);
        self.inputs.truncate(MAX_INPUTS);
        for s in &mut self.inputs {
            s.source = s.source.trim().to_owned();
            if device_id(&s.source).is_none() {
                s.device_name.clear();
            }
            s.offset_ms = s.offset_ms.clamp(0, 5000);
        }
        let b = &mut self.buffer;
        b.seconds = finite_or(b.seconds, 60.0).clamp(*SECONDS_RANGE.start(), *SECONDS_RANGE.end());
        b.jpeg_quality = b.jpeg_quality.clamp(*QUALITY_RANGE.start(), *QUALITY_RANGE.end());
        let c = &mut self.controls;
        c.back_seconds = finite_or(c.back_seconds, 5.0).clamp(*BACK_RANGE.start(), *BACK_RANGE.end());
        c.slow_rate = finite_or(c.slow_rate, 0.5).clamp(0.1, 1.0);
        c.idle_live_seconds = finite_or(c.idle_live_seconds, 0.0).clamp(0.0, 3600.0);
        self.setup.pin = self.setup.pin.trim().to_owned();
        let l = self.display.language.trim().to_ascii_lowercase();
        self.display.language = if crate::i18n::SETTINGS.contains(&l.as_str()) { l } else { crate::i18n::AUTO.to_owned() };
    }

    /// Slots that feed the jury screen, in order: enabled and with a source.
    pub fn active_inputs(&self) -> Vec<&InputSlot> {
        self.inputs.iter().filter(|s| s.enabled && !s.source.is_empty()).collect()
    }

    /// The buffer length the operator set: what the timeline shows.
    pub fn window(&self) -> Duration {
        Duration::from_secs_f64(self.buffer.seconds)
    }

    /// What is actually recorded: the set length plus a little headroom, so
    /// all of the timeline can be reached ([`playback::BUFFER_HEADROOM`]).
    pub fn recorded_window(&self) -> Duration {
        self.window() + playback::BUFFER_HEADROOM
    }

    pub fn idle_live(&self) -> Option<Duration> {
        (self.controls.idle_live_seconds > 0.0).then(|| Duration::from_secs_f64(self.controls.idle_live_seconds))
    }

    pub fn playhead(&self) -> playback::PlayheadConfig {
        playback::PlayheadConfig {
            back_step: Duration::from_secs_f64(self.controls.back_seconds),
            slow_rate: self.controls.slow_rate,
            auto_live: self.controls.live_at_edge,
            live_at_oldest: self.controls.live_at_oldest,
        }
    }

    /// The parts that need recording restarted (and the buffer cleared) when
    /// they change. Labels, sync offsets, controls, keys and display apply
    /// at once.
    pub fn recording_key(&self) -> (Vec<String>, u64, u8) {
        let inputs = self.active_inputs().iter().map(|s| s.source.clone()).collect();
        (inputs, (self.buffer.seconds * 1000.0) as u64, self.buffer.jpeg_quality)
    }
}

fn finite_or(v: f64, d: f64) -> f64 {
    if v.is_finite() { v } else { d }
}

/// Default location of the config file.
pub fn default_path() -> PathBuf {
    directories::BaseDirs::new()
        .map(|d| d.config_dir().join("jury-replay"))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("config.toml")
}

pub enum Loaded {
    /// The file exists and was read.
    Ok(Config),
    /// No file yet (first start).
    Missing(Config),
    /// The file couldn't be read; defaults are used and the bad file kept
    /// next to it for inspection.
    Broken(Config, String),
}

pub fn load(path: &Path) -> Loaded {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Loaded::Missing(Config::default()),
        Err(e) => Loaded::Broken(Config::default(), format!("couldn't read {}: {e}", path.display())),
        Ok(text) => match parse(&text) {
            Ok(c) => Loaded::Ok(c),
            Err(e) => {
                let backup = path.with_extension("toml.broken");
                let _ = std::fs::copy(path, &backup);
                Loaded::Broken(Config::default(), format!("{}: {e} (kept a copy as {})", path.display(), backup.display()))
            }
        },
    }
}

pub fn parse(text: &str) -> Result<Config, String> {
    let mut c: Config = toml::from_str(text).map_err(|e| e.message().to_owned())?;
    c.normalize();
    Ok(c)
}

/// Write atomically: a crash or power cut mid-save never leaves a
/// half-written file. The new file is on disk before it replaces the old one.
pub fn save(path: &Path, c: &Config) -> Result<(), String> {
    use std::io::Write;
    let text = toml::to_string_pretty(c).map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("toml.tmp");
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()
    };
    write().map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// "HOST (Front cam)" → "Front cam"; a default label for an NDI source.
pub fn short_name(ndi_name: &str) -> String {
    match (ndi_name.find('('), ndi_name.rfind(')')) {
        (Some(a), Some(b)) if b > a => ndi_name[a + 1..b].to_owned(),
        _ => ndi_name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip() {
        let mut c = Config::default();
        c.inputs[0] = InputSlot { source: "HOST (Front)".into(), label: "Front".into(), enabled: true, offset_ms: 40, ..Default::default() };
        c.keys.insert("back".into(), vec!["ArrowLeft".into()]);
        c.setup.pin = "1234".into();
        let text = toml::to_string_pretty(&c).unwrap();
        assert_eq!(parse(&text).unwrap(), c);
    }

    #[test]
    fn partial_and_odd_files_load() {
        let c = parse("[buffer]\nseconds = 99999\n[controls]\nslow_rate = 0.25\n[future]\nx = 1\n").unwrap();
        assert_eq!(c.buffer.seconds, 600.0, "clamped");
        assert_eq!(c.buffer.jpeg_quality, 85, "default kept");
        assert_eq!(c.controls.slow_rate, 0.25);
        assert_eq!(c.inputs.len(), MAX_INPUTS);
        let c = parse("[[inputs]]\nsource = \"A (cam)\"\n").unwrap();
        assert_eq!(c.inputs.len(), MAX_INPUTS);
        assert!(c.inputs[0].enabled);
        assert!(parse("buffer = 3").is_err());
    }

    #[test]
    fn save_and_load_files() {
        let dir = std::env::temp_dir().join(format!("jr-config-test-{}", std::process::id()));
        let path = dir.join("sub").join("config.toml");
        assert!(matches!(load(&path), Loaded::Missing(_)));
        let mut c = Config::default();
        c.buffer.seconds = 90.0;
        save(&path, &c).unwrap();
        assert!(matches!(load(&path), Loaded::Ok(l) if l == c));
        std::fs::write(&path, "not [valid").unwrap();
        match load(&path) {
            Loaded::Broken(d, msg) => {
                assert_eq!(d, Config::default());
                assert!(msg.contains("broken"), "{msg}");
                assert!(path.with_extension("toml.broken").exists());
            }
            _ => panic!("expected Broken"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn active_inputs_and_restart_key() {
        let mut c = Config::default();
        c.inputs[1].source = "B".into();
        c.inputs[2].source = "C".into();
        c.inputs[2].enabled = false;
        assert_eq!(c.active_inputs().len(), 1);
        let k = c.recording_key();
        c.inputs[1].label = "New name".into();
        c.controls.back_seconds = 10.0;
        c.inputs[1].offset_ms = 100;
        assert_eq!(c.recording_key(), k, "labels, offsets and controls don't restart recording");
        c.inputs[1].source = "B2".into();
        assert_ne!(c.recording_key(), k);
    }

    #[test]
    fn names() {
        assert_eq!(short_name("HOST (JR Test 1 (Front))"), "JR Test 1 (Front)");
        assert_eq!(short_name("plain"), "plain");
    }

    #[test]
    fn capture_devices_keep_their_name() {
        let mut c = Config::default();
        c.inputs[1] = InputSlot { source: "device:0x1422".into(), device_name: "HP Webcam".into(), ..Default::default() };
        // A name left behind on a slot that no longer uses a device goes.
        c.inputs[2] = InputSlot { source: "HOST (Side)".into(), device_name: "Old camera".into(), ..Default::default() };
        let text = toml::to_string(&c).unwrap();
        let mut back = parse(&text).unwrap();
        back.normalize();
        assert_eq!(back.inputs[1].source, "device:0x1422");
        assert_eq!(device_id(&back.inputs[1].source), Some("0x1422"));
        assert_eq!(back.inputs[1].device_name, "HP Webcam");
        assert_eq!(back.inputs[2].device_name, "");
        assert_eq!(device_id("HOST (Side)"), None);
        assert!(is_ndi("HOST (Side)"));
        assert!(!is_ndi("device:0x1422"));
        assert!(!is_ndi("srt://vmix:9000"));
        assert!(!is_ndi(SYNTHETIC));
        assert!(!is_ndi(""));
        assert!(!toml::to_string(&back).unwrap().contains("device_name = \"\""), "empty names aren't written");
    }
}
