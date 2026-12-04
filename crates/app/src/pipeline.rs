//! Recording + playback, built from the config. Rebuilt (buffer cleared)
//! when inputs or buffer settings change; everything else applies live.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use playback::{Engine, EngineConfig, EngineInput};
use recorder::{InputConfig, Recorder, RecorderConfig, SourceKind};

use crate::config::{self, Config, SYNTHETIC};
use crate::i18n::trf;

pub struct Pipeline {
    pub recorder: Recorder,
    pub engine: Engine,
    /// Config slot index of each running camera, in jury-screen order.
    pub slots: Vec<usize>,
    /// Per config slot: why that slot isn't recording, if it should be.
    pub errors: Vec<Option<String>>,
}

/// The recording settings for `inputs` running inputs, with each buffer
/// limited by what this computer can spare. The Buffer tab's estimate uses
/// the same.
pub fn recorder_config(cfg: &Config, inputs: usize) -> RecorderConfig {
    let cache = EngineConfig::default().cache_bytes_per_input;
    RecorderConfig {
        window: cfg.recorded_window(),
        jpeg_quality: cfg.buffer.jpeg_quality,
        max_bytes_per_input: recorder::buffer_limit_per_input(recorder::physical_memory_bytes(), inputs, cache),
        ..Default::default()
    }
}

impl Pipeline {
    pub fn start(cfg: &Config, ndi: Option<&ndi::Ndi>, ctx: &egui::Context) -> Self {
        let wanted: Vec<usize> = (0..cfg.inputs.len()).filter(|&i| cfg.inputs[i].enabled && !cfg.inputs[i].source.is_empty()).collect();
        let inputs: Vec<InputConfig> = wanted
            .iter()
            .map(|&i| {
                let s = &cfg.inputs[i];
                let source = if s.source == SYNTHETIC {
                    SourceKind::Synthetic { width: 1920, height: 1080, fps: 30, camera: i as u8 + 1 }
                } else if let Some(id) = config::device_id(&s.source) {
                    SourceKind::Device { id: id.to_owned(), name: s.device_name.clone() }
                } else if stream::is_stream_url(&s.source) {
                    SourceKind::Stream(s.source.clone())
                } else {
                    SourceKind::Ndi(s.source.clone())
                };
                InputConfig { label: label(cfg, i), source }
            })
            .collect();
        let rcfg = recorder_config(cfg, inputs.len());
        let (recorder, failed) = Recorder::start_each(&rcfg, inputs, ndi);
        let mut errors = vec![None; cfg.inputs.len()];
        let mut slots = Vec::new();
        for (k, &slot) in wanted.iter().enumerate() {
            match failed.iter().find(|(f, _)| *f == k) {
                Some((_, e)) => errors[slot] = Some(e.clone()),
                None => slots.push(slot),
            }
        }
        let ctx = ctx.clone();
        let engine = Engine::new(
            recorder.inputs.iter().map(EngineInput::from).collect(),
            EngineConfig { playhead: cfg.playhead(), ..Default::default() },
            Arc::new(move || ctx.request_repaint()),
        );
        let mut p = Pipeline { recorder, engine, slots, errors };
        p.set_delays(cfg);
        p
    }

    /// Sync offsets from the config, applied at once (no restart).
    pub fn set_delays(&mut self, cfg: &Config) {
        let delays: Vec<Duration> =
            self.slots.iter().map(|&s| Duration::from_millis(cfg.inputs.get(s).map_or(0, |i| i.offset_ms.max(0) as u64))).collect();
        if delays != self.engine.delays() {
            self.engine.set_delays(&delays);
        }
    }

    /// Which running camera (jury-screen index) records config slot `slot`.
    pub fn camera_of(&self, slot: usize) -> Option<usize> {
        self.slots.iter().position(|&s| s == slot)
    }
}

/// Name the jury sees for config slot `i`.
pub fn label(cfg: &Config, i: usize) -> String {
    let s = &cfg.inputs[i];
    if !s.label.trim().is_empty() {
        s.label.trim().to_owned()
    } else if s.source == SYNTHETIC {
        trf("Test camera {}", &[&(i + 1)])
    } else if config::device_id(&s.source).is_some() {
        if s.device_name.trim().is_empty() { trf("Camera {}", &[&(i + 1)]) } else { s.device_name.trim().to_owned() }
    } else if !s.source.is_empty() && !stream::is_stream_url(&s.source) {
        config::short_name(&s.source)
    } else {
        trf("Camera {}", &[&(i + 1)])
    }
}
