//! The jury screen (DESIGN.md section 3.3): status, cameras, timeline and the
//! four buttons. No technical figures. Everything the jury can do here is
//! returned as [`JuryAction`]s, the same ones the keyboard produces.

use std::time::Duration;

use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, pos2, vec2};
use playback::{Action, Mode, View};

use crate::i18n::{num_short, tr, trf};
use crate::keys::{Command, JuryAction, KeyMap};
use crate::video;

pub const LIVE_RED: Color32 = Color32::from_rgb(224, 49, 49);
pub const REPLAY_AMBER: Color32 = Color32::from_rgb(240, 168, 30);
const BG: Color32 = Color32::from_rgb(18, 18, 20);
const PANEL: Color32 = Color32::from_rgb(30, 30, 34);
const BUTTON: Color32 = Color32::from_rgb(44, 44, 50);
const BUTTON_HOVER: Color32 = Color32::from_rgb(60, 60, 68);
const TEXT: Color32 = Color32::from_rgb(235, 235, 240);
const MUTED: Color32 = Color32::from_rgb(150, 150, 160);
const WARN: Color32 = Color32::from_rgb(240, 190, 90);

/// Mouse-wheel distance (points) per frame step.
const WHEEL_STEP: f32 = 24.0;

/// Animation lengths (seconds). Short on purpose: the jury must never wait
/// for the screen; the animation only shows where a camera went.
const ZOOM_TIME: f32 = 0.22;
const FADE_TIME: f32 = 0.15;
const HOVER_TIME: f32 = 0.1;
/// One breath of the dot in the LIVE label.
const PULSE_PERIOD: f32 = 1.6;

/// What the screen needs to know about one camera besides its picture.
pub struct CameraInfo {
    pub label: String,
    /// The source is sending right now.
    pub has_signal: bool,
}

/// Settings the screen shows (buffer length, Back step, slow-motion rate),
/// and a problem the jury should know about (e.g. NDI isn't installed).
#[derive(Debug, Clone, Copy)]
pub struct ScreenSettings<'a> {
    pub window: Duration,
    pub back_step: Duration,
    pub slow_rate: f64,
    /// Show the Settings button (hidden while settings are open).
    pub settings_button: bool,
    pub problem: Option<&'a str>,
}

pub struct JuryScreen {
    /// Picture id last uploaded per tile.
    uploaded: Vec<Option<u64>>,
    wheel: f32,
}

impl JuryScreen {
    pub fn new(cameras: usize) -> Self {
        JuryScreen { uploaded: vec![None; cameras], wheel: 0.0 }
    }

