//! Jog: turning a wheel steps through the footage frame by frame, like the
//! jog wheel on a video deck. The mouse wheel and trackpad drive it today; a
//! hardware jog wheel can feed the same [`Jog`] later (one detent = one
//! frame), so it behaves exactly like the mouse wheel.

use eframe::egui::{Event, MouseWheelSource, MouseWheelUnit};

/// Trackpad scrolling (points) per frame.
pub const POINTS_PER_FRAME: f32 = 24.0;
/// Frames per "page" (a rare wheel unit; some mice in page mode send it).
const FRAMES_PER_PAGE: f32 = 10.0;

/// How far a wheel turned, in its own unit. Positive = forward in time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Turn {
    /// Notches of a wheel that clicks (mouse wheel, jog wheel).
    Detents(f32),
    /// Smooth scrolling (trackpad, free-spinning wheels).
    Points(f32),
}

/// Collects turns and hands out whole frame steps; the rest of a turn waits
/// for the next one, so slow trackpad scrolling still steps.
#[derive(Debug, Default)]
pub struct Jog {
    frames: f32,
}

impl Jog {
    /// Frames to step for this turn (negative = back in time).
    pub fn turn(&mut self, t: Turn) -> i64 {
        let f = match t {
            Turn::Detents(d) => d,
            Turn::Points(p) => p / POINTS_PER_FRAME,
        };
        // Turning the other way starts afresh, without a leftover first.
        if f * self.frames < 0.0 {
            self.frames = 0.0;
        }
        self.frames += f;
        let whole = self.frames.trunc();
        self.frames -= whole;
        whole as i64
    }
}

/// The wheel turns in this frame's input. Wheel up (away from you) goes back
/// in time, like scrolling up a list goes back to earlier entries.
/// Ignored: the momentum macOS adds after the fingers leave the trackpad
/// (the footage should stop when the hand does), and scrolling with
/// Ctrl or Cmd held (zoom gestures).
pub fn wheel_turns(events: &[Event]) -> impl Iterator<Item = Turn> + '_ {
    events.iter().filter_map(|e| {
        let Event::MouseWheel { unit, delta, source, modifiers, .. } = e else { return None };
        if *source == MouseWheelSource::Momentum || modifiers.ctrl || modifiers.command || delta.y == 0.0 {
            return None;
        }
        // egui: positive y = content moves down = wheel turned up.
        let back = -delta.y;
        Some(match unit {
            MouseWheelUnit::Line => Turn::Detents(back),
            MouseWheelUnit::Page => Turn::Detents(back * FRAMES_PER_PAGE),
            MouseWheelUnit::Point => Turn::Points(back),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Modifiers, TouchPhase, vec2};

    fn wheel(unit: MouseWheelUnit, y: f32, source: MouseWheelSource) -> Event {
        Event::MouseWheel { unit, delta: vec2(0.0, y), phase: TouchPhase::Move, source, modifiers: Modifiers::NONE }
    }

    #[test]
    fn each_detent_is_one_frame() {
        let mut j = Jog::default();
        assert_eq!(j.turn(Turn::Detents(1.0)), 1);
        assert_eq!(j.turn(Turn::Detents(-1.0)), -1);
        assert_eq!(j.turn(Turn::Detents(3.0)), 3, "a fast spin steps several frames");
    }

    #[test]
    fn smooth_scrolling_adds_up_and_restarts_on_reversal() {
        let mut j = Jog::default();
        let steps: i64 = (0..10).map(|_| j.turn(Turn::Points(POINTS_PER_FRAME * 0.3))).sum();
        assert_eq!(steps, 3, "ten slow moves of 0.3 frames");
        // 0.9 frames forward pending; going back doesn't spend it first.
        assert_eq!(j.turn(Turn::Points(-POINTS_PER_FRAME * 1.2)), -1);
    }

    #[test]
    fn wheel_up_goes_back_and_momentum_is_ignored() {
        let events = [
            wheel(MouseWheelUnit::Line, 1.0, MouseWheelSource::Wheel),
            wheel(MouseWheelUnit::Point, -48.0, MouseWheelSource::Trackpad),
            wheel(MouseWheelUnit::Point, -48.0, MouseWheelSource::Momentum),
            wheel(MouseWheelUnit::Page, 1.0, MouseWheelSource::Unknown),
        ];
        let turns: Vec<Turn> = wheel_turns(&events).collect();
        assert_eq!(turns, [Turn::Detents(-1.0), Turn::Points(48.0), Turn::Detents(-10.0)]);
        let zoom = Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, 1.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::COMMAND,
        };
        assert_eq!(wheel_turns(&[zoom]).count(), 0);
    }
}
