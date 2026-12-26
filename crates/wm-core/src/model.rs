//! Authoritative window-management state and the single command entry point.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Axis, Direction, LayoutParams, MIN_TILE, Rect, ResizeOutcome, Tree};

/// Pixels a floating window moves per directional move command.
const FLOAT_STEP: i32 = 40;
/// Part of a floating window that must stay on screen.
const FLOAT_REACH: i32 = 48;
/// Depth of the zone along the screen edge that targets the whole workspace.
const WORKSPACE_EDGE: i32 = 24;

/// Identifies a window for the lifetime of the compositor. Never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u64);

/// A global workspace number, starting at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(pub u32);

/// Where a dragged tile would land.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DropTarget {
    /// Against one edge of a tile, whatever that tile's shape.
    Edge { window_id: WindowId, side: Direction },
    /// Exchange places with a tile.
    Swap { window_id: WindowId },
    /// Against one edge of the workspace, spanning its full length.
    Workspace { side: Direction },
}

/// Every user-visible action, whichever of keyboard, pointer or IPC asked.
///
/// The serde form doubles as the JSON-RPC `method`/`params` pair.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub enum Command {
    #[serde(rename = "window.focus")]
    Focus { window_id: WindowId },
    #[serde(rename = "window.focus_direction")]
    FocusDirection { direction: Direction },
    /// Switches focus between the tiled and the floating windows.
    #[serde(rename = "window.focus_other_layer")]
    FocusOtherLayer {},
    #[serde(rename = "window.swap")]
    Swap { direction: Direction },
    /// Tiled: reinserts the focused window beyond its neighbour.
    /// Floating: shifts it.
    #[serde(rename = "window.move")]
    Move { direction: Direction },
    /// Tiles a window at an explicit place on the active workspace.
    #[serde(rename = "window.place")]
    Place { window_id: WindowId, target: DropTarget },
    #[serde(rename = "window.move_to_workspace")]
    MoveToWorkspace { workspace: WorkspaceId },
    #[serde(rename = "window.toggle_floating")]
    ToggleFloating {},
    /// Keeps a floating window on screen across workspace switches.
    #[serde(rename = "window.toggle_sticky")]
    ToggleSticky {},
    /// Hides the focused window until the scratchpad is shown.
    #[serde(rename = "window.move_to_scratchpad")]
    MoveToScratchpad {},
    /// Hides the scratchpad window if it has focus; otherwise brings one up.
    #[serde(rename = "scratchpad.toggle")]
    ToggleScratchpad {},
    /// Moves a floating window's top-left corner.
    #[serde(rename = "window.move_floating")]
    MoveFloating { window_id: WindowId, x: i32, y: i32 },
    #[serde(rename = "window.toggle_maximized")]
    ToggleMaximized {},
    #[serde(rename = "window.toggle_fullscreen")]
    ToggleFullscreen {},
    /// Tiled: moves a divider; see [`Tree::resize`].
    /// Floating: moves the right or bottom edge.
    #[serde(rename = "layout.resize")]
    Resize { direction: Direction, amount: i32 },
    /// Moves one particular edge of a window; positive is right or down.
    #[serde(rename = "layout.move_edge")]
    MoveEdge { window_id: WindowId, edge: Direction, delta: i32 },
    /// Chooses the split axis for the next tiled window only. `None` cancels.
    #[serde(rename = "layout.split_next")]
    SplitNext { axis: Option<Axis> },
    #[serde(rename = "workspace.select")]
    SelectWorkspace { workspace: WorkspaceId },
}

