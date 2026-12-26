//! The persistent binary split tree behind the dwindle layout.
//!
//! Ownership is by value (`Box`), so cycles and dangling nodes cannot be
//! represented. Uniqueness of windows is the one invariant callers rely on
//! [`Tree`]'s methods to uphold.

use serde::Serialize;

use crate::{Axis, Direction, Rect, WindowId};

/// Smallest tile edge, in logical pixels, that a resize may produce.
pub const MIN_TILE: i32 = 48;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutParams {
    pub gap_inner: i32,
    pub gap_outer: i32,
    /// Share of the split given to the first (left/top) child.
    pub split_ratio: f64,
}

impl Default for LayoutParams {
    fn default() -> Self {
        Self {
            gap_inner: 6,
            gap_outer: 8,
            split_ratio: 0.5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Node {
    Window(WindowId),
    Split(Box<Split>),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct Split {
    axis: Axis,
    ratio: f64,
    first: Node,
    second: Node,
}

/// What a divider-motion request actually did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeOutcome {
    /// The divider moved by this many logical pixels (always positive).
    Moved(i32),
    /// There is a divider, but it is already at its limit.
    AtLimit,
    /// No divider exists on the requested axis.
    NoDivider,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Tree {
    root: Option<Node>,
}

impl Split {
    /// Divides `area` into the two child rectangles.
    fn divide(&self, area: Rect, gap: i32) -> (Rect, Rect) {
        let len = area.length(self.axis);
        // On absurdly small areas the gap is given up before the tiles are.
        let gap = gap.min((len - 2).max(0));
        let usable = (len - gap).max(2);
        let first = ((usable as f64 * self.ratio).round() as i32).clamp(1, usable - 1);
        let second = usable - first;
        match self.axis {
            Axis::Horizontal => (
                Rect::new(area.x, area.y, first, area.h),
                Rect::new(area.x + first + gap, area.y, second, area.h),
            ),
            Axis::Vertical => (
                Rect::new(area.x, area.y, area.w, first),
                Rect::new(area.x, area.y + first + gap, area.w, second),
            ),
        }
    }
}

impl Node {
    fn contains(&self, id: WindowId) -> bool {
        match self {
            Node::Window(w) => *w == id,
            Node::Split(s) => s.first.contains(id) || s.second.contains(id),
        }
    }

    fn collect(&self, out: &mut Vec<WindowId>) {
        match self {
            Node::Window(w) => out.push(*w),
            Node::Split(s) => {
                s.first.collect(out);
                s.second.collect(out);
            }
        }
    }

    fn layout(&self, area: Rect, gap: i32, out: &mut Vec<(WindowId, Rect)>) {
        match self {
            Node::Window(w) => out.push((*w, area)),
            Node::Split(s) => {
                let (a, b) = s.divide(area, gap);
                s.first.layout(a, gap, out);
                s.second.layout(b, gap, out);
            }
        }
    }

    fn find_mut(&mut self, id: WindowId) -> Option<&mut Node> {
        match self {
            Node::Window(w) if *w == id => Some(self),
            Node::Window(_) => None,
            Node::Split(s) => match s.first.find_mut(id) {
                Some(node) => Some(node),
                None => s.second.find_mut(id),
            },
        }
    }

    /// Replaces `self` with a split of `self` and `new`.
    fn split_with(&mut self, new: WindowId, side: Direction, ratio: f64) {
        let old = std::mem::replace(self, Node::Window(new));
        let new = Node::Window(new);
        let (first, second) = if side.is_forward() {
            (old, new)
        } else {
            (new, old)
        };
        *self = Node::Split(Box::new(Split {
            axis: side.axis(),
            ratio,
            first,
            second,
        }));
    }

    /// Returns the tree without `id`; the sibling takes its parent's place.
    fn without(self, id: WindowId) -> Option<Node> {
        match self {
            Node::Window(w) => (w != id).then_some(Node::Window(w)),
            Node::Split(mut s) => match (s.first.without(id), s.second.without(id)) {
                (Some(first), Some(second)) => {
                    s.first = first;
                    s.second = second;
                    Some(Node::Split(s))
                }
                (first, second) => first.or(second),
            },
        }
    }

    /// Smallest length along `axis` that keeps every tile at [`MIN_TILE`],
    /// given that nested ratios stay fixed.
    fn min_length(&self, axis: Axis, gap: i32) -> i32 {
        match self {
            Node::Window(_) => MIN_TILE,
            Node::Split(s) => {
                let a = s.first.min_length(axis, gap);
                let b = s.second.min_length(axis, gap);
                if s.axis != axis {
                    return a.max(b);
                }
                let by_first = a as f64 / s.ratio;
                let by_second = b as f64 / (1.0 - s.ratio);
                by_first.max(by_second).ceil() as i32 + gap
            }
        }
    }

    /// Moves the divider nearest to `id` that bounds it on the side given by
    /// `after` (true: right/bottom boundary, false: left/top boundary).
    fn move_boundary(
        &mut self,
        id: WindowId,
        axis: Axis,
        after: bool,
        delta: i32,
        area: Rect,
        gap: i32,
    ) -> ResizeOutcome {
        let Node::Split(s) = self else {
            return ResizeOutcome::NoDivider;
        };
        let (a, b) = s.divide(area, gap);
        let in_first = s.first.contains(id);
        let nested = if in_first {
            s.first.move_boundary(id, axis, after, delta, a, gap)
        } else {
            s.second.move_boundary(id, axis, after, delta, b, gap)
        };
        // The innermost matching divider is the one touching the tile.
        if nested != ResizeOutcome::NoDivider {
            return nested;
        }
        if s.axis != axis || in_first != after {
            return ResizeOutcome::NoDivider;
        }

        let current = a.length(axis);
        let usable = current + b.length(axis);
        let lo = s.first.min_length(axis, gap);
        let hi = usable - s.second.min_length(axis, gap);
        // When already out of bounds, permit only motion back towards them.
        let target = if delta > 0 {
            (current + delta).min(hi.max(current))
        } else {
            (current + delta).max(lo.min(current))
        };
        if target == current {
            return ResizeOutcome::AtLimit;
        }
        s.ratio = target as f64 / usable as f64;
        ResizeOutcome::Moved((target - current).abs())
    }
}

impl Tree {
    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn contains(&self, id: WindowId) -> bool {
        self.root.as_ref().is_some_and(|r| r.contains(id))
    }

    /// Windows in tree order (left/top first).
    pub fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.collect(&mut out);
        }
        out
    }

    /// Tile rectangles for a workspace occupying `area`.
    pub fn layout(&self, area: Rect, params: &LayoutParams) -> Vec<(WindowId, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.layout(area.inset(params.gap_outer), params.gap_inner, &mut out);
        }
        out
    }

    pub fn rect_of(&self, id: WindowId, area: Rect, params: &LayoutParams) -> Option<Rect> {
        self.layout(area, params)
            .into_iter()
            .find(|(w, _)| *w == id)
            .map(|(_, r)| r)
    }

    /// Dwindle insertion: splits `target` along its longer edge, placing the
    /// new window right or below. Square tiles split side by side. `axis`
    /// overrides the automatic choice.
    pub fn insert(
        &mut self,
        new: WindowId,
        target: Option<WindowId>,
        axis: Option<Axis>,
        area: Rect,
        params: &LayoutParams,
    ) {
        let target = target
            .filter(|t| self.contains(*t))
            .or_else(|| self.windows().last().copied());
        let Some(target) = target else {
            self.root = Some(Node::Window(new));
            return;
        };
        let rect = self.rect_of(target, area, params).unwrap_or(area);
        let axis = axis.unwrap_or(if rect.w >= rect.h {
            Axis::Horizontal
        } else {
            Axis::Vertical
        });
        let side = match axis {
            Axis::Horizontal => Direction::Right,
            Axis::Vertical => Direction::Down,
        };
        self.insert_beside(new, target, side, params.split_ratio);
    }

    /// Forces `new` against one edge of `target`. Returns false, changing
    /// nothing, if `target` is absent or `new` is already present.
    pub fn insert_beside(
        &mut self,
        new: WindowId,
        target: WindowId,
        side: Direction,
        ratio: f64,
    ) -> bool {
        if self.contains(new) {
            return false;
        }
        match self.root.as_mut().and_then(|r| r.find_mut(target)) {
            Some(node) => {
                node.split_with(new, side, ratio);
                true
            }
            None => false,
        }
    }

    /// Forces `new` against one edge of the whole workspace.
    pub fn insert_at_root(&mut self, new: WindowId, side: Direction, ratio: f64) -> bool {
        if self.contains(new) {
            return false;
        }
        match &mut self.root {
            Some(root) => root.split_with(new, side, ratio),
            None => self.root = Some(Node::Window(new)),
        }
        true
    }

    pub fn remove(&mut self, id: WindowId) -> bool {
        let present = self.contains(id);
        if present {
            self.root = self.root.take().and_then(|r| r.without(id));
        }
        present
    }

    /// Exchanges two windows' positions; structure and ratios are untouched.
    pub fn swap(&mut self, a: WindowId, b: WindowId) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        fn walk(node: &mut Node, a: WindowId, b: WindowId) {
            match node {
                Node::Window(w) if *w == a => *w = b,
                Node::Window(w) if *w == b => *w = a,
                Node::Window(_) => {}
                Node::Split(s) => {
                    walk(&mut s.first, a, b);
                    walk(&mut s.second, a, b);
                }
            }
        }
        if let Some(root) = &mut self.root {
            walk(root, a, b);
        }
        true
    }

