//! Windows on the move. Animations only change what is drawn: the model,
//! clients and input already see where things end up.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use smithay::{
    backend::renderer::{
        element::{
            Element, Id, surface::WaylandSurfaceRenderElement, surface::WaylandSurfaceTexture,
        },
        gles::{GlesRenderer, GlesTexture},
        utils::CommitCounter,
    },
    utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};
use wm_config::{Animation, Color};
use wm_core::{OutputId, Placement, Rect, WindowId, WindowKind, WorkspaceId};

use crate::{
    effects::{Frame, Picture, Shaders},
    state::{MappedWindow, State},
};

/// The size, relative to its own, that a window opens from and closes to.
const SMALL: f64 = 0.92;

/// A window on its way to its place.
pub struct Motion {
    from: Rect,
    /// Opacity at the start; it always ends at 1.
    fade: f32,
    start: Instant,
    animation: Animation,
    /// While its size changes.
    old: Option<Old>,
}

/// The workspaces of an output, side by side, on their way after a switch.
pub struct Strip {
    /// How far the current workspace was from its place.
    from: i32,
    start: Instant,
    animation: Animation,
}

impl Strip {
    fn exact(&self, now: Instant) -> f64 {
        self.from as f64 * (1.0 - progress(self.start, &self.animation, now))
    }

    fn offset(&self, now: Instant) -> i32 {
        self.exact(now).round() as i32
    }

    /// In pixels per second.
    fn speed(&self, now: Instant) -> f64 {
        const SOON: Duration = Duration::from_millis(1);
        (self.exact(now + SOON) - self.exact(now)) / SOON.as_secs_f64()
    }
}

/// What a window showed before it changed size. Contents are not stretched
/// to fit a moving edge: they would jump as soon as the client adapts, which
/// happens somewhere along the way. The edge passes over them instead.
struct Old {
    pieces: Vec<Piece>,
    /// The client has drawn itself at its new size. What it no longer
    /// covers, and only that, is still in `pieces`.
    adapted: bool,
}

/// How to draw the contents of a window right now.
pub struct Contents {
    pub stretch: Scale<f64>,
    /// Earlier contents, where the client has nothing to show any more.
    pub rest: Vec<Piece>,
}

/// One texture of a window as it was last drawn.
#[derive(Clone)]
pub struct Piece {
    pub id: Id,
    pub texture: GlesTexture,
    pub src: Rectangle<f64, Buffer>,
    /// Relative to the window's content.
    pub rect: Rectangle<i32, Physical>,
    pub transform: Transform,
}

/// What a window last looked like, for when its surface is gone.
#[derive(Clone, Default)]
pub struct Drawn {
    pub pieces: Vec<Piece>,
    pub client: Size<i32, Logical>,
    pub border: Color,
    pub dim: f32,
    /// Nothing showed through it.
    pub solid: bool,
}

/// The picture of a window that is closing or sliding away. Nothing can
/// interact with it.
pub struct Ghost {
    pub window: WindowId,
    pub output: OutputId,
    pub drawn: Drawn,
    /// Goes along with the workspaces, rather than fading.
    pub slides: bool,
    /// Fingers hold it, and have moved it this far.
    held: Option<i32>,
    from: Rect,
    to: Rect,
    fade: (f32, f32),
    start: Instant,
    animation: Animation,
    pub opacity: f32,
    pub border_width: i32,
    pub tab_bar: i32,
    pub kind: WindowKind,
    pub blur: bool,
    pub material: Option<String>,
    pub backdrop: Id,
    pub ring: Frame,
    pub shadow: Frame,
    pub shade: Frame,
}

fn progress(start: Instant, animation: &Animation, now: Instant) -> f64 {
    animation.at(now.saturating_duration_since(start))
}

fn is_over(start: Instant, animation: &Animation, now: Instant) -> bool {
    now.saturating_duration_since(start) >= animation.duration
}

fn between(a: Rect, b: Rect, at: f64) -> Rect {
    let mix = |a: i32, b: i32| (a as f64 + (b - a) as f64 * at).round() as i32;
    // Curves may overshoot, but not into nothing.
    Rect::new(mix(a.x, b.x), mix(a.y, b.y), mix(a.w, b.w).max(1), mix(a.h, b.h).max(1))
}