    /// Draw the whole screen; returns what the jury did with the mouse.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        v: &View,
        cams: &[CameraInfo],
        enlarged: Option<usize>,
        settings: &ScreenSettings<'_>,
        keymap: &KeyMap,
    ) -> Vec<JuryAction> {
        let ScreenSettings { window, back_step, slow_rate, settings_button, problem } = *settings;
        let mut out = Vec::new();
        let frame = egui::Frame::new().fill(BG);
        egui::Panel::top("jury-status").frame(frame.inner_margin(egui::Margin::symmetric(16, 10))).show(ui, |ui| {
            status_bar(ui, v, enlarged.is_some(), slow_rate, settings_button, &mut out);
        });
        egui::Panel::bottom("jury-buttons").frame(frame.inner_margin(egui::Margin::symmetric(16, 12))).show(ui, |ui| {
            buttons(ui, v, back_step, slow_rate, keymap, &mut out);
        });
        egui::Panel::bottom("jury-timeline").frame(frame.inner_margin(egui::Margin::symmetric(16, 4))).show(ui, |ui| {
            timeline(ui, v, window, &mut out);
        });
        egui::CentralPanel::default().frame(frame.inner_margin(8)).show(ui, |ui| {
            let mut area = ui.available_rect_before_wrap();
            if cams.is_empty() {
                let (text, color) = match problem {
                    Some(p) => (p, WARN),
                    None => (tr("No cameras are set up yet.\nClick Settings (top right) to choose them."), MUTED),
                };
                ui.painter().text(area.center(), Align2::CENTER_CENTER, text, FontId::proportional(30.0), color);
                return;
            }
            if let Some(p) = problem {
                let r = ui.painter().text(area.center_top() + vec2(0.0, 4.0), Align2::CENTER_TOP, p, FontId::proportional(20.0), WARN);
                area.min.y = r.max.y + 8.0;
            }
            // Enlarging grows a camera from its place in the grid to the
            // whole area while the others fade out; going back reverses it.
            let ctx = ui.ctx().clone();
            let enlarged = enlarged.filter(|&i| i < cams.len());
            let cells = grid(area, cams.len());
            let full = video::fit_16_9(area);
            let zoom: Vec<f32> = (0..cams.len())
                .map(|i| ctx.animate_bool_with_time_and_easing(ui.scope_id().with(("zoom", i)), enlarged == Some(i), ZOOM_TIME, egui::emath::easing::cubic_out))
                .collect();
            // How far the other cameras are faded out.
            let cover = zoom.iter().copied().fold(0.0, f32::max);
            // Growing cameras last, so they are drawn over the others.
            let mut order: Vec<usize> = (0..cams.len()).collect();
            order.sort_by(|&a, &b| zoom[a].total_cmp(&zoom[b]));
            for i in order {
                let z = zoom[i];
                let fade = if z > 0.0 { 0.0 } else { cover };
                if fade >= 0.99 {
                    continue; // hidden behind the enlarged camera
                }
                let rect = cells[i].lerp_towards(&full, z);
                let clickable = enlarged.is_none() || enlarged == Some(i);
                if self.tile(ui, i, rect, v, &cams[i], fade, clickable) {
                    out.push(JuryAction::Enlarge(if enlarged == Some(i) { None } else { Some(i) }));
                }
            }
            // Wheel steps frames in replay (up = back in time).
            let scroll = ui.input(|i| i.smooth_scroll_delta().y);
            if v.mode != Mode::Live && scroll != 0.0 && ui.rect_contains_pointer(area) {
                self.wheel += scroll;
                while self.wheel.abs() >= WHEEL_STEP {
                    let dir = -self.wheel.signum();
                    out.push(JuryAction::Engine(Action::Step(dir as i64)));
                    self.wheel += dir * WHEEL_STEP;
                }
            } else {
                self.wheel = 0.0;
            }
        });
        out
    }

    /// One camera, `fade` (0–1) of the way to invisible. Returns true when
    /// clicked.
    #[allow(clippy::too_many_arguments)]
    fn tile(&mut self, ui: &mut egui::Ui, idx: usize, rect: Rect, v: &View, cam: &CameraInfo, fade: f32, clickable: bool) -> bool {
        let rect = video::fit_16_9(rect.shrink(4.0));
        let id = ui.scope_id().with(("tile", idx));
        let resp = ui.interact(rect, id, if clickable { Sense::click() } else { Sense::hover() });
        let painter = ui.painter_at(rect.expand(2.0));
        painter.rect_filled(rect, 6.0, Color32::BLACK);
        let picture = v.tiles.get(idx).cloned().flatten();
        if let Some(p) = &picture {
            let upload = (self.uploaded[idx] != Some(p.id)).then(|| p.clone());
            self.uploaded[idx] = Some(p.id);
            painter.add(egui_wgpu::Callback::new_paint_callback(rect, video::TileCallback { tile: idx, frame: upload, dim: 1.0, size: rect.size(), radius: 6.0 }));
        }
        let message = match () {
            _ if v.mode == Mode::Live && !cam.has_signal => Some(tr("No signal")),
            _ if picture.is_none() && v.mode != Mode::Live => Some(tr("No recording at this time")),
            _ if picture.is_none() => Some(tr("Waiting for picture")),
            _ => None,
        };
        let mode_color = if v.mode == Mode::Live { LIVE_RED } else { REPLAY_AMBER };
        if let Some(m) = message {
            if picture.is_some() {
                painter.rect_filled(rect, 6.0, Color32::from_black_alpha(170));
            }
            painter.text(rect.center(), Align2::CENTER_CENTER, m, FontId::proportional(30.0), TEXT);
        }
        let border = if message.is_some() { Color32::from_gray(80) } else { mode_color };
        let hover = ui.ctx().animate_bool_with_time(id.with("hover"), clickable && resp.hovered(), HOVER_TIME);
        painter.rect_stroke(rect, 6.0, Stroke::new(4.0 + 2.0 * hover, border), StrokeKind::Inside);

        let label = format!("{}  {}", idx + 1, cam.label);
        let galley = painter.layout_no_wrap(label, FontId::proportional(22.0), TEXT);
        let bg = Rect::from_min_size(rect.min + vec2(12.0, 12.0), galley.size() + vec2(16.0, 8.0));
        painter.rect_filled(bg, 6.0, Color32::from_black_alpha(170));
        painter.galley(bg.min + vec2(8.0, 4.0), galley, TEXT);
        if fade > 0.0 {
            painter.rect_filled(rect.expand(2.0), 6.0, BG.gamma_multiply(fade));
        }
        clickable && resp.clicked()
    }
}

