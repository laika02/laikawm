//! Authoritative window-management state and the single command entry point.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    Axis, Direction, LayoutParams, MIN_TILE, Rect, ResizeOutcome, Tabs, Tree,
    tree::{Node, RowChange},
};

/// Pixels a floating window moves per directional move command.
const FLOAT_STEP: i32 = 40;
/// Part of a floating window that must stay on screen.
const FLOAT_REACH: i32 = 48;
/// How many workspaces to remember for going back.
const RECENT_WORKSPACES: usize = 32;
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

/// Identifies a connected output. Never reused: a screen that is plugged in
/// again gets a new id, and is recognised by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OutputId(pub u64);

/// Where a dragged tile would land.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DropTarget {
    /// Against one edge of a tile, whatever that tile's shape.
    Edge { window_id: WindowId, side: Direction },
    /// Exchange places with a tile.
    Swap { window_id: WindowId },
    /// Against one edge of a visible workspace, spanning its full length.
    /// Without a number, the active one.
    Workspace {
        side: Direction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceId>,
    },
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
    /// Makes the focused window float, or tiles it; no change if it is so.
    #[serde(rename = "window.set_floating")]
    SetFloating { floating: bool },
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
    /// Puts the focused tile and its neighbour that way into one group.
    #[serde(rename = "tabs.join")]
    JoinTabs { direction: Direction },
    /// Gives the focused tab a tile of its own, beside its group.
    #[serde(rename = "tabs.detach")]
    DetachTab {},
    /// Gives every tab of the focused group a tile of its own.
    #[serde(rename = "tabs.ungroup")]
    Ungroup {},
    /// Shows the next tab, after the last one the first.
    #[serde(rename = "tabs.next")]
    NextTab {},
    #[serde(rename = "tabs.previous")]
    PreviousTab {},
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
    /// Makes the next tiled window split the other way than it would have.
    #[serde(rename = "layout.toggle_split_next")]
    ToggleSplitNext {},
    #[serde(rename = "workspace.select")]
    SelectWorkspace { workspace: WorkspaceId },
    /// Selects the existing workspace with the next higher number, after
    /// the highest the lowest.
    #[serde(rename = "workspace.next")]
    NextWorkspace {},
    #[serde(rename = "workspace.previous")]
    PreviousWorkspace {},
    /// Returns to the workspace that was active before this one.
    #[serde(rename = "workspace.back_and_forth")]
    BackAndForth {},
    /// Moves the active workspace to the next output that way, with focus.
    #[serde(rename = "workspace.move_to_output")]
    MoveWorkspaceToOutput { direction: Direction },
    /// Exchanges the active workspace with the one visible that way.
    #[serde(rename = "workspace.swap_with_output")]
    SwapWithOutput { direction: Direction },
    /// Sends the focused window to the workspace visible that way.
    #[serde(rename = "window.move_to_output")]
    MoveToOutput { direction: Direction },
    #[serde(rename = "output.focus")]
    FocusOutput { output_id: OutputId },
    #[serde(rename = "output.focus_direction")]
    FocusOutputDirection { direction: Direction },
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
        "window.set_floating",
        "window.toggle_sticky",
        "window.move_to_scratchpad",
        "scratchpad.toggle",
        "window.move_floating",
        "window.toggle_maximized",
        "window.toggle_fullscreen",
        "tabs.join",
        "tabs.detach",
        "tabs.ungroup",
        "tabs.next",
        "tabs.previous",
        "layout.resize",
        "layout.move_edge",
        "layout.split_next",
        "layout.toggle_split_next",
        "workspace.select",
        "workspace.next",
        "workspace.previous",
        "workspace.back_and_forth",
        "workspace.move_to_output",
        "workspace.swap_with_output",
        "window.move_to_output",
        "output.focus",
        "output.focus_direction",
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
    NoSuchOutput(OutputId),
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
            Self::NoSuchOutput(id) => write!(f, "no output with id {}", id.0),
            Self::InvalidWorkspace(id) => write!(f, "invalid workspace number {}", id.0),
            Self::InvalidAmount(n) => write!(f, "resize amount must be positive, got {n}"),
            Self::InvalidTarget => write!(f, "target is not a tile on a visible workspace"),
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

#[derive(Debug, Clone)]
struct Workspace {
    output: OutputId,
    /// Name of the output it was on before that was unplugged.
    home: Option<String>,
    tree: Tree,
    /// Bottom to top.
    floating: Vec<(WindowId, Rect)>,
    /// Most recently focused last. Holds exactly the workspace's windows.
    /// In a group of tabs, the latest is the active one.
    history: Vec<WindowId>,
    /// How the first tile here will be split. Without tiles only.
    next_split: Option<Axis>,
    zoom: Option<(WindowId, Zoom)>,
}

impl Workspace {
    fn on(output: OutputId) -> Self {
        Self {
            output,
            home: None,
            tree: Tree::default(),
            floating: Vec::new(),
            history: Vec::new(),
            next_split: None,
            zoom: None,
        }
    }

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
        self.tree.activate(id);
        self.history.retain(|w| *w != id);
        self.history.push(id);
        if let Some(i) = self.floating.iter().position(|(w, _)| *w == id) {
            self.floating[i..].rotate_left(1);
        } else if self.zoom.is_some_and(|(w, _)| w != id) {
            self.zoom = None;
        }
    }

    /// The tile a new window splits: the last focused one, even if a
    /// floating window has focus.
    fn split_target(&self) -> Option<WindowId> {
        self.history.iter().rev().find(|w| self.tree.contains(**w)).copied()
    }

    /// Takes a window out, returning its floating geometry if it had one.
    fn remove(&mut self, id: WindowId) -> Option<Rect> {
        let float = self.float(id);
        let had_focus = self.focused() == Some(id);
        let next = self.untile(id);
        self.floating.retain(|(w, _)| *w != id);
        self.history.retain(|w| *w != id);
        // Closing a tab leads to the next one, not to another tile.
        if let Some(next) = next.filter(|_| had_focus) {
            self.history.retain(|w| *w != next);
            self.history.push(next);
        }
        if self.zoom.is_some_and(|(w, _)| w == id) {
            self.zoom = None;
        }
        float
    }

    /// Puts `new` in the place of `old`, focus included.
    fn replace(&mut self, old: WindowId, new: WindowId) {
        self.tree.replace(old, new);
        let floating = self.floating.iter_mut().map(|(w, _)| w);
        let zoomed = self.zoom.iter_mut().map(|(w, _)| w);
        let all = floating.chain(&mut self.history).chain(zoomed);
        all.filter(|w| **w == old).for_each(|w| *w = new);
    }

    /// Takes a window out of the tree. If it was in a group, returns the tab
    /// that is visible now: the one used last.
    fn untile(&mut self, id: WindowId) -> Option<WindowId> {
        let group = self.tree.tabs_of(id).map(|t| t.windows.clone()).unwrap_or_default();
        self.tree.remove(id);
        let next = self.history.iter().rev().find(|w| **w != id && group.contains(w)).copied();
        if let Some(next) = next {
            self.tree.activate(next);
        }
        next
    }

    /// Takes out a window along with any tabs in the same tile.
    fn take_tile(&mut self, id: WindowId) -> Option<Node> {
        let tile = self.tree.take(id)?;
        let members = tile.windows();
        self.history.retain(|w| !members.contains(w));
        if self.zoom.is_some_and(|(w, _)| members.contains(&w)) {
            self.zoom = None;
        }
        Some(tile)
    }
}

