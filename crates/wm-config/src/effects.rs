//! Settings for how things look and move, and for reacting to events.

use std::time::Duration;

use regex::Regex;

/// Easing: a cubic Bézier curve from (0, 0) to (1, 1), given by the two
/// control points between them, as in CSS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Curve(pub [f64; 4]);

impl Curve {
    pub const LINEAR: Self = Self([0.0, 0.0, 1.0, 1.0]);

    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "linear" => Self::LINEAR,
            "ease" => Self([0.25, 0.1, 0.25, 1.0]),
            "ease-in" => Self([0.42, 0.0, 1.0, 1.0]),
            "ease-out" => Self([0.0, 0.0, 0.58, 1.0]),
            "ease-in-out" => Self([0.42, 0.0, 0.58, 1.0]),
            _ => return None,
        })
    }

    /// Progress at a point in time, both from 0 to 1. Curves may overshoot.
    pub fn at(self, time: f64) -> f64 {
        if time <= 0.0 || time >= 1.0 {
            return time.clamp(0.0, 1.0);
        }
        let Self([x1, y1, x2, y2]) = self;
        let along = |a: f64, b: f64, s: f64| {
            let r = 1.0 - s;
            3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
        };
        // x never decreases, as x1 and x2 are from 0 to 1.
        let (mut low, mut high) = (0.0, 1.0);
        for _ in 0..30 {
            let middle = (low + high) / 2.0;
            if along(x1, x2, middle) < time {
                low = middle;
            } else {
                high = middle;
            }
        }
        along(y1, y2, (low + high) / 2.0)
    }
}

/// How long something moves, and how. Without a duration it jumps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animation {
    pub duration: Duration,
    pub curve: Curve,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animations {
    pub enabled: bool,
    pub window_open: Animation,
    pub window_close: Animation,
    /// Being moved, or resized by what happens to other windows.
    pub window_move: Animation,
    /// By keys or commands. Dragging is never animated.
    pub window_resize: Animation,
    pub workspace_switch: Animation,
}

/// Blur of what is behind translucent windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blur {
    pub enabled: bool,
    /// Only the wallpaper, as if there were no windows in between.
    pub xray: bool,
    /// How far samples lie apart.
    pub radius: f64,
    /// Each one doubles the reach.
    pub passes: i32,
    pub brightness: f64,
    pub contrast: f64,
    pub saturation: f64,
}

/// Appearance of bars, launchers and the like, by their namespace.
#[derive(Debug, Clone)]
pub(crate) struct LayerRule {
    pub matches: Vec<Regex>,
    pub blur: Option<bool>,
    pub corner_radius: Option<i32>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LayerLook {
    /// Whether to blur what is behind them.
    pub blur: bool,
    /// The blur's, to fit corners they draw themselves.
    pub corner_radius: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NightLight {
    /// Kelvin; 6500 changes nothing, less is warmer.
    pub temperature: i32,
    /// When it comes on and goes off by itself, in minutes after midnight.
    pub schedule: Option<(u32, u32)>,
}

impl NightLight {
    /// Whether the schedule wants it on at this minute of the day.
    pub fn is_due(&self, minute: u32) -> bool {
        self.schedule.is_some_and(|(from, to)| {
            if from <= to { (from..to).contains(&minute) } else { minute >= from || minute < to }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NightMode {
    On,
    Off,
    /// By the schedule.
    Auto,
    Toggle,
}

/// Programs to run when something happens.
#[derive(Debug, Clone)]
pub struct Hook {
    pub event: String,
    pub(crate) app_id: Option<Regex>,
    pub commands: Vec<Vec<String>>,
}

impl Hook {
    pub const EVENTS: &[&str] = &[
        "window-opened",
        "window-closed",
        "window-focused",
        "workspace-switched",
        "output-connected",
        "output-disconnected",
        "mode-changed",
        "config-changed",
        "locked",
        "unlocked",
    ];

    /// `app_id` is that of the window concerned, if there is one.
    pub fn matches(&self, event: &str, app_id: Option<&str>) -> bool {
        self.event == event
            && self.app_id.as_ref().is_none_or(|p| app_id.is_some_and(|id| p.is_match(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves() {
        for name in ["linear", "ease", "ease-in", "ease-out", "ease-in-out"] {
            let curve = Curve::named(name).unwrap();
            assert_eq!((curve.at(-1.0), curve.at(0.0), curve.at(1.0)), (0.0, 0.0, 1.0));
            let steps: Vec<_> = (0..=20).map(|i| curve.at(i as f64 / 20.0)).collect();
            assert!(steps.is_sorted(), "{name}: {steps:?}");
        }
        assert!((Curve::LINEAR.at(0.3) - 0.3).abs() < 1e-6);
        // As in browsers.
        assert!((Curve::named("ease").unwrap().at(0.5) - 0.8024).abs() < 1e-3);
        assert!(Curve::named("ease-out").unwrap().at(0.3) > 0.4);
    }

    #[test]
    fn schedules_may_span_midnight() {
        let night = |from, to| NightLight { temperature: 4000, schedule: Some((from, to)) };
        let over = night(20 * 60, 7 * 60);
        assert!(over.is_due(20 * 60) && over.is_due(0) && over.is_due(7 * 60 - 1));
        assert!(!over.is_due(7 * 60) && !over.is_due(12 * 60));
        let within = night(60, 120);
        assert!(within.is_due(60) && !within.is_due(120) && !within.is_due(0));
        assert!(!NightLight { temperature: 4000, schedule: None }.is_due(0));
    }
}
