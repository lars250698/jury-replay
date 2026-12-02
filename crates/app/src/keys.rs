//! Keyboard → jury actions. One table, used both to handle keys and to print
//! the key on each on-screen button, so they can never disagree. Hard-coded
//! for now; setup mode (Phase 4) makes it configurable.

use eframe::egui::{Event, Key};
use playback::Action;

/// Everything the jury can do, from any input device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JuryAction {
    Engine(Action),
    /// Enlarge a camera (`Some`) or go back to all cameras (`None`).
    Enlarge(Option<usize>),
}

pub struct Binding {
    pub key: Key,
    pub action: JuryAction,
    /// Repeat while held (frame steps); otherwise one press = one action.
    pub repeats: bool,
}

const fn b(key: Key, action: JuryAction, repeats: bool) -> Binding {
    Binding { key, action, repeats }
}

use JuryAction::{Engine as E, Enlarge};

/// Default bindings (DESIGN.md section 3.5).
pub const BINDINGS: &[Binding] = &[
    b(Key::Enter, E(Action::Live), false),
    b(Key::ArrowLeft, E(Action::Back), false),
    b(Key::J, E(Action::Back), false),
    b(Key::Space, E(Action::PlayPause), false),
    b(Key::S, E(Action::ToggleSlow), false),
    b(Key::Comma, E(Action::Step(-1)), true),
    b(Key::Period, E(Action::Step(1)), true),
    b(Key::Num1, Enlarge(Some(0)), false),
    b(Key::Num2, Enlarge(Some(1)), false),
    b(Key::Num3, Enlarge(Some(2)), false),
    b(Key::Num4, Enlarge(Some(3)), false),
    b(Key::Num0, Enlarge(None), false),
    b(Key::Escape, Enlarge(None), false),
];

/// Actions for this frame's key events. Keys with Cmd/Ctrl/Alt held are
/// left alone (system shortcuts, and the setup chord later).
pub fn actions(events: &[Event]) -> Vec<JuryAction> {
    let mut out = Vec::new();
    for e in events {
        let Event::Key { key, pressed: true, repeat, modifiers, .. } = e else { continue };
        if modifiers.command || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
            continue;
        }
        if let Some(bd) = BINDINGS.iter().find(|bd| bd.key == *key)
            && (!repeat || bd.repeats)
        {
            out.push(bd.action);
        }
    }
    out
}

/// The key shown on a button: the first binding for that action.
pub fn label_for(action: JuryAction) -> &'static str {
    BINDINGS.iter().find(|bd| bd.action == action).map_or("", |bd| key_name(bd.key))
}

fn key_name(k: Key) -> &'static str {
    match k {
        Key::Enter => "Enter",
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::Space => "Space",
        Key::Escape => "Esc",
        Key::Comma => ",",
        Key::Period => ".",
        other => other.name(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Modifiers;

    fn no_mods() -> Modifiers {
        Modifiers::NONE
    }

    fn key(key: Key, repeat: bool, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat, modifiers }
    }

    #[test]
    fn maps_default_keys() {
        let ev = [key(Key::Space, false, no_mods()), key(Key::J, false, no_mods()), key(Key::Num3, false, no_mods())];
        assert_eq!(actions(&ev), vec![E(Action::PlayPause), E(Action::Back), Enlarge(Some(2))]);
    }

    #[test]
    fn held_keys_repeat_only_for_frame_steps() {
        let ev = [
            key(Key::Space, true, no_mods()),
            key(Key::ArrowLeft, true, no_mods()),
            key(Key::Enter, true, no_mods()),
            key(Key::Period, true, no_mods()),
        ];
        assert_eq!(actions(&ev), vec![E(Action::Step(1))]);
    }

    #[test]
    fn ignores_releases_and_shortcuts() {
        let release = Event::Key { key: Key::Space, physical_key: None, pressed: false, repeat: false, modifiers: no_mods() };
        let cmd_s = key(Key::S, false, Modifiers::COMMAND);
        assert!(actions(&[release, cmd_s]).is_empty());
    }

    #[test]
    fn buttons_show_their_keys() {
        assert_eq!(label_for(E(Action::Live)), "Enter");
        assert_eq!(label_for(E(Action::Back)), "←");
        assert_eq!(label_for(E(Action::PlayPause)), "Space");
        assert_eq!(label_for(E(Action::ToggleSlow)), "S");
    }
}