fn mix(a: f32, b: f32, at: f64) -> f32 {
    (a + (b - a) * at as f32).clamp(0.0, 1.0)
}

fn small(rect: Rect) -> Rect {
    let part = |length: i32| ((length as f64 * SMALL) as i32).max(1);
    Rect { w: part(rect.w), h: part(rect.h), ..rect }.centered_on(rect.center())
}

fn shifted(rect: Rect, dx: i32) -> Rect {
    Rect { x: rect.x + dx, ..rect }
}

impl Piece {
    pub fn new(
        element: &WaylandSurfaceRenderElement<GlesRenderer>,
        content: Point<i32, Physical>,
        scale: Scale<f64>,
    ) -> Option<Self> {
        let WaylandSurfaceTexture::Texture(texture) = element.texture() else {
            return None;
        };
        let mut rect = element.geometry(scale);
        rect.loc -= content;
        let (src, transform) = (element.src(), element.transform());
        Some(Self { id: Id::new(), texture: texture.clone(), src, rect, transform })
    }

    /// The part of it in an area, given relative to the window's content.
    fn within(&self, area: Rectangle<i32, Physical>) -> Option<Self> {
        let rect = self.rect.intersection(area).filter(|r| !r.is_empty())?;
        if self.transform != Transform::Normal {
            return None;
        }
        let (x, y) =
            (self.src.size.w / self.rect.size.w as f64, self.src.size.h / self.rect.size.h as f64);
        let offset = rect.loc - self.rect.loc;
        let src = Rectangle::new(
            self.src.loc + Point::from((offset.x as f64 * x, offset.y as f64 * y)),
            (rect.size.w as f64 * x, rect.size.h as f64 * y).into(),
        );
        Some(Self { id: Id::new(), src, rect, ..self.clone() })
    }

    /// Draws it stretched, inside a window that covers `window`.
    pub fn picture(
        &self,
        shaders: &Shaders,
        window: Rectangle<i32, Physical>,
        stretch: Scale<f64>,
        radius: f32,
        alpha: f32,
    ) -> Picture {
        let mut dst = self.rect.to_f64().upscale(stretch).to_i32_round();
        dst.loc += window.loc;
        Picture {
            id: self.id.clone(),
            commit: CommitCounter::default(),
            program: shaders.clone(),
            texture: self.texture.clone(),
            src: self.src,
            dst,
            transform: self.transform,
            window,
            radius,
            alpha,
            opaque: false,
        }
    }
}

impl MappedWindow {
    /// Where to draw the window now, and how opaque.
    pub fn visual(&self, now: Instant) -> (Rect, f32) {
        let to = shifted(self.rect, self.shift);
        let Some(m) = &self.motion else {
            return (to, 1.0);
        };
        let at = progress(m.start, &m.animation, now);
        (between(m.from, to, at), mix(m.fade, 1.0, at))
    }

    /// How to show its contents in `space`, the part of the moving window
    /// that is for the client.
    pub fn contents(&mut self, space: Size<i32, Logical>, scale: Scale<f64>) -> Contents {
        let content = self.content();
        let target = Size::<i32, Logical>::from((content.w, content.h));
        let mut out = Contents { stretch: Scale::from(1.0), rest: Vec::new() };
        let Some(motion) = &mut self.motion else {
            return out;
        };
        let Some(old) = &mut motion.old else {
            // It opens or slides, and is as large as it will be.
            let part = |to: i32, from: i32| to as f64 / from.max(1) as f64;
            out.stretch = (part(space.w, target.w), part(space.h, target.h)).into();
            return out;
        };
        if !old.adapted {
            let acked = self.window.toplevel().and_then(|t| t.with_committed_state(|s| s?.size));
            if acked != Some(target) {
                return out;
            }
            old.adapted = true;
            old.pieces = uncovered(&old.pieces, target.to_physical_precise_round(scale));
        }
        out.rest = old.pieces.clone();
        out
    }

