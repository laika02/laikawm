//! Interactive move and resize with the pointer.
//!
//! While a drag is active, clients receive no pointer events. A tile drag
//! only previews its result; the layout changes once, on release.

use smithay::{
    backend::input::InputTime,
    input::pointer::{CursorIcon, CursorImageStatus, MotionEvent},
    utils::{Logical, Point, SERIAL_COUNTER},
};
use wm_core::{Command, Direction, DropTarget, Rect, WindowId, WindowKind};

use crate::state::{OwnSize, State};

/// Movement below this many logical pixels is a click, not a drag.
const THRESHOLD: f64 = 8.0;

type Position = Point<f64, Logical>;

#[derive(Debug)]
enum Kind {
    Tile {
        target: Option<DropTarget>,
        /// The revision of the model the preview for `target` is from.
        previewed: Option<u64>,
    },
    Float {
        origin: (i32, i32),
    },
    /// Edges being moved, with their coordinates at the start.
    Resize {
        edges: Vec<(Direction, i32)>,
    },
}

#[derive(Debug)]
pub struct Drag {
    pub window: WindowId,
    /// The button that ends the drag.
    pub button: u32,
    /// Whether the client saw the press, and so the seat awaits a release.
    pub client_initiated: bool,
    start: Position,
    kind: Kind,
}

impl Drag {
    pub fn carries_tile(&self) -> bool {
        matches!(self.kind, Kind::Tile { .. })
    }
}

fn edge_position(rect: Rect, edge: Direction) -> i32 {
    match edge {
        Direction::Left => rect.x,
        Direction::Right => rect.x + rect.w,
        Direction::Up => rect.y,
        Direction::Down => rect.y + rect.h,
    }
}

impl State {
    pub fn start_move(&mut self, window: WindowId, button: u32, client_initiated: bool) {
        let Some(place) = self.model.placement(window) else {
            return;
        };
        let kind = match place.kind {
            WindowKind::Floating => Kind::Float { origin: (place.rect.x, place.rect.y) },
            // Dragging a title bar must not rearrange tiles by accident.
            WindowKind::Tiled if !client_initiated => Kind::Tile { target: None, previewed: None },
            _ => return,
        };
        self.start(window, button, client_initiated, kind, CursorIcon::Grabbing);
    }

    /// Whether the pointer is resizing this window.
    pub fn is_resizing(&self, window: WindowId) -> bool {
        let drag = self.drag.as_ref().filter(|d| d.window == window);
        drag.is_some_and(|d| matches!(d.kind, Kind::Resize { .. }))
    }

    /// Resizes from the corner nearest the pointer, or from `edges`.
    pub fn start_resize(&mut self, window: WindowId, button: u32, edges: Option<Vec<Direction>>) {
        // The client may not have answered the last time yet: go on from what
        // is on the screen.
        if let Some(mapped) = self.windows.get_mut(&window)
            && let Some(OwnSize { size: (w, h), .. }) = mapped.own_size.take()
        {
            self.model.float_resized(window, w, h, &mapped.anchor);
            self.snap = true;
            self.sync();
        }
        let Some(place) = self.model.placement(window) else {
            return;
        };
        let client_initiated = edges.is_some();
        let edges = edges.unwrap_or_else(|| {
            let at = self.pointer_position();
            let (cx, cy) = place.rect.center();
            let nearest = [
                if at.x < cx as f64 { Direction::Left } else { Direction::Right },
                if at.y < cy as f64 { Direction::Up } else { Direction::Down },
            ];
            // At a screen edge, the divider on the other side is meant.
            nearest
                .into_iter()
                .filter_map(|e| {
                    [e, e.opposite()].into_iter().find(|e| self.model.can_move_edge(window, *e))
                })
                .collect()
        });
        let edges: Vec<_> = edges
            .into_iter()
            .filter(|e| self.model.can_move_edge(window, *e))
            .map(|e| (e, edge_position(place.rect, e)))
            .collect();
        if edges.is_empty() {
            return;
        }
        if let Some(mapped) = self.windows.get_mut(&window) {
            mapped.anchor = edges.iter().map(|(e, _)| e.opposite()).collect();
            let (size, asked) = ((place.rect.w, place.rect.h), place.rect);
            let floats = place.kind == WindowKind::Floating;
            mapped.own_size = floats.then_some(OwnSize { size, asked });
        }
        self.start(window, button, client_initiated, Kind::Resize { edges }, CursorIcon::Move);
    }