/// Tile rectangles for `n` cameras: 1 fills the area, 2 sit side by side,
/// 3–4 form a 2×2 grid. The whole layout keeps 16:9 tiles together.
pub fn grid(area: Rect, n: usize) -> Vec<Rect> {
    match n {
        0 => vec![],
        1 => vec![area],
        2 => {
            let block = fit_aspect(area, 32.0 / 9.0);
            let w = block.width() / 2.0;
            (0..2).map(|i| Rect::from_min_size(block.min + vec2(i as f32 * w, 0.0), vec2(w, block.height()))).collect()
        }
        _ => {
            let block = fit_aspect(area, 16.0 / 9.0);
            let half = block.size() / 2.0;
            (0..n.min(4))
                .map(|i| Rect::from_min_size(block.min + vec2((i % 2) as f32 * half.x, (i / 2) as f32 * half.y), half))
                .collect()
        }
    }
}

fn fit_aspect(outer: Rect, aspect: f32) -> Rect {
    let (w, h) = (outer.width(), outer.height());
    let size = if w / h > aspect { vec2(h * aspect, h) } else { vec2(w, w / aspect) };
    Rect::from_center_size(outer.center(), size)
}

/// "−0:07", "−1:05".
pub fn format_behind(d: Duration) -> String {
    let s = d.as_secs();
    format!("−{}:{:02}", s / 60, s % 60)
}

fn status_bar(ui: &mut egui::Ui, v: &View, enlarged: bool, slow_rate: f64, settings_button: bool, out: &mut Vec<JuryAction>) {
    ui.horizontal(|ui| {
        ui.set_min_height(56.0);
        let live = v.mode == Mode::Live;
        let text = if live { tr("LIVE").to_owned() } else { trf("REPLAY  {}", &[&format_behind(v.behind.unwrap_or_default())]) };
        // Red and amber blend into each other when the mode changes.
        let t = ui.ctx().animate_bool_with_time(ui.scope_id().with("mode-color"), !live, FADE_TIME);
        let bg = LIVE_RED.lerp_to_gamma(REPLAY_AMBER, t);
        let fg = Color32::WHITE.lerp_to_gamma(Color32::BLACK, t);
        // The "on air" dot breathes slowly while live.
        let dot = live.then(|| {
            let time = ui.input(|i| i.time) as f32;
            ui.ctx().request_repaint_after(Duration::from_millis(33));
            0.65 + 0.35 * (time * std::f32::consts::TAU / PULSE_PERIOD).cos()
        });
        pill(ui, &text, 34.0, fg, bg, dot);
        if v.mode != Mode::Live {
            ui.add_space(16.0);
            let state = match (v.mode, v.slow) {
                (Mode::Paused, _) => tr("Paused").to_owned(),
                (_, true) => trf("Playing in slow motion ({}×)", &[&num_short(slow_rate)]),
                _ => tr("Playing").to_owned(),
            };
            ui.label(egui::RichText::new(state).size(28.0).color(TEXT));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if settings_button {
                // Quiet on purpose: it's for the person setting up, not
                // for judging lifts.
                let b = egui::Button::new(egui::RichText::new(tr("Settings")).size(18.0).color(MUTED)).fill(PANEL).min_size(vec2(110.0, 40.0));
                if ui.add(b).clicked() {
                    out.push(JuryAction::OpenSettings);
                }
                ui.add_space(20.0);
            }
            let hint = if enlarged { tr("Click the camera or press Esc to see all cameras") } else { tr("Click a camera to enlarge it") };
            ui.label(egui::RichText::new(hint).size(20.0).color(MUTED));
        });
    });
}