    /// The picture to keep when it is about to go to `to`.
    fn old_for(&mut self, to: Rect) -> Option<Old> {
        let resized = (to.w, to.h) != (self.rect.w, self.rect.h);
        let previous = self.motion.take().and_then(|m| m.old);
        let kept = previous.filter(|o| !resized || !o.adapted);
        kept.or_else(|| resized.then(|| Old { pieces: self.drawn.pieces.clone(), adapted: false }))
    }
}

/// What is to the right of and below an area of this size.
fn uncovered(pieces: &[Piece], covered: Size<i32, Physical>) -> Vec<Piece> {
    const FAR: i32 = 1 << 20;
    let right = Rectangle::new((covered.w, 0).into(), (FAR, FAR).into());
    let below = Rectangle::new((0, covered.h).into(), (covered.w, FAR).into());
    pieces.iter().flat_map(|p| [p.within(right), p.within(below)]).flatten().collect()
}

impl Ghost {
    pub fn visual(&self, now: Instant) -> (Rect, f32) {
        if let Some(moved) = self.held {
            return (shifted(self.from, moved), self.fade.0);
        }
        let at = progress(self.start, &self.animation, now);
        (between(self.from, self.to, at), mix(self.fade.0, self.fade.1, at))
    }

    /// Whether it is this window arriving where `rect` is, rather than its
    /// picture on the far side: with two workspaces, one is on both.
    pub fn is_at(&self, window: WindowId, rect: Rect, now: Instant) -> bool {
        self.window == window
            && (!self.slides || (self.visual(now).0.x - rect.x).abs() < rect.w.max(100) / 2)
    }

    /// Stops where it is.
    fn hold(&mut self, now: Instant) {
        let (rect, fade) = self.visual(now);
        (self.from, self.fade, self.held) = (rect, (fade, fade), Some(0));
    }

    fn of(
        window: WindowId,
        mapped: &MappedWindow,
        now: Instant,
        animation: Animation,
        slide: Option<i32>,
    ) -> Option<Self> {
        if animation.duration.is_zero() || mapped.drawn.pieces.is_empty() {
            return None;
        }
        let (from, fade) = mapped.visual(now);
        let (to, end) = match slide {
            Some(dx) => (shifted(mapped.rect, dx), 1.0),
            None => (small(mapped.rect), 0.0),
        };
        Some(Self {
            window,
            output: mapped.output,
            drawn: mapped.drawn.clone(),
            slides: slide.is_some(),
            held: None,
            from,
            to,
            fade: (fade, end),
            start: now,
            animation,
            opacity: mapped.look.opacity,
            border_width: mapped.border_width,
            tab_bar: mapped.tab_bar,
            kind: mapped.kind,
            blur: mapped.look.blur,
            material: mapped.look.material.clone(),
            backdrop: Id::new(),
            ring: Frame::default(),
            shadow: Frame::default(),
            shade: Frame::default(),
        })
    }
}

impl State {
    /// Whether windows are animated at all at the moment.
    pub fn animates(&self) -> bool {
        self.settings.current.animations.enabled && self.shaders.is_some() && !self.lock.is_active()
    }

    /// Whether another frame is needed even if nothing else happens.
    pub fn is_animating(&self) -> bool {
        !self.ghosts.is_empty()
            || self.slide_lags()
            || self.windows.values().any(|m| m.visible && m.motion.is_some())
    }

    /// Ends the animations that are over. Runs before drawing, so that the
    /// last frame shows the final state.
    pub fn settle_animations(&mut self) {
        self.track_slide();
        let now = Instant::now();
        self.ghosts.retain(|g| g.held.is_some() || !is_over(g.start, &g.animation, now));
        self.strips.retain(|_, s| !is_over(s.start, &s.animation, now));
        for mapped in self.windows.values_mut() {
            mapped.motion.take_if(|m| is_over(m.start, &m.animation, now));
        }
    }

    /// How far an output's workspace is from its place at the moment.
    pub fn strip_offset(&self, output: OutputId) -> i32 {
        self.strips.get(&output).map_or(0, |s| s.offset(Instant::now()))
    }

