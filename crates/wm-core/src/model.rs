//! Authoritative window-management state and the single command entry point.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{Axis, Direction, LayoutParams, Rect, ResizeOutcome, Tree};

/// Identifies a window for the lifetime of the compositor. Never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub u64);

/// A global workspace number, starting at 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkspaceId(pub u32);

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
    #[serde(rename = "window.swap")]
    Swap { direction: Direction },
    /// Removes the focused window and reinserts it beyond its neighbour.
    #[serde(rename = "window.move")]
    Move { direction: Direction },
    #[serde(rename = "window.move_to_workspace")]
    MoveToWorkspace { workspace: WorkspaceId },
    /// Moves a divider; see [`Tree::resize`].
    #[serde(rename = "layout.resize")]
    Resize { direction: Direction, amount: i32 },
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
        "window.swap",
        "window.move",
        "window.move_to_workspace",
        "layout.resize",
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
    InvalidWorkspace(WorkspaceId),
    InvalidAmount(i32),
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSuchWindow(id) => write!(f, "no window with id {}", id.0),
            Self::InvalidWorkspace(id) => write!(f, "invalid workspace number {}", id.0),
            Self::InvalidAmount(n) => write!(f, "resize amount must be positive, got {n}"),
        }
    }
}

impl std::error::Error for CommandError {}

#[derive(Debug, Clone, Default)]
struct Workspace {
    tree: Tree,
    /// Most recently focused last. Holds exactly the workspace's windows.
    history: Vec<WindowId>,
    next_split: Option<Axis>,
}

impl Workspace {
    fn focused(&self) -> Option<WindowId> {
        self.history.last().copied()
    }

    fn touch(&mut self, id: WindowId) {
        self.history.retain(|w| *w != id);
        self.history.push(id);
    }

    fn insert(&mut self, id: WindowId, area: Rect, params: &LayoutParams) {
        let axis = self.next_split.take();
        self.tree.insert(id, self.focused(), axis, area, params);
        self.touch(id);
    }

    fn remove(&mut self, id: WindowId) {
        self.tree.remove(id);
        self.history.retain(|w| *w != id);
    }
}

/// Where a visible window belongs on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Placement {
    pub window_id: WindowId,
    pub rect: Rect,
}

/// Single-output model. Multiple outputs are milestone M2.
#[derive(Debug, Clone)]
pub struct Model {
    params: LayoutParams,
    area: Rect,
    workspaces: BTreeMap<WorkspaceId, Workspace>,
    active: WorkspaceId,
    next_window: u64,
    revision: u64,
}

