//! Pure window-management model.
//!
//! This crate knows nothing about Wayland, rendering or input devices. The
//! compositor maps [`WindowId`]s to live surfaces, sends every user action
//! through [`Model::apply`], and then makes the outside world match.

mod geometry;
mod model;
mod tree;

pub use geometry::{Axis, Direction, Rect};
pub use model::{
    Command, CommandError, DropTarget, Model, Outcome, Output, OutputId, Placement, WindowId,
    WindowKind, WorkspaceId, Zoom,
};
pub use tree::{LayoutParams, MIN_TILE, ResizeOutcome, Tabs, Tree};
