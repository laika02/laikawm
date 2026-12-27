//! Touchpad swipes. Those bound to a change of workspace move it in along
//! with the fingers; all others act once, at the end. Vertical ones can report
//! how far they are, for other programs to show.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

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
/// How far fingers go for the whole of a vertical swipe.
const FULL: f64 = 350.0;
/// How much of that is enough when letting go at rest.
const ENOUGH: f64 = 0.35;
/// Units per millisecond that make it a flick, which needs no distance.
const FLICK: f64 = 0.3;
/// Milliseconds over which the speed is averaged, roughly.
const MEMORY: f64 = 30.0;
/// Fingers that have not moved for so long are at rest.
const REST: Duration = Duration::from_millis(60);
/// Workspaces are drawn where the fingers were so long ago: mostly between two
/// reports of the touchpad, which come at a pace of their own.
const BEHIND: f64 = 5.0;
/// Milliseconds: reports this far apart belong to one movement, where they are
/// missing it is continued for so long, and then taken back over so long.
const APART: f64 = 25.0;
const AHEAD: f64 = 8.0;
const FADE: f64 = 20.0;
/// Part of the way that fingers go back when that is what they mean to do.
/// They bounce back a little when they are lifted in a hurry.
const BACK: f64 = 0.15;
/// How many reports to keep. There are two or three for each frame.
const KEPT: usize = 8;

pub struct Swipe {
    fingers: u32,
    travelled: Point<f64, Logical>,
    /// How far they had gone sideways when they took hold of the workspaces.
    hold: f64,
    /// In units per millisecond.
    speed: Point<f64, Logical>,
    /// When the fingers last moved, by the touchpad's clock, which is ours.
    last: Duration,
    /// How far they had gone sideways at the last reports.
    reports: VecDeque<(Duration, f64)>,
    /// The largest part of the way they have been, up to 1.
    furthest: f64,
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

/// How far the fingers were at a time, by what the touchpad has reported.
/// Frames get two reports or three by chance; without this, even a steady
/// movement would be uneven.
fn resampled(reports: &VecDeque<(Duration, f64)>, at: Duration) -> f64 {
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    let Some(&(last, x)) = reports.back() else { return 0.0 };
    let Some(&(before, old)) = reports.iter().rev().nth(1) else { return x };
    if at >= last {
        let (gap, since) = (ms(last - before), ms(at - last));
        if !(1.0..=APART).contains(&gap) {
            return x;
        }
        let fade = (1.0 - (since - gap) / FADE).clamp(0.0, 1.0);
        return x + (x - old) / gap * since.min(AHEAD).min(gap / 2.0) * fade;
    }
    let mut later = (last, x);
    for &(time, x) in reports.iter().rev().skip(1) {
        if time <= at {
            let part = ms(at - time) / ms(later.0 - time);
            return x + (later.1 - x) * part;
        }
        later = (time, x);
    }
    later.1
}

impl Swipe {
    fn speed(&self, now: Duration) -> Point<f64, Logical> {
        if now.saturating_sub(self.last) > REST { Point::default() } else { self.speed }
    }

    fn event(&self, follow: &Follow, phase: &str, limit: Option<f64>) -> Value {
        json!({ "event": "swipe", "phase": phase, "fingers": self.fingers,
            "direction": follow.direction, "progress": follow.progress, "speed_limit": limit })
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
    /// When `offset` was last brought up to date.
    placed: Instant,
    /// How fast that changes as the fingers let go, in pixels per second.
    pub speed: f64,
    /// Whether the fingers go left for it.
    leftward: bool,
    command: Command,
    /// Windows of the workspace that comes, and of the one that goes.
    pub guests: Vec<WindowId>,
    leaving: Vec<WindowId>,
    /// Will have the focus.
    pub focus: Option<WindowId>,
}

impl Slide {
    /// Whether the fingers have gone back past where they took hold.
    fn is_turned(&self, x: f64, hold: f64) -> bool {
        if self.leftward { x > hold } else { x < hold }
    }