/// A coloured label, optionally led by a dot (the "on air" mark) drawn at
/// the given opacity.
fn pill(ui: &mut egui::Ui, text: &str, size: f32, fg: Color32, bg: Color32, dot: Option<f32>) {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(size), fg);
    let dot_w = if dot.is_some() { size * 0.8 } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(32.0 + dot_w, 12.0), Sense::hover());
    ui.painter().rect_filled(rect, 10.0, bg);
    if let Some(a) = dot {
        ui.painter().circle_filled(pos2(rect.left() + 16.0 + size * 0.25, rect.center().y), size * 0.22, bg.lerp_to_gamma(fg, a));
    }
    ui.painter().galley(rect.min + vec2(16.0 + dot_w, 6.0), galley, fg);
}

/// Maps times (shared clock, µs) to x positions on the timeline track.
#[derive(Debug, Clone, Copy)]
pub struct TimeScale {
    pub left_us: i64,
    pub right_us: i64,
    pub x0: f32,
    pub x1: f32,
}

impl TimeScale {
    pub fn x_of(&self, pts: i64) -> f32 {
        let f = (pts - self.left_us) as f64 / (self.right_us - self.left_us).max(1) as f64;
        self.x0 + (self.x1 - self.x0) * f.clamp(0.0, 1.0) as f32
    }

    pub fn pts_of(&self, x: f32) -> i64 {
        let f = ((x - self.x0) / (self.x1 - self.x0).max(1.0)).clamp(0.0, 1.0) as f64;
        self.left_us + (f * (self.right_us - self.left_us) as f64) as i64
    }
}

/// Seconds between timeline labels, so there are at most about 7.
pub fn label_step(window: Duration) -> u64 {
    let w = window.as_secs().max(1);
    [5, 10, 15, 30, 60, 120, 300, 600].into_iter().find(|s| w / s <= 6).unwrap_or(600)
}

