//! The settings: opening and closing, every tab, the PIN, changes that
//! apply at once and those that restart recording, keys, language, and
//! saving.

use std::time::Duration;

use eframe::egui::Key;
use playback::Mode;

use super::{App, Launch};
use crate::config::{self, Loaded};
use crate::i18n::{self, Lang};
use crate::keys::Command;

fn saved(app: &App) -> config::Config {
    match config::load(&app.dir.join("config.toml")) {
        Loaded::Ok(c) => c,
        Loaded::Missing(_) => panic!("the settings weren't saved"),
        Loaded::Broken(_, e) => panic!("the saved settings can't be read: {e}"),
    }
}

#[test]
fn gear_opens_done_closes_and_saves() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.assert_shows("Camera slot 1");
    app.click("Done");
    assert!(!app.state().setup.open);
    let c = saved(&app);
    assert_eq!(c.inputs[0].source, config::SYNTHETIC);
    assert_eq!(c.inputs[1].label, "Side left");
}

#[test]
fn keys_and_wheel_are_off_while_the_settings_are_open() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.press(Key::Space);
    app.wheel(-2.0);
    assert_eq!(app.mode(), Mode::Live, "a key or the wheel worked behind the settings");
    // The mouse still works on the jury screen.
    app.click("Pause");
    assert_eq!(app.mode(), Mode::Paused);
    app.click("Done");
    app.press(Key::Enter);
    assert_eq!(app.mode(), Mode::Live, "keys don't work after closing the settings");
}

#[test]
fn every_tab_shows_its_settings() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    for (tab, expect) in
        [("Buffer", "Buffer length"), ("Controls", "Jump back / forward"), ("Display", "Language"), ("Diagnostics", "Config file"), ("Inputs", "Camera slot 4")]
    {
        app.click(tab);
        app.assert_shows(expect);
    }
}

#[test]
fn looks_right() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    // Tabs without changing figures (memory, frame rates).
    for tab in ["Controls", "Display"] {
        app.click(tab);
        let masked = app.moving_parts();
        app.snapshot(&format!("settings-{}", tab.to_lowercase()), &masked);
    }
}

#[test]
fn the_pin_keeps_the_settings_closed_until_it_is_right() {
    let mut l = Launch::cameras(1);
    l.config.setup.pin = "1234".into();
    let mut app = l.start();
    app.wait_for_pictures();
    // Cancel: back to the jury screen, keys work again.
    app.gear();
    app.assert_shows("Enter the PIN to open the settings.");
    app.click("Cancel");
    app.assert_hidden("Enter the PIN to open the settings.");
    app.press(Key::Space);
    assert_eq!(app.mode(), Mode::Paused);
    app.press(Key::Enter);

    app.gear();
    app.type_pin("9999");
    app.click("Open");
    assert!(!app.state().setup.open);
    app.assert_shows("Wrong PIN. One moment …");
    app.wait(Duration::from_millis(1200));
    app.assert_shows("Wrong PIN. Try again.");
    app.type_pin("1234");
    app.click("Open");
    assert!(app.state().setup.open, "the right PIN didn't open the settings");
}

#[test]
fn controls_apply_at_once() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.click("Controls");
    app.click("0.25×");
    app.assert_shows("Slow motion 0.25×");
    app.set_number("Jump back / forward", 2.0);
    app.assert_shows("Back 2 s");
    app.assert_shows("Forward 2 s");
    app.click("Return to live after");
    assert_eq!(app.state().config.controls.idle_live_seconds, 120.0);
    app.click("Done");
    let c = saved(&app);
    assert_eq!(c.controls.slow_rate, 0.25);
    assert_eq!(c.controls.back_seconds, 2.0);
    assert_eq!(c.controls.idle_live_seconds, 120.0);
}

#[test]
fn keys_can_be_added_removed_and_reset() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.open_settings();
    app.click("Controls");
    // The first "Add key" is Live's row.
    app.click_nth("Add key", 0);
    app.assert_shows("Press a key…");
    app.press(Key::F);
    assert!(app.shows_part("now does"), "no note about the new key");
    // Remove Enter from Live.
    app.click("Enter");
    app.click("Done");
    let keys = app.state().keymap.keys(Command::Live).to_vec();
    assert_eq!(keys, vec![Key::F]);
    app.press(Key::Space);
    app.press(Key::Enter);
    assert_eq!(app.mode(), Mode::Paused, "Enter still goes live");
    app.press(Key::F);
    assert_eq!(app.mode(), Mode::Live, "F doesn't go live");
    assert_eq!(saved(&app).keys.get("live"), Some(&vec!["F".to_owned()]));

    app.open_settings();
    app.click("Controls");
    app.click("Reset all keys to defaults");
    app.assert_shows("All keys are back to their defaults.");
    app.click("Done");
    assert_eq!(app.state().keymap.keys(Command::Live), &[Key::Enter]);
}

#[test]
fn the_language_changes_at_once() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.open_settings();
    app.click("Display");
    app.choose("Language", 0, "Deutsch");
    assert_eq!(i18n::lang(), Lang::De);
    for label in ["Anzeige", "Fertig", "Zeitleiste", "Eingänge"] {
        assert!(app.shows(label), "no {label:?} after switching to German");
    }
    app.choose("Sprache", 0, "English");
    assert_eq!(i18n::lang(), Lang::En);
    app.assert_shows("Display");
}