    /// Where the current workspace is when the fingers have gone `x`, having
    /// taken hold at `hold`. `distance` brings in the other one whole.
    fn place(&self, x: f64, hold: f64, distance: f64) -> i32 {
        let gone = if self.leftward { hold - x } else { x - hold };
        let way = (-self.from - self.held_at) as f64;
        self.held_at + ((gone / distance).clamp(0.0, 1.0) * way).round() as i32
    }
}

/// Whether to go through with it, by the part of the way done, the largest
/// part that it was, and the speed in that direction.
fn is_meant(done: f64, furthest: f64, speed: f64) -> bool {
    let returning = speed < -FLICK && done < furthest - BACK;
    if speed > FLICK { done > 0.05 } else { !returning && done > ENOUGH }
}

impl State {
    pub fn swipe_begin(&mut self, fingers: u32) {
        let last = self.clock.now().into();
        let (travelled, speed) = (Point::default(), Point::default());
        let (hold, reports) = (0.0, VecDeque::new());
        let (furthest, follow) = (0.0, None);
        let mut swipe = Swipe { fingers, travelled, hold, speed, last, reports, furthest, follow };
        let limit = self.settings.current.swipe_speed_limit;
        let asks = |(t, b): (&Trigger, &Bind)| {
            b.follow && matches!(t, Trigger::Swipe(n, _) if *n == fingers)
        };
        if self.settings.current.triggers.iter().any(asks) {
            let follow = Follow { direction: None, progress: 0.0, timer: None, unsent: false };
            self.send_events(vec![swipe.event(&follow, "begin", limit)]);
            swipe.follow = Some(follow);
        }
        self.swipe = Some(swipe);
    }

    /// The fingers have moved, at `time` on the monotonic clock.
    pub fn swipe_update(&mut self, delta: Point<f64, Logical>, time: Duration) {
        let Some(swipe) = &mut self.swipe else { return };
        swipe.travelled += delta;
        let elapsed = (time.saturating_sub(swipe.last).as_secs_f64() * 1000.0).max(1.0);
        // Older movement counts less the longer ago it was.
        let old = (-elapsed / MEMORY).exp();
        swipe.speed = swipe.speed.upscale(old) + delta.upscale((1.0 - old) / elapsed);
        swipe.last = time;
        if swipe.reports.len() == KEPT {
            swipe.reports.pop_front();
        }
        swipe.reports.push_back((time, swipe.travelled.x));
        let (hold, Point { x, y, .. }) = (swipe.hold, swipe.travelled);
        if self.slide.is_none() && self.follow_swipe() {
            return;
        }
        if self.slide.is_none() && (x.abs() < DECIDED || x.abs() < y.abs()) {
            return;
        }
        let distance = self.settings.current.workspace_distance;
        let turned = self.slide.as_ref().is_some_and(|s| s.is_turned(x, hold));
        if self.slide.is_none() {
            self.turn_slide();
        } else if !turned && let Some(swipe) = &mut self.swipe {
            swipe.furthest = swipe.furthest.max((x.abs() / distance).min(1.0));
        }
        if turned && let Some(swipe) = &mut self.swipe {
            swipe.furthest = 0.0;
        }
        self.turn_if_back();
        if self.slide.is_some() {
            self.queue_redraw();
        }
    }

    /// Once the workspaces are back where they were taken hold of, and the
    /// fingers beyond, it is about the other neighbour.
    fn turn_if_back(&mut self) {
        let Some((swipe, slide)) = self.swipe.as_ref().zip(self.slide.as_ref()) else { return };
        if slide.offset == slide.held_at && slide.is_turned(swipe.travelled.x, swipe.hold) {
            self.turn_slide();
        }
    }