/// Geometry for a tile that floats for the first time: three quarters of its
/// size, in the same place.
fn default_float(tile: Rect) -> Rect {
    Rect { w: tile.w * 3 / 4, h: tile.h * 3 / 4, ..tile }.centered_on(tile.center())
}

/// Moves a floating window from one screen area to the same place in another.
fn carry(rect: Rect, from: Rect, to: Rect) -> Rect {
    let moved = Rect { x: rect.x - from.x + to.x, y: rect.y - from.y + to.y, ..rect };
    moved.keep_reachable(to, FLOAT_REACH)
}

/// Shows a floating window whose geometry was recorded some time ago,
/// perhaps on an output other than `area`.
fn bring(rect: Rect, area: Rect) -> Rect {
    let (x, y) = rect.center();
    if area.contains(x as f64, y as f64) {
        rect.keep_reachable(area, FLOAT_REACH)
    } else {
        rect.centered_on(area.center()).keep_reachable(area, FLOAT_REACH)
    }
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
    pub output_id: OutputId,
    pub rect: Rect,
    pub kind: WindowKind,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub id: OutputId,
    /// Stays the same when the same screen is plugged in again.
    pub name: String,
    pub rect: Rect,
    /// The part of `rect` not reserved by bars.
    pub usable: Rect,
    /// Its visible workspace.
    pub workspace: WorkspaceId,
    /// False for the stand-in kept while there is no output at all.
    pub connected: bool,
}

/// Windows, workspaces and outputs.
///
/// Every output shows exactly one workspace, and the focused output's is the
/// active one. `outputs` is never empty: the last one to go stays behind,
/// not connected, so that everything keeps its place until another arrives.
#[derive(Debug, Clone)]
pub struct Model {
    params: LayoutParams,
    outputs: Vec<Output>,
    focused_output: OutputId,
    /// What unplugged outputs were showing, by name.
    lost: BTreeMap<String, WorkspaceId>,
    workspaces: BTreeMap<WorkspaceId, Workspace>,
    /// Active workspaces, latest last. May name some that no longer exist.
    recent: Vec<WorkspaceId>,
    /// Whether directional focus continues on the next output.
    cross_outputs: bool,
    /// Whether going past the last workspace leads to a new one first.
    fresh_at_end: bool,
    /// Chosen split directions of windows, kept until changed.
    splits: BTreeMap<WindowId, Axis>,
    /// Last floating geometry of windows that are now tiled.
    remembered: BTreeMap<WindowId, Rect>,
    /// Hidden scratchpad windows, next to be shown first.
    scratchpad: Vec<(WindowId, Rect)>,
    /// Windows on a workspace that came from the scratchpad.
    scratch_shown: BTreeSet<WindowId>,
    /// Always floating.
    sticky: BTreeSet<WindowId>,
    /// Windows hidden behind the one that took their place, which is the key,
    /// and how they were zoomed. They are on no workspace.
    swallowed: BTreeMap<WindowId, (WindowId, Option<Zoom>)>,
    next_window: u64,
    next_output: u64,
    revision: u64,
}

impl Model {
    /// Starts without a connected output.
    pub fn new(params: LayoutParams) -> Self {
        let (workspace, id, rect) = (WorkspaceId(1), OutputId(0), Rect::new(0, 0, 1, 1));
        let absent =
            Output { id, name: String::new(), rect, usable: rect, workspace, connected: false };
        Self {
            params,
            outputs: vec![absent],
            focused_output: id,
            lost: BTreeMap::new(),
            workspaces: BTreeMap::from([(workspace, Workspace::on(id))]),
            recent: vec![workspace],
            cross_outputs: true,
            fresh_at_end: false,
            splits: BTreeMap::new(),
            remembered: BTreeMap::new(),
            scratchpad: Vec::new(),
            scratch_shown: BTreeSet::new(),
            sticky: BTreeSet::new(),
            swallowed: BTreeMap::new(),
            next_window: 1,
            next_output: 1,
            revision: 0,
        }
    }

