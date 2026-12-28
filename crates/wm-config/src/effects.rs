//! Settings for how things look and move, and for reacting to events.

use std::path::PathBuf;
use std::time::Duration;

use regex::Regex;

/// How something gets from its beginning, 0, to its end, 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    /// A cubic Bézier curve from (0, 0) to (1, 1), given by the two control
    /// points between them, as in CSS.
    Bezier([f64; 4]),
    Spring(Spring),
}

/// Pulls towards its end, however fast something already is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    /// 1 arrives without going too far, less swings.
    pub damping: f64,
    /// More is faster.
    pub stiffness: f64,
    /// At the start, in whole ways per second.
    pub velocity: f64,
    /// Never faster than this, in the same unit. Infinite if there is no limit.
    pub limit: f64,
}

impl Spring {
    /// Close enough to the end: a pixel on a wide screen.
    const NEAR: f64 = 0.0005;
    /// Seconds between two looks at it.
    const STEP: f64 = 0.002;

    /// Radians per second, if nothing damped it.
    fn frequency(self) -> f64 {
        self.stiffness.sqrt()
    }

    /// Where it is and how fast some time after it was somewhere at some speed.
    fn step(self, seconds: f64) -> impl Fn((f64, f64)) -> (f64, f64) {
        // One formula will do: exactly 1 would divide by zero.
        let damping = self.damping.min(0.9999);
        let decay = damping * self.frequency();
        let swing = self.frequency() * (1.0 - damping * damping).sqrt();
        let (sin, cos) = (swing * seconds).sin_cos();
        let rest = (-decay * seconds).exp();
        let limit = self.limit;
        let most = if limit.is_finite() { limit * seconds.max(0.0) } else { limit };
        move |(at, speed)| {
            let a = at - 1.0;
            let b = (speed + decay * a) / swing;
            let moved = rest * (a * cos + b * sin) - a;
            let speed = rest * ((b * swing - decay * a) * cos - (a * swing + decay * b) * sin);
            (at + moved.clamp(-most, most), speed.clamp(-limit, limit))
        }
    }

    fn start(self) -> (f64, f64) {
        (0.0, self.velocity.clamp(-self.limit, self.limit))
    }

    fn at(self, seconds: f64) -> f64 {
        if self.limit.is_infinite() {
            return self.step(seconds)(self.start()).0;
        }
        // There is no formula for one that is held back.
        let steps = (seconds / Self::STEP) as u32;
        let step = self.step(Self::STEP);
        let now = (0..steps).fold(self.start(), |now, _| step(now));
        self.step(seconds - steps as f64 * Self::STEP)(now).0
    }

    /// Until it stays near its end.
    fn duration(self) -> Duration {
        let step = self.step(Self::STEP);
        let (mut now, mut last) = (self.start(), 0);
        for i in 0..(8.0 / Self::STEP) as u32 {
            if (now.0 - 1.0).abs() > Self::NEAR {
                last = i;
            }
            now = step(now);
        }
        Duration::from_secs_f64((last + 2) as f64 * Self::STEP)
    }
}