    fn turn_slide(&mut self) {
        let Some(swipe) = &self.swipe else { return };
        let (fingers, hold, x) = (swipe.fingers, swipe.hold, swipe.travelled.x);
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
        self.move_slide(None);
    }

    /// Puts the workspaces where the fingers are. Runs before drawing.
    pub fn track_slide(&mut self) {
        let Some((swipe, slide)) = self.swipe.as_ref().zip(self.slide.as_ref()) else { return };
        let now = Duration::from(self.clock.now());
        let at = now.saturating_sub(Duration::from_secs_f64(BEHIND / 1e3));
        let x = resampled(&swipe.reports, at);
        let settings = &self.settings.current;
        let mut offset = slide.place(x, swipe.hold, settings.workspace_distance);
        if let Some(limit) = settings.swipe_speed_limit {
            // After a pause, not all that could have been done meanwhile.
            let time = slide.placed.elapsed().min(REST).as_secs_f64();
            let most = ((limit * slide.from.abs() as f64 * time) as i32).max(1);
            offset = offset.clamp(slide.offset - most, slide.offset + most);
        }
        if offset != slide.offset {
            self.move_slide(Some(offset));
        }
        if let Some(slide) = &mut self.slide {
            slide.placed = Instant::now();
        }
        self.turn_if_back();
    }

    /// Whether the workspaces are yet to arrive where the fingers are.
    pub fn slide_lags(&self) -> bool {
        let Some((swipe, slide)) = self.swipe.as_ref().zip(self.slide.as_ref()) else {
            return false;
        };
        let distance = self.settings.current.workspace_distance;
        slide.place(swipe.travelled.x, swipe.hold, distance) != slide.offset
    }

    /// Moves both workspaces, or puts them where they were taken hold of.
    fn move_slide(&mut self, offset: Option<i32>) {
        let Some(slide) = &mut self.slide else { return };
        slide.offset = offset.unwrap_or(slide.held_at);
        let (output, offset, moved) = (slide.output, slide.offset, slide.offset - slide.held_at);
        for id in &slide.leaving {
            self.windows.entry(*id).and_modify(|m| m.shift = offset);
        }
        for id in &slide.guests {
            self.windows.entry(*id).and_modify(|m| m.shift = offset + slide.from);
        }
        self.move_held(output, moved);
    }

    /// The touchpad gives up a swipe when the fingers are not lifted together.
    /// With most of the way done, there is no doubt what it was.
    pub fn swipe_given_up(&mut self) {
        let distance = self.settings.current.workspace_distance;
        let done = |s: &Swipe| s.travelled.x.abs() / distance > 0.5;
        let certain = self.slide.is_some() && self.swipe.as_ref().is_some_and(done);
        self.swipe_end(!certain);
    }

