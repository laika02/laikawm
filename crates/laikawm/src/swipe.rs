//! Touchpad swipes. Those bound to a change of workspace move it in along
//! with the fingers; all others act once, at the end. Vertical ones can report
//! how far they are, for other programs to show.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use smithay::{
    reexports::calloop::{
        RegistrationToken,
        timer::{TimeoutAction, Timer},
    },
    utils::{Logical, Point},
};
use wm_config::{Action, Bind, Trigger};
use wm_core::{Command, Direction, OutputId, Rect, WindowId};

use crate::state::State;

/// Swipes shorter than this, in the touchpad's units, are not meant.
const SHORTEST: f64 = 50.0;
/// Movement until it is clear which way a swipe goes.
const DECIDED: f64 = 10.0;
/// How far fingers go to pull in a whole workspace.
const FULL: f64 = 350.0;
/// How much of that is enough when letting go at rest.
const ENOUGH: f64 = 0.35;
/// Units per millisecond that make it a flick, which needs no distance.
const FLICK: f64 = 0.3;
/// Milliseconds over which the speed is averaged, roughly.
const MEMORY: f64 = 30.0;
/// Fingers that have not moved for so long are at rest.
const REST: Duration = Duration::from_millis(60);

pub struct Swipe {
    fingers: u32,
    travelled: Point<f64, Logical>,
    /// How far they had gone sideways when they took hold of the workspaces.
    hold: f64,
    /// In units per millisecond.
    speed: Point<f64, Logical>,
    last: Instant,
    follow: Option<Follow>,
}

/// What subscribers are told of a swipe, if a binding for as many fingers asks.
struct Follow {
    /// Once it goes up or down, and that way is to be followed.
    direction: Option<Direction>,
    /// From 0 to 1.
    progress: f64,
    /// Reports once per frame while there is something new.
    timer: Option<RegistrationToken>,
    unsent: bool,
}

impl Swipe {
    fn speed(&self) -> Point<f64, Logical> {
        if self.last.elapsed() > REST { Point::default() } else { self.speed }
    }

    fn event(&self, follow: &Follow, phase: &str) -> Value {
        json!({ "event": "swipe", "phase": phase, "fingers": self.fingers,
            "direction": follow.direction, "progress": follow.progress })
    }
}

/// A workspace on its way in under the fingers. The model does not know of
/// it until they let go.
pub struct Slide {
    pub output: OutputId,
    /// Where the workspace comes from: a screen's width to the right, or to
    /// the left if negative.
    pub from: i32,
    /// How far the current workspace is from its place, and was when the
    /// fingers took hold: the last switch may not have been over.
    pub offset: i32,
    held_at: i32,
    /// Whether the fingers go left for it.
    leftward: bool,
    command: Command,
    /// Windows of the workspace that comes, and of the one that goes.
    pub guests: Vec<WindowId>,
    leaving: Vec<WindowId>,
    /// Will have the focus.
    pub focus: Option<WindowId>,
}

/// Whether to go through with it, by the part of the way done and the speed
/// in that direction.
fn is_meant(done: f64, speed: f64) -> bool {
    if speed > FLICK { done > 0.05 } else { speed > -FLICK && done > ENOUGH }
}

impl State {
    pub fn swipe_begin(&mut self, fingers: u32) {
        let last = Instant::now();
        let (travelled, speed) = (Point::default(), Point::default());
        let mut swipe = Swipe { fingers, travelled, hold: 0.0, speed, last, follow: None };
        let asks = |(t, b): (&Trigger, &Bind)| {
            b.follow && matches!(t, Trigger::Swipe(n, _) if *n == fingers)
        };
        if self.settings.current.triggers.iter().any(asks) {
            let follow = Follow { direction: None, progress: 0.0, timer: None, unsent: false };
            self.send_events(vec![swipe.event(&follow, "begin")]);
            swipe.follow = Some(follow);
        }
        self.swipe = Some(swipe);
    }