    /// The tile next to `from` in `dir`: nearest first, then the longest
    /// shared edge, then topmost/leftmost. Never wraps.
    pub fn neighbor(
        &self,
        from: WindowId,
        dir: Direction,
        area: Rect,
        params: &LayoutParams,
    ) -> Option<WindowId> {
        let tiles = self.layout(area, params);
        let (_, origin) = *tiles.iter().find(|(w, _)| *w == from)?;
        let across = match dir.axis() {
            Axis::Horizontal => Axis::Vertical,
            Axis::Vertical => Axis::Horizontal,
        };
        let (start, end) = origin.span(dir.axis());
        let (lo, hi) = origin.span(across);
        tiles
            .iter()
            .filter(|(w, _)| *w != from)
            .filter_map(|(w, r)| {
                let (s, e) = r.span(dir.axis());
                let distance = if dir.is_forward() { s - end } else { start - e };
                let (l, h) = r.span(across);
                let overlap = h.min(hi) - l.max(lo);
                (distance >= 0 && overlap > 0).then_some(((distance, -overlap, l), *w))
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, w)| w)
    }

    /// Moves a divider physically towards `dir` by up to `amount` pixels.
    ///
    /// The direction describes the divider, never the focused window: "right"
    /// moves the line right whichever side of it `id` is on. The boundary on
    /// the `dir` side of `id` is preferred; at a screen edge the opposite
    /// boundary is used instead.
    pub fn resize(
        &mut self,
        id: WindowId,
        dir: Direction,
        amount: i32,
        area: Rect,
        params: &LayoutParams,
    ) -> ResizeOutcome {
        if amount <= 0 {
            return ResizeOutcome::NoDivider;
        }
        let delta = if dir.is_forward() { amount } else { -amount };
        match self.move_edge(id, dir, delta, area, params) {
            ResizeOutcome::NoDivider => self.move_edge(id, dir.opposite(), delta, area, params),
            done => done,
        }
    }

    /// Moves the divider on the `edge` side of `id` by `delta` pixels, where
    /// positive means right or down.
    pub fn move_edge(
        &mut self,
        id: WindowId,
        edge: Direction,
        delta: i32,
        area: Rect,
        params: &LayoutParams,
    ) -> ResizeOutcome {
        match &mut self.root {
            Some(root) if root.contains(id) && delta != 0 => root.move_boundary(
                id,
                edge.axis(),
                edge.is_forward(),
                delta,
                area.inset(params.gap_outer),
                params.gap_inner,
            ),
            _ => ResizeOutcome::NoDivider,
        }
    }

    /// Whether a divider bounds `id` on this side (as opposed to the screen).
    pub fn has_divider(&self, id: WindowId, edge: Direction) -> bool {
        fn walk(node: &Node, id: WindowId, edge: Direction) -> bool {
            let Node::Split(s) = node else { return false };
            let in_first = s.first.contains(id);
            let child = if in_first { &s.first } else { &s.second };
            (s.axis == edge.axis() && in_first == edge.is_forward()) || walk(child, id, edge)
        }
        self.root
            .as_ref()
            .is_some_and(|r| r.contains(id) && walk(r, id, edge))
    }
}