    /// Increments on every committed change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn active_workspace(&self) -> WorkspaceId {
        self.output(self.focused_output).workspace
    }

    /// The connected outputs, oldest first.
    pub fn outputs(&self) -> impl Iterator<Item = &Output> {
        self.outputs.iter().filter(|o| o.connected)
    }

    pub fn focused_output(&self) -> OutputId {
        self.focused_output
    }

    pub fn output_at(&self, x: f64, y: f64) -> Option<OutputId> {
        self.outputs().find(|o| o.rect.contains(x, y)).map(|o| o.id)
    }

    fn output(&self, id: OutputId) -> &Output {
        // Ids held by the model are those of existing outputs; the fallback
        // only avoids a panic path.
        self.outputs.iter().find(|o| o.id == id).unwrap_or(&self.outputs[0])
    }

    fn output_mut(&mut self, id: OutputId) -> &mut Output {
        let i = self.outputs.iter().position(|o| o.id == id).unwrap_or(0);
        &mut self.outputs[i]
    }

    /// The usable area of the output a workspace is on, or would be created on.
    fn area_of(&self, workspace: WorkspaceId) -> Rect {
        let output = self.workspaces.get(&workspace).map_or(self.focused_output, |ws| ws.output);
        self.output(output).usable
    }

    /// The usable area of the focused output.
    fn area(&self) -> Rect {
        self.output(self.focused_output).usable
    }

    fn is_visible(&self, workspace: WorkspaceId) -> bool {
        self.outputs.iter().any(|o| o.workspace == workspace)
    }

    fn visible_workspace_of(&self, id: WindowId) -> Option<WorkspaceId> {
        self.workspace_of(id).filter(|ws| self.is_visible(*ws))
    }

    /// The workspace, created on the focused output if it does not exist.
    fn workspace_mut(&mut self, id: WorkspaceId) -> &mut Workspace {
        let output = self.focused_output;
        self.workspaces.entry(id).or_insert_with(|| Workspace::on(output))
    }

    /// Workspaces with their output, tiled tree and floating windows, bottom
    /// first.
    pub fn workspaces(
        &self,
    ) -> impl Iterator<Item = (WorkspaceId, OutputId, &Tree, &[(WindowId, Rect)])> {
        self.workspaces.iter().map(|(id, ws)| (*id, ws.output, &ws.tree, ws.floating.as_slice()))
    }

    pub fn workspace_of(&self, id: WindowId) -> Option<WorkspaceId> {
        self.workspaces.iter().find(|(_, ws)| ws.contains(id)).map(|(n, _)| *n)
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.current().focused()
    }

    fn current(&self) -> &Workspace {
        // Visible workspaces always exist: see `show` and `settle`.
        &self.workspaces[&self.active_workspace()]
    }

    fn current_mut(&mut self) -> &mut Workspace {
        self.workspace_mut(self.active_workspace())
    }

    /// Target geometry of every visible window, output by output, bottom to
    /// top.
    ///
    /// Under a fullscreen window nothing is shown, and above it only a
    /// floating window that has focus, such as the application's own dialog.
    pub fn placements(&self) -> Vec<Placement> {
        self.outputs.iter().flat_map(|o| self.placements_on(o)).collect()
    }

    fn placements_on(&self, output: &Output) -> Vec<Placement> {
        let Some(ws) = self.workspaces.get(&output.workspace) else {
            return Vec::new();
        };
        let output_id = output.id;
        let place = |window_id, rect, kind| Placement { window_id, output_id, rect, kind };
        let mut out: Vec<Placement> = match ws.zoom {
            None => ws
                .tree
                .layout(output.usable, &self.params)
                .into_iter()
                .map(|(id, rect)| place(id, rect, WindowKind::Tiled))
                .collect(),
            Some((id, Zoom::Maximized)) => {
                let rect = output.usable.inset(self.params.gap_outer);
                vec![place(id, rect, WindowKind::Maximized)]
            }
            Some((id, Zoom::Fullscreen)) => vec![place(id, output.rect, WindowKind::Fullscreen)],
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
        let Some(ws) = self.visible_workspace_of(id).and_then(|w| self.workspaces.get(&w)) else {
            return false;
        };
        let zoomed = ws.zoom.is_some_and(|(w, _)| w == id);
        !zoomed && (ws.float(id).is_some() || ws.tree.has_divider(id, edge))
    }

    /// Connects an output. Workspaces that were on it before it was unplugged
    /// return, unless the user has moved them since. The active workspace
    /// stays active, wherever it ends up.
    pub fn add_output(&mut self, name: &str, rect: Rect) -> OutputId {
        let id = OutputId(self.next_output);
        self.next_output += 1;
        let active = self.active_workspace();
        let absent = self.outputs.iter().find(|o| !o.connected).map(|o| o.id);
        let returning: Vec<_> = self
            .workspaces
            .iter()
            .filter(|(_, ws)| ws.home.as_deref() == Some(name) || Some(ws.output) == absent)
            .map(|(w, _)| *w)
            .collect();
        self.outputs.push(Output {
            id,
            name: name.into(),
            rect,
            usable: rect,
            workspace: active,
            connected: true,
        });
        for w in &returning {
            self.relocate(*w, id);
            if let Some(ws) = self.workspaces.get_mut(w)
                && ws.home.as_deref() == Some(name)
            {
                ws.home = None;
            }
        }
        self.outputs.retain(|o| Some(o.id) != absent);

        let last = self
            .lost
            .remove(name)
            .filter(|w| returning.contains(w) || !self.workspaces.contains_key(w));
        let shown = Some(active)
            .filter(|w| returning.contains(w))
            .or(last)
            .or_else(|| self.latest_on(id))
            .unwrap_or_else(|| self.unused_number());
        self.workspaces.entry(shown).or_insert_with(|| Workspace::on(id));
        self.output_mut(id).workspace = shown;
        self.focused_output = self.workspaces.get(&active).map_or(id, |ws| ws.output);
        self.settle();
        self.revision += 1;
        id
    }

    /// Disconnects an output. Its workspaces move to another one and remember
    /// where they came from. The active workspace stays active.
    pub fn remove_output(&mut self, id: OutputId) -> bool {
        let Some(gone) = self.outputs().find(|o| o.id == id).cloned() else {
            return false;
        };
        let active = self.active_workspace();
        self.lost.insert(gone.name.clone(), gone.workspace);
        let mut moving = Vec::new();
        for (w, ws) in self.workspaces.iter_mut().filter(|(_, ws)| ws.output == id) {
            ws.home.get_or_insert_with(|| gone.name.clone());
            moving.push(*w);
        }
        let heir = self.outputs().find(|o| o.id != id).map(|o| o.id);
        if let Some(heir) = heir {
            for w in moving {
                self.relocate(w, heir);
            }
            self.outputs.retain(|o| o.id != id);
            if active == gone.workspace {
                self.output_mut(heir).workspace = active;
                self.focused_output = heir;
            }
        } else {
            self.output_mut(id).connected = false;
        }
        self.settle();
        self.revision += 1;
        true
    }

    /// Moves or resizes an output. All of it is usable until told otherwise.
    pub fn set_output_rect(&mut self, id: OutputId, rect: Rect) -> bool {
        let Some(output) = self.outputs.iter_mut().find(|o| o.id == id && o.rect != rect) else {
            return false;
        };
        let old = std::mem::replace(&mut output.rect, rect);
        output.usable = rect;
        for ws in self.workspaces.values_mut().filter(|ws| ws.output == id) {
            for (_, r) in &mut ws.floating {
                *r = carry(*r, old, rect);
            }
        }
        self.revision += 1;
        true
    }

    /// Whether directional focus continues on the next output.
    pub fn set_cross_outputs(&mut self, cross: bool) {
        self.cross_outputs = cross;
    }

    /// Whether next and previous stop at a new workspace before wrapping
    /// around.
    pub fn set_fresh_at_end(&mut self, fresh: bool) {
        self.fresh_at_end = fresh;
    }

    /// Puts a workspace on another output without showing it there.
    fn relocate(&mut self, workspace: WorkspaceId, to: OutputId) {
        let (from, area) = (self.area_of(workspace), self.output(to).usable);
        if let Some(ws) = self.workspaces.get_mut(&workspace) {
            ws.output = to;
            for (_, rect) in &mut ws.floating {
                *rect = carry(*rect, from, area);
            }
        }
    }

    /// The most recently active workspace on an output.
    fn latest_on(&self, output: OutputId) -> Option<WorkspaceId> {
        let here = |w: &WorkspaceId| self.workspaces.get(w).is_some_and(|ws| ws.output == output);
        let any = || self.workspaces.keys().find(|w| here(w));
        self.recent.iter().rev().find(|w| here(w)).or_else(any).copied()
    }

    fn unused_number(&self) -> WorkspaceId {
        let mut n = 1;
        while self.workspaces.contains_key(&WorkspaceId(n)) {
            n += 1;
        }
        WorkspaceId(n)
    }

    /// Restores what must hold after any change: every output shows one of
    /// its own workspaces, sticky windows are visible, and no empty workspace
    /// lingers out of sight.
    fn settle(&mut self) {
        for i in 0..self.outputs.len() {
            let (id, shown) = (self.outputs[i].id, self.outputs[i].workspace);
            if self.workspaces.get(&shown).is_none_or(|ws| ws.output != id) {
                let next = self.latest_on(id).unwrap_or_else(|| self.unused_number());
                self.workspaces.entry(next).or_insert_with(|| Workspace::on(id));
                self.outputs[i].workspace = next;
            }
        }

        // Sticky windows come along, without taking focus from what is there.
        for id in self.sticky.clone() {
            let Some(hidden) = self.workspace_of(id).filter(|w| !self.is_visible(*w)) else {
                continue;
            };
            let Some(ws) = self.workspaces.get_mut(&hidden) else { continue };
            let output = ws.output;
            let Some(rect) = ws.remove(id) else { continue };
            let shown = self.output(output).workspace;
            let ws = self.workspace_mut(shown);
            ws.floating.push((id, rect));
            ws.history.insert(0, id);
        }

        let outputs = &self.outputs;
        self.workspaces
            .retain(|id, ws| !ws.is_empty() || outputs.iter().any(|o| o.workspace == *id));

        let active = self.active_workspace();
        if self.recent.last() != Some(&active) {
            self.recent.retain(|w| *w != active);
            self.recent.push(active);
            let excess = self.recent.len().saturating_sub(RECENT_WORKSPACES);
            self.recent.drain(..excess);
        }
    }

    /// The nearest output in a direction. Outputs level with this one win
    /// over those that lie diagonally.
    fn output_beside(&self, direction: Direction) -> Option<OutputId> {
        let here = self.output(self.focused_output).rect;
        let axis = direction.axis();
        let across = if axis == Axis::Horizontal { Axis::Vertical } else { Axis::Horizontal };
        let (start, end) = here.span(axis);
        let (low, high) = here.span(across);
        self.outputs()
            .filter(|o| o.id != self.focused_output)
            .filter_map(|o| {
                let (s, e) = o.rect.span(axis);
                let distance = if direction.is_forward() { s - end } else { start - e };
                let (l, h) = o.rect.span(across);
                let aside = (l - high).max(low - h);
                // Overlapping outputs count as neither side of each other.
                (distance >= 0).then_some(((aside >= 0, distance, aside.max(0), o.id), o.id))
            })
            .min_by_key(|(key, _)| *key)
            .map(|(_, id)| id)
    }

    pub fn set_params(&mut self, params: LayoutParams) {
        if self.params != params {
            self.params = params;
            self.revision += 1;
        }
    }

    /// Sets the part of the output that bars leave free.
    pub fn set_usable(&mut self, id: OutputId, area: Rect) -> bool {
        let Some(output) = self.outputs.iter_mut().find(|o| o.id == id && o.usable != area) else {
            return false;
        };
        output.usable = area;
        for ws in self.workspaces.values_mut().filter(|ws| ws.output == id) {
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
        self.insert_tiled(self.active_workspace(), id);
        let ws = self.current_mut();
        if matches!(ws.zoom, Some((_, Zoom::Fullscreen))) {
            ws.history.insert(0, id);
        } else {
            ws.touch(id);
        }
        id
    }

    /// Adds a floating window of this outer size. It appears over its parent
    /// `over` if that is visible, without taking focus from another output;
    /// otherwise in the middle of the focused one.
    pub fn add_floating(&mut self, w: i32, h: i32, over: Option<WindowId>) -> WindowId {
        let id = self.new_id();
        let parent = over.and_then(|o| self.placement(o));
        let output = parent.map_or(self.focused_output, |p| p.output_id);
        let Output { usable: area, workspace, .. } = *self.output(output);
        let around = parent.map_or(area, |p| p.rect);
        let rect = Rect::new(0, 0, w.max(1), h.max(1)).centered_on(around.center());
        let rect = rect.fit_into(area);
        let ws = self.workspace_mut(workspace);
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

    /// Which way a tile will be split if nobody chose a direction.
    fn default_split(&self, workspace: WorkspaceId, target: Option<WindowId>) -> Axis {
        let area = self.area_of(workspace);
        let tree = self.workspaces.get(&workspace).map(|ws| &ws.tree);
        let around = target.and_then(|t| tree?.split_around(t)).filter(|_| self.params.manual);
        let tile = target.filter(|_| !self.params.manual);
        let rect = tile.and_then(|t| tree?.rect_of(t, area, &self.params)).unwrap_or(area);
        let by_shape = if rect.w >= rect.h { Axis::Horizontal } else { Axis::Vertical };
        around.unwrap_or(by_shape)
    }

    fn insert_tiled(&mut self, workspace: WorkspaceId, id: WindowId) {
        let (area, params) = (self.area_of(workspace), self.params);
        let target = self.workspaces.get(&workspace).and_then(Workspace::split_target);
        let chosen = target.and_then(|t| self.splits.get(&t)).copied();
        let axis = chosen.unwrap_or_else(|| self.default_split(workspace, target));
        let ws = self.workspace_mut(workspace);
        let next = ws.next_split.take();
        ws.tree.insert(id, target, Some(axis), area, &params);
        if params.manual {
            ws.tree.share_row(id, RowChange::JoinedAfter, area, &params);
        }
        if let Some(axis) = next {
            self.splits.insert(id, axis);
        }
    }

    /// Before a window leaves its tile: lets the rest of its row share the
    /// space, rather than one neighbour getting all of it.
    fn make_way(&mut self, id: WindowId) {
        let params = self.params;
        let Some(workspace) = self.workspace_of(id).filter(|_| params.manual) else { return };
        let area = self.area_of(workspace);
        let ws = self.workspace_mut(workspace);
        if ws.tree.tabs_of(id).is_none() {
            ws.tree.share_row(id, RowChange::Leaving, area, &params);
        }
    }

    /// Adds a window that takes the exact place of `host`, which is hidden
    /// until the new one closes. `None` if `host` is on no workspace.
    pub fn add_swallowing(&mut self, host: WindowId) -> Option<WindowId> {
        let workspace = self.workspace_of(host)?;
        let zoom = self.workspaces[&workspace].zoom.filter(|(w, _)| *w == host).map(|(_, z)| z);
        let id = self.new_id();
        self.replace(host, id);
        self.swallowed.insert(id, (host, zoom));
        Some(id)
    }

    /// Whether a window is hidden behind one that took its place.
    pub fn is_swallowed(&self, id: WindowId) -> bool {
        self.swallowed.values().any(|(w, _)| *w == id)
    }

    /// Gives the place of `old` and everything chosen for it to `new`.
    fn replace(&mut self, old: WindowId, new: WindowId) {
        for ws in self.workspaces.values_mut() {
            ws.replace(old, new);
        }
        for (w, _) in self.scratchpad.iter_mut().filter(|(w, _)| *w == old) {
            *w = new;
        }
        if let Some(axis) = self.splits.remove(&old) {
            self.splits.insert(new, axis);
        }
        if let Some(rect) = self.remembered.remove(&old) {
            self.remembered.insert(new, rect);
        }
        for set in [&mut self.sticky, &mut self.scratch_shown] {
            if set.remove(&old) {
                set.insert(new);
            }
        }
    }

    /// Handles the end of a window that hides another or is hidden itself.
    /// Returns whether it was one.
    fn unswallow(&mut self, id: WindowId) -> bool {
        let behind = self.swallowed.remove(&id);
        let front = self.swallowed.iter().find(|(_, (w, _))| *w == id).map(|(w, _)| *w);
        match (front, behind) {
            (Some(front), Some(behind)) => {
                self.swallowed.insert(front, behind);
            }
            (Some(front), None) => {
                self.swallowed.remove(&front);
            }
            (None, Some((host, zoom))) => {
                self.replace(id, host);
                // A film may have been fullscreen; its terminal was not.
                for ws in self.workspaces.values_mut() {
                    if ws.zoom.is_some_and(|z| z.0 == host && Some(z.1) != zoom) {
                        ws.zoom = None;
                    }
                }
            }
            (None, None) => return false,
        }
        true
    }

    pub fn remove_window(&mut self, id: WindowId) -> bool {
        if self.unswallow(id) {
            self.revision += 1;
            return true;
        }
        self.make_way(id);
        if let Some(ws) = self.workspaces.values_mut().find(|ws| ws.contains(id)) {
            ws.remove(id);
        } else if self.is_in_scratchpad(id) {
            self.scratchpad.retain(|(w, _)| *w != id);
        } else {
            return false;
        }
        self.remembered.remove(&id);
        self.splits.remove(&id);
        self.sticky.remove(&id);
        self.scratch_shown.remove(&id);
        self.settle();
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
        *rect = rect.resized(w, h, anchor);
        self.revision += 1;
        true
    }

    /// The same, but its centre stays. A window that was inside the usable
    /// area is moved as far as needed to remain there, if it can.
    pub fn float_resized_centered(&mut self, id: WindowId, w: i32, h: i32) -> bool {
        let Some(area) = self.workspace_of(id).map(|ws| self.area_of(ws)) else {
            return false;
        };
        let Some(rect) = self.workspaces.values_mut().find_map(|ws| ws.float_mut(id)) else {
            return false;
        };
        if (rect.w, rect.h) == (w, h) {
            return false;
        }
        let old = *rect;
        *rect = Rect { w, h, ..old }.centered_on(old.center());
        let inside = |at: i32, length: i32, start: i32, room: i32| {
            at >= start && at + length <= start + room
        };
        if inside(old.x, old.w, area.x, area.w) && w <= area.w {
            rect.x = rect.x.clamp(area.x, area.x + area.w - w);
        }
        if inside(old.y, old.h, area.y, area.h) && h <= area.h {
            rect.y = rect.y.clamp(area.y, area.y + area.h - h);
        }
        self.revision += 1;
        true
    }

    /// Sets or clears a zoom at a client's request. Granted only on a
    /// visible workspace; a hidden window must not be able to come forward.
    pub fn set_zoom(&mut self, id: WindowId, zoom: Option<Zoom>) -> bool {
        let Some(workspace) = self.visible_workspace_of(id) else {
            return false;
        };
        let ws = self.workspace_mut(workspace);
        let current = ws.zoom.filter(|(w, _)| *w == id).map(|(_, z)| z);
        let behind = ws.tree.tabs_of(id).is_some_and(|t| t.active != id);
        if current == zoom || behind {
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
        let output = self.output(self.output_at(x, y)?);
        let (area, workspace) = (output.usable, Some(output.workspace));
        let ws = self.workspaces.get(&output.workspace)?;
        let hidden = self.workspace_of(dragged).is_none();
        if hidden || ws.zoom.is_some() || !area.contains(x, y) {
            return None;
        }
        let others =
            ws.tree.windows().iter().any(|w| !ws.tree.same_tile(dragged, *w) && *w != dragged);
        if !others {
            // Nothing to aim at; useful only when coming from elsewhere.
            return (!ws.tree.contains(dragged))
                .then_some(DropTarget::Workspace { side: Direction::Right, workspace });
        }

        // Workspace edges win over the tiles beneath them.
        let a = area;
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
            return Some(DropTarget::Workspace { side, workspace });
        }

        let (window_id, r) =
            ws.tree.layout(area, &self.params).into_iter().find(|(_, r)| r.contains(x, y))?;
        if ws.tree.same_tile(dragged, window_id) {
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

    /// Commits all commands as one change, or none of them: an error names
    /// the first one that failed.
    pub fn apply_all(&mut self, commands: &[Command]) -> Result<Outcome, (usize, CommandError)> {
        let mut trial = self.clone();
        let mut outcome = Outcome::Unchanged;
        for (i, command) in commands.iter().enumerate() {
            if trial.apply(command).map_err(|e| (i, e))? == Outcome::Changed {
                outcome = Outcome::Changed;
            }
        }
        if outcome == Outcome::Changed {
            trial.revision = self.revision + 1;
            *self = trial;
        }
        Ok(outcome)
    }

    /// Validates and commits one command. Errors leave the state untouched.
    pub fn apply(&mut self, command: &Command) -> Result<Outcome, CommandError> {
        let changed = match *command {
            Command::Focus { window_id } => self.focus(window_id)?,
            Command::FocusDirection { direction } => {
                let (area, params) = (self.area(), self.params);
                let within = self.with_neighbor(direction, |ws, id, nearest, _| {
                    // Of several, go back to the one used last.
                    let beside = ws.tree.neighbors(id, direction, area, &params);
                    let last = ws.history.iter().rev().find(|w| beside.contains(w)).copied();
                    ws.touch(last.unwrap_or(nearest));
                    true
                });
                within || (self.cross_outputs && self.focus_output_beside(direction))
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
            Command::SetFloating { floating } => {
                let floats = self.focused().map(|id| self.current().float(id).is_some());
                floats.is_some_and(|now| now != floating) && self.toggle_floating()
            }
            Command::ToggleSticky {} => self.toggle_sticky(),
            Command::MoveToScratchpad {} => self.hide_in_scratchpad(),
            Command::ToggleScratchpad {} => self.toggle_scratchpad(),
            Command::MoveFloating { window_id, x, y } => self.move_floating(window_id, x, y)?,
            Command::ToggleMaximized {} => self.toggle_zoom(Zoom::Maximized),
            Command::ToggleFullscreen {} => self.toggle_zoom(Zoom::Fullscreen),
            Command::JoinTabs { direction } => self.with_neighbor(direction, |ws, id, other, _| {
                let joined = ws.tree.join(id, other);
                ws.touch(id);
                joined
            }),
            Command::DetachTab {} => self.detach_tab(),
            Command::Ungroup {} => self.ungroup(),
            Command::NextTab {} => self.cycle_tabs(1),
            Command::PreviousTab {} => self.cycle_tabs(-1),
            Command::Resize { direction, amount } => self.resize_focused(direction, amount)?,
            Command::MoveEdge { window_id, edge, delta } => {
                self.move_edge(window_id, edge, delta)?
            }
            Command::SplitNext { axis } => self.choose_split(axis),
            Command::ToggleSplitNext {} => self.toggle_split_next(),
            Command::SelectWorkspace { workspace } => self.select(workspace)?,
            Command::NextWorkspace {} => self.select_beside(true)?,
            Command::PreviousWorkspace {} => self.select_beside(false)?,
            Command::BackAndForth {} => {
                let previous = self.recent.iter().rev().nth(1).copied();
                previous.is_some_and(|w| self.select(w).unwrap_or(false))
            }
            Command::MoveWorkspaceToOutput { direction } => self.move_workspace(direction),
            Command::SwapWithOutput { direction } => self.swap_outputs(direction),
            Command::MoveToOutput { direction } => {
                let target = self.output_beside(direction).map(|o| self.output(o).workspace);
                match (self.focused(), target) {
                    (Some(id), Some(workspace)) => self.send_to(id, workspace),
                    _ => false,
                }
            }
            Command::FocusOutput { output_id } => {
                if !self.outputs().any(|o| o.id == output_id) {
                    return Err(CommandError::NoSuchOutput(output_id));
                }
                std::mem::replace(&mut self.focused_output, output_id) != output_id
            }
            Command::FocusOutputDirection { direction } => self.focus_output_beside(direction),
        };
        if !changed {
            return Ok(Outcome::Unchanged);
        }
        self.settle();
        self.revision += 1;
        Ok(Outcome::Changed)
    }

    fn focus_output_beside(&mut self, direction: Direction) -> bool {
        let beside = self.output_beside(direction);
        self.focused_output = beside.unwrap_or(self.focused_output);
        beside.is_some()
    }

    fn move_workspace(&mut self, direction: Direction) -> bool {
        let Some(target) = self.output_beside(direction) else {
            return false;
        };
        let active = self.active_workspace();
        self.reassign(active, target);
        self.focused_output = target;
        true
    }

    fn swap_outputs(&mut self, direction: Direction) -> bool {
        let Some(target) = self.output_beside(direction) else {
            return false;
        };
        let (here, active) = (self.focused_output, self.active_workspace());
        let other = self.output(target).workspace;
        self.reassign(active, target);
        self.reassign(other, here);
        self.focused_output = target;
        true
    }

    /// Shows a workspace on another output because the user said so, which
    /// overrides any plan to return it to where it came from.
    fn reassign(&mut self, workspace: WorkspaceId, output: OutputId) {
        self.relocate(workspace, output);
        self.workspace_mut(workspace).home = None;
        self.output_mut(output).workspace = workspace;
    }

    /// A floating window belongs to the output its centre is on.
    fn move_floating(&mut self, id: WindowId, x: i32, y: i32) -> Result<bool, CommandError> {
        let source = self.workspace_of(id).ok_or(CommandError::NoSuchWindow(id))?;
        let old = self.workspaces.get(&source).and_then(|ws| ws.float(id));
        let old = old.ok_or(CommandError::NotFloating(id))?;
        // Bounded so that hostile IPC values cannot overflow.
        let bound = |v: i32| v.clamp(-(1 << 24), 1 << 24);
        let wanted = Rect { x: bound(x), y: bound(y), ..old };
        let (cx, cy) = wanted.center();
        let target = self
            .output_at(cx as f64, cy as f64)
            .filter(|_| self.is_visible(source))
            .map_or(source, |o| self.output(o).workspace);
        let moved = wanted.keep_reachable(self.area_of(target), FLOAT_REACH);
        if target != source {
            let was_focused = self.focused() == Some(id);
            if let Some(ws) = self.workspaces.get_mut(&source) {
                ws.remove(id);
            }
            let ws = self.workspace_mut(target);
            ws.floating.push((id, moved));
            ws.touch(id);
            let output = ws.output;
            if was_focused {
                self.focused_output = output;
            }
        } else if let Some(rect) = self.workspace_mut(source).float_mut(id) {
            *rect = moved;
        }
        Ok(moved != old || target != source)
    }

    /// Runs `f` on the focused tile and its neighbour, if both exist.
    fn with_neighbor(
        &mut self,
        direction: Direction,
        f: impl FnOnce(&mut Workspace, WindowId, WindowId, f64) -> bool,
    ) -> bool {
        let (area, params) = (self.area(), self.params);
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
        let area = self.area();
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
        if self.params.manual {
            return self.move_through(direction);
        }
        self.with_neighbor(direction, |ws, id, other, ratio| {
            // A group moves as a whole.
            match ws.tree.take(id) {
                Some(tile) => ws.tree.insert_tile_beside(tile, other, direction, ratio),
                None => false,
            }
        })
    }

    /// Moves the focused tile like Sway, at the edge to the next output,
    /// where focus follows it.
    fn move_through(&mut self, direction: Direction) -> bool {
        let (area, params) = (self.area(), self.params);
        let ws = self.current_mut();
        let Some(id) = ws.focused().filter(|_| ws.zoom.is_none()) else { return false };
        let recent: Vec<_> = ws.history.iter().rev().copied().collect();
        if ws.tree.move_through(id, direction, &recent, area, &params) {
            return true;
        }
        let Some(output) = self.output_beside(direction) else { return false };
        let sent = self.send_to(id, self.output(output).workspace);
        self.focused_output = output;
        sent
    }

    /// The other windows in a window's group.
    pub fn tabs_of(&self, id: WindowId) -> Option<&Tabs> {
        self.workspaces.get(&self.workspace_of(id)?)?.tree.tabs_of(id)
    }

    fn cycle_tabs(&mut self, step: i64) -> bool {
        let ws = self.current_mut();
        let Some(id) = ws.focused() else { return false };
        let Some(tabs) = ws.tree.tabs_of(id) else { return false };
        let i = tabs.windows.iter().position(|w| *w == id).unwrap_or(0) as i64;
        let next = tabs.windows[(i + step).rem_euclid(tabs.windows.len() as i64) as usize];
        ws.touch(next);
        true
    }

    fn detach_tab(&mut self) -> bool {
        let (area, params) = (self.area(), self.params);
        let ws = self.current_mut();
        let Some(id) = ws.focused().filter(|id| ws.tree.tabs_of(*id).is_some()) else {
            return false;
        };
        let group = ws.untile(id);
        ws.tree.insert(id, group, None, area, &params);
        ws.touch(id);
        ws.zoom = None;
        true
    }

    fn ungroup(&mut self) -> bool {
        let (area, params) = (self.area(), self.params);
        let ws = self.current_mut();
        let Some(tabs) = ws.focused().and_then(|id| ws.tree.tabs_of(id)).cloned() else {
            return false;
        };
        // Like opening the windows one after another, in tab order.
        for pair in tabs.windows.windows(2) {
            ws.tree.remove(pair[1]);
            ws.tree.insert(pair[1], Some(pair[0]), None, area, &params);
        }
        ws.zoom = None;
        true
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
        let on = match target {
            DropTarget::Edge { window_id, .. } | DropTarget::Swap { window_id } => {
                self.visible_workspace_of(window_id)
            }
            DropTarget::Workspace { workspace, .. } => {
                Some(workspace.unwrap_or(self.active_workspace())).filter(|w| self.is_visible(*w))
            }
        };
        let on = on.ok_or(CommandError::InvalidTarget)?;
        let tree = &self.workspaces.get(&on).ok_or(CommandError::InvalidTarget)?.tree;
        match target {
            DropTarget::Edge { window_id, .. } | DropTarget::Swap { window_id }
                if window_id == id
                    || tree.same_tile(id, window_id)
                    || !tree.contains(window_id) =>
            {
                return Err(CommandError::InvalidTarget);
            }
            DropTarget::Swap { .. } if !tree.contains(id) => {
                return Err(CommandError::InvalidTarget);
            }
            _ => {}
        }
        if let DropTarget::Swap { window_id } = target {
            let ws = self.workspace_mut(on);
            ws.tree.swap(id, window_id);
            ws.touch(id);
            let output = ws.output;
            self.focused_output = output;
            return Ok(true);
        }

        let source = self.workspace_mut(source);
        // Tabs in the same tile come along, in their order of use.
        let group = source.tree.tabs_of(id).map(|t| t.windows.clone()).unwrap_or_default();
        let used = source.history.iter().filter(|w| group.contains(w)).copied().collect::<Vec<_>>();
        let (tile, float) = match source.take_tile(id) {
            Some(tile) => (tile, None),
            None => (Node::Window(id), source.remove(id)),
        };
        if let Some(rect) = float {
            self.remembered.insert(id, rect);
        }
        self.sticky.remove(&id);
        self.scratch_shown.remove(&id);
        let ws = self.workspace_mut(on);
        match target {
            DropTarget::Edge { window_id, side } => {
                ws.tree.insert_tile_beside(tile, window_id, side, ratio);
            }
            DropTarget::Workspace { side, .. } => ws.tree.insert_tile_at_root(tile, side, ratio),
            DropTarget::Swap { .. } => unreachable!("handled above"),
        }
        ws.history.extend(used);
        ws.touch(id);
        let output = ws.output;
        self.focused_output = output;
        Ok(true)
    }

    fn toggle_floating(&mut self) -> bool {
        let (area, params) = (self.area(), self.params);
        let Some(id) = self.focused() else {
            return false;
        };
        let remembered = self.remembered.remove(&id);
        let workspace = self.active_workspace();
        let ws = self.current_mut();
        // Whichever window is zoomed, the result should be visible.
        ws.zoom = None;
        if let Some(rect) = ws.float(id) {
            ws.floating.retain(|(w, _)| *w != id);
            self.insert_tiled(workspace, id);
            self.remembered.insert(id, rect);
            self.sticky.remove(&id);
            self.scratch_shown.remove(&id);
        } else {
            let tile = ws.tree.rect_of(id, area, &params).unwrap_or(area);
            let rect = remembered.unwrap_or_else(|| default_float(tile));
            self.make_way(id);
            let ws = self.current_mut();
            ws.untile(id);
            ws.floating.push((id, bring(rect, area)));
        }
        true
    }

    fn toggle_split_next(&mut self) -> bool {
        let ws = self.current();
        let target = ws.split_target();
        let chosen = target.map_or(ws.next_split, |t| self.splits.get(&t).copied());
        let default = self.default_split(self.active_workspace(), target);
        let axis = match chosen.unwrap_or(default) {
            Axis::Horizontal => Axis::Vertical,
            Axis::Vertical => Axis::Horizontal,
        };
        self.choose_split(Some(axis).filter(|axis| *axis != default))
    }

    /// Sets which way the focused tile is split by new windows, from now on.
    fn choose_split(&mut self, axis: Option<Axis>) -> bool {
        let old = match (self.current().split_target(), axis) {
            (Some(id), Some(axis)) => self.splits.insert(id, axis),
            (Some(id), None) => self.splits.remove(&id),
            (None, axis) => std::mem::replace(&mut self.current_mut().next_split, axis),
        };
        old != axis
    }

    fn select_beside(&mut self, next: bool) -> Result<bool, CommandError> {
        let active = self.active_workspace();
        let ids = || self.workspaces.keys().copied();
        let (beside, around) = if next {
            (ids().filter(|w| *w > active).min(), ids().min())
        } else {
            (ids().filter(|w| *w < active).max(), ids().max())
        };
        // Sticky windows come along, so they would make any workspace look used.
        let used = || self.current().history.iter().any(|id| !self.sticky.contains(id));
        let fresh = || ids().max()?.0.checked_add(1).map(WorkspaceId);
        let end = if self.fresh_at_end && used() { fresh().or(around) } else { around };
        self.select(beside.or(end).unwrap_or(active))
    }

    /// Makes a floating window sticky or not.
    pub fn set_sticky(&mut self, id: WindowId, sticky: bool) {
        let floats = self.workspaces.values().any(|ws| ws.float(id).is_some());
        let changed =
            if sticky { floats && self.sticky.insert(id) } else { self.sticky.remove(&id) };
        if changed {
            self.settle();
            self.revision += 1;
        }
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
        let (area, params) = (self.area(), self.params);
        let remembered = self.remembered.remove(&id);
        let ws = self.current_mut();
        let tile = ws.tree.rect_of(id, area, &params).unwrap_or(area);
        self.make_way(id);
        let ws = self.current_mut();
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
        let rect = bring(rect, self.area());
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
        let (area, params) = (self.area(), self.params);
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
        let workspace = self.visible_workspace_of(id).ok_or(CommandError::NotVisible(id))?;
        let (area, params) = (self.area_of(workspace), self.params);
        let ws = self.workspace_mut(workspace);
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

    /// Shows a workspace on the output it is on, and focuses that. A new one
    /// is created on the focused output.
    fn select(&mut self, workspace: WorkspaceId) -> Result<bool, CommandError> {
        if workspace.0 == 0 {
            return Err(CommandError::InvalidWorkspace(workspace));
        }
        if workspace == self.active_workspace() {
            return Ok(false);
        }
        let output = self.workspace_mut(workspace).output;
        self.output_mut(output).workspace = workspace;
        self.focused_output = output;
        Ok(true)
    }

    /// Moves a window to another workspace without following it there.
    pub fn assign(&mut self, id: WindowId, workspace: WorkspaceId) {
        if workspace.0 > 0 && self.send_to(id, workspace) {
            self.settle();
            self.revision += 1;
        }
    }

    fn send_to(&mut self, id: WindowId, workspace: WorkspaceId) -> bool {
        let Some(source) = self.workspace_of(id).filter(|source| *source != workspace) else {
            return false;
        };
        let (from, area) = (self.area_of(source), self.area_of(workspace));
        // Being sent to one workspace contradicts being on all of them.
        self.sticky.remove(&id);
        self.make_way(id);
        let float = self.workspaces.get_mut(&source).and_then(|ws| ws.remove(id));
        match float {
            Some(rect) => {
                let rect = carry(rect, from, area);
                self.workspace_mut(workspace).floating.push((id, rect));
            }
            None => self.insert_tiled(workspace, id),
        }
        self.workspace_mut(workspace).touch(id);
        true
    }
}