/// Timeline over the whole buffer window, "now" on the right. Click or drag
/// anywhere on it to pick a moment.
fn timeline(ui: &mut egui::Ui, v: &View, window: Duration, out: &mut Vec<JuryAction>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    let track = Rect::from_min_max(pos2(rect.left() + 8.0, rect.top() + 10.0), pos2(rect.right() - 8.0, rect.top() + 34.0));
    let ts = TimeScale { left_us: v.now - window.as_micros() as i64, right_us: v.now, x0: track.left(), x1: track.right() };
    painter.rect_filled(track, 6.0, PANEL);
    if let (Some(o), Some(n)) = (v.bounds.oldest, v.bounds.newest) {
        let rec = Rect::from_x_y_ranges(ts.x_of(o)..=ts.x_of(n), track.y_range());
        painter.rect_filled(rec, 6.0, Color32::from_gray(70));
    }
    // Labels: −1:00 … now.
    let step = label_step(window);
    let mut s = 0;
    while s <= window.as_secs() {
        let x = ts.x_of(v.now - s as i64 * 1_000_000);
        let text = if s == 0 { tr("now").to_owned() } else { format_behind(Duration::from_secs(s)) };
        let align = if s == 0 { Align2::RIGHT_TOP } else if s + step > window.as_secs() { Align2::LEFT_TOP } else { Align2::CENTER_TOP };
        painter.line_segment([pos2(x, track.bottom()), pos2(x, track.bottom() + 5.0)], Stroke::new(1.0, MUTED));
        painter.text(pos2(x, track.bottom() + 7.0), align, text, FontId::proportional(16.0), MUTED);
        s += step;
    }
    if let Some(hover) = resp.hover_pos() {
        painter.line_segment([pos2(hover.x, track.top()), pos2(hover.x, track.bottom())], Stroke::new(2.0, Color32::from_white_alpha(90)));
    }
    let (x, color) = match v.position {
        Some(p) => (ts.x_of(p), REPLAY_AMBER),
        None => (track.right(), LIVE_RED),
    };
    let handle = Rect::from_center_size(pos2(x, track.center().y), vec2(10.0, track.height() + 16.0));
    painter.rect_filled(handle, 4.0, color);
    painter.rect_stroke(handle, 4.0, Stroke::new(2.0, BG), StrokeKind::Outside);

    if (resp.clicked() || resp.dragged())
        && let Some(p) = resp.interact_pointer_pos()
    {
        out.push(JuryAction::Engine(Action::Seek(ts.pts_of(p.x))));
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Live,
    Back,
    Play,
    Pause,
    Slow,
}

fn buttons(ui: &mut egui::Ui, v: &View, back_step: Duration, slow_rate: f64, keymap: &KeyMap, out: &mut Vec<JuryAction>) {
    let live = v.mode == Mode::Live;
    let playing = v.mode == Mode::Playing;
    let back = trf("Back {} s", &[&num_short(back_step.as_secs_f64())]);
    let slow = trf("Slow motion {}×", &[&num_short(slow_rate)]);
    let specs: [(Command, Icon, &str, Color32, bool); 4] = [
        // (command, icon, label, accent, highlighted)
        (Command::Live, Icon::Live, tr("Live"), LIVE_RED, live),
        (Command::Back, Icon::Back, &back, TEXT, false),
        (
            Command::PlayPause,
            if live || playing { Icon::Pause } else { Icon::Play },
            if live || playing { tr("Pause") } else { tr("Play") },
            TEXT,
            false,
        ),
        (Command::Slow, Icon::Slow, &slow, REPLAY_AMBER, v.slow),
    ];
    let gap = 12.0;
    let w = (ui.available_width() - gap * 3.0) / 4.0;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (n, (command, icon, label, accent, on)) in specs.into_iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 84.0), Sense::click());
            if resp.clicked() {
                out.push(command.action());
            }
            // Hover and the highlighted state (Live, Slow motion) fade in
            // and out instead of switching.
            let id = ui.scope_id().with(("button", n));
            let hover = ui.ctx().animate_bool_with_time(id.with("hover"), resp.hovered(), HOVER_TIME);
            let lit = ui.ctx().animate_bool_with_time(id.with("on"), on, FADE_TIME);
            let mut fill = BUTTON.lerp_to_gamma(BUTTON_HOVER, hover).lerp_to_gamma(accent, lit);
            if resp.is_pointer_button_down_on() {
                fill = fill.lerp_to_gamma(Color32::BLACK, 0.2);
            }
            let on_fg = if accent == REPLAY_AMBER { Color32::BLACK } else { Color32::WHITE };
            let fg = TEXT.lerp_to_gamma(on_fg, lit);
            let p = ui.painter();
            p.rect_filled(rect, CornerRadius::same(12), fill);
            // In replay the Live button carries a red outline: it's the way out.
            if matches!(icon, Icon::Live) && !live {
                p.rect_stroke(rect, 12.0, Stroke::new(3.0, LIVE_RED), StrokeKind::Inside);
            }
            let idle_icon = if matches!(icon, Icon::Live) { LIVE_RED } else { accent };
            let icon_color = idle_icon.lerp_to_gamma(on_fg, lit);
            let galley = p.layout_no_wrap(label.to_owned(), FontId::proportional(28.0), fg);
            let content_w = 36.0 + 14.0 + galley.size().x;
            let left = rect.center().x - content_w / 2.0;
            let cy = rect.top() + 32.0;
            paint_icon(p, icon, Rect::from_center_size(pos2(left + 18.0, cy), Vec2::splat(32.0)), icon_color);
            p.galley(pos2(left + 50.0, cy - galley.size().y / 2.0), galley, fg);
            keycap(p, keymap.label_for(command), pos2(rect.center().x, rect.bottom() - 18.0), fg);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
    });
}

