//! The app as a whole: quitting, notices, updates, start-up states.

use std::time::Duration;

use eframe::egui::{Key, Rect, pos2};
use playback::Mode;

use super::{App, Launch, color_at, cut};
use crate::i18n;
use crate::jury::UPDATE_BLUE;
use crate::update::State as UpdateState;

#[test]
fn closing_the_window_asks_first() {
    let mut app = App::start(2);
    app.wait_for_pictures();
    app.close_window();
    app.assert_shows("Quit Jury Replay?");
    app.assert_shows("Recording stops and the recorded footage is lost.");
    // Keys don't reach the jury screen meanwhile.
    app.press(Key::Space);
    assert_eq!(app.mode(), Mode::Live);
    app.click("Keep running");
    app.assert_hidden("Quit Jury Replay?");
    assert!(!app.state().quit_ok);
    // Esc means keep running too.
    app.close_window();
    app.press(Key::Escape);
    app.assert_hidden("Quit Jury Replay?");
    assert!(!app.state().quit_ok);
    let moving = app.moving_parts();
    app.close_window();
    app.wait(Duration::from_millis(300)); // it fades in
    // The dialog: its title and buttons, with its margin.
    let dialog = ["Quit Jury Replay?", "Keep running", "Quit"].iter().fold(Rect::NOTHING, |a, l| a.union(app.rect_of_text(l))).expand(30.0);
    app.snapshot("quit-dialog", &cut(&moving, dialog));
    app.click("Quit");
    assert!(app.state().quit_ok, "Quit didn't quit");
}

#[cfg(target_os = "macos")]
#[test]
fn cmd_q_asks_first() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.harness.key_press_modifiers(eframe::egui::Modifiers::COMMAND, Key::Q);
    app.step();
    app.assert_shows("Quit Jury Replay?");
}

#[test]
fn the_first_start_opens_the_settings_with_a_note() {
    let mut l = Launch::cameras(0);
    l.open_setup = true;
    l.notice = Some(i18n::tr("First start: choose the cameras, then press Done.").to_owned());
    let mut app = l.start();
    app.step();
    assert!(app.state().setup.open);
    app.assert_shows("First start: choose the cameras, then press Done.");
}

#[test]
fn a_broken_key_setting_is_reported() {
    let mut l = Launch::cameras(1);
    l.config.keys.insert("live".into(), vec!["Nonsense".into()]);
    let mut app = l.start();
    app.wait_for_pictures();
    app.open_settings();
    assert!(app.shows_part("Settings file [keys]"), "no note about the broken key");
}

#[test]
fn an_update_shows_a_dot_and_asks_before_installing() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.state().updates.set_state(UpdateState::Available { version: "9.9.9".into() });
    app.step();
    let gear = app.find(i18n::tr("Settings")).rect();
    let img = app.render("update-dot");
    assert!(color_at(&img, pos2(gear.right() - 9.0, gear.top() + 9.0), UPDATE_BLUE), "no blue dot on the gear");
    app.open_settings();
    app.assert_shows("Jury Replay 9.9.9 is available.");
    app.click("Install update…");
    app.assert_shows("Installing restarts Jury Replay. The recorded footage is lost. Don't do it during a meet.");
    app.click("Not now");
    app.assert_hidden("Install and restart");
    app.click("Diagnostics");
    app.assert_shows("version 9.9.9 is available (see the top of the settings)");
}

#[test]
fn a_failed_update_check_is_no_alarm() {
    let mut app = App::start(1);
    app.wait_for_pictures();
    app.state().updates.set_state(UpdateState::CheckFailed("offline".into()));
    app.open_settings();
    app.assert_hidden("Install update…");
    app.click("Diagnostics");
    app.assert_shows("couldn't check (no internet connection?)");
    assert!(app.find("Check now").rect().is_positive());
}

#[test]
fn developer_figures_on_request() {
    let mut l = Launch::cameras(1);
    l.dev = true;
    let mut app = l.start();
    app.wait_for_pictures();
    app.wait(Duration::from_millis(500));
    assert!(app.shows_part("UI ") && app.shows_part(" fps"), "no developer figures");
}