impl Command {
    /// All method names, so callers can tell "unknown" from "bad params".
    pub const METHODS: &'static [&'static str] = &[
        "window.focus",
        "window.focus_direction",
        "window.focus_other_layer",
        "window.swap",
        "window.move",
        "window.place",
        "window.move_to_workspace",
        "window.toggle_floating",
        "window.toggle_sticky",
        "window.move_to_scratchpad",
        "scratchpad.toggle",
        "window.move_floating",
        "window.toggle_maximized",
        "window.toggle_fullscreen",
        "layout.resize",
        "layout.move_edge",
        "layout.split_next",
        "workspace.select",
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Changed,
    /// Valid, but there was nothing to do (no neighbour, divider at limit...).
    Unchanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandError {
    NoSuchWindow(WindowId),
    NotVisible(WindowId),
    NotFloating(WindowId),
    InvalidWorkspace(WorkspaceId),
    InvalidAmount(i32),
    InvalidTarget,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchWindow(id) => write!(f, "no window with id {}", id.0),
            Self::NotVisible(id) => write!(f, "window {} is on a hidden workspace", id.0),
            Self::NotFloating(id) => write!(f, "window {} is not floating", id.0),
            Self::InvalidWorkspace(id) => write!(f, "invalid workspace number {}", id.0),
            Self::InvalidAmount(n) => write!(f, "resize amount must be positive, got {n}"),
            Self::InvalidTarget => write!(f, "target is not a tile on the active workspace"),
        }
    }
}

impl std::error::Error for CommandError {}

/// A temporary enlargement. The window keeps its tile or floating place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Zoom {
    /// Fills the usable area inside the outer gap.
    Maximized,
    /// Fills the output, without a border.
    Fullscreen,
}

#[derive(Debug, Clone, Default)]
struct Workspace {
    tree: Tree,
    /// Bottom to top.
    floating: Vec<(WindowId, Rect)>,
    /// Most recently focused last. Holds exactly the workspace's windows.
    history: Vec<WindowId>,
    next_split: Option<Axis>,
    zoom: Option<(WindowId, Zoom)>,
}

impl Workspace {
    fn focused(&self) -> Option<WindowId> {
        self.history.last().copied()
    }

    fn contains(&self, id: WindowId) -> bool {
        self.history.contains(&id)
    }

    fn is_empty(&self) -> bool {
        self.history.is_empty()
    }

    fn float(&self, id: WindowId) -> Option<Rect> {
        self.floating.iter().find(|(w, _)| *w == id).map(|(_, r)| *r)
    }

    fn float_mut(&mut self, id: WindowId) -> Option<&mut Rect> {
        self.floating.iter_mut().find(|(w, _)| *w == id).map(|(_, r)| r)
    }

    /// Focuses a window: raises it if floating, and leaves any zoom that
    /// would hide it.
    fn touch(&mut self, id: WindowId) {
        self.history.retain(|w| *w != id);
        self.history.push(id);
        if let Some(i) = self.floating.iter().position(|(w, _)| *w == id) {
            self.floating[i..].rotate_left(1);
        } else if self.zoom.is_some_and(|(w, _)| w != id) {
            self.zoom = None;
        }
    }

    fn insert_tiled(&mut self, id: WindowId, area: Rect, params: &LayoutParams) {
        let axis = self.next_split.take();
        // Split the last focused tile, even if a floating window has focus.
        let target = self.history.iter().rev().find(|w| self.tree.contains(**w)).copied();
        self.tree.insert(id, target, axis, area, params);
    }

    /// Takes a window out, returning its floating geometry if it had one.
    fn remove(&mut self, id: WindowId) -> Option<Rect> {
        let float = self.float(id);
        self.tree.remove(id);
        self.floating.retain(|(w, _)| *w != id);
        self.history.retain(|w| *w != id);
        if self.zoom.is_some_and(|(w, _)| w == id) {
            self.zoom = None;
        }
        float
    }
}

/// Geometry for a tile that floats for the first time: three quarters of its
/// size, in the same place.
fn default_float(tile: Rect) -> Rect {
    Rect { w: tile.w * 3 / 4, h: tile.h * 3 / 4, ..tile }.centered_on(tile.center())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    Tiled,
    Floating,
    Maximized,
    Fullscreen,
}

/// Where a visible window belongs on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Placement {
    pub window_id: WindowId,
    pub rect: Rect,
    pub kind: WindowKind,
}