impl Model {
    pub fn new(area: Rect, params: LayoutParams) -> Self {
        let active = WorkspaceId(1);
        Self {
            params,
            area,
            workspaces: BTreeMap::from([(active, Workspace::default())]),
            active,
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

    pub fn workspaces(&self) -> impl Iterator<Item = (WorkspaceId, &Tree)> {
        self.workspaces.iter().map(|(id, ws)| (*id, &ws.tree))
    }

    pub fn workspace_of(&self, id: WindowId) -> Option<WorkspaceId> {
        self.workspaces
            .iter()
            .find(|(_, ws)| ws.tree.contains(id))
            .map(|(n, _)| *n)
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.workspaces.get(&self.active)?.focused()
    }

    /// Target geometry of every visible window.
    pub fn placements(&self) -> Vec<Placement> {
        self.workspaces
            .get(&self.active)
            .map_or_else(Vec::new, |ws| {
                ws.tree
                    .layout(self.area, &self.params)
                    .into_iter()
                    .map(|(window_id, rect)| Placement { window_id, rect })
                    .collect()
            })
    }

    pub fn set_area(&mut self, area: Rect) {
        if self.area != area {
            self.area = area;
            self.revision += 1;
        }
    }

    /// Adds a window to the active workspace and focuses it.
    pub fn add_window(&mut self) -> WindowId {
        let id = WindowId(self.next_window);
        self.next_window += 1;
        self.workspaces
            .entry(self.active)
            .or_default()
            .insert(id, self.area, &self.params);
        self.revision += 1;
        id
    }

    pub fn remove_window(&mut self, id: WindowId) -> bool {
        let Some(workspace) = self.workspace_of(id) else {
            return false;
        };
        if let Some(ws) = self.workspaces.get_mut(&workspace) {
            ws.remove(id);
        }
        self.drop_empty_workspaces();
        self.revision += 1;
        true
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
            Command::Swap { direction } => {
                self.with_neighbor(direction, |ws, id, other, _| ws.tree.swap(id, other))
            }
            Command::Move { direction } => self.with_neighbor(direction, |ws, id, other, ratio| {
                ws.tree.remove(id);
                ws.tree.insert_beside(id, other, direction, ratio)
            }),
            Command::MoveToWorkspace { workspace } => self.move_to_workspace(workspace)?,
            Command::Resize { direction, amount } => {
                if amount <= 0 {
                    return Err(CommandError::InvalidAmount(amount));
                }
                let (area, params) = (self.area, self.params);
                self.workspaces.get_mut(&self.active).is_some_and(|ws| {
                    ws.focused().is_some_and(|id| {
                        let outcome = ws.tree.resize(id, direction, amount, area, &params);
                        matches!(outcome, ResizeOutcome::Moved(_))
                    })
                })
            }
            Command::SplitNext { axis } => {
                let ws = self.workspaces.entry(self.active).or_default();
                std::mem::replace(&mut ws.next_split, axis) != axis
            }
            Command::SelectWorkspace { workspace } => self.select(workspace)?,
        };
        if !changed {
            return Ok(Outcome::Unchanged);
        }
        self.revision += 1;
        Ok(Outcome::Changed)
    }

    fn with_neighbor(
        &mut self,
        direction: Direction,
        f: impl FnOnce(&mut Workspace, WindowId, WindowId, f64) -> bool,
    ) -> bool {
        let Some(ws) = self.workspaces.get_mut(&self.active) else {
            return false;
        };
        let Some(id) = ws.focused() else {
            return false;
        };
        match ws.tree.neighbor(id, direction, self.area, &self.params) {
            Some(other) => f(ws, id, other, self.params.split_ratio),
            None => false,
        }
    }

    fn focus(&mut self, id: WindowId) -> Result<bool, CommandError> {
        let workspace = self
            .workspace_of(id)
            .ok_or(CommandError::NoSuchWindow(id))?;
        if self.focused() == Some(id) {
            return Ok(false);
        }
        self.select(workspace)?;
        if let Some(ws) = self.workspaces.get_mut(&workspace) {
            ws.touch(id);
        }
        Ok(true)
    }

    fn select(&mut self, workspace: WorkspaceId) -> Result<bool, CommandError> {
        if workspace.0 == 0 {
            return Err(CommandError::InvalidWorkspace(workspace));
        }
        if workspace == self.active {
            return Ok(false);
        }
        self.workspaces.entry(workspace).or_default();
        self.active = workspace;
        self.drop_empty_workspaces();
        Ok(true)
    }

    /// Sends the focused window away; focus stays on this workspace.
    fn move_to_workspace(&mut self, workspace: WorkspaceId) -> Result<bool, CommandError> {
        if workspace.0 == 0 {
            return Err(CommandError::InvalidWorkspace(workspace));
        }
        let Some(id) = self.focused().filter(|_| workspace != self.active) else {
            return Ok(false);
        };
        if let Some(ws) = self.workspaces.get_mut(&self.active) {
            ws.remove(id);
        }
        self.workspaces
            .entry(workspace)
            .or_default()
            .insert(id, self.area, &self.params);
        Ok(true)
    }

    fn drop_empty_workspaces(&mut self) {
        let active = self.active;
        self.workspaces
            .retain(|id, ws| *id == active || !ws.tree.is_empty());
    }
}