impl Curve {
    pub const LINEAR: Self = Self::Bezier([0.0, 0.0, 1.0, 1.0]);
    /// Quick at first, then slowing down.
    pub const SWIFT: Self = Self::Bezier([0.2, 0.8, 0.2, 1.0]);

    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "linear" => Self::LINEAR,
            "ease" => Self::Bezier([0.25, 0.1, 0.25, 1.0]),
            "ease-in" => Self::Bezier([0.42, 0.0, 1.0, 1.0]),
            "ease-out" => Self::Bezier([0.0, 0.0, 0.58, 1.0]),
            "ease-in-out" => Self::Bezier([0.42, 0.0, 0.58, 1.0]),
            _ => return None,
        })
    }

    /// The height of a Bézier curve at a time from 0 to 1.
    fn bezier([x1, y1, x2, y2]: [f64; 4], time: f64) -> f64 {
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

impl Animation {
    pub fn spring(damping: f64, stiffness: f64) -> Self {
        Self::sprung(Spring { damping, stiffness, velocity: 0.0, limit: f64::INFINITY })
    }

    fn sprung(spring: Spring) -> Self {
        Self { duration: spring.duration(), curve: Curve::Spring(spring) }
    }

    /// The same for something that is already moving, by so many whole ways
    /// per second. Only springs can take that up, and not without limit: with
    /// little of the way left, any speed is a lot, and it would shoot past.
    /// `limit` is the most it may do from there on.
    pub fn moving(self, velocity: f64, limit: Option<f64>) -> Self {
        let Curve::Spring(spring) = self.curve else { return self };
        if self.duration.is_zero() || !velocity.is_finite() {
            return self;
        }
        let most = spring.frequency();
        let velocity = velocity.clamp(-0.5 * most, 1.2 * most);
        let limit = limit.filter(|l| *l > 0.0).unwrap_or(f64::INFINITY);
        Self::sprung(Spring { velocity, limit, ..spring })
    }

    /// Progress after some time, from 0 to 1. It may overshoot on the way.
    pub fn at(&self, elapsed: Duration) -> f64 {
        if elapsed >= self.duration {
            return 1.0;
        }
        match self.curve {
            Curve::Bezier(points) => {
                Curve::bezier(points, elapsed.as_secs_f64() / self.duration.as_secs_f64())
            }
            Curve::Spring(spring) => spring.at(elapsed.as_secs_f64()),
        }
    }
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

/// What windows are made of where they are translucent: a shader that draws
/// the blurred background, instead of just showing it.
#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    pub name: String,
    /// Only the built-in ones can do without.
    pub file: Option<PathBuf>,
    /// How often one that moves by itself does so. With 0 it keeps still.
    pub fps: f64,
    /// Constants of the shader to set to something else.
    pub values: Vec<(String, f64)>,
}

impl Material {
    pub const BUILT_IN: [&str; 2] = ["frosted", "glass"];
    /// In a rule: just the blur.
    pub const NONE: &str = "none";

    pub(crate) fn new(name: &str) -> Self {
        Self { name: name.into(), file: None, fps: 30.0, values: Vec::new() }
    }
}

/// Appearance of bars, launchers and the like, by their namespace.
#[derive(Debug, Clone)]
pub(crate) struct LayerRule {
    pub matches: Vec<Regex>,
    pub blur: Option<bool>,
    pub material: Option<String>,
    pub corner_radius: Option<i32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LayerLook {
    /// Whether to blur what is behind them.
    pub blur: bool,
    pub material: Option<String>,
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

/// A fragment shader over everything an output shows.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenShader {
    pub enabled: bool,
    /// The built-in one if there is none.
    pub file: Option<PathBuf>,
    /// How often one that moves by itself does so. With 0 it keeps still.
    pub fps: f64,
    /// Leave the pointer on its hardware plane, out of the shader.
    pub pointer_plane: bool,
    /// Constants of the shader to set to something else.
    pub values: Vec<(String, f64)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Switch {
    On,
    Off,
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

    /// Progress of a named curve after so many of 100 milliseconds.
    fn after(name: &str, ms: u64) -> f64 {
        let curve = Curve::named(name).unwrap();
        Animation { duration: Duration::from_millis(100), curve }.at(Duration::from_millis(ms))
    }

    #[test]
    fn curves() {
        for name in ["linear", "ease", "ease-in", "ease-out", "ease-in-out"] {
            let steps: Vec<_> = (0..=20).map(|i| after(name, i * 5)).collect();
            assert!(steps[0].abs() < 1e-6 && steps[20] == 1.0);
            assert!(steps.is_sorted(), "{name}: {steps:?}");
        }
        assert!((after("linear", 30) - 0.3).abs() < 1e-6);
        // As in browsers.
        assert!((after("ease", 50) - 0.8024).abs() < 1e-3);
        assert!(after("ease-out", 30) > 0.4);
    }

    /// Progress each millisecond.
    fn course(animation: Animation) -> Vec<f64> {
        (0..=animation.duration.as_millis() as u64)
            .map(|ms| animation.at(Duration::from_millis(ms)))
            .collect()
    }

    fn furthest(animation: Animation) -> f64 {
        course(animation).into_iter().fold(0.0, f64::max)
    }

    #[test]
    fn springs_start_at_the_speed_given_and_come_to_rest() {
        for damping in [0.2, 0.5, 0.8, 1.0] {
            for stiffness in [50.0, 800.0, 5000.0] {
                let still = Animation::spring(damping, stiffness);
                let most = 1.2 * f64::sqrt(stiffness);
                for velocity in [0.0, 5.0, -3.0, 1e9] {
                    let moving = still.moving(velocity, None);
                    let steps = course(moving);
                    let (first, last) = (steps[0], steps[steps.len() - 1]);
                    assert!(first.abs() < 1e-9 && last == 1.0);
                    // Nor does it jump at the end.
                    assert!((steps[steps.len() - 2] - 1.0).abs() < 0.01, "{moving:?}");
                    let start = moving.at(Duration::from_micros(10)) * 1e5;
                    let expected = velocity.clamp(-0.5 * f64::sqrt(stiffness), most);
                    let tolerance = 1e-5 * stiffness * 5.0 + 1e-3;
                    assert!((start - expected).abs() < tolerance, "{start} {expected}");
                }
                assert_eq!(still.moving(f64::NAN, None), still);
                assert_eq!(still.moving(0.0, None), still);
            }
        }
        // Just enough to feel: some 30 of 1920 pixels, and no more than an
        // eighth of what is left of the way at any speed.
        let usual = Animation::spring(0.8, 800.0);
        assert!((1.01..1.02).contains(&furthest(usual)), "{}", furthest(usual));
        assert!((250..400).contains(&usual.duration.as_millis()), "{:?}", usual.duration);
        let thrown = furthest(usual.moving(1e9, None));
        assert!(thrown < 1.125, "{thrown}");
        assert!(furthest(Animation::spring(1.0, 800.0)) <= 1.0);
        // Curves know no speed, and what is off stays off.
        let curve = Animation { duration: Duration::from_millis(9), curve: Curve::SWIFT };
        assert_eq!(curve.moving(5.0, Some(1.0)), curve);
        let off = Animation { duration: Duration::ZERO, ..usual };
        assert_eq!((off.moving(5.0, None), off.at(Duration::ZERO)), (off, 1.0));
    }

    #[test]
    fn limited_springs_keep_to_the_limit() {
        let usual = Animation::spring(0.8, 800.0);
        for velocity in [0.0, 1e9, -1e9] {
            for limit in [0.5, 5.0, 40.0] {
                let limited = usual.moving(velocity, Some(limit));
                let steps = course(limited);
                let fastest = steps.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f64::max);
                // The last one goes to the very end.
                assert!(fastest <= limit * 1e-3 + 6e-4, "{limit}: {fastest}");
                assert!(furthest(limited) < 1.125, "{limit} {velocity}");
                assert_eq!(steps[steps.len() - 1], 1.0);
            }
        }
        // One that is never reached changes nothing.
        let (free, limited) = (course(usual), course(usual.moving(0.0, Some(1e6))));
        assert!(free.iter().zip(&limited).all(|(a, b)| (a - b).abs() < 1e-6));
        let quick = |a: Animation| course(a).iter().position(|x| *x > 0.97).unwrap();
        assert!(quick(usual) < 150 && quick(usual.moving(1e9, Some(5.0))) > 190);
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
