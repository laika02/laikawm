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
    /// New windows continue the row or column they are opened from, in equal
    /// shares, instead of dwindling by the shape of the tile.
    pub manual: bool,
}

impl Default for LayoutParams {
    fn default() -> Self {
        Self { gap_inner: 6, gap_outer: 8, split_ratio: 0.5, manual: false }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Node {
    Window(WindowId),
    Tabs(Tabs),
    Split(Box<Split>),
}

/// Several windows sharing one tile, of which one is visible.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tabs {
    /// At least two, in tab order.
    pub windows: Vec<WindowId>,
    pub active: WindowId,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Split {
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

/// Where a tile goes when it is moved through rows and columns.
#[derive(Debug, Clone, PartialEq)]
enum Destination {
    /// Exchange places with the next tile of the same row.
    Swap(WindowId),
    /// To one side of the part of the tree with exactly these windows.
    Beside(Vec<WindowId>, Direction),
}

/// How a row changes, for [`Tree::share_row`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowChange {
    /// The tile was just split from the part before it.
    JoinedAfter,
    /// The tile was just split from the part after it.
    JoinedBefore,
    /// The tile is about to be removed.
    Leaving,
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
            Node::Tabs(t) => t.windows.contains(&id),
            Node::Split(s) => s.first.contains(id) || s.second.contains(id),
        }
    }

    fn collect(&self, out: &mut Vec<WindowId>) {
        match self {
            Node::Window(w) => out.push(*w),
            Node::Tabs(t) => out.extend(&t.windows),
            Node::Split(s) => {
                s.first.collect(out);
                s.second.collect(out);
            }
        }
    }

    fn layout(&self, area: Rect, gap: i32, out: &mut Vec<(WindowId, Rect)>) {
        match self {
            Node::Window(w) => out.push((*w, area)),
            Node::Tabs(t) => out.push((t.active, area)),
            Node::Split(s) => {
                let (a, b) = s.divide(area, gap);
                s.first.layout(a, gap, out);
                s.second.layout(b, gap, out);
            }
        }
    }

    /// The tile holding a window: alone, or as one of several tabs.
    fn find(&self, id: WindowId) -> Option<&Node> {
        match self {
            Node::Split(s) => s.first.find(id).or_else(|| s.second.find(id)),
            tile => tile.contains(id).then_some(tile),
        }
    }

    fn find_mut(&mut self, id: WindowId) -> Option<&mut Node> {
        match self {
            Node::Split(s) => match s.first.find_mut(id) {
                Some(node) => Some(node),
                None => s.second.find_mut(id),
            },
            tile => tile.contains(id).then_some(tile),
        }
    }

