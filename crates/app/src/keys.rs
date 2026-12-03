//! Keyboard → jury actions. One key map is used both to handle keys and to
//! print the key on each on-screen button, so they can never disagree. The
//! map comes from the config file (`[keys]`), with defaults for anything
//! not set there.

use std::collections::BTreeMap;

use eframe::egui::{Event, Key};
use crate::i18n::{tr, trf};
use playback::Action;

/// Everything the jury can do, from any input device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JuryAction {
    Engine(Action),
    /// Enlarge a camera (`Some`) or go back to all cameras (`None`).
    Enlarge(Option<usize>),
    /// The Settings button (asks for the PIN first, if one is set).
    OpenSettings,
}

/// The bindable commands, in the order setup mode lists them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Command {
    Live,
    Back,
    Forward,
    PlayPause,
    Slow,
    StepBack,
    StepForward,
    Camera(u8),
    AllCameras,
}

impl Command {
    pub const ALL: [Command; 12] = [
        Command::Live,
        Command::Back,
        Command::Forward,
        Command::PlayPause,
        Command::Slow,
        Command::StepBack,
        Command::StepForward,
        Command::Camera(0),
        Command::Camera(1),
        Command::Camera(2),
        Command::Camera(3),
        Command::AllCameras,
    ];

    /// Name in the config file.
    pub fn name(self) -> String {
        match self {
            Command::Live => "live".into(),
            Command::Back => "back".into(),
            Command::Forward => "forward".into(),
            Command::PlayPause => "play_pause".into(),
            Command::Slow => "slow_motion".into(),
            Command::StepBack => "step_back".into(),
            Command::StepForward => "step_forward".into(),
            Command::Camera(n) => format!("camera_{}", n + 1),
            Command::AllCameras => "all_cameras".into(),
        }
    }

    /// Name in setup mode.
    pub fn title(self) -> String {
        match self {
            Command::Live => tr("Live").into(),
            Command::Back => tr("Back").into(),
            Command::Forward => tr("Forward").into(),
            Command::PlayPause => tr("Play / pause").into(),
            Command::Slow => tr("Slow motion on/off").into(),
            Command::StepBack => tr("Step one frame back").into(),
            Command::StepForward => tr("Step one frame forward").into(),
            Command::Camera(n) => trf("Enlarge camera {}", &[&(n + 1)]),
            Command::AllCameras => tr("Show all cameras").into(),
        }
    }

    pub fn defaults(self) -> &'static [Key] {
        match self {
            Command::Live => &[Key::Enter],
            Command::Back => &[Key::ArrowLeft, Key::J],
            Command::Forward => &[Key::ArrowRight],
            Command::PlayPause => &[Key::Space],
            Command::Slow => &[Key::S],
            Command::StepBack => &[Key::Comma],
            Command::StepForward => &[Key::Period],
            Command::Camera(0) => &[Key::Num1],
            Command::Camera(1) => &[Key::Num2],
            Command::Camera(2) => &[Key::Num3],
            Command::Camera(_) => &[Key::Num4],
            Command::AllCameras => &[Key::Num0, Key::Escape],
        }
    }

    pub fn action(self) -> JuryAction {
        match self {
            Command::Live => JuryAction::Engine(Action::Live),
            Command::Back => JuryAction::Engine(Action::Back),
            Command::Forward => JuryAction::Engine(Action::Forward),
            Command::PlayPause => JuryAction::Engine(Action::PlayPause),
            Command::Slow => JuryAction::Engine(Action::ToggleSlow),
            Command::StepBack => JuryAction::Engine(Action::Step(-1)),
            Command::StepForward => JuryAction::Engine(Action::Step(1)),
            Command::Camera(n) => JuryAction::Enlarge(Some(n as usize)),
            Command::AllCameras => JuryAction::Enlarge(None),
        }
    }

    /// Repeat while held (frame steps); otherwise one press = one action.
    fn repeats(self) -> bool {
        matches!(self, Command::StepBack | Command::StepForward)
    }
}