/// Single-output model. Multiple outputs are still to come in M2.
#[derive(Debug, Clone)]
pub struct Model {
    params: LayoutParams,
    /// The whole output.
    output: Rect,
    /// The part of it not reserved by bars.
    area: Rect,
    workspaces: BTreeMap<WorkspaceId, Workspace>,
    active: WorkspaceId,
    /// Last floating geometry of windows that are now tiled.
    remembered: BTreeMap<WindowId, Rect>,
    /// Hidden scratchpad windows, next to be shown first.
    scratchpad: Vec<(WindowId, Rect)>,
    /// Windows on a workspace that came from the scratchpad.
    scratch_shown: BTreeSet<WindowId>,
    /// Always floating.
    sticky: BTreeSet<WindowId>,
    next_window: u64,
    revision: u64,
}

impl Model {
    pub fn new(area: Rect, params: LayoutParams) -> Self {
        let active = WorkspaceId(1);
        Self {
            params,
            output: area,
            area,
            workspaces: BTreeMap::from([(active, Workspace::default())]),
            active,
            remembered: BTreeMap::new(),
            scratchpad: Vec::new(),
            scratch_shown: BTreeSet::new(),
            sticky: BTreeSet::new(),
            next_window: 1,
            revision: 0,
        }
    }

    /// Increments on every committed change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn active_workspace(&self) -> WorkspaceId {
        self.active
    }

    /// Workspaces with their tiled trees and floating windows, bottom first.
    pub fn workspaces(&self) -> impl Iterator<Item = (WorkspaceId, &Tree, &[(WindowId, Rect)])> {
        self.workspaces.iter().map(|(id, ws)| (*id, &ws.tree, ws.floating.as_slice()))
    }

    pub fn workspace_of(&self, id: WindowId) -> Option<WorkspaceId> {
        self.workspaces.iter().find(|(_, ws)| ws.contains(id)).map(|(n, _)| *n)
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.current().focused()
    }

    fn current(&self) -> &Workspace {
        // `active` always has an entry: see `select` and `drop_empty`.
        &self.workspaces[&self.active]
    }

    fn current_mut(&mut self) -> &mut Workspace {
        self.workspaces.entry(self.active).or_default()
    }

    /// Target geometry of every visible window, bottom to top.
    ///
    /// Under a fullscreen window nothing is shown, and above it only a
    /// floating window that has focus, such as the application's own dialog.
    pub fn placements(&self) -> Vec<Placement> {
        let ws = self.current();
        let place = |window_id, rect, kind| Placement { window_id, rect, kind };
        let mut out: Vec<Placement> = match ws.zoom {
            None => ws
                .tree
                .layout(self.area, &self.params)
                .into_iter()
                .map(|(id, rect)| place(id, rect, WindowKind::Tiled))
                .collect(),
            Some((id, Zoom::Maximized)) => {
                let rect = self.area.inset(self.params.gap_outer);
                vec![place(id, rect, WindowKind::Maximized)]
            }
            Some((id, Zoom::Fullscreen)) => vec![place(id, self.output, WindowKind::Fullscreen)],
        };
        for (id, rect) in &ws.floating {
            let shown = match ws.zoom {
                Some((zoomed, _)) if zoomed == *id => false,
                Some((_, Zoom::Fullscreen)) => ws.focused() == Some(*id),
                _ => true,
            };
            if shown {
                out.push(place(*id, *rect, WindowKind::Floating));
            }
        }
        out
    }

    pub fn placement(&self, id: WindowId) -> Option<Placement> {
        self.placements().into_iter().find(|p| p.window_id == id)
    }

    /// Whether a divider or, for a floating window, a free edge can be moved.
    pub fn can_move_edge(&self, id: WindowId, edge: Direction) -> bool {
        let ws = self.current();
        let zoomed = ws.zoom.is_some_and(|(w, _)| w == id);
        !zoomed && (ws.float(id).is_some() || ws.tree.has_divider(id, edge))
    }

    /// Sets the output's rectangle; all of it is usable until told otherwise.
    pub fn set_area(&mut self, area: Rect) {
        if self.output != area {
            self.output = area;
            self.revision += 1;
        }
        self.set_usable(area);
    }

    pub fn set_params(&mut self, params: LayoutParams) {
        if self.params != params {
            self.params = params;
            self.revision += 1;
        }
    }

    /// Sets the part of the output that bars leave free.
    pub fn set_usable(&mut self, area: Rect) -> bool {
        if self.area == area {
            return false;
        }
        self.area = area;
        for ws in self.workspaces.values_mut() {
            for (_, rect) in &mut ws.floating {
                *rect = rect.keep_reachable(area, FLOAT_REACH);
            }
        }
        self.revision += 1;
        true
    }

    /// Adds a tiled window to the active workspace and focuses it. If a
    /// window is fullscreen, the new one goes behind it without focus.
    pub fn add_window(&mut self) -> WindowId {
        let id = self.new_id();
        let (area, params) = (self.area, self.params);
        let ws = self.current_mut();
        ws.insert_tiled(id, area, &params);
        if matches!(ws.zoom, Some((_, Zoom::Fullscreen))) {
            ws.history.insert(0, id);
        } else {
            ws.touch(id);
        }
        id
    }

    /// Adds a floating window of this outer size, centred on `over` (its
    /// parent) or on the output, and focuses it.
    pub fn add_floating(&mut self, w: i32, h: i32, over: Option<WindowId>) -> WindowId {
        let id = self.new_id();
        let around = over.and_then(|o| self.placement(o)).map_or(self.area, |p| p.rect);
        let rect = Rect::new(0, 0, w.max(1), h.max(1)).centered_on(around.center());
        let rect = rect.fit_into(self.area);
        let ws = self.current_mut();
        ws.floating.push((id, rect));
        ws.touch(id);
        id
    }

    fn new_id(&mut self) -> WindowId {
        let id = WindowId(self.next_window);
        self.next_window += 1;
        self.revision += 1;
        id
    }

    pub fn remove_window(&mut self, id: WindowId) -> bool {
        if let Some(ws) = self.workspaces.values_mut().find(|ws| ws.contains(id)) {
            ws.remove(id);
        } else if self.is_in_scratchpad(id) {
            self.scratchpad.retain(|(w, _)| *w != id);
        } else {
            return false;
        }
        self.remembered.remove(&id);
        self.sticky.remove(&id);
        self.scratch_shown.remove(&id);
        self.drop_empty();
        self.revision += 1;
        true
    }

    /// Records the outer size a floating client settled on by itself. The
    /// edges in `anchor` stay where they are. Returns whether it changed.
    pub fn float_resized(&mut self, id: WindowId, w: i32, h: i32, anchor: &[Direction]) -> bool {
        let Some(rect) = self.workspaces.values_mut().find_map(|ws| ws.float_mut(id)) else {
            return false;
        };
        if (rect.w, rect.h) == (w, h) {
            return false;
        }
        if anchor.contains(&Direction::Right) {
            rect.x += rect.w - w;
        }
        if anchor.contains(&Direction::Down) {
            rect.y += rect.h - h;
        }
        (rect.w, rect.h) = (w, h);
        self.revision += 1;
        true
    }

    /// Sets or clears a zoom at a client's request. Granted only on the
    /// active workspace; a hidden window must not be able to come forward.
    pub fn set_zoom(&mut self, id: WindowId, zoom: Option<Zoom>) -> bool {
        let ws = self.current_mut();
        let current = ws.zoom.filter(|(w, _)| *w == id).map(|(_, z)| z);
        if !ws.contains(id) || current == zoom {
            return false;
        }
        ws.zoom = zoom.map(|z| (id, z));
        if zoom.is_some() {
            ws.touch(id);
        }
        self.revision += 1;
        true
    }

    /// Where a window dropped at this point would go, if anywhere.
    pub fn drop_target(&self, dragged: WindowId, x: f64, y: f64) -> Option<DropTarget> {
        let ws = self.current();
        let hidden = self.workspace_of(dragged).is_none();
        if hidden || ws.zoom.is_some() || !self.area.contains(x, y) {
            return None;
        }
        let others = ws.tree.windows().iter().any(|w| *w != dragged);
        if !others {
            // Nothing to aim at; useful only when coming from elsewhere.
            return (!ws.tree.contains(dragged))
                .then_some(DropTarget::Workspace { side: Direction::Right });
        }

        // Workspace edges win over the tiles beneath them.
        let a = self.area;
        let nearest = [
            (x - a.x as f64, Direction::Left),
            ((a.x + a.w) as f64 - x, Direction::Right),
            (y - a.y as f64, Direction::Up),
            ((a.y + a.h) as f64 - y, Direction::Down),
        ]
        .into_iter()
        .min_by(|p, q| p.0.total_cmp(&q.0));
        if let Some((distance, side)) = nearest
            && distance < WORKSPACE_EDGE as f64
        {
            return Some(DropTarget::Workspace { side });
        }

        let (window_id, r) =
            ws.tree.layout(self.area, &self.params).into_iter().find(|(_, r)| r.contains(x, y))?;
        if window_id == dragged {
            return None;
        }
        // Position within the tile, from -1 to 1 on both axes.
        let u = 2.0 * (x - r.x as f64) / r.w as f64 - 1.0;
        let v = 2.0 * (y - r.y as f64) / r.h as f64 - 1.0;
        if u.abs().max(v.abs()) < 0.4 {
            let same_workspace = ws.tree.contains(dragged);
            return same_workspace.then_some(DropTarget::Swap { window_id });
        }
        let side = match (u.abs() > v.abs(), u > 0.0, v > 0.0) {
            (true, false, _) => Direction::Left,
            (true, true, _) => Direction::Right,
            (false, _, false) => Direction::Up,
            (false, _, true) => Direction::Down,
        };
        Some(DropTarget::Edge { window_id, side })
    }

    /// The rectangle a window would get from [`Command::Place`]. Computed by
    /// doing it on a copy, so it cannot disagree with the real thing.
    pub fn preview(&self, window_id: WindowId, target: DropTarget) -> Option<Rect> {
        let mut trial = self.clone();
        trial.apply(&Command::Place { window_id, target }).ok()?;
        trial.placement(window_id).map(|p| p.rect)
    }

    /// Validates and commits one command. Errors leave the state untouched.
    pub fn apply(&mut self, command: &Command) -> Result<Outcome, CommandError> {
        let changed = match *command {
            Command::Focus { window_id } => self.focus(window_id)?,
            Command::FocusDirection { direction } => {
                self.with_neighbor(direction, |ws, _, other, _| {
                    ws.touch(other);
                    true
                })
            }
            Command::FocusOtherLayer {} => self.focus_other_layer(),
            Command::Swap { direction } => {
                self.with_neighbor(direction, |ws, id, other, _| ws.tree.swap(id, other))
            }
            Command::Move { direction } => self.move_focused(direction),
            Command::Place { window_id, target } => self.place(window_id, target)?,
            Command::MoveToWorkspace { workspace } => {
                if workspace.0 == 0 {
                    return Err(CommandError::InvalidWorkspace(workspace));
                }
                self.focused().is_some_and(|id| self.send_to(id, workspace))
            }
            Command::ToggleFloating {} => self.toggle_floating(),
            Command::ToggleSticky {} => self.toggle_sticky(),
            Command::MoveToScratchpad {} => self.hide_in_scratchpad(),
            Command::ToggleScratchpad {} => self.toggle_scratchpad(),
            Command::MoveFloating { window_id, x, y } => {
                let area = self.area;
                let workspace =
                    self.workspace_of(window_id).ok_or(CommandError::NoSuchWindow(window_id))?;
                let rect = self
                    .workspaces
                    .get_mut(&workspace)
                    .and_then(|ws| ws.float_mut(window_id))
                    .ok_or(CommandError::NotFloating(window_id))?;
                let moved = Rect { x, y, ..*rect }.keep_reachable(area, FLOAT_REACH);
                std::mem::replace(rect, moved) != moved
            }
            Command::ToggleMaximized {} => self.toggle_zoom(Zoom::Maximized),
            Command::ToggleFullscreen {} => self.toggle_zoom(Zoom::Fullscreen),
            Command::Resize { direction, amount } => self.resize_focused(direction, amount)?,
            Command::MoveEdge { window_id, edge, delta } => {
                self.move_edge(window_id, edge, delta)?
            }
            Command::SplitNext { axis } => {
                std::mem::replace(&mut self.current_mut().next_split, axis) != axis
            }
            Command::SelectWorkspace { workspace } => self.select(workspace)?,
        };
        if !changed {
            return Ok(Outcome::Unchanged);
        }
        self.revision += 1;
        Ok(Outcome::Changed)
    }

    /// Runs `f` on the focused tile and its neighbour, if both exist.
    fn with_neighbor(
        &mut self,
        direction: Direction,
        f: impl FnOnce(&mut Workspace, WindowId, WindowId, f64) -> bool,
    ) -> bool {
        let (area, params) = (self.area, self.params);
        let ws = self.current_mut();
        // While zoomed, the neighbours are hidden: do not act on them.
        let Some(id) = ws.focused().filter(|_| ws.zoom.is_none()) else {
            return false;
        };
        match ws.tree.neighbor(id, direction, area, &params) {
            Some(other) => f(ws, id, other, params.split_ratio),
            None => false,
        }
    }

    fn move_focused(&mut self, direction: Direction) -> bool {
        let area = self.area;
        let ws = self.current_mut();
        if ws.zoom.is_none()
            && let Some(id) = ws.focused()
            && let Some(rect) = ws.float_mut(id)
        {
            let step = if direction.is_forward() { FLOAT_STEP } else { -FLOAT_STEP };
            let mut moved = *rect;
            match direction.axis() {
                Axis::Horizontal => moved.x += step,
                Axis::Vertical => moved.y += step,
            }
            let moved = moved.keep_reachable(area, FLOAT_REACH);
            return std::mem::replace(rect, moved) != moved;
        }
        self.with_neighbor(direction, |ws, id, other, ratio| {
            ws.tree.remove(id);
            ws.tree.insert_beside(id, other, direction, ratio)
        })
    }

    fn focus(&mut self, id: WindowId) -> Result<bool, CommandError> {
        if self.is_in_scratchpad(id) {
            self.show_from_scratchpad(id);
            return Ok(true);
        }
        let workspace = self.workspace_of(id).ok_or(CommandError::NoSuchWindow(id))?;
        if self.focused() == Some(id) {
            return Ok(false);
        }
        self.select(workspace)?;
        self.current_mut().touch(id);
        Ok(true)
    }

    fn focus_other_layer(&mut self) -> bool {
        let ws = self.current_mut();
        let Some(focused) = ws.focused() else {
            return false;
        };
        let floating = ws.float(focused).is_some();
        let other = ws.history.iter().rev().find(|w| ws.float(**w).is_some() != floating).copied();
        if let Some(id) = other {
            ws.touch(id);
        }
        other.is_some()
    }

    fn place(&mut self, id: WindowId, target: DropTarget) -> Result<bool, CommandError> {
        let source = self.workspace_of(id).ok_or(CommandError::NoSuchWindow(id))?;
        let ratio = self.params.split_ratio;
        let tree = &self.current().tree;
        match target {
            DropTarget::Edge { window_id, .. } | DropTarget::Swap { window_id }
                if window_id == id || !tree.contains(window_id) =>
            {
                return Err(CommandError::InvalidTarget);
            }
            DropTarget::Swap { .. } if !tree.contains(id) => {
                return Err(CommandError::InvalidTarget);
            }
            _ => {}
        }
        if let DropTarget::Swap { window_id } = target {
            let ws = self.current_mut();
            ws.tree.swap(id, window_id);
            ws.touch(id);
            return Ok(true);
        }

        let float = self.workspaces.get_mut(&source).and_then(|ws| ws.remove(id));
        if let Some(rect) = float {
            self.remembered.insert(id, rect);
        }
        self.sticky.remove(&id);
        self.scratch_shown.remove(&id);
        let ws = self.current_mut();
        match target {
            DropTarget::Edge { window_id, side } => {
                ws.tree.insert_beside(id, window_id, side, ratio)
            }
            DropTarget::Workspace { side } => ws.tree.insert_at_root(id, side, ratio),
            DropTarget::Swap { .. } => unreachable!("handled above"),
        };
        ws.touch(id);
        self.drop_empty();
        Ok(true)
    }

    fn toggle_floating(&mut self) -> bool {
        let (area, params) = (self.area, self.params);
        let Some(id) = self.focused() else {
            return false;
        };
        let remembered = self.remembered.remove(&id);
        let ws = self.current_mut();
        // Whichever window is zoomed, the result should be visible.
        ws.zoom = None;
        if let Some(rect) = ws.float(id) {
            ws.floating.retain(|(w, _)| *w != id);
            ws.insert_tiled(id, area, &params);
            self.remembered.insert(id, rect);
            self.sticky.remove(&id);
            self.scratch_shown.remove(&id);
        } else {
            let tile = ws.tree.rect_of(id, area, &params).unwrap_or(area);
            let rect = remembered.unwrap_or_else(|| default_float(tile));
            ws.tree.remove(id);
            ws.floating.push((id, rect.keep_reachable(area, FLOAT_REACH)));
        }
        true
    }

    fn toggle_sticky(&mut self) -> bool {
        let Some(id) = self.focused().filter(|id| self.current().float(*id).is_some()) else {
            return false;
        };
        if !self.sticky.remove(&id) {
            self.sticky.insert(id);
        }
        true
    }

    pub fn is_sticky(&self, id: WindowId) -> bool {
        self.sticky.contains(&id)
    }

    /// Whether a window is hidden in the scratchpad right now.
    pub fn is_in_scratchpad(&self, id: WindowId) -> bool {
        self.scratchpad.iter().any(|(w, _)| *w == id)
    }

    fn hide_in_scratchpad(&mut self) -> bool {
        let Some(id) = self.focused() else {
            return false;
        };
        let (area, params) = (self.area, self.params);
        let remembered = self.remembered.remove(&id);
        let ws = self.current_mut();
        let tile = ws.tree.rect_of(id, area, &params).unwrap_or(area);
        let float = ws.remove(id).or(remembered).unwrap_or_else(|| default_float(tile));
        self.scratch_shown.remove(&id);
        self.sticky.remove(&id);
        self.scratchpad.push((id, float));
        true
    }

    fn show_from_scratchpad(&mut self, id: WindowId) {
        let Some(i) = self.scratchpad.iter().position(|(w, _)| *w == id) else {
            return;
        };
        let (_, rect) = self.scratchpad.remove(i);
        let rect = rect.keep_reachable(self.area, FLOAT_REACH);
        self.scratch_shown.insert(id);
        let ws = self.current_mut();
        ws.floating.push((id, rect));
        ws.touch(id);
    }

    fn toggle_scratchpad(&mut self) -> bool {
        let shown = |id: &WindowId| self.scratch_shown.contains(id);
        if self.focused().is_some_and(|id| shown(&id)) {
            return self.hide_in_scratchpad();
        }
        // One left open here is focused; one left elsewhere is fetched.
        let here = self.current().history.iter().rev().find(|id| shown(id)).copied();
        if let Some(id) = here {
            self.current_mut().touch(id);
            return true;
        }
        if let Some(id) = self.scratch_shown.first().copied() {
            let source = self.workspaces.values_mut().find(|ws| ws.contains(id));
            if let Some(rect) = source.and_then(|ws| ws.remove(id)) {
                self.scratchpad.push((id, rect));
                self.show_from_scratchpad(id);
                self.drop_empty();
                return true;
            }
        }
        let next = self.scratchpad.first().map(|(id, _)| *id);
        if let Some(id) = next {
            self.show_from_scratchpad(id);
        }
        next.is_some()
    }

    fn toggle_zoom(&mut self, zoom: Zoom) -> bool {
        let Some(id) = self.focused() else {
            return false;
        };
        let ws = self.current_mut();
        ws.zoom = if ws.zoom == Some((id, zoom)) { None } else { Some((id, zoom)) };
        true
    }

    fn resize_focused(&mut self, dir: Direction, amount: i32) -> Result<bool, CommandError> {
        if amount <= 0 {
            return Err(CommandError::InvalidAmount(amount));
        }
        let (area, params) = (self.area, self.params);
        let ws = self.current_mut();
        let Some(id) = ws.focused().filter(|_| ws.zoom.is_none()) else {
            return Ok(false);
        };
        if ws.float(id).is_some() {
            let forward = dir.is_forward();
            let edge = if forward { dir } else { dir.opposite() };
            return self.move_edge(id, edge, if forward { amount } else { -amount });
        }
        let outcome = ws.tree.resize(id, dir, amount, area, &params);
        Ok(matches!(outcome, ResizeOutcome::Moved(_)))
    }

    fn move_edge(&mut self, id: WindowId, edge: Direction, d: i32) -> Result<bool, CommandError> {
        if self.workspace_of(id).is_none() {
            return Err(CommandError::NoSuchWindow(id));
        }
        let (area, params) = (self.area, self.params);
        let ws = self.current_mut();
        if !ws.contains(id) {
            return Err(CommandError::NotVisible(id));
        }
        if ws.zoom.is_some() {
            return Ok(false);
        }
        let Some(rect) = ws.float_mut(id) else {
            let outcome = ws.tree.move_edge(id, edge, d, area, &params);
            return Ok(matches!(outcome, ResizeOutcome::Moved(_)));
        };
        let old = *rect;
        // Bounded so that hostile IPC values cannot overflow.
        let d = d.clamp(-area.w.max(area.h), area.w.max(area.h));
        match edge {
            Direction::Right => rect.w = (rect.w + d).clamp(MIN_TILE, area.w.max(MIN_TILE)),
            Direction::Down => rect.h = (rect.h + d).clamp(MIN_TILE, area.h.max(MIN_TILE)),
            Direction::Left => {
                let w = (rect.w - d).clamp(MIN_TILE, area.w.max(MIN_TILE));
                rect.x += rect.w - w;
                rect.w = w;
            }
            Direction::Up => {
                let h = (rect.h - d).clamp(MIN_TILE, area.h.max(MIN_TILE));
                rect.y += rect.h - h;
                rect.h = h;
            }
        }
        *rect = rect.keep_reachable(area, FLOAT_REACH);
        Ok(*rect != old)
    }

    fn select(&mut self, workspace: WorkspaceId) -> Result<bool, CommandError> {
        if workspace.0 == 0 {
            return Err(CommandError::InvalidWorkspace(workspace));
        }
        if workspace == self.active {
            return Ok(false);
        }
        // Sticky windows come along, without taking focus from what is there.
        let mut carried = Vec::new();
        let sticky = &self.sticky;
        if let Some(ws) = self.workspaces.get_mut(&self.active) {
            let ids: Vec<_> = ws.floating.iter().map(|(w, _)| *w).collect();
            for id in ids.into_iter().filter(|id| sticky.contains(id)) {
                carried.extend(ws.remove(id).map(|rect| (id, rect)));
            }
        }
        let ws = self.workspaces.entry(workspace).or_default();
        for (id, rect) in carried {
            ws.floating.push((id, rect));
            ws.history.insert(0, id);
        }
        self.active = workspace;
        self.drop_empty();
        Ok(true)
    }

    /// Moves a window to another workspace without following it there.
    pub fn assign(&mut self, id: WindowId, workspace: WorkspaceId) {
        if workspace.0 > 0 && self.send_to(id, workspace) {
            self.revision += 1;
        }
    }

    fn send_to(&mut self, id: WindowId, workspace: WorkspaceId) -> bool {
        let Some(source) = self.workspace_of(id).filter(|source| *source != workspace) else {
            return false;
        };
        let (area, params) = (self.area, self.params);
        // Being sent to one workspace contradicts being on all of them.
        self.sticky.remove(&id);
        let float = self.workspaces.get_mut(&source).and_then(|ws| ws.remove(id));
        let ws = self.workspaces.entry(workspace).or_default();
        match float {
            Some(rect) => ws.floating.push((id, rect)),
            None => ws.insert_tiled(id, area, &params),
        }
        ws.touch(id);
        self.drop_empty();
        true
    }

    fn drop_empty(&mut self) {
        let active = self.active;
        self.workspaces.retain(|id, ws| *id == active || !ws.is_empty());
    }
}