    /// Stops the workspaces of an output, for fingers to move them on.
    pub fn hold_strip(&mut self, output: OutputId) {
        let now = Instant::now();
        self.strips.remove(&output);
        self.ghosts.iter_mut().filter(|g| g.slides && g.output == output).for_each(|g| g.hold(now));
    }

    /// Lets go of them there, to return by themselves.
    pub fn release_strip(&mut self, output: OutputId, from: i32) {
        let animation = self.settings.current.animations.workspace_switch;
        self.strips.insert(output, Strip { from, start: Instant::now(), animation });
    }

    /// Moves what is held of earlier workspaces.
    pub fn move_held(&mut self, output: OutputId, moved: i32) {
        for ghost in self.ghosts.iter_mut().filter(|g| g.output == output && g.held.is_some()) {
            ghost.held = Some(moved);
        }
    }

    /// Leaves a picture of a workspace that fingers no longer pull in, which
    /// may still be in sight.
    pub fn leave_held(&mut self, output: OutputId, guests: &[WindowId], moved: i32) {
        let now = Instant::now();
        let animation = self.settings.current.animations.workspace_switch;
        for id in guests {
            let Some(mapped) = self.windows.get(id) else {
                continue;
            };
            let Some(mut ghost) = Ghost::of(*id, mapped, now, animation, Some(0)) else {
                continue;
            };
            // As if it had been there when they took hold.
            ghost.output = output;
            ghost.from = shifted(ghost.from, -moved);
            ghost.held = Some(moved);
            self.ghosts.push(ghost);
        }
    }