/// Keys per command. A key belongs to at most one command.
#[derive(Debug, Clone, PartialEq)]
pub struct KeyMap {
    keys: BTreeMap<Command, Vec<Key>>,
}

impl Default for KeyMap {
    fn default() -> Self {
        KeyMap { keys: Command::ALL.iter().map(|&c| (c, c.defaults().to_vec())).collect() }
    }
}

impl KeyMap {
    /// From the config's `[keys]` table. Commands not listed keep their
    /// defaults; unknown names and keys are skipped and reported. A key
    /// listed for two commands stays with the first.
    pub fn from_config(table: &BTreeMap<String, Vec<String>>) -> (Self, Vec<String>) {
        let mut warnings = Vec::new();
        let mut map = KeyMap { keys: BTreeMap::new() };
        for c in Command::ALL {
            let keys: Vec<Key> = match table.get(&c.name()) {
                None => c.defaults().to_vec(),
                Some(names) => names
                    .iter()
                    .filter_map(|n| {
                        let k = Key::from_name(n);
                        if k.is_none() {
                            warnings.push(format!("unknown key {n:?} for {}", c.name()));
                        }
                        k
                    })
                    .collect(),
            };
            map.keys.insert(c, Vec::new());
            for k in keys {
                if let Some(other) = map.command_for(k) {
                    warnings.push(format!("{} is already used for {}; ignored for {}", key_name(k), other.name(), c.name()));
                } else {
                    map.keys.get_mut(&c).unwrap().push(k);
                }
            }
        }
        for name in table.keys() {
            if !Command::ALL.iter().any(|c| &c.name() == name) {
                warnings.push(format!("unknown action {name:?} in [keys]"));
            }
        }
        (map, warnings)
    }

    /// For the config file; only commands that differ from the defaults.
    pub fn to_config(&self) -> BTreeMap<String, Vec<String>> {
        self.keys
            .iter()
            .filter(|(c, k)| c.defaults() != k.as_slice())
            .map(|(c, k)| (c.name(), k.iter().map(|k| k.name().to_owned()).collect()))
            .collect()
    }

    pub fn keys(&self, c: Command) -> &[Key] {
        self.keys.get(&c).map_or(&[], |v| v.as_slice())
    }

    pub fn command_for(&self, key: Key) -> Option<Command> {
        self.keys.iter().find(|(_, ks)| ks.contains(&key)).map(|(c, _)| *c)
    }

    /// Bind `key` to `c`. If another command had it, it is taken away from
    /// that command, which is returned so setup mode can say so.
    pub fn bind(&mut self, c: Command, key: Key) -> Option<Command> {
        let previous = self.command_for(key).filter(|&p| p != c);
        if let Some(p) = previous {
            self.keys.get_mut(&p).unwrap().retain(|k| *k != key);
        }
        let ks = self.keys.entry(c).or_default();
        if !ks.contains(&key) {
            ks.push(key);
        }
        previous
    }

    pub fn unbind(&mut self, c: Command, key: Key) {
        if let Some(ks) = self.keys.get_mut(&c) {
            ks.retain(|k| *k != key);
        }
    }

    /// Commands that have no key at all (shown as a warning in setup).
    pub fn unbound(&self) -> Vec<Command> {
        Command::ALL.iter().copied().filter(|c| self.keys(*c).is_empty()).collect()
    }

    /// Actions for this frame's key events. Keys with Cmd/Ctrl/Alt held are
    /// left alone (system shortcuts).
    pub fn actions(&self, events: &[Event]) -> Vec<JuryAction> {
        let mut out = Vec::new();
        for e in events {
            let Event::Key { key, pressed: true, repeat, modifiers, .. } = e else { continue };
            if modifiers.command || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
                continue;
            }
            if let Some(c) = self.command_for(*key)
                && (!repeat || c.repeats())
            {
                out.push(c.action());
            }
        }
        out
    }

    /// The key shown on a button: the first key of that command.
    pub fn label_for(&self, c: Command) -> &'static str {
        self.keys(c).first().map_or("", |k| key_name(*k))
    }
}