    pub(crate) fn windows(&self) -> Vec<WindowId> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    /// The parts of a row or column, in order. A tile is its only part.
    fn row(&self) -> Vec<&Node> {
        fn walk<'a>(node: &'a Node, axis: Axis, out: &mut Vec<&'a Node>) {
            match node {
                Node::Split(s) if s.axis == axis => {
                    walk(&s.first, axis, out);
                    walk(&s.second, axis, out);
                }
                part => out.push(part),
            }
        }
        let mut out = Vec::new();
        match self {
            Node::Split(s) => walk(self, s.axis, &mut out),
            tile => out.push(tile),
        }
        out
    }

    /// The smallest part of the tree with all these windows.
    fn over(&mut self, ids: &[WindowId]) -> &mut Node {
        let all_in = |node: &Node| ids.iter().all(|id| node.contains(*id));
        let first = match self {
            Node::Split(s) if all_in(&s.first) => Some(true),
            Node::Split(s) if all_in(&s.second) => Some(false),
            _ => None,
        };
        match (self, first) {
            (Node::Split(s), Some(true)) => s.first.over(ids),
            (Node::Split(s), Some(false)) => s.second.over(ids),
            (node, _) => node,
        }
    }

    /// Replaces `self` with a split of `self` and `new`.
    fn split_with(&mut self, new: Node, side: Direction, ratio: f64) {
        let old = std::mem::replace(self, Node::Window(WindowId(0)));
        let (first, second) = if side.is_forward() { (old, new) } else { (new, old) };
        *self = Node::Split(Box::new(Split { axis: side.axis(), ratio, first, second }));
    }

    /// Returns the tree without the tile holding `id`; the sibling takes its
    /// parent's place.
    fn without(self, id: WindowId) -> Option<Node> {
        match self {
            Node::Window(_) | Node::Tabs(_) => (!self.contains(id)).then_some(self),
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
            Node::Window(_) | Node::Tabs(_) => MIN_TILE,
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

    /// Whether only splits along `axis` lie between this node and a window.
    fn is_row_of(&self, id: WindowId, axis: Axis) -> bool {
        match self {
            Node::Split(s) => {
                let child = if s.first.contains(id) { &s.first } else { &s.second };
                s.axis == axis && child.is_row_of(id, axis)
            }
            tile => tile.contains(id),
        }
    }

    /// The largest row (or column) a window is a direct part of, and its
    /// length.
    fn row_of(
        &mut self,
        id: WindowId,
        axis: Axis,
        area: Rect,
        gap: i32,
    ) -> Option<(&mut Node, i32)> {
        if self.is_row_of(id, axis) {
            return Some((self, area.length(axis)));
        }
        let Node::Split(s) = self else { return None };
        let (a, b) = s.divide(area, gap);
        if s.first.contains(id) {
            s.first.row_of(id, axis, a, gap)
        } else {
            s.second.row_of(id, axis, b, gap)
        }
    }

    /// The parts of a row in order: whether `id` has the part to itself, and
    /// its length.
    fn parts(&self, id: WindowId, axis: Axis, len: i32, gap: i32, out: &mut Vec<(bool, f64)>) {
        match self {
            Node::Split(s) if s.axis == axis => {
                // Only lengths along the axis matter here.
                let (a, b) = s.divide(Rect::new(0, 0, len, len), gap);
                s.first.parts(id, axis, a.length(axis), gap, out);
                s.second.parts(id, axis, b.length(axis), gap, out);
            }
            Node::Split(_) => out.push((false, len as f64)),
            tile => out.push((tile.contains(id), len as f64)),
        }
    }

    /// Gives the parts of a row these lengths. `None` marks one about to go.
    fn set_parts(
        &mut self,
        axis: Axis,
        gap: i32,
        lengths: &mut impl Iterator<Item = Option<f64>>,
    ) -> Option<f64> {
        let Node::Split(s) = self else { return lengths.next().flatten() };
        if s.axis != axis {
            return lengths.next().flatten();
        }
        let first = s.first.set_parts(axis, gap, lengths);
        let second = s.second.set_parts(axis, gap, lengths);
        let (Some(a), Some(b)) = (first, second) else { return first.or(second) };
        s.ratio = (a / (a + b)).clamp(0.001, 0.999);
        Some(a + b + gap as f64)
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

    /// All windows in tree order (left/top first), hidden tabs included.
    pub fn windows(&self) -> Vec<WindowId> {
        self.root.as_ref().map(Node::windows).unwrap_or_default()
    }

    /// Tile rectangles for a workspace occupying `area`. A group of tabs is
    /// represented by its active one.
    pub fn layout(&self, area: Rect, params: &LayoutParams) -> Vec<(WindowId, Rect)> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.layout(area.inset(params.gap_outer), params.gap_inner, &mut out);
        }
        out
    }

    pub fn rect_of(&self, id: WindowId, area: Rect, params: &LayoutParams) -> Option<Rect> {
        let shown = self.tabs_of(id).map_or(id, |t| t.active);
        self.layout(area, params).into_iter().find(|(w, _)| *w == shown).map(|(_, r)| r)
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
        let target =
            target.filter(|t| self.contains(*t)).or_else(|| self.windows().last().copied());
        let Some(target) = target else {
            self.root = Some(Node::Window(new));
            return;
        };
        let rect = self.rect_of(target, area, params).unwrap_or(area);
        let axis = axis.unwrap_or(if rect.w >= rect.h { Axis::Horizontal } else { Axis::Vertical });
        let side = match axis {
            Axis::Horizontal => Direction::Right,
            Axis::Vertical => Direction::Down,
        };
        self.insert_beside(new, target, side, params.split_ratio);
    }

    /// The direction of the split a window's tile is directly part of.
    pub fn split_around(&self, id: WindowId) -> Option<Axis> {
        fn walk(node: &Node, id: WindowId) -> Option<Axis> {
            let Node::Split(s) = node else { return None };
            let child = if s.first.contains(id) { &s.first } else { &s.second };
            walk(child, id).or(Some(s.axis))
        }
        self.root.as_ref().filter(|r| r.contains(id)).and_then(|r| walk(r, id))
    }

    /// Where moving a tile leads by the rules of i3 and Sway: past the next
    /// tile of its row, into the next column, or out of its own column. In
    /// `recent`, the windows used last come first. `None` at the edge of the
    /// workspace.
    fn destination(
        &self,
        id: WindowId,
        direction: Direction,
        recent: &[WindowId],
    ) -> Option<Destination> {
        let root = self.root.as_ref()?;
        let tile = root.find(id)?.windows();
        let without_tile = |node: &Node| {
            node.windows().into_iter().filter(|w| !tile.contains(w)).collect::<Vec<_>>()
        };
        // The rows and columns around the tile, outermost first, each with
        // the place of the part that holds it.
        let mut around = Vec::new();
        let mut node = root;
        while let Node::Split(s) = node {
            let parts = node.row();
            let at = parts.iter().position(|part| part.contains(id))?;
            node = parts[at];
            around.push((s.axis, parts, at));
        }
        for (depth, (axis, parts, at)) in around.iter().enumerate().rev() {
            if *axis != direction.axis() {
                continue;
            }
            let next = if direction.is_forward() { Some(at + 1) } else { at.checked_sub(1) };
            let direct = depth + 1 == around.len();
            match next.and_then(|i| parts.get(i)) {
                // At the end of its own row: look further out.
                None if direct => {}
                Some(Node::Window(other)) if direct => return Some(Destination::Swap(*other)),
                Some(Node::Tabs(tabs)) if direct => return Some(Destination::Swap(tabs.active)),
                Some(part) => return Some(Self::entrance(part, direction, recent)),
                None => return Some(Destination::Beside(without_tile(parts[*at]), direction)),
            }
        }
        // Nothing runs in that direction: everything else becomes one side.
        let across = around.first().is_some_and(|(axis, ..)| *axis != direction.axis());
        across.then(|| Destination::Beside(without_tile(root), direction))
    }

    /// Where a tile that comes from outside enters part of the tree: at the
    /// near end of a row, or in a column next to the window used last.
    fn entrance(mut part: &Node, direction: Direction, recent: &[WindowId]) -> Destination {
        let mut axis = direction.axis();
        while let Node::Split(s) = part {
            axis = s.axis;
            if axis == direction.axis() {
                break;
            }
            let last = recent.iter().find(|w| part.contains(**w));
            let parts = part.row();
            part = parts.iter().find(|p| last.is_some_and(|w| p.contains(*w))).unwrap_or(&parts[0]);
        }
        let side = match (axis, direction.is_forward()) {
            (Axis::Horizontal, true) => Direction::Left,
            (Axis::Horizontal, false) => Direction::Right,
            (Axis::Vertical, true) => Direction::Up,
            (Axis::Vertical, false) => Direction::Down,
        };
        Destination::Beside(part.windows(), side)
    }

    /// Moves the tile of a window through rows and columns like i3 and Sway.
    /// Returns false, changing nothing, at the edge of the workspace.
    pub(crate) fn move_through(
        &mut self,
        id: WindowId,
        direction: Direction,
        recent: &[WindowId],
        area: Rect,
        params: &LayoutParams,
    ) -> bool {
        match self.destination(id, direction, recent) {
            None => false,
            Some(Destination::Swap(other)) => {
                self.swap_in_row(id, other, direction.axis(), area, params);
                true
            }
            Some(Destination::Beside(windows, side)) => {
                self.share_row(id, RowChange::Leaving, area, params);
                let Some(tile) = self.take(id) else { return false };
                let Some(root) = self.root.as_mut() else {
                    self.root = Some(tile);
                    return false;
                };
                // Next to nothing at first, so that the lengths within the
                // other part stay; then a fair share.
                let ratio = if side.is_forward() { 0.999 } else { 0.001 };
                root.over(&windows).split_with(tile, side, ratio);
                let change = match side.is_forward() {
                    true => RowChange::JoinedAfter,
                    false => RowChange::JoinedBefore,
                };
                self.share_row(id, change, area, params);
                true
            }
        }
    }

    /// Exchanges two tiles of a row, which keep their lengths.
    fn swap_in_row(
        &mut self,
        id: WindowId,
        other: WindowId,
        axis: Axis,
        area: Rect,
        params: &LayoutParams,
    ) {
        let (area, gap) = (area.inset(params.gap_outer), params.gap_inner);
        let mut lengths = Vec::new();
        if let Some((row, length)) = self.root.as_mut().and_then(|r| r.row_of(id, axis, area, gap))
        {
            let (mut own, mut others) = (Vec::new(), Vec::new());
            row.parts(id, axis, length, gap, &mut own);
            row.parts(other, axis, length, gap, &mut others);
            lengths = own.iter().map(|(_, len)| Some(*len)).collect();
            let at = |parts: &[(bool, f64)]| parts.iter().position(|(found, _)| *found);
            if let (Some(a), Some(b)) = (at(&own), at(&others)) {
                lengths.swap(a, b);
            }
        }
        self.swap(id, other);
        if let Some((row, _)) = self.root.as_mut().and_then(|r| r.row_of(id, axis, area, gap)) {
            row.set_parts(axis, gap, &mut lengths.into_iter());
        }
    }

    /// Changes the lengths in the row around a tile that was just inserted
    /// or is about to be removed. A new tile gets an equal share; the others
    /// keep their proportions.
    pub(crate) fn share_row(
        &mut self,
        id: WindowId,
        change: RowChange,
        area: Rect,
        params: &LayoutParams,
    ) {
        let Some(axis) = self.split_around(id) else { return };
        let (area, gap) = (area.inset(params.gap_outer), params.gap_inner);
        let root = self.root.as_mut();
        let Some((row, length)) = root.and_then(|r| r.row_of(id, axis, area, gap)) else {
            return;
        };
        let mut parts = Vec::new();
        row.parts(id, axis, length, gap, &mut parts);
        let Some(own) = parts.iter().position(|(own, _)| *own) else { return };
        let joining = change != RowChange::Leaving;
        let host = match change {
            RowChange::JoinedAfter => own.checked_sub(1),
            RowChange::JoinedBefore => Some(own + 1).filter(|i| *i < parts.len()),
            RowChange::Leaving => None,
        };
        if let Some(host) = host {
            // The part it was split from had this space, and the gap.
            parts[host].1 += parts[own].1 + gap as f64;
        }
        let count = if joining { parts.len() } else { parts.len() - 1 };
        let space = length as f64 - (count as f64 - 1.0) * gap as f64;
        let share = if joining { space / count as f64 } else { 0.0 };
        let others: f64 = parts.iter().filter(|(own, _)| !own).map(|(_, len)| len).sum();
        if others <= 0.0 || space <= 0.0 {
            return;
        }
        let factor = (space - share) / others;
        let lengths = parts.iter().map(|(own, len)| match own {
            true => joining.then_some(share),
            false => Some(len * factor),
        });
        row.set_parts(axis, gap, &mut lengths.collect::<Vec<_>>().into_iter());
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
        !self.contains(new) && self.insert_tile_beside(Node::Window(new), target, side, ratio)
    }

    /// Like [`Tree::insert_beside`], for a tile from [`Tree::take`].
    pub(crate) fn insert_tile_beside(
        &mut self,
        tile: Node,
        target: WindowId,
        side: Direction,
        ratio: f64,
    ) -> bool {
        let node = self.root.as_mut().and_then(|r| r.find_mut(target));
        let found = node.is_some();
        if let Some(node) = node {
            node.split_with(tile, side, ratio);
        }
        found
    }

    /// Forces `new` against one edge of the whole workspace.
    pub fn insert_at_root(&mut self, new: WindowId, side: Direction, ratio: f64) -> bool {
        let absent = !self.contains(new);
        if absent {
            self.insert_tile_at_root(Node::Window(new), side, ratio);
        }
        absent
    }

    /// Like [`Tree::insert_at_root`], for a tile from [`Tree::take`].
    pub(crate) fn insert_tile_at_root(&mut self, tile: Node, side: Direction, ratio: f64) {
        match &mut self.root {
            Some(root) => root.split_with(tile, side, ratio),
            None => self.root = Some(tile),
        }
    }

    /// Removes one window. If it was the active tab, the one next to it
    /// becomes active.
    pub fn remove(&mut self, id: WindowId) -> bool {
        let Some(tile) = self.root.as_mut().and_then(|r| r.find_mut(id)) else {
            return false;
        };
        if let Node::Tabs(tabs) = tile {
            let i = tabs.windows.iter().position(|w| *w == id).unwrap_or(0);
            tabs.windows.remove(i);
            let next = tabs.windows[i.min(tabs.windows.len() - 1)];
            if tabs.windows.len() == 1 {
                *tile = Node::Window(next);
            } else if tabs.active == id {
                tabs.active = next;
            }
        } else {
            self.take(id);
        }
        true
    }

    /// Puts `new` exactly where `old` is, also within a group of tabs.
    pub(crate) fn replace(&mut self, old: WindowId, new: WindowId) {
        match self.root.as_mut().and_then(|r| r.find_mut(old)) {
            Some(Node::Tabs(tabs)) => {
                let slots = tabs.windows.iter_mut().chain([&mut tabs.active]);
                slots.filter(|w| **w == old).for_each(|w| *w = new);
            }
            Some(tile) => *tile = Node::Window(new),
            None => {}
        }
    }

    /// Removes and returns the whole tile holding a window.
    pub(crate) fn take(&mut self, id: WindowId) -> Option<Node> {
        let tile = self.root.as_ref()?.find(id)?.clone();
        self.root = self.root.take().and_then(|r| r.without(id));
        Some(tile)
    }

    /// The group of tabs a window is in, if it does not have its own tile.
    pub fn tabs_of(&self, id: WindowId) -> Option<&Tabs> {
        match self.root.as_ref()?.find(id)? {
            Node::Tabs(tabs) => Some(tabs),
            _ => None,
        }
    }

    pub fn same_tile(&self, a: WindowId, b: WindowId) -> bool {
        self.root.as_ref().and_then(|r| r.find(a)).is_some_and(|tile| tile.contains(b))
    }

    /// Makes a window the visible one of its group.
    pub(crate) fn activate(&mut self, id: WindowId) {
        if let Some(Node::Tabs(tabs)) = self.root.as_mut().and_then(|r| r.find_mut(id)) {
            tabs.active = id;
        }
    }

    /// Turns the tiles holding `id` and `other` into one group in the place
    /// of `other`, showing `id`.
    pub(crate) fn join(&mut self, id: WindowId, other: WindowId) -> bool {
        if !self.contains(other) || self.same_tile(id, other) {
            return false;
        }
        let Some(joining) = self.take(id) else { return false };
        if let Some(tile) = self.root.as_mut().and_then(|r| r.find_mut(other)) {
            let mut windows = tile.windows();
            windows.extend(joining.windows());
            *tile = Node::Tabs(Tabs { windows, active: id });
        }
        true
    }

    /// Exchanges the tiles holding two windows; structure and ratios are
    /// untouched.
    pub fn swap(&mut self, a: WindowId, b: WindowId) -> bool {
        let Some(root) = &mut self.root else { return false };
        let (Some(tile_a), Some(tile_b)) = (root.find(a).cloned(), root.find(b).cloned()) else {
            return false;
        };
        if tile_a == tile_b {
            return false;
        }
        fn walk(node: &mut Node, a: &Node, b: &Node) {
            if let Node::Split(s) = node {
                walk(&mut s.first, a, b);
                walk(&mut s.second, a, b);
            } else if node == a {
                *node = b.clone();
            } else if node == b {
                *node = a.clone();
            }
        }
        walk(root, &tile_a, &tile_b);
        true
    }

    /// The tile next to `from` in `dir`: the one with the longest shared
    /// edge, then topmost/leftmost. Never wraps.
    pub fn neighbor(
        &self,
        from: WindowId,
        dir: Direction,
        area: Rect,
        params: &LayoutParams,
    ) -> Option<WindowId> {
        self.neighbors(from, dir, area, params).first().copied()
    }

    /// All tiles directly next to `from` in `dir`, longest shared edge first.
    pub fn neighbors(
        &self,
        from: WindowId,
        dir: Direction,
        area: Rect,
        params: &LayoutParams,
    ) -> Vec<WindowId> {
        let tiles = self.layout(area, params);
        let Some(origin) = self.rect_of(from, area, params) else {
            return Vec::new();
        };
        let across = match dir.axis() {
            Axis::Horizontal => Axis::Vertical,
            Axis::Vertical => Axis::Horizontal,
        };
        let (start, end) = origin.span(dir.axis());
        let (lo, hi) = origin.span(across);
        let mut found: Vec<_> = tiles
            .iter()
            .filter(|(w, _)| !self.same_tile(from, *w))
            .filter_map(|(w, r)| {
                let (s, e) = r.span(dir.axis());
                let distance = if dir.is_forward() { s - end } else { start - e };
                let (l, h) = r.span(across);
                let overlap = h.min(hi) - l.max(lo);
                (distance >= 0 && overlap > 0).then_some(((distance, -overlap, l), *w))
            })
            .collect();
        found.sort_by_key(|(key, _)| *key);
        let nearest = found.first().map(|((distance, ..), _)| *distance);
        found.retain(|((distance, ..), _)| Some(*distance) == nearest);
        found.into_iter().map(|(_, w)| w).collect()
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
        self.root.as_ref().is_some_and(|r| r.contains(id) && walk(r, id, edge))
    }
}