    pub fn swipe_end(&mut self, cancelled: bool) {
        let Some(mut swipe) = self.swipe.take() else { return };
        let distance = self.settings.current.workspace_distance;
        if let Some(follow) = swipe.follow.take()
            && self.end_follow(&swipe, follow, cancelled)
        {
            return;
        }
        let Point { x, y, .. } = swipe.travelled;
        if let Some(slide) = &mut self.slide {
            let speed = swipe.speed(self.clock.now().into()).x;
            let speed = if slide.leftward { -speed } else { speed };
            // Less than nothing if they went the other way just now.
            let done = if slide.leftward { -x } else { x } / distance;
            slide.speed = speed * 1000.0 / distance * (-slide.from - slide.held_at) as f64;
            if !cancelled && is_meant(done, swipe.furthest, speed) {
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
        let turned = now.0 != follow.direction;
        swipe.furthest = if turned { now.1 } else { swipe.furthest.max(now.1) };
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
        let limit = self.settings.current.swipe_speed_limit;
        let event = swipe.follow.as_ref().map(|f| swipe.event(f, "update", limit));
        self.send_events(event.into_iter().collect());
        true
    }

    /// Whether that was all there is to do for this swipe.
    fn end_follow(&mut self, swipe: &Swipe, follow: Follow, cancelled: bool) -> bool {
        if let Some(timer) = follow.timer {
            self.loop_handle.remove(timer);
        }
        let speed = swipe.speed(self.clock.now().into()).y;
        let speed = if follow.direction == Some(Direction::Up) { -speed } else { speed };
        let meant = !cancelled && is_meant(follow.progress, swipe.furthest, speed);
        let followed = follow.direction.filter(|_| meant);
        let limit = self.settings.current.swipe_speed_limit;
        let mut event = swipe.event(&follow, if cancelled { "cancel" } else { "end" }, limit);
        event["meant"] = followed.is_some().into();
        event["speed"] = (speed * 1000.0 / FULL).into();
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
            placed: Instant::now(),
            speed: 0.0,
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
    use super::*;

    /// What is drawn of a movement with a report every `every` milliseconds
    /// until `stop`, by frames at 60 Hz.
    fn drawn(every: f64, stop: f64, x: impl Fn(f64) -> f64) -> Vec<f64> {
        let time = |ms: f64| Duration::from_secs_f64(1.0 + ms / 1e3);
        let mut reports = VecDeque::new();
        let mut next = 0.0;
        let mut out = Vec::new();
        for frame in 0..40 {
            let now = frame as f64 * 1000.0 / 60.0 + 3.0;
            while next <= now.min(stop) {
                if reports.len() == KEPT {
                    reports.pop_front();
                }
                reports.push_back((time(next), x(next)));
                next += every;
            }
            out.push(resampled(&reports, time(now - BEHIND)));
        }
        out
    }

    #[test]
    fn steady_fingers_move_workspaces_steadily() {
        for every in [6.9, 7.5, 8.0, 10.0, 11.0, 14.0] {
            let drawn = drawn(every, 400.0, |ms| ms * 0.5);
            let steps: Vec<_> = drawn[3..22].windows(2).map(|w| w[1] - w[0]).collect();
            let even = steps.iter().all(|s| (s - 0.5 * 1000.0 / 60.0).abs() < 1.0);
            assert!(even, "every {every} ms: {steps:?}");
            // It comes to rest exactly where the fingers did.
            let end = (400.0 / every).floor() * every * 0.5;
            assert!((drawn[39] - end).abs() < 1e-9, "{} {end}", drawn[39]);
            let most = drawn.iter().fold(0.0, |a: f64, b| a.max(*b));
            assert!(most < end + 0.5 * AHEAD, "{most} {end}");
        }
        assert_eq!(resampled(&VecDeque::new(), REST), 0.0);
        let single = VecDeque::from([(REST, 7.0)]);
        assert_eq!((resampled(&single, REST * 2), resampled(&single, REST / 2)), (7.0, 7.0));
        // After a pause, the last movement says nothing of the next.
        let pause = VecDeque::from([(REST, 0.0), (REST * 2, 7.0)]);
        assert_eq!(resampled(&pause, REST * 2 + REST / 20), 7.0);
        // Two at once, as when they had to wait.
        let twice = VecDeque::from([(REST, 0.0), (REST, 7.0)]);
        assert_eq!((resampled(&twice, REST), resampled(&twice, REST / 2)), (7.0, 0.0));
    }

    #[test]
    fn swipes_need_distance_or_speed() {
        assert!(is_meant(0.5, 0.5, 0.0) && !is_meant(0.2, 0.2, 0.0));
        assert!(is_meant(0.1, 0.1, 1.0), "a flick");
        assert!(!is_meant(0.01, 0.01, 1.0), "a twitch");
        assert!(!is_meant(0.8, 1.0, -1.0), "thrown back");
        assert!(is_meant(0.95, 1.0, -1.0), "bounced back when lifted");
        assert!(is_meant(0.5, 1.0, 0.0), "pulled back, but not far enough");
    }
}