fn keycap(p: &egui::Painter, key: &str, center: Pos2, color: Color32) {
    if key.is_empty() {
        return; // no key bound: the button works by mouse only
    }
    // The default font has no arrow glyphs: draw arrow keys as shapes.
    if key == "←" {
        let r = Rect::from_center_size(center, vec2(34.0, 22.0));
        p.rect_stroke(r, 5.0, Stroke::new(1.0, color.gamma_multiply(0.6)), StrokeKind::Inside);
        let (l, rt, y) = (r.left() + 9.0, r.right() - 9.0, r.center().y);
        p.line_segment([pos2(l, y), pos2(rt, y)], Stroke::new(2.0, color));
        p.line_segment([pos2(l, y), pos2(l + 6.0, y - 5.0)], Stroke::new(2.0, color));
        p.line_segment([pos2(l, y), pos2(l + 6.0, y + 5.0)], Stroke::new(2.0, color));
        return;
    }
    let galley = p.layout_no_wrap(key.to_owned(), FontId::proportional(16.0), color);
    let r = Rect::from_center_size(center, galley.size() + vec2(14.0, 4.0));
    p.rect_stroke(r, 5.0, Stroke::new(1.0, color.gamma_multiply(0.6)), StrokeKind::Inside);
    p.galley(r.min + vec2(7.0, 2.0), galley, color);
}

fn paint_icon(p: &egui::Painter, icon: Icon, r: Rect, color: Color32) {
    let c = r.center();
    let s = r.width() / 2.0;
    let tri = |pts: Vec<Pos2>| egui::Shape::convex_polygon(pts, color, Stroke::NONE);
    match icon {
        Icon::Live => {
            p.circle_filled(c, s * 0.55, color);
        }
        Icon::Play => {
            p.add(tri(vec![pos2(c.x - s * 0.5, c.y - s * 0.7), pos2(c.x + s * 0.7, c.y), pos2(c.x - s * 0.5, c.y + s * 0.7)]));
        }
        Icon::Pause => {
            for dx in [-0.35, 0.35] {
                p.rect_filled(Rect::from_center_size(pos2(c.x + dx * s, c.y), vec2(s * 0.4, s * 1.4)), 2.0, color);
            }
        }
        Icon::Back => {
            for dx in [-0.6, 0.15] {
                let x = c.x + dx * s;
                p.add(tri(vec![pos2(x, c.y), pos2(x + s * 0.6, c.y - s * 0.6), pos2(x + s * 0.6, c.y + s * 0.6)]));
            }
        }
        Icon::Slow => {
            // A play triangle with a "half" bar: slow playback.
            p.add(tri(vec![pos2(c.x - s * 0.7, c.y - s * 0.6), pos2(c.x + s * 0.3, c.y), pos2(c.x - s * 0.7, c.y + s * 0.6)]));
            p.rect_filled(Rect::from_center_size(pos2(c.x + s * 0.6, c.y), vec2(s * 0.25, s * 1.2)), 2.0, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn behind_format() {
        assert_eq!(format_behind(Duration::from_millis(7400)), "−0:07");
        assert_eq!(format_behind(Duration::from_secs(65)), "−1:05");
        assert_eq!(format_behind(Duration::ZERO), "−0:00");
    }

    #[test]
    fn time_scale_round_trips_and_clamps() {
        let ts = TimeScale { left_us: 1_000_000, right_us: 61_000_000, x0: 100.0, x1: 700.0 };
        assert_eq!(ts.x_of(31_000_000), 400.0);
        assert_eq!(ts.pts_of(400.0), 31_000_000);
        assert_eq!(ts.x_of(0), 100.0);
        assert_eq!(ts.pts_of(900.0), 61_000_000);
    }

    #[test]
    fn label_steps() {
        assert_eq!(label_step(Duration::from_secs(30)), 5);
        assert_eq!(label_step(Duration::from_secs(60)), 10);
        assert_eq!(label_step(Duration::from_secs(120)), 30);
        assert_eq!(label_step(Duration::from_secs(600)), 120);
    }

    #[test]
    fn grid_layouts() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0));
        assert_eq!(grid(area, 1), vec![area]);
        let two = grid(area, 2);
        assert_eq!(two.len(), 2);
        assert!((two[0].width() / two[0].height() - 16.0 / 9.0).abs() < 0.01);
        let four = grid(area, 4);
        assert_eq!(four[3], Rect::from_min_size(pos2(800.0, 450.0), vec2(800.0, 450.0)));
        assert_eq!(grid(area, 3).len(), 3);
    }
}