#[test]
fn display_settings() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.open_settings();
    app.click("Display");
    app.click("Full screen");
    assert!(app.state().fullscreen, "full screen didn't apply at once");
    app.click("Full screen");
    assert!(!app.state().fullscreen);
    // The PIN takes digits only.
    app.type_into("Settings PIN", 0, "12a3");
    assert_eq!(app.state().setup.draft.setup.pin, "123");
    app.set_number("Monitor", 2.0);
    app.click("Done");
    let c = saved(&app);
    assert_eq!(c.setup.pin, "123");
    assert_eq!(c.display.monitor, 2);
}

#[test]
fn input_changes_wait_until_applied() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    app.open_settings();
    // Switching off slot 2: waits, can be undone.
    app.click_nth("Enabled", 1);
    app.assert_shows("Input or buffer changes are waiting.");
    assert_eq!(app.state().pipeline.slots.len(), 4);
    app.click("Undo these changes");
    app.assert_hidden("Input or buffer changes are waiting.");
    // Again, and apply: recording restarts with three cameras.
    app.click_nth("Enabled", 1);
    app.click("Apply now");
    assert_eq!(app.state().pipeline.slots, vec![0, 2, 3]);
    app.wait_for_pictures();
    app.click("Done");
    assert!(!saved(&app).inputs[1].enabled);
}

#[test]
fn done_asks_about_waiting_changes() {
    let mut app = App::start(4);
    app.wait_for_pictures();
    app.open_settings();
    app.click_nth("Enabled", 3);
    app.click("Done");
    app.assert_shows("Apply input and buffer changes?");
    app.click("Keep editing");
    assert!(app.state().setup.open);
    app.click("Done");
    app.click("Discard them and close");
    assert!(!app.state().setup.open);
    assert_eq!(app.state().pipeline.slots.len(), 4);
    assert!(saved(&app).inputs[3].enabled);

    app.open_settings();
    app.click_nth("Enabled", 3);
    app.click("Done");
    app.click("Apply and close");
    assert_eq!(app.state().pipeline.slots.len(), 3);
    assert!(!saved(&app).inputs[3].enabled);
}

#[test]
fn a_new_source_for_an_empty_slot() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.open_settings();
    app.choose("Source", 1, "Test camera (generated)");
    app.assert_shows("Starts when you apply the changes.");
    app.click("Apply now");
    assert_eq!(app.state().pipeline.slots, vec![0, 1]);
    app.wait_for_pictures();
}

#[test]
fn stream_addresses_are_checked() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.open_settings();
    app.choose("Source", 1, "Network stream (RTSP, SRT, RTMP)");
    app.type_into("Address", 0, "vmix-pc:9000");
    app.assert_shows("The address starts with rtsp://, srt:// or rtmp://");
    assert_eq!(app.state().setup.draft.inputs[1].source, "");
    app.type_into("Address", 0, "srt://vmix-pc:9000");
    app.assert_hidden("The address starts with rtsp://, srt:// or rtmp://");
    assert_eq!(app.state().setup.draft.inputs[1].source, "srt://vmix-pc:9000");
}

#[test]
fn an_srt_sender_can_call_this_computer() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.open_settings();
    app.choose("Source", 1, "SRT sender (phone, encoder) sends to this computer");
    assert_eq!(app.state().setup.draft.inputs[1].source, stream::listener_url(9002));
    assert_eq!(app.find("Port").value().as_deref(), Some("9002"));
    assert!(app.shows_part("srt://") || app.shows("This computer isn't connected to a network."), "no address for the sender");
    app.set_number("Port", 9100.0);
    assert_eq!(app.state().setup.draft.inputs[1].source, stream::listener_url(9100));
}

#[test]
fn labels_and_offsets_apply_at_once() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.type_into("Label", 0, "Platform");
    assert!(app.shows("Camera 1 Platform"), "the jury screen doesn't show the new label");
    app.set_nth_number("Sync offset", 1, 120.0);
    assert_eq!(app.state().config.inputs[1].offset_ms, 120);
    // Neither restarts recording.
    app.assert_hidden("Input or buffer changes are waiting.");
    app.click("Done");
    let c = saved(&app);
    assert_eq!(c.inputs[0].label, "Platform");
    assert_eq!(c.inputs[1].offset_ms, 120);
}

#[test]
fn buffer_changes_restart_recording() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.click("Buffer");
    app.assert_shows("Memory estimate");
    assert!(app.shows_part("Total ≈"), "no memory total");
    app.set_number("Buffer length", 30.0);
    app.assert_shows("Input or buffer changes are waiting.");
    app.click("Apply now");
    assert_eq!(app.state().running.buffer.seconds, 30.0);
    app.wait_for_pictures();
    app.click("Done");
    assert_eq!(saved(&app).buffer.seconds, 30.0);
}

#[test]
fn diagnostics_tell_what_runs() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.click("Diagnostics");
    app.wait(Duration::from_secs(1));
    app.assert_shows(env!("CARGO_PKG_VERSION"));
    app.assert_shows("not available in this copy");
    app.assert_shows("Camera 2 (slot 2)");
    assert!(app.shows_part("signal ok"), "no signal line");
    assert!(app.shows_part("not loaded in the UI tests"), "no NDI line");
}

#[test]
fn settings_survive_a_restart() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.open_settings();
    app.type_into("Label", 1, "Side");
    app.click("Done");
    // Start again with the saved settings.
    let config = saved(&app);
    drop(app);
    let mut l = Launch::cameras(0);
    l.config = config;
    let mut again = l.start();
    again.wait_for_pictures();
    assert!(again.shows("Camera 2 Side"), "the label didn't survive");
}