/// How a key is written on screen. The default font has no arrow glyphs,
/// so arrows are spelled out (buttons draw ← as a shape).
pub fn key_name(k: Key) -> &'static str {
    match k {
        Key::Enter => "Enter",
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::Space => tr("Space"),
        Key::Escape => "Esc",
        Key::Comma => ",",
        Key::Period => ".",
        other => other.name(),
    }
}

/// Like [`key_name`] but readable in the default font (setup mode lists).
pub fn key_text(k: Key) -> &'static str {
    match k {
        Key::ArrowLeft => tr("Left arrow"),
        Key::ArrowRight => tr("Right arrow"),
        Key::ArrowUp => tr("Up arrow"),
        Key::ArrowDown => tr("Down arrow"),
        other => key_name(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    fn key(key: Key, repeat: bool, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat, modifiers }
    }

    #[test]
    fn maps_default_keys() {
        let m = KeyMap::default();
        let ev = [key(Key::Space, false, Modifiers::NONE), key(Key::J, false, Modifiers::NONE), key(Key::Num3, false, Modifiers::NONE)];
        assert_eq!(
            m.actions(&ev),
            vec![JuryAction::Engine(Action::PlayPause), JuryAction::Engine(Action::Back), JuryAction::Enlarge(Some(2))]
        );
    }

    #[test]
    fn held_keys_repeat_only_for_frame_steps() {
        let m = KeyMap::default();
        let ev = [
            key(Key::Space, true, Modifiers::NONE),
            key(Key::ArrowLeft, true, Modifiers::NONE),
            key(Key::Enter, true, Modifiers::NONE),
            key(Key::Period, true, Modifiers::NONE),
        ];
        assert_eq!(m.actions(&ev), vec![JuryAction::Engine(Action::Step(1))]);
    }

    #[test]
    fn ignores_releases_and_shortcuts() {
        let release = Event::Key { key: Key::Space, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE };
        let cmd_s = key(Key::S, false, Modifiers::COMMAND);
        assert!(KeyMap::default().actions(&[release, cmd_s]).is_empty());
    }

    #[test]
    fn buttons_show_their_keys() {
        let m = KeyMap::default();
        assert_eq!(m.label_for(Command::Live), "Enter");
        assert_eq!(m.label_for(Command::Back), "←");
        assert_eq!(m.label_for(Command::Forward), "→");
        assert_eq!(m.label_for(Command::PlayPause), "Space");
        assert_eq!(m.label_for(Command::Slow), "S");
    }

    #[test]
    fn config_round_trip_and_warnings() {
        let mut t = BTreeMap::new();
        t.insert("live".to_owned(), vec!["L".to_owned()]);
        t.insert("back".to_owned(), vec!["B".to_owned(), "NoSuchKey".to_owned(), "L".to_owned()]);
        t.insert("bogus".to_owned(), vec![]);
        let (m, w) = KeyMap::from_config(&t);
        assert_eq!(m.keys(Command::Live), &[Key::L]);
        assert_eq!(m.keys(Command::Back), &[Key::B], "L stays with live");
        assert_eq!(m.keys(Command::Slow), &[Key::S], "default kept");
        assert_eq!(w.len(), 3, "{w:?}");
        let (again, w) = KeyMap::from_config(&m.to_config());
        assert_eq!(again, m);
        assert!(w.is_empty());
        assert!(KeyMap::default().to_config().is_empty(), "defaults aren't written");
    }

    #[test]
    fn binding_a_used_key_moves_it() {
        let mut m = KeyMap::default();
        assert_eq!(m.bind(Command::Live, Key::Space), Some(Command::PlayPause));
        assert_eq!(m.command_for(Key::Space), Some(Command::Live));
        assert_eq!(m.unbound(), vec![Command::PlayPause]);
        assert_eq!(m.bind(Command::Live, Key::Space), None, "binding again is a no-op");
        m.unbind(Command::Live, Key::Space);
        assert_eq!(m.command_for(Key::Space), None);
    }
}