    pub fn swipe_update(&mut self, delta: Point<f64, Logical>) {
        let Some(swipe) = &mut self.swipe else { return };
        swipe.travelled += delta;
        let now = Instant::now();
        let elapsed = (now - swipe.last).as_secs_f64() * 1000.0;
        // Older movement counts less the longer ago it was.
        let old = (-elapsed / MEMORY).exp();
        swipe.speed = swipe.speed.upscale(old) + delta.upscale((1.0 - old) / elapsed.max(1.0));
        swipe.last = now;
        let (fingers, hold, Point { x, y, .. }) = (swipe.fingers, swipe.hold, swipe.travelled);
        if self.slide.is_none() && self.follow_swipe() {
            return;
        }
        if self.slide.is_none() && (x.abs() < DECIDED || x.abs() < y.abs()) {
            return;
        }
        let turned = |s: &Slide| if s.leftward { x > hold } else { x < hold };
        if self.slide.as_ref().is_none_or(turned) {
            let leftward = if self.slide.is_some() { x < hold } else { x < 0.0 };
            let before = self.drop_slide();
            self.slide = self.slide_from(fingers, leftward, before.map(|(_, at)| at));
            if before.is_none() {
                self.swipe.iter_mut().for_each(|s| s.hold = x);
            }
            if let Some((output, at)) = before.filter(|_| self.slide.is_none()) {
                // Nothing is bound that way: everything returns to its place.
                self.release_strip(output, at);
                self.sync();
            }
        }
        let hold = self.swipe.as_ref().map_or(x, |s| s.hold);
        let Some(slide) = &mut self.slide else { return };
        let part = ((x - hold).abs() / FULL).min(1.0);
        let way = (-slide.from - slide.held_at) as f64;
        slide.offset = slide.held_at + (part * way).round() as i32;
        let (output, offset, moved) = (slide.output, slide.offset, slide.offset - slide.held_at);
        for id in &slide.leaving {
            self.windows.entry(*id).and_modify(|m| m.shift = offset);
        }
        for id in &slide.guests {
            self.windows.entry(*id).and_modify(|m| m.shift = offset + slide.from);
        }
        self.move_held(output, moved);
        self.queue_redraw();
    }

    pub fn swipe_end(&mut self, cancelled: bool) {
        let Some(mut swipe) = self.swipe.take() else { return };
        if let Some(follow) = swipe.follow.take()
            && self.end_follow(&swipe, follow, cancelled)
        {
            return;
        }
        let Point { x, y, .. } = swipe.travelled;
        if let Some(slide) = &self.slide {
            let speed = swipe.speed().x;
            let speed = if slide.leftward { -speed } else { speed };
            if !cancelled && is_meant(x.abs() / FULL, speed) {
                let command = slide.command.clone();
                self.run(Action::Command(command));
            }
            if self.slide.is_some() {
                // Nothing has come of it: everything returns to its place.
                self.sync();
            }
            return;
        }
        if cancelled || x.abs().max(y.abs()) < SHORTEST {
            return;
        }
        let direction = match (x.abs() > y.abs(), x > 0.0, y > 0.0) {
            (true, true, _) => Direction::Right,
            (true, false, _) => Direction::Left,
            (false, _, true) => Direction::Down,
            (false, _, false) => Direction::Up,
        };
        self.fire(Trigger::Swipe(swipe.fingers, direction));
    }

    /// Notes how far a vertical swipe is, if its binding asks for that.
    fn follow_swipe(&mut self) -> bool {
        let Some(swipe) = &mut self.swipe else { return false };
        let Some(follow) = &mut swipe.follow else { return false };
        let Point { x, y, .. } = swipe.travelled;
        let mut now = (follow.direction, 0.0);
        if y.abs() >= DECIDED && (now.0.is_some() || y.abs() > x.abs()) {
            let direction = if y > 0.0 { Direction::Down } else { Direction::Up };
            let trigger = Trigger::Swipe(swipe.fingers, direction);
            if self.settings.current.triggers.get(&trigger).is_some_and(|b| b.follow) {
                now = (Some(direction), ((y.abs() - DECIDED) / FULL).min(1.0));
            }
        }
        if now.0.is_none() {
            return false;
        }
        follow.unsent |= now != (follow.direction, follow.progress);
        (follow.direction, follow.progress) = now;
        if follow.timer.is_none() {
            let frame = self.frame_time();
            let timer = self.loop_handle.insert_source(Timer::immediate(), move |_, _, state| {
                if state.report_follow() {
                    return TimeoutAction::ToDuration(frame);
                }
                if let Some(follow) = state.swipe.as_mut().and_then(|s| s.follow.as_mut()) {
                    follow.timer = None;
                }
                TimeoutAction::Drop
            });
            if let Some(follow) = self.swipe.as_mut().and_then(|s| s.follow.as_mut()) {
                follow.timer = timer.ok();
            }
        }
        true
    }

    /// Whether there was something to report.
    fn report_follow(&mut self) -> bool {
        let Some(swipe) = &mut self.swipe else { return false };
        let Some(follow) = swipe.follow.as_mut().filter(|f| f.unsent) else { return false };
        follow.unsent = false;
        let event = swipe.follow.as_ref().map(|f| swipe.event(f, "update"));
        self.send_events(event.into_iter().collect());
        true
    }

    /// Whether that was all there is to do for this swipe.
    fn end_follow(&mut self, swipe: &Swipe, follow: Follow, cancelled: bool) -> bool {
        if let Some(timer) = follow.timer {
            self.loop_handle.remove(timer);
        }
        let speed = swipe.speed().y;
        let speed = if follow.direction == Some(Direction::Up) { -speed } else { speed };
        let followed = follow.direction.filter(|_| !cancelled && is_meant(follow.progress, speed));
        let mut event = swipe.event(&follow, if cancelled { "cancel" } else { "end" });
        event["meant"] = followed.is_some().into();
        // Before the action, so that whoever it starts knows already.
        self.send_events(vec![event]);
        if let Some(direction) = followed {
            self.fire(Trigger::Swipe(swipe.fingers, direction));
        }
        follow.direction.is_some()
    }