    fn start(
        &mut self,
        window: WindowId,
        button: u32,
        client_initiated: bool,
        kind: Kind,
        cursor: CursorIcon,
    ) {
        let start = self.pointer_position();
        let Some(pointer) = self.seat.get_pointer() else {
            return;
        };
        let (serial, time) = (SERIAL_COUNTER.next_serial(), InputTime::now());
        if pointer.is_grabbed() {
            pointer.unset_grab(self, serial, time);
        }
        pointer.motion(self, None, &MotionEvent { location: start, serial, time });
        pointer.frame(self);
        self.set_cursor(CursorImageStatus::Named(cursor));
        self.drag = Some(Drag { window, button, client_initiated, start, kind });
    }

    fn pointer_position(&self) -> Position {
        self.seat.get_pointer().map(|p| p.current_location()).unwrap_or_default()
    }

    pub fn update_drag(&mut self, at: Position) {
        let Some(drag) = &mut self.drag else { return };
        let window_id = drag.window;
        let delta = at - drag.start;
        let commands: Vec<Command> = match &mut drag.kind {
            Kind::Tile { target, previewed } => {
                let before = *target;
                // Once past the threshold there is no going back to "click".
                if target.is_some() || delta.x.hypot(delta.y) >= THRESHOLD {
                    *target = self.model.drop_target(window_id, at.x, at.y);
                }
                let revision = Some(self.model.revision());
                if *target == before && *previewed == revision {
                    return;
                }
                *previewed = revision;
                let preview = target.and_then(|t| self.model.preview(window_id, t));
                if self.drop_preview != preview {
                    self.drop_preview = preview;
                    self.queue_redraw();
                }
                return;
            }
            Kind::Float { origin: (x, y) } => vec![Command::MoveFloating {
                window_id,
                x: *x + delta.x.round() as i32,
                y: *y + delta.y.round() as i32,
            }],
            Kind::Resize { edges } => {
                let Some(place) = self.model.placement(window_id) else {
                    return;
                };
                edges
                    .iter()
                    .map(|(edge, origin)| {
                        let moved = match edge {
                            Direction::Left | Direction::Right => delta.x,
                            Direction::Up | Direction::Down => delta.y,
                        };
                        // Relative to where the edge is now, so that hitting
                        // a limit does not accumulate an offset.
                        let goal = origin + moved.round() as i32;
                        let delta = goal - edge_position(place.rect, *edge);
                        Command::MoveEdge { window_id, edge: *edge, delta }
                    })
                    .collect()
            }
        };
        // Both edges of a corner at once.
        if let Err((_, e)) = self.apply_together(&commands) {
            tracing::debug!("drag: {e}");
        }
    }

    /// Ends the drag, committing a tile drop if there is a target.
    pub fn finish_drag(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        if let Kind::Tile { target: Some(target), .. } = drag.kind {
            let command = Command::Place { window_id: drag.window, target };
            if let Err(e) = self.apply(&command) {
                tracing::debug!("drop: {e}");
            }
        }
        self.adopt_client_size(drag.window);
        self.drag_ended();
    }

    /// Abandons the drag and puts everything back where it started.
    pub fn cancel_drag(&mut self) {
        let Some((window, start)) = self.drag.as_ref().map(|d| (d.window, d.start)) else {
            return;
        };
        if !matches!(self.drag, Some(Drag { kind: Kind::Tile { .. }, .. })) {
            self.update_drag(start);
        }
        self.drag = None;
        self.adopt_client_size(window);
        self.drag_ended();
    }

    fn drag_ended(&mut self) {
        self.drop_preview = None;
        self.set_cursor(CursorImageStatus::default_named());
        self.refresh_pointer_focus();
        self.queue_redraw();
    }
}