    /// Compares where windows are with where they are about to be, and sets
    /// them in motion. Runs before `sync` records the new places.
    pub fn plan_animations(&mut self, placements: &[Placement]) {
        let shown: HashMap<OutputId, WorkspaceId> =
            self.model.outputs().map(|o| (o.id, o.workspace)).collect();
        let before = std::mem::replace(&mut self.shown_workspaces, shown.clone());
        // Whatever this change is, it ends what the fingers were doing.
        let swiped = self.slide.take();
        let snap = std::mem::take(&mut self.snap) || self.drag.is_some();
        let resizing = std::mem::take(&mut self.resizing);
        if !self.animates() {
            self.ghosts.clear();
            self.strips.clear();
            for mapped in self.windows.values_mut() {
                (mapped.motion, mapped.fresh, mapped.shift) = (None, false, 0);
            }
            return;
        }
        let style = self.settings.current.animations;
        let now = Instant::now();
        let widths: HashMap<_, _> = self.model.outputs().map(|o| (o.id, o.rect.w)).collect();
        // How far an output's new workspace comes from: later ones from the right.
        let slide = |output: OutputId| -> Option<i32> {
            let (old, new) = (before.get(&output)?, shown.get(&output)?);
            let width = *widths.get(&output)?;
            if let Some(swiped) = swiped.as_ref().filter(|s| s.output == output && old != new) {
                return Some(swiped.from);
            }
            (old != new).then_some(if new > old { width } else { -width })
        };
        // Workspaces lie side by side and move as one, from wherever the last
        // switch or the fingers have left them. Where that puts the new one.
        let mut arriving = HashMap::new();
        // And how they get there: on from the speed they have.
        let mut ways = HashMap::new();
        for output in shown.keys() {
            let held = swiped.as_ref().filter(|s| s.output == *output);
            let at = held.map_or_else(|| self.strip_offset(*output), |s| s.offset);
            let dx = slide(*output);
            let holds = self.ghosts.iter().any(|g| g.held.is_some() && g.output == *output);
            if dx.is_none() && held.is_none() && !holds {
                continue;
            }
            let from = at + dx.unwrap_or(0);
            arriving.insert(*output, from);
            let strip = self.strips.get(output);
            let speed = held.map_or_else(|| strip.map_or(0.0, |s| s.speed(now)), |s| s.speed);
            let part = if from == 0 { 0.0 } else { -speed / from as f64 };
            // The limit is for what fingers have moved, in screens per second.
            let limit = held.and(self.settings.current.swipe_speed_limit);
            let screens = from as f64 / widths.get(output).copied().unwrap_or(1).max(1) as f64;
            let limit = limit.map(|most| most / screens.abs());
            let way = style.workspace_switch.moving(part, limit);
            ways.insert(*output, way);
            for ghost in self.ghosts.iter_mut().filter(|g| g.slides && g.output == *output) {
                ghost.hold(now);
                (ghost.held, ghost.to) = (None, shifted(ghost.from, -from));
                (ghost.start, ghost.animation) = (now, way);
            }
            self.strips.insert(*output, Strip { from, start: now, animation: way });
        }
        let start = |from, fade, animation: Animation| {
            (!animation.duration.is_zero()).then_some(Motion {
                from,
                fade,
                start: now,
                animation,
                old: None,
            })
        };
        let along = |output: OutputId| ways.get(&output).copied().unwrap_or(style.workspace_switch);
        for (id, mapped) in &mut self.windows {
            let Some(place) = placements.iter().find(|p| p.window_id == *id) else {
                let guest = swiped.as_ref().filter(|s| s.guests.contains(id));
                if let Some(swiped) = guest.filter(|_| !mapped.visible) {
                    // Not let in after all.
                    let (way, to) = (along(swiped.output), Some(swiped.from));
                    self.ghosts.extend(Ghost::of(*id, mapped, now, way, to));
                }
                if !std::mem::take(&mut mapped.visible) {
                    mapped.shift = 0;
                    continue;
                }
                let zoomed = placements.iter().any(|p| {
                    p.output_id == mapped.output
                        && matches!(p.kind, WindowKind::Maximized | WindowKind::Fullscreen)
                });
                let ghost = match slide(mapped.output) {
                    Some(dx) => Ghost::of(*id, mapped, now, along(mapped.output), Some(-dx)),
                    // Merely covered, by another tab or a zoomed window.
                    None if zoomed || self.model.tabs_of(*id).is_some() => None,
                    None => Ghost::of(*id, mapped, now, style.window_close, None),
                };
                self.ghosts.extend(ghost);
                (mapped.motion, mapped.shift) = (None, 0);
                continue;
            };
            let to = place.rect;
            let seen = mapped.visual(now);
            let shift = std::mem::take(&mut mapped.shift);
            let fresh = std::mem::take(&mut mapped.fresh);
            if fresh {
                mapped.motion = start(small(to), 0.0, style.window_open);
            } else if !mapped.visible {
                // If it was still on its way out, it turns round.
                let dx = arriving.get(&place.output_id).copied().unwrap_or(0);
                let expected = shifted(to, dx);
                let leaving = self.ghosts.iter().position(|g| g.is_at(*id, expected, now));
                let leaving = leaving.map(|i| self.ghosts.swap_remove(i).visual(now));
                let leaving = leaving.or((shift != 0).then_some(seen));
                mapped.motion = if slide(place.output_id).is_some() {
                    let (from, fade) = leaving.unwrap_or((expected, 1.0));
                    start(from, fade, along(place.output_id))
                } else if place.kind == WindowKind::Floating {
                    let (from, fade) = leaving.unwrap_or((small(to), 0.0));
                    start(from, fade, style.window_open)
                } else {
                    None
                };
            } else if snap || mapped.output != place.output_id {
                if mapped.rect != to {
                    mapped.motion = None;
                }
            } else if mapped.rect != to {
                let old = mapped.old_for(to);
                let way = if resizing { style.window_resize } else { style.window_move };
                mapped.motion = start(seen.0, seen.1, way);
                if let Some(motion) = &mut mapped.motion {
                    motion.old = old;
                }
            } else if shift != 0 {
                mapped.motion = start(seen.0, seen.1, along(place.output_id));
            }
        }
    }

    /// Leaves a fading picture where a window has just closed.
    pub fn fade_out(&mut self, id: WindowId, mapped: &MappedWindow) {
        if self.animates() && mapped.visible {
            let animation = self.settings.current.animations.window_close;
            self.ghosts.extend(Ghost::of(id, mapped, Instant::now(), animation, None));
        }
    }
}