    /// Subscribers hear nothing while locked, so tell them before.
    pub fn cancel_follow(&mut self) {
        if self.swipe.as_ref().is_some_and(|s| s.follow.is_some()) {
            self.swipe_end(true);
        }
    }

    /// Between two refreshes of the focused output.
    fn frame_time(&self) -> Duration {
        let id = self.model.focused_output();
        let mode = self.screens.iter().find(|s| s.id == id).and_then(|s| s.output.current_mode());
        Duration::from_secs_f64(1000.0 / mode.map_or(60_000, |m| m.refresh.max(1000)) as f64)
    }

    /// Forgets the workspace under the fingers, which are back where they
    /// took hold. Returns the output and where that was.
    fn drop_slide(&mut self) -> Option<(OutputId, i32)> {
        let slide = self.slide.take()?;
        for id in slide.leaving.iter().chain(&slide.guests) {
            let shift = if slide.guests.contains(id) { slide.from } else { 0 };
            self.windows.entry(*id).and_modify(|m| m.shift = slide.held_at + shift);
        }
        if slide.held_at != 0 {
            self.leave_held(slide.output, &slide.guests, 0);
        }
        for id in &slide.guests {
            self.windows.entry(*id).and_modify(|m| m.shift = 0);
        }
        self.move_held(slide.output, 0);
        Some((slide.output, slide.held_at))
    }

    /// What this swipe would pull in, if it is bound to a change of workspace.
    /// `held_at` is where the current one is held, if it is already.
    fn slide_from(&mut self, fingers: u32, leftward: bool, held_at: Option<i32>) -> Option<Slide> {
        if !self.animates() || self.drag.is_some() {
            return None;
        }
        let direction = if leftward { Direction::Left } else { Direction::Right };
        let bind = self.settings.current.triggers.get(&Trigger::Swipe(fingers, direction))?;
        let [Action::Command(command)] = &bind.actions[..] else { return None };
        let command = command.clone();
        let output = self.model.focused_output();
        let mut trial = self.model.clone();
        trial.apply(&command).ok()?;
        let shown = |model: &wm_core::Model| {
            model.outputs().find(|o| o.id == output).map(|o| (o.workspace, o.rect.w))
        };
        let ((old, _), (new, width)) = (shown(&self.model)?, shown(&trial)?);
        if old == new {
            return None;
        }
        let on_output = |model: &wm_core::Model| {
            let mut all = model.placements();
            all.retain(|p| p.output_id == output);
            all
        };
        let (before, after) = (on_output(&self.model), on_output(&trial));
        // Sticky windows are on both and stay where they are.
        let leaving = before.iter().map(|p| p.window_id);
        let leaving: Vec<_> =
            leaving.filter(|id| !after.iter().any(|p| p.window_id == *id)).collect();
        let held_at = held_at.unwrap_or_else(|| self.strip_offset(output));
        self.hold_strip(output);
        for id in &leaving {
            self.windows.entry(*id).and_modify(|m| (m.motion, m.shift) = (None, held_at));
        }
        let mut guests = Vec::new();
        for place in &after {
            if self.stack.contains(&place.window_id) {
                continue;
            }
            let tabs = trial.tabs_of(place.window_id).map(|t| t.windows.clone());
            self.put(place, tabs.unwrap_or_default());
            guests.push(place.window_id);
        }
        // Later ones are on the right, as when a key switches. The next one is
        // there too when it is the first again.
        let from_right = match command {
            Command::NextWorkspace {} => true,
            Command::PreviousWorkspace {} => false,
            _ => new > old,
        };
        let from = if from_right { width } else { -width };
        // The live windows take the place of their pictures.
        let now = Instant::now();
        self.ghosts.retain(|g| {
            let place =
                after.iter().find(|p| guests.contains(&p.window_id) && p.window_id == g.window);
            !place.is_some_and(|p| {
                g.is_at(g.window, Rect { x: p.rect.x + held_at + from, ..p.rect }, now)
            })
        });
        let offset = held_at;
        Some(Slide {
            output,
            from,
            offset,
            held_at,
            leftward,
            command,
            guests,
            leaving,
            focus: trial.focused(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::is_meant;

    #[test]
    fn swipes_need_distance_or_speed() {
        assert!(is_meant(0.5, 0.0) && !is_meant(0.2, 0.0));
        assert!(is_meant(0.1, 1.0), "a flick");
        assert!(!is_meant(0.01, 1.0), "a twitch");
        assert!(!is_meant(0.8, -1.0), "thrown back");
    }
}
