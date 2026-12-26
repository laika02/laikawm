use proptest::prelude::*;
use wm_core::*;

const AREA: Rect = Rect { x: 0, y: 0, w: 1000, h: 600 };

fn model() -> Model {
    let mut m =
        Model::new(LayoutParams { gap_inner: 0, gap_outer: 0, split_ratio: 0.5, manual: false });
    m.add_output("A", AREA);
    m
}

fn rect(m: &Model, id: WindowId) -> Rect {
    m.placements().into_iter().find(|p| p.window_id == id).expect("visible").rect
}

fn focus(m: &mut Model, id: WindowId) {
    m.apply(&Command::Focus { window_id: id }).unwrap();
}

fn resize(m: &mut Model, direction: Direction) -> Outcome {
    m.apply(&Command::Resize { direction, amount: 20 }).unwrap()
}

#[test]
fn dwindle_alternates_by_shape() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    assert_eq!(rect(&m, a), Rect::new(0, 0, 500, 600));
    assert_eq!(rect(&m, b), Rect::new(500, 0, 500, 300));
    assert_eq!(rect(&m, c), Rect::new(500, 300, 500, 300));
}

/// A chosen direction belongs to the window, until it is changed.
#[test]
fn chosen_split_stays_with_its_window() {
    let mut m = model();
    let a = m.add_window();
    m.apply(&Command::SplitNext { axis: Some(Axis::Vertical) }).unwrap();
    for _ in 0..2 {
        let b = m.add_window();
        assert_eq!(rect(&m, b), Rect::new(0, 300, 1000, 300));
        // Other windows are not affected.
        let c = m.add_window();
        assert_eq!(rect(&m, c), Rect::new(500, 300, 500, 300));
        m.remove_window(c);
        m.remove_window(b);
        assert_eq!(m.focused(), Some(a));
    }
    m.apply(&Command::SplitNext { axis: None }).unwrap();
    let b = m.add_window();
    assert_eq!(rect(&m, b), Rect::new(500, 0, 500, 600));
}

#[test]
fn toggled_split_goes_the_other_way() {
    let mut m = model();
    let toggle = |m: &mut Model| m.apply(&Command::ToggleSplitNext {}).unwrap();
    // On an empty workspace, it is about the first window.
    toggle(&mut m);
    m.add_window();
    let b = m.add_window();
    assert_eq!(rect(&m, b), Rect::new(0, 300, 1000, 300));
    toggle(&mut m);
    toggle(&mut m);
    let c = m.add_window();
    assert_eq!(rect(&m, c), Rect::new(500, 300, 500, 300));
}

fn manual(gap: i32) -> Model {
    let mut m =
        Model::new(LayoutParams { gap_inner: gap, gap_outer: 0, split_ratio: 0.5, manual: true });
    m.add_output("A", AREA);
    m
}

#[test]
fn manual_layout_fills_rows_evenly() {
    let mut m = manual(20);
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    assert_eq!([a, b, c].map(|w| rect(&m, w).w), [320; 3]);
    assert_eq!([a, b, c].map(|w| rect(&m, w).x), [0, 340, 680]);
    // A column inside the row, which then goes on downwards by itself.
    m.apply(&Command::ToggleSplitNext {}).unwrap();
    let (d, e) = (m.add_window(), m.add_window());
    assert_eq!([c, d, e].map(|w| rect(&m, w).x), [680; 3]);
    let heights = [c, d, e].map(|w| rect(&m, w).h);
    assert!(heights.iter().all(|h| (186..=188).contains(h)), "{heights:?}");
    m.remove_window(d);
    // Shares are measured in whole pixels, so they can be one off.
    let heights = [c, e].map(|w| rect(&m, w).h);
    assert!(heights.iter().all(|h| (289..=291).contains(h)), "{heights:?}");
    m.remove_window(b);
    let widths = [a, c].map(|w| rect(&m, w).w);
    assert!(widths.iter().all(|w| (489..=491).contains(w)), "{widths:?}");
}

#[test]
fn manual_layout_keeps_proportions() {
    let mut m = manual(0);
    let (a, b) = (m.add_window(), m.add_window());
    m.apply(&Command::Resize { direction: Direction::Right, amount: 250 }).unwrap();
    assert_eq!([a, b].map(|w| rect(&m, w).w), [750, 250]);
    let c = m.add_window();
    assert_eq!([a, b, c].map(|w| rect(&m, w).w), [500, 167, 333]);
    m.remove_window(c);
    assert_eq!([a, b].map(|w| rect(&m, w).w), [750, 250]);
}

/// The rules of Sway's `move`, for `Mod+Shift+arrows`.
#[test]
fn manual_layout_moves_through_rows_and_columns() {
    use Direction::*;
    let go = |m: &mut Model, direction| m.apply(&Command::Move { direction }).unwrap();
    // Shares are measured in whole pixels, so they can be one off.
    let near = |m: &Model, w, x, y, width, height| {
        let r = rect(m, w);
        let pairs = [(r.x, x), (r.y, y), (r.w, width), (r.h, height)];
        assert!(pairs.iter().all(|(is, want)| (is - want).abs() <= 1), "{r:?}: {pairs:?}");
    };
    let column = |m: &Model, windows: [WindowId; 3]| {
        for (w, y) in windows.into_iter().zip([0, 200, 400]) {
            near(m, w, 0, y, 1000, 200);
        }
    };
    let mut m = manual(0);
    let a = m.add_window();
    assert_eq!(go(&mut m, Right), Outcome::Unchanged, "alone");
    m.apply(&Command::ToggleSplitNext {}).unwrap();
    let (b, c) = (m.add_window(), m.add_window());
    column(&m, [a, b, c]);

    // Out of a column that fills the screen, to a side of its own.
    focus(&mut m, b);
    go(&mut m, Right);
    near(&m, b, 500, 0, 500, 600);
    near(&m, a, 0, 0, 500, 300);
    near(&m, c, 0, 300, 500, 300);
    assert_eq!((go(&mut m, Right), m.focused()), (Outcome::Unchanged, Some(b)), "at the edge");

    // One above the other becomes side by side.
    let mut two = manual(0);
    let top = two.add_window();
    two.apply(&Command::ToggleSplitNext {}).unwrap();
    let bottom = two.add_window();
    go(&mut two, Left);
    assert_eq!([bottom, top].map(|w| rect(&two, w).x), [0, 500]);
    assert_eq!([bottom, top].map(|w| rect(&two, w).h), [600, 600]);

    // Back into the column, below the window used last there.
    focus(&mut m, a);
    focus(&mut m, b);
    go(&mut m, Left);
    column(&m, [a, b, c]);

    // Along the column, one place at a time.
    go(&mut m, Up);
    column(&m, [b, a, c]);
    assert_eq!(go(&mut m, Up), Outcome::Unchanged);
    go(&mut m, Left);
    near(&m, b, 0, 0, 500, 600);
    // Up from a row goes above everything.
    go(&mut m, Up);
    column(&m, [b, a, c]);
}

#[test]
fn manual_layout_moves_keep_sizes_and_groups() {
    let mut m = manual(20);
    let (a, b) = (m.add_window(), m.add_window());
    focus(&mut m, a);
    m.apply(&Command::Resize { direction: Direction::Right, amount: 200 }).unwrap();
    m.apply(&Command::Move { direction: Direction::Right }).unwrap();
    assert_eq!([b, a].map(|w| rect(&m, w).w), [290, 690]);
    assert_eq!([b, a].map(|w| rect(&m, w).x), [0, 310]);

    // Between two others, coming out of a column; both keep equal shares.
    let mut m = manual(20);
    let (a, b) = (m.add_window(), m.add_window());
    focus(&mut m, a);
    m.apply(&Command::ToggleSplitNext {}).unwrap();
    let c = m.add_window();
    m.apply(&Command::Move { direction: Direction::Right }).unwrap();
    assert_eq!([a, c, b].map(|w| rect(&m, w).x), [0, 340, 680]);
    assert_eq!([a, c, b].map(|w| rect(&m, w).w), [320; 3]);

    // A group of tabs is one tile.
    join(&mut m, Direction::Left);
    m.apply(&Command::Move { direction: Direction::Right }).unwrap();
    assert_eq!((tabs(&m, c), rect(&m, b).x), (vec![a, c], 0));
}

#[test]
fn manual_layout_moves_on_to_the_next_output() {
    let mut m = manual(0);
    m.add_output("B", Rect::new(1000, 0, 1000, 600));
    let a = m.add_window();
    m.apply(&Command::Move { direction: Direction::Right }).unwrap();
    assert_eq!((rect(&m, a), m.focused()), (Rect::new(1000, 0, 1000, 600), Some(a)));
}

#[test]
fn batches_commit_together_or_not_at_all() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    let (before, revision) = (m.placements(), m.revision());
    let good = Command::Resize { direction: Direction::Right, amount: 100 };
    let swap = Command::Swap { direction: Direction::Left };
    let bad = Command::Focus { window_id: WindowId(99) };

    let (at, _) = m.apply_all(&[good.clone(), swap.clone(), bad]).unwrap_err();
    assert_eq!(at, 2);
    assert_eq!((m.placements(), m.revision(), m.focused()), (before, revision, Some(b)));

    let focus = Command::Focus { window_id: a };
    assert_eq!(m.apply_all(&[good, swap, focus]), Ok(Outcome::Changed));
    assert_eq!(m.revision(), revision + 1, "one change");
    assert_eq!((rect(&m, b).x, rect(&m, b).w, m.focused()), (0, 600, Some(a)));
    assert_eq!(m.apply_all(&[]), Ok(Outcome::Unchanged));
}

#[test]
fn focus_returns_to_the_neighbour_used_last() {
    let mut m = model();
    let (a, top, bottom) = (m.add_window(), m.add_window(), m.add_window());
    let go = |m: &mut Model, direction| {
        m.apply(&Command::FocusDirection { direction }).unwrap();
        m.focused().unwrap()
    };
    for last in [bottom, top] {
        focus(&mut m, last);
        assert_eq!(go(&mut m, Direction::Left), a);
        assert_eq!(go(&mut m, Direction::Right), last);
    }
}

#[test]
fn next_and_previous_workspace_wrap_around() {
    let mut m = model();
    for n in [2, 5, 9] {
        select(&mut m, n);
        m.add_window();
    }
    let mut go = |command: Command| {
        m.apply(&command).unwrap();
        m.active_workspace().0
    };
    assert_eq!(go(Command::NextWorkspace {}), 2);
    assert_eq!(go(Command::NextWorkspace {}), 5);
    assert_eq!(go(Command::PreviousWorkspace {}), 2);
    assert_eq!(go(Command::PreviousWorkspace {}), 9);
}

/// A window on each of `used`, the first of them shown, and stopping at a fresh
/// workspace turned on.
fn with_fresh_at_end(used: &[u32]) -> Model {
    let mut m = model();
    m.set_fresh_at_end(true);
    for n in used {
        select(&mut m, *n);
        m.add_window();
    }
    select(&mut m, used[0]);
    m
}

fn go(m: &mut Model, command: Command, times: usize) -> Vec<u32> {
    let step = |_| {
        m.apply(&command).unwrap();
        m.active_workspace().0
    };
    (0..times).map(step).collect()
}

fn numbers(m: &Model) -> Vec<u32> {
    m.workspaces().map(|(id, ..)| id.0).collect()
}

#[test]
fn a_fresh_workspace_comes_before_wrapping_around() {
    let mut m = with_fresh_at_end(&[1, 2]);
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 6), [2, 3, 1, 2, 3, 1]);
    assert_eq!(numbers(&m), [1, 2], "none is left behind");
    assert_eq!(go(&mut m, Command::PreviousWorkspace {}, 6), [3, 2, 1, 3, 2, 1]);
    assert_eq!(numbers(&m), [1, 2]);

    // Above all others, whatever is missing in between.
    let mut m = with_fresh_at_end(&[2, 5]);
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 3), [5, 6, 2]);
    assert_eq!(go(&mut m, Command::PreviousWorkspace {}, 3), [6, 5, 2]);

    m.set_fresh_at_end(false);
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 2), [5, 2]);
    assert_eq!(go(&mut m, Command::PreviousWorkspace {}, 2), [5, 2]);
}

#[test]
fn a_single_workspace_leads_to_a_fresh_one_only_if_used() {
    for command in [Command::NextWorkspace {}, Command::PreviousWorkspace {}] {
        let mut m = with_fresh_at_end(&[1]);
        assert_eq!(go(&mut m, command.clone(), 3), [2, 1, 2]);

        let mut m = model();
        m.set_fresh_at_end(true);
        assert_eq!(m.apply(&command).unwrap(), Outcome::Unchanged);
        assert_eq!(numbers(&m), [1]);
    }
}

#[test]
fn a_window_keeps_the_fresh_workspace() {
    let mut m = with_fresh_at_end(&[1, 2]);
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 2), [2, 3]);
    m.add_window();
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 5), [4, 1, 2, 3, 4]);
    assert_eq!(numbers(&m), [1, 2, 3, 4]);
}

#[test]
fn sticky_windows_do_not_use_a_workspace() {
    let mut m = with_fresh_at_end(&[1, 2]);
    let id = m.add_floating(100, 100, None);
    m.set_sticky(id, true);
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 6), [2, 3, 1, 2, 3, 1]);
    assert_eq!(go(&mut m, Command::PreviousWorkspace {}, 4), [3, 2, 1, 3]);
    assert_eq!(m.workspace_of(id), Some(WorkspaceId(3)), "it comes along");
    // Once it stays there, it counts.
    m.set_sticky(id, false);
    assert_eq!(go(&mut m, Command::NextWorkspace {}, 2), [4, 1]);
}

#[test]
fn set_floating_is_idempotent() {
    let mut m = model();
    let a = m.add_window();
    let float = Command::SetFloating { floating: true };
    assert_eq!(m.apply(&float).unwrap(), Outcome::Changed);
    assert_eq!(m.apply(&float).unwrap(), Outcome::Unchanged);
    m.set_sticky(a, true);
    assert!(m.is_sticky(a));
    m.apply(&Command::SetFloating { floating: false }).unwrap();
    assert!(!m.is_sticky(a), "tiles are never sticky");
}

/// PROJECT.md §4.3: the key names the divider's motion, not the window's.
#[test]
fn resize_moves_divider_the_same_way_from_both_sides() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    focus(&mut m, a);
    resize(&mut m, Direction::Right);
    assert_eq!(rect(&m, a).w, 520);
    focus(&mut m, b);
    resize(&mut m, Direction::Right);
    assert_eq!((rect(&m, a).w, rect(&m, b).w), (540, 460));
    resize(&mut m, Direction::Left);
    focus(&mut m, a);
    resize(&mut m, Direction::Left);
    assert_eq!(rect(&m, a).w, 500);
}

#[test]
fn resize_vertical_from_both_sides() {
    let mut m = model();
    let a = m.add_window();
    m.apply(&Command::SplitNext { axis: Some(Axis::Vertical) }).unwrap();
    let b = m.add_window();
    for id in [a, b] {
        focus(&mut m, id);
        let before = rect(&m, a).h;
        resize(&mut m, Direction::Down);
        assert_eq!(rect(&m, a).h, before + 20);
        resize(&mut m, Direction::Up);
        assert_eq!(rect(&m, a).h, before);
    }
}

#[test]
fn resize_uses_ancestor_and_reports_missing_divider() {
    let mut m = model();
    let (a, _b, c) = (m.add_window(), m.add_window(), m.add_window());
    // c's own split is vertical, so left/right must act on the root divider.
    focus(&mut m, c);
    resize(&mut m, Direction::Left);
    assert_eq!(rect(&m, a).w, 480);

    let mut m = model();
    m.add_window();
    assert_eq!(resize(&mut m, Direction::Up), Outcome::Unchanged);
}

#[test]
fn resize_middle_tile_prefers_the_boundary_in_that_direction() {
    let mut m = model();
    let a = m.add_window();
    let b = m.add_window();
    m.apply(&Command::SplitNext { axis: Some(Axis::Horizontal) }).unwrap();
    let c = m.add_window();
    focus(&mut m, b);
    resize(&mut m, Direction::Right);
    assert_eq!((rect(&m, a).w, rect(&m, b).w, rect(&m, c).w), (500, 270, 230));
    resize(&mut m, Direction::Left);
    assert_eq!(rect(&m, a).w, 480);
}

#[test]
fn resize_stops_at_minimum() {
    let mut m = model();
    m.add_window();
    let b = m.add_window();
    while resize(&mut m, Direction::Right) == Outcome::Changed {}
    assert_eq!(rect(&m, b).w, MIN_TILE);
}

#[test]
fn swap_keeps_ratios_and_move_restructures() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    focus(&mut m, a);
    resize(&mut m, Direction::Right);
    m.apply(&Command::Swap { direction: Direction::Right }).unwrap();
    assert_eq!((rect(&m, b).w, rect(&m, a).x), (520, 520));

    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    focus(&mut m, a);
    m.apply(&Command::Move { direction: Direction::Right }).unwrap();
    assert_eq!(rect(&m, b), Rect::new(0, 0, 500, 300));
    assert_eq!(rect(&m, a), Rect::new(500, 0, 500, 300));
    assert_eq!(rect(&m, c), Rect::new(0, 300, 1000, 300));
}

#[test]
fn edge_insertion_ignores_tile_shape() {
    let ids: Vec<_> = (1..=4).map(WindowId).collect();
    let p = LayoutParams { gap_inner: 0, gap_outer: 0, split_ratio: 0.5, manual: false };
    let mut t = Tree::default();
    t.insert(ids[0], None, None, AREA, &p);
    assert!(t.insert_beside(ids[1], ids[0], Direction::Up, 0.5));
    assert_eq!(t.rect_of(ids[1], AREA, &p), Some(Rect::new(0, 0, 1000, 300)));
    assert!(t.insert_beside(ids[2], ids[0], Direction::Left, 0.5));
    assert_eq!(t.rect_of(ids[2], AREA, &p), Some(Rect::new(0, 300, 500, 300)));
    assert!(t.insert_at_root(ids[3], Direction::Left, 0.5));
    assert_eq!(t.rect_of(ids[3], AREA, &p), Some(Rect::new(0, 0, 500, 600)));
    assert!(!t.insert_at_root(ids[3], Direction::Left, 0.5));
}

#[test]
fn workspaces_are_dynamic() {
    let mut m = model();
    let a = m.add_window();
    let go = |m: &mut Model, n| m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(n) });
    go(&mut m, 5).unwrap();
    assert!(m.placements().is_empty());
    go(&mut m, 1).unwrap();
    assert_eq!(m.workspaces().count(), 1, "empty workspace 5 is gone");
    m.apply(&Command::MoveToWorkspace { workspace: WorkspaceId(3) }).unwrap();
    assert_eq!(m.workspace_of(a), Some(WorkspaceId(3)));
    assert_eq!(m.focused(), None);
    focus(&mut m, a);
    assert_eq!(m.active_workspace(), WorkspaceId(3));
    let before = m.revision();
    assert!(go(&mut m, 0).is_err());
    assert_eq!(m.revision(), before);
}

fn place(m: &mut Model, window_id: WindowId, target: DropTarget) {
    // The preview shown while hovering must match what the drop does.
    let preview = m.preview(window_id, target);
    m.apply(&Command::Place { window_id, target }).unwrap();
    assert_eq!(preview, Some(rect(m, window_id)));
}

#[test]
fn drop_zones() {
    use Direction::*;
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    let at = |m: &Model, x, y| m.drop_target(a, x, y);
    // b occupies 500..1000 by 0..600.
    assert_eq!(at(&m, 750.0, 300.0), Some(DropTarget::Swap { window_id: b }));
    assert_eq!(at(&m, 510.0, 300.0), Some(DropTarget::Edge { window_id: b, side: Left }));
    assert_eq!(at(&m, 950.0, 300.0), Some(DropTarget::Edge { window_id: b, side: Right }));
    assert_eq!(at(&m, 750.0, 60.0), Some(DropTarget::Edge { window_id: b, side: Up }));
    assert_eq!(at(&m, 750.0, 540.0), Some(DropTarget::Edge { window_id: b, side: Down }));
    assert_eq!(
        at(&m, 995.0, 300.0),
        Some(DropTarget::Workspace { side: Right, workspace: Some(WorkspaceId(1)) })
    );
    assert_eq!(
        at(&m, 750.0, 5.0),
        Some(DropTarget::Workspace { side: Up, workspace: Some(WorkspaceId(1)) })
    );
    assert_eq!(at(&m, 250.0, 300.0), None, "over itself");
    assert_eq!(at(&m, -5.0, 300.0), None);

    m.remove_window(b);
    assert_eq!(at(&m, 750.0, 300.0), None, "a lone tile has nowhere to go");
}

#[test]
fn drops() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    place(&mut m, c, DropTarget::Edge { window_id: a, side: Direction::Up });
    assert_eq!(rect(&m, c), Rect::new(0, 0, 500, 300));
    assert_eq!(rect(&m, b), Rect::new(500, 0, 500, 600));
    place(&mut m, a, DropTarget::Workspace { side: Direction::Down, workspace: None });
    assert_eq!(rect(&m, a), Rect::new(0, 300, 1000, 300));
    let old = rect(&m, b);
    place(&mut m, a, DropTarget::Swap { window_id: b });
    assert_eq!(rect(&m, a), old);

    let before = m.placements();
    let onto_itself = DropTarget::Edge { window_id: a, side: Direction::Up };
    assert!(m.apply(&Command::Place { window_id: a, target: onto_itself }).is_err());
    assert_eq!(m.placements(), before);
}

#[test]
fn drop_after_switching_workspace() {
    let mut m = model();
    let a = m.add_window();
    m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(2) }).unwrap();
    let target = m.drop_target(a, 500.0, 300.0).unwrap();
    place(&mut m, a, target);
    assert_eq!(rect(&m, a), AREA);
    assert_eq!(m.workspaces().count(), 1);
}

#[test]
fn floating_round_trip_remembers_geometry() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    m.apply(&Command::ToggleFloating {}).unwrap();
    assert_eq!(rect(&m, a), AREA);
    m.apply(&Command::MoveFloating { window_id: b, x: 33, y: 44 }).unwrap();
    let float = rect(&m, b);
    m.apply(&Command::ToggleFloating {}).unwrap();
    assert_eq!(rect(&m, b), Rect::new(500, 0, 500, 600));
    m.apply(&Command::ToggleFloating {}).unwrap();
    assert_eq!(rect(&m, b), float);
    m.apply(&Command::FocusOtherLayer {}).unwrap();
    assert_eq!(m.focused(), Some(a));
    assert!(m.apply(&Command::MoveFloating { window_id: a, x: 0, y: 0 }).is_err());
}

#[test]
fn floating_edges_and_client_sizes() {
    let mut m = model();
    let d = m.add_floating(200, 100, None);
    assert_eq!(rect(&m, d), Rect::new(400, 250, 200, 100));
    let edge = |m: &mut Model, edge, delta| {
        m.apply(&Command::MoveEdge { window_id: d, edge, delta }).unwrap()
    };
    edge(&mut m, Direction::Left, -50);
    assert_eq!(rect(&m, d), Rect::new(350, 250, 250, 100));
    // The client insists on 200: the right edge, not being dragged, stays.
    m.float_resized(d, 200, 100, &[Direction::Right]);
    assert_eq!(rect(&m, d), Rect::new(400, 250, 200, 100));
    edge(&mut m, Direction::Right, i32::MIN);
    assert_eq!(rect(&m, d).w, MIN_TILE);
    m.apply(&Command::MoveFloating { window_id: d, x: i32::MAX, y: i32::MIN }).unwrap();
    assert!(rect(&m, d).x < 1000 && rect(&m, d).y == 0);
}

#[test]
fn a_window_can_keep_its_centre() {
    let mut m = model();
    let d = m.add_floating(200, 100, None);
    let start = rect(&m, d);
    // Odd differences too, and not only back and forth.
    for _ in 0..10 {
        for (w, h) in [(301, 77), (150, 50), (151, 49), (200, 100)] {
            assert!(m.float_resized_centered(d, w, h));
            assert_eq!(rect(&m, d).center(), start.center());
        }
        assert_eq!(rect(&m, d), start);
    }
    assert!(!m.float_resized_centered(d, 200, 100));
    let area = m.outputs().next().unwrap().usable;
    let move_to = |m: &mut Model, x, y| {
        m.apply(&Command::MoveFloating { window_id: d, x, y }).unwrap();
    };
    // Near a corner it is moved back in, just far enough.
    move_to(&mut m, area.x + area.w - 210, area.y + 10);
    m.float_resized_centered(d, 300, 200);
    assert_eq!(rect(&m, d), Rect::new(area.x + area.w - 300, area.y, 300, 200));
    // Not if it was partly outside already; the other direction still counts.
    move_to(&mut m, area.x - 50, area.y + 10);
    m.float_resized_centered(d, 400, 300);
    assert_eq!(rect(&m, d), Rect::new(area.x - 100, area.y, 400, 300));
    // Too large for the area: nowhere better to be.
    move_to(&mut m, area.x + 10, area.y + 10);
    m.float_resized_centered(d, area.w + 100, 300);
    assert_eq!(rect(&m, d).x, area.x + 10 + 200 - (area.w + 100) / 2);
}

#[test]
fn fullscreen_hides_all_but_a_focused_dialog() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    m.apply(&Command::ToggleFullscreen {}).unwrap();
    assert_eq!(m.placements().len(), 1);
    assert_eq!(rect(&m, b), AREA);
    let late = m.add_window();
    assert_eq!(m.focused(), Some(b), "a new tile must not interrupt fullscreen");
    let dialog = m.add_floating(100, 100, Some(b));
    assert_eq!(m.placements().iter().map(|p| p.window_id).collect::<Vec<_>>(), [b, dialog]);
    m.remove_window(dialog);
    m.apply(&Command::ToggleFullscreen {}).unwrap();
    assert_eq!(m.placements().len(), 3);
    assert_eq!(rect(&m, a).w, 500);
    assert!(m.workspace_of(late).is_some());

    // Focusing a hidden window leaves the zoom instead of focusing blindly.
    m.apply(&Command::ToggleMaximized {}).unwrap();
    focus(&mut m, a);
    assert_eq!(m.placements().len(), 3);
    // Clients on hidden workspaces cannot force themselves forward.
    m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(9) }).unwrap();
    assert!(!m.set_zoom(a, Some(Zoom::Fullscreen)));
}

#[test]
fn scratchpad_cycles() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    let toggle = |m: &mut Model| m.apply(&Command::ToggleScratchpad {}).unwrap();
    assert_eq!(toggle(&mut m), Outcome::Unchanged, "empty scratchpad");
    m.apply(&Command::MoveToScratchpad {}).unwrap();
    m.apply(&Command::MoveToScratchpad {}).unwrap();
    assert_eq!(m.placements().len(), 1);
    assert_eq!(m.workspace_of(c), None);

    toggle(&mut m);
    assert_eq!(m.focused(), Some(c));
    focus(&mut m, a);
    toggle(&mut m);
    assert_eq!(m.focused(), Some(c), "already open: focused, not hidden");
    // Left open on workspace 1, it is fetched to workspace 2.
    m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(2) }).unwrap();
    toggle(&mut m);
    assert_eq!(m.workspace_of(c), Some(WorkspaceId(2)));
    toggle(&mut m);
    assert!(m.is_in_scratchpad(c));
    toggle(&mut m);
    assert_eq!(m.focused(), Some(b), "the other one is next");

    // Tiling a window takes it out of the scratchpad for good.
    m.apply(&Command::ToggleFloating {}).unwrap();
    toggle(&mut m);
    assert_eq!(m.focused(), Some(c));
    toggle(&mut m);
    focus(&mut m, c);
    assert!(m.placement(c).is_some(), "focusing by id brings it up");
}

#[test]
fn swallowing_keeps_the_place() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    let before = m.placements();
    let film = m.add_swallowing(b).unwrap();
    assert_eq!(m.focused(), Some(c), "it had no focus to pass on");
    assert_eq!(m.placements().len(), 3);
    assert_eq!(rect(&m, film), before.iter().find(|p| p.window_id == b).unwrap().rect);
    assert!(m.is_swallowed(b) && m.workspace_of(b).is_none());
    assert_eq!(m.add_swallowing(b), None, "it is hidden already");

    // Fullscreen ends with the film, and the terminal is where it was.
    focus(&mut m, film);
    m.apply(&Command::ToggleFullscreen {}).unwrap();
    assert!(m.remove_window(film));
    assert_eq!(m.placements(), before);
    assert_eq!(m.focused(), Some(b));
    assert!(!m.is_swallowed(b));

    // Wherever the window went meanwhile, the terminal comes back there.
    let film = m.add_swallowing(b).unwrap();
    m.assign(film, WorkspaceId(3));
    m.remove_window(film);
    assert_eq!(m.workspace_of(b), Some(WorkspaceId(3)));

    // The terminal may close first.
    let film = m.add_swallowing(a).unwrap();
    assert!(m.remove_window(a));
    assert!(m.workspace_of(film).is_some());
    assert!(m.remove_window(film));
    assert_eq!(m.workspace_of(a), None);
}

#[test]
fn swallowing_nests_and_works_in_tabs() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    m.apply(&Command::JoinTabs { direction: Direction::Left }).unwrap();
    let c = m.add_swallowing(b).unwrap();
    assert_eq!(m.tabs_of(a).unwrap().windows, [a, c]);
    assert_eq!(m.tabs_of(a).unwrap().active, c);
    let d = m.add_swallowing(c).unwrap();
    // The one in the middle goes; the first is still behind the last.
    m.remove_window(c);
    assert!(m.is_swallowed(b));
    m.remove_window(d);
    assert_eq!(m.tabs_of(a).unwrap().windows, [a, b]);
    assert_eq!(m.focused(), Some(b));
}

#[test]
fn sticky_windows_follow() {
    let mut m = model();
    let a = m.add_window();
    m.apply(&Command::ToggleSticky {}).unwrap();
    assert!(!m.is_sticky(a), "tiles cannot be sticky");
    let s = m.add_floating(100, 100, None);
    m.apply(&Command::ToggleSticky {}).unwrap();
    let place = m.placement(s);
    for n in [2, 1] {
        m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(n) }).unwrap();
        assert_eq!(m.placement(s), place);
    }
    assert_eq!(m.focused(), Some(a), "it does not take focus along");
}

#[test]
fn bars_shrink_tiles_but_not_fullscreen() {
    let mut m = model();
    let a = m.add_window();
    assert!(m.set_usable(m.focused_output(), Rect::new(0, 30, 1000, 570)));
    assert_eq!(rect(&m, a), Rect::new(0, 30, 1000, 570));
    m.apply(&Command::ToggleFullscreen {}).unwrap();
    assert_eq!(rect(&m, a), AREA);
}

#[test]
fn tiling_a_dialog_over_a_maximized_window_shows_it() {
    let mut m = model();
    m.add_window();
    m.apply(&Command::ToggleMaximized {}).unwrap();
    let dialog = m.add_floating(100, 100, None);
    m.apply(&Command::ToggleFloating {}).unwrap();
    assert_eq!(m.focused(), Some(dialog));
    assert!(m.placement(dialog).is_some());
}

#[test]
fn method_list_matches_serde_names() {
    for method in Command::METHODS {
        let err = serde_json::from_value::<Command>(serde_json::json!({ "method": method }))
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(!err.contains("unknown variant"), "{method}: {err}");
    }
    let empty = serde_json::json!({ "method": "window.toggle_floating", "params": {} });
    assert!(serde_json::from_value::<Command>(empty).is_ok());
}

fn join(m: &mut Model, direction: Direction) {
    assert_eq!(m.apply(&Command::JoinTabs { direction }), Ok(Outcome::Changed));
}

fn tabs(m: &Model, id: WindowId) -> Vec<WindowId> {
    m.tabs_of(id).map(|t| t.windows.clone()).unwrap_or_default()
}

#[test]
fn tabs_share_a_tile() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    join(&mut m, Direction::Up);
    assert_eq!(tabs(&m, b), [b, c]);
    let right = Rect { x: 500, w: 500, ..AREA };
    assert_eq!(rect(&m, c), right);
    assert_eq!(m.placement(b), None, "only the active tab is visible");

    m.apply(&Command::NextTab {}).unwrap();
    assert_eq!((m.focused(), rect(&m, b)), (Some(b), right));
    m.apply(&Command::PreviousTab {}).unwrap();
    assert_eq!(m.focused(), Some(c));
    focus(&mut m, b);
    assert_eq!(rect(&m, b), right);

    // Whatever happens to the tile happens to the group.
    m.apply(&Command::Swap { direction: Direction::Left }).unwrap();
    assert_eq!((tabs(&m, b), rect(&m, b).x, rect(&m, a).x), (vec![b, c], 0, 500));
    m.apply(&Command::Move { direction: Direction::Right }).unwrap();
    assert_eq!((tabs(&m, b), rect(&m, b).x), (vec![b, c], 500));
    m.add_window();
    assert_eq!(tabs(&m, b), [b, c], "new windows do not join by themselves");
}

#[test]
fn leaving_a_group() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    join(&mut m, Direction::Up);
    join(&mut m, Direction::Left);
    assert_eq!((tabs(&m, a), rect(&m, c)), (vec![a, b, c], AREA));
    focus(&mut m, a);
    focus(&mut m, c);
    m.remove_window(c);
    assert_eq!((m.focused(), tabs(&m, a)), (Some(a), vec![a, b]), "the tab used before");

    m.apply(&Command::DetachTab {}).unwrap();
    assert_eq!((tabs(&m, a), m.focused()), (vec![], Some(a)));
    assert_eq!((rect(&m, b).x, rect(&m, a).x), (0, 500));

    join(&mut m, Direction::Left);
    m.apply(&Command::ToggleFloating {}).unwrap();
    assert_eq!((rect(&m, b), m.focused()), (AREA, Some(a)));
    m.apply(&Command::ToggleFloating {}).unwrap();
    let d = m.add_window();
    join(&mut m, Direction::Up);
    join(&mut m, Direction::Left);
    m.apply(&Command::Ungroup {}).unwrap();
    assert_eq!((m.placements().len(), m.focused()), (3, Some(d)));
}

#[test]
fn a_group_is_dragged_as_a_whole() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    join(&mut m, Direction::Up);
    let swap = DropTarget::Swap { window_id: b };
    let refused = m.apply(&Command::Place { window_id: c, target: swap });
    assert_eq!(refused, Err(CommandError::InvalidTarget), "not onto itself");
    place(&mut m, c, DropTarget::Edge { window_id: a, side: Direction::Left });
    assert_eq!((tabs(&m, c), rect(&m, c).x), (vec![b, c], 0));
    m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(2) }).unwrap();
    let target = m.drop_target(c, 500.0, 300.0).unwrap();
    place(&mut m, c, target);
    assert_eq!((m.workspace_of(b), rect(&m, c)), (Some(WorkspaceId(2)), AREA));
    m.apply(&Command::MoveToWorkspace { workspace: WorkspaceId(1) }).unwrap();
    assert_eq!((m.focused(), tabs(&m, b)), (Some(b), vec![]), "but sent away alone");
}

const RIGHT: Rect = Rect { x: 1000, y: 0, w: 800, h: 600 };

fn select(m: &mut Model, n: u32) {
    m.apply(&Command::SelectWorkspace { workspace: WorkspaceId(n) }).unwrap();
}

/// Workspace numbers with the name of their output, and which are visible.
fn map(m: &Model) -> Vec<(u32, String, bool)> {
    let output = |id| m.outputs().find(|o| o.id == id).unwrap();
    m.workspaces()
        .map(|(w, o, ..)| (w.0, output(o).name.clone(), output(o).workspace == w))
        .collect()
}

fn on(n: u32, output: &str, visible: bool) -> (u32, String, bool) {
    (n, output.into(), visible)
}

#[test]
fn outputs_show_one_workspace_each() {
    let mut m = model();
    let a = m.add_window();
    m.add_output("B", RIGHT);
    assert_eq!(map(&m), [on(1, "A", true), on(2, "B", true)]);
    assert_eq!(m.active_workspace(), WorkspaceId(1), "plugging in does not move focus");

    // Selecting one that is visible elsewhere goes there.
    select(&mut m, 2);
    let b = m.add_window();
    assert_eq!(rect(&m, b), RIGHT);
    assert_eq!(rect(&m, a), AREA);
    // New ones appear on the focused output; hidden ones on their own.
    select(&mut m, 5);
    select(&mut m, 1);
    select(&mut m, 2);
    assert_eq!(map(&m), [on(1, "A", true), on(2, "B", true)]);

    let focus = |m: &mut Model, direction| m.apply(&Command::FocusDirection { direction });
    assert_eq!(focus(&mut m, Direction::Left), Ok(Outcome::Changed));
    assert_eq!(m.focused(), Some(a));
    assert_eq!(focus(&mut m, Direction::Left), Ok(Outcome::Unchanged), "no wrapping");
    m.set_cross_outputs(false);
    assert_eq!(focus(&mut m, Direction::Right), Ok(Outcome::Unchanged));
}

#[test]
fn moving_between_outputs() {
    let mut m = model();
    let direction = Direction::Right;
    let (a, b) = (m.add_window(), m.add_window());
    m.add_output("B", RIGHT);
    m.apply(&Command::MoveToOutput { direction }).unwrap();
    assert_eq!((rect(&m, a), rect(&m, b)), (AREA, RIGHT));
    assert_eq!(m.focused(), Some(a));

    m.apply(&Command::SwapWithOutput { direction }).unwrap();
    assert_eq!((rect(&m, a), rect(&m, b)), (RIGHT, AREA));
    assert_eq!(m.focused(), Some(a), "focus stays with the window");

    let direction = Direction::Left;
    m.apply(&Command::MoveWorkspaceToOutput { direction }).unwrap();
    assert_eq!(rect(&m, a), AREA);
    assert_eq!(map(&m), [on(1, "A", true), on(2, "A", false), on(3, "B", true)]);
    m.apply(&Command::BackAndForth {}).unwrap();
    assert_eq!(m.active_workspace(), WorkspaceId(1), "it was active all along");
}

#[test]
fn windows_can_be_dragged_to_another_output() {
    let mut m = model();
    let (a, b) = (m.add_window(), m.add_window());
    m.add_output("B", RIGHT);
    let target = m.drop_target(b, 1400.0, 300.0).unwrap();
    assert_eq!(m.preview(b, target), Some(RIGHT));
    place(&mut m, b, target);
    assert_eq!((m.focused(), rect(&m, a), rect(&m, b)), (Some(b), AREA, RIGHT));
    // Next to a tile over there, too.
    let target = m.drop_target(a, 1100.0, 300.0).unwrap();
    place(&mut m, a, target);
    assert_eq!(rect(&m, a), Rect { w: 400, ..RIGHT });

    m.apply(&Command::ToggleFloating {}).unwrap();
    let r = rect(&m, a);
    let float = |m: &mut Model, x| m.apply(&Command::MoveFloating { window_id: a, x, y: 50 });
    float(&mut m, 800 - r.w).unwrap();
    assert_eq!(m.workspace_of(a), Some(WorkspaceId(1)));
    assert_eq!((m.focused(), m.focused_output()), (Some(a), m.outputs().next().unwrap().id));
}

#[test]
fn unplugging_keeps_everything_and_replugging_restores_it() {
    let mut m = model();
    m.add_window();
    let b_out = m.add_output("B", RIGHT);
    for n in [3, 2] {
        select(&mut m, 2);
        select(&mut m, n);
        m.add_window();
    }
    m.apply(&Command::ToggleFloating {}).unwrap();
    let (window, before) = (m.focused().unwrap(), rect(&m, m.focused().unwrap()));
    let layout = map(&m);
    assert_eq!(layout, [on(1, "A", true), on(2, "B", true), on(3, "B", false)]);

    assert!(m.remove_output(b_out));
    assert!(!m.remove_output(b_out), "ids are not reused");
    assert_eq!(map(&m), [on(1, "A", false), on(2, "A", true), on(3, "A", false)]);
    assert_eq!(m.focused(), Some(window), "still at the same window");
    select(&mut m, 1);
    m.add_output("B", RIGHT);
    assert_eq!(map(&m), layout);
    assert_eq!(rect(&m, window), before);
    assert_eq!(m.active_workspace(), WorkspaceId(1));
}

#[test]
fn user_moves_beat_restoration() {
    let mut m = model();
    m.add_window();
    let b = m.add_output("B", RIGHT);
    select(&mut m, 2);
    m.add_window();
    m.remove_output(b);
    let c = m.add_output("C", Rect { x: -500, w: 500, ..RIGHT });
    // Workspace 2 is put on C by hand, so B gets a fresh one.
    m.apply(&Command::MoveWorkspaceToOutput { direction: Direction::Left }).unwrap();
    m.add_output("B", RIGHT);
    assert!(map(&m).contains(&on(2, "C", true)), "{:?}", map(&m));
    assert_eq!(m.focused_output(), c);
}

#[test]
fn all_outputs_can_go_and_come_back_in_any_order() {
    let mut m = model();
    let first = m.add_window();
    let b = m.add_output("B", RIGHT);
    select(&mut m, 2);
    let second = m.add_window();
    let layout = map(&m);
    let a = m.outputs().next().unwrap().id;
    m.remove_output(a);
    m.remove_output(b);
    assert_eq!(m.outputs().count(), 0);
    assert_eq!(m.focused(), Some(second));
    let third = m.add_window();
    m.remove_window(third);

    m.add_output("A", AREA);
    assert_eq!(m.outputs().count(), 1);
    assert_eq!(m.focused(), Some(second));
    m.add_output("B", RIGHT);
    assert_eq!(map(&m), layout);
    assert_eq!((rect(&m, first), rect(&m, second)), (AREA, RIGHT));
}

#[test]
fn sticky_windows_survive_unplugging() {
    let mut m = model();
    m.add_window();
    let b = m.add_output("B", RIGHT);
    select(&mut m, 2);
    let pinned = m.add_floating(100, 100, None);
    m.apply(&Command::ToggleSticky {}).unwrap();
    select(&mut m, 1);
    m.remove_output(b);
    assert!(m.placement(pinned).is_some());
}

fn direction() -> impl Strategy<Value = Direction> {
    prop_oneof![
        Just(Direction::Left),
        Just(Direction::Right),
        Just(Direction::Up),
        Just(Direction::Down)
    ]
}

#[derive(Debug, Clone)]
enum Op {
    Open,
    Dialog(i32, i32),
    Swallow(usize),
    Close(usize),
    Drop(u64, f64, f64),
    /// Plugs in or unplugs one of three outputs.
    Plug(usize),
    Do(Command),
}

fn op() -> impl Strategy<Value = Op> {
    let ws = || (1u32..5).prop_map(WorkspaceId);
    let id = || (0u64..12).prop_map(WindowId);
    let axis = prop_oneof![Just(None), Just(Some(Axis::Horizontal)), Just(Some(Axis::Vertical))];
    let simple = prop_oneof![
        Just(Command::FocusOtherLayer {}),
        Just(Command::ToggleFloating {}),
        Just(Command::ToggleFloating {}),
        Just(Command::ToggleMaximized {}),
        Just(Command::ToggleFullscreen {}),
        Just(Command::ToggleSticky {}),
        Just(Command::DetachTab {}),
        Just(Command::Ungroup {}),
        Just(Command::NextTab {}),
        Just(Command::PreviousTab {}),
        Just(Command::MoveToScratchpad {}),
        Just(Command::ToggleScratchpad {}),
        Just(Command::ToggleScratchpad {}),
        Just(Command::ToggleSplitNext {}),
        Just(Command::NextWorkspace {}),
        Just(Command::PreviousWorkspace {}),
        any::<bool>().prop_map(|floating| Command::SetFloating { floating }),
    ];
    let command = prop_oneof![
        3 => simple,
        1 => id().prop_map(|window_id| Command::Focus { window_id }),
        1 => direction().prop_map(|direction| Command::FocusDirection { direction }),
        2 => direction().prop_map(|direction| Command::JoinTabs { direction }),
        1 => direction().prop_map(|direction| Command::Swap { direction }),
        1 => direction().prop_map(|direction| Command::Move { direction }),
        2 => (direction(), 1i32..400)
            .prop_map(|(direction, amount)| Command::Resize { direction, amount }),
        2 => (id(), direction(), any::<i32>())
            .prop_map(|(window_id, edge, delta)| Command::MoveEdge { window_id, edge, delta }),
        1 => (id(), any::<i32>(), any::<i32>())
            .prop_map(|(window_id, x, y)| Command::MoveFloating { window_id, x, y }),
        2 => (id(), -2500i32..6500, -500i32..2500)
            .prop_map(|(window_id, x, y)| Command::MoveFloating { window_id, x, y }),
        2 => direction().prop_map(|direction| Command::MoveToOutput { direction }),
        1 => direction().prop_map(|direction| Command::MoveWorkspaceToOutput { direction }),
        1 => direction().prop_map(|direction| Command::SwapWithOutput { direction }),
        1 => direction().prop_map(|direction| Command::FocusOutputDirection { direction }),
        1 => (0u64..8).prop_map(|n| Command::FocusOutput { output_id: OutputId(n) }),
        1 => Just(Command::BackAndForth {}),
        1 => axis.prop_map(|axis| Command::SplitNext { axis }),
        1 => ws().prop_map(|workspace| Command::SelectWorkspace { workspace }),
        1 => ws().prop_map(|workspace| Command::MoveToWorkspace { workspace }),
    ];
    prop_oneof![
        4 => Just(Op::Open),
        1 => (1i32..5000, 1i32..5000).prop_map(|(w, h)| Op::Dialog(w, h)),
        1 => any::<usize>().prop_map(Op::Swallow),
        2 => any::<usize>().prop_map(Op::Close),
        3 => (0u64..12, 0.0..1.0, 0.0..1.0).prop_map(|(w, x, y)| Op::Drop(w, x, y)),
        2 => (0usize..3).prop_map(Op::Plug),
        12 => command.prop_map(Op::Do),
    ]
}

/// Side by side with a gap, of different sizes, one at negative coordinates.
const SCREENS: [(&str, Rect); 3] = [
    ("A", Rect { x: -300, y: 40, w: 3840, h: 2400 }),
    ("B", Rect { x: 3600, y: -200, w: 1920, h: 1080 }),
    ("C", Rect { x: -1580, y: 300, w: 1280, h: 800 }),
];

proptest! {
    #[test]
    fn invariants_hold(manual in any::<bool>(), fresh in any::<bool>(), ops in proptest::collection::vec(op(), 1..60)) {
        let params = LayoutParams { gap_inner: 2, gap_outer: 4, split_ratio: 0.5, manual };
        let mut m = Model::new(params);
        m.set_fresh_at_end(fresh);
        m.add_output(SCREENS[0].0, SCREENS[0].1);
        let mut open: Vec<WindowId> = Vec::new();
        for op in ops {
            match op {
                Op::Open if open.len() < 10 => open.push(m.add_window()),
                Op::Dialog(w, h) if open.len() < 10 => {
                    open.push(m.add_floating(w, h, open.first().copied()));
                }
                Op::Swallow(n) if (1..10).contains(&open.len()) => {
                    open.extend(m.add_swallowing(open[n % open.len()]));
                }
                Op::Open | Op::Dialog(..) | Op::Swallow(_) => {}
                Op::Close(n) if !open.is_empty() => {
                    let id = open.remove(n % open.len());
                    prop_assert!(m.remove_window(id));
                }
                Op::Close(_) => {}
                Op::Plug(n) => {
                    let (name, screen) = SCREENS[n];
                    let (active, focused) = (m.active_workspace(), m.focused());
                    let id = m.outputs().find(|o| o.name == name).map(|o| o.id);
                    match id {
                        Some(id) => prop_assert!(m.remove_output(id)),
                        None => { m.add_output(name, screen); }
                    }
                    prop_assert_eq!(active, m.active_workspace());
                    // An empty workspace may receive a sticky window.
                    prop_assert!(focused.is_none() || focused == m.focused());
                }
                Op::Drop(id, x, y) => {
                    let window_id = WindowId(id);
                    let (x, y) = (-1700.0 + x * 7400.0, -300.0 + y * 2800.0);
                    let target = m.drop_target(window_id, x, y);
                    if let (Some(target), true) = (target, open.contains(&window_id)) {
                        let preview = m.preview(window_id, target);
                        prop_assert!(preview.is_some());
                        let placed = m.apply(&Command::Place { window_id, target }).is_ok();
                        prop_assert!(placed);
                        prop_assert_eq!(preview, m.placement(window_id).map(|p| p.rect));
                        prop_assert_eq!(m.output_at(x, y), Some(m.focused_output()));
                    }
                }
                Op::Do(c) => {
                    let (rev, before) = (m.revision(), m.placements());
                    if !matches!(m.apply(&c), Ok(Outcome::Changed)) {
                        prop_assert_eq!(rev, m.revision());
                        prop_assert_eq!(before, m.placements());
                    }
                }
            }

            let mut all: Vec<_> = m
                .workspaces()
                .flat_map(|(_, _, t, f)| {
                    t.windows().into_iter().chain(f.iter().map(|(w, _)| *w)).collect::<Vec<_>>()
                })
                .collect();
            all.extend(open.iter().filter(|w| m.is_in_scratchpad(**w)));
            all.extend(open.iter().filter(|w| m.is_swallowed(**w)));
            all.sort();
            let mut expected = open.clone();
            expected.sort();
            prop_assert_eq!(all, expected);

            // Each output shows a workspace of its own, never a shared one.
            let mut visible = Vec::new();
            for o in m.outputs() {
                let shown = m.workspaces().find(|(w, ..)| *w == o.workspace);
                prop_assert_eq!(shown.map(|(_, on, ..)| on), Some(o.id));
                visible.push(o.workspace);
            }
            visible.sort();
            visible.dedup();
            prop_assert_eq!(visible.len(), m.outputs().count());
            for (w, on, tree, floating) in m.workspaces() {
                let connected = m.outputs().any(|o| o.id == on);
                prop_assert!(connected || visible.is_empty());
                let empty = tree.windows().is_empty() && floating.is_empty();
                prop_assert!(!empty || visible.contains(&w) || visible.is_empty());
            }

            let placements = m.placements();
            for (w, _, tree, _) in m.workspaces() {
                for tabs in tree.windows().into_iter().filter_map(|w| tree.tabs_of(w)) {
                    prop_assert!(tabs.windows.len() > 1 && tabs.windows.contains(&tabs.active));
                }
                if visible.contains(&w) {
                    let tiles = tree.windows().into_iter()
                        .filter(|w| tree.tabs_of(*w).is_none_or(|t| t.active == *w));
                    let on = m.outputs().find(|o| o.workspace == w).unwrap();
                    let shown = |k: WindowKind| k == WindowKind::Maximized || k == WindowKind::Fullscreen;
                    let zoomed = placements.iter().any(|p| p.output_id == on.id && shown(p.kind));
                    for tile in tiles.filter(|_| !zoomed) {
                        prop_assert!(placements.iter().any(|p| p.window_id == tile));
                    }
                }
            }
            for id in open.iter().filter(|id| m.is_sticky(**id)) {
                let ws = m.workspace_of(*id);
                prop_assert!(ws.is_some_and(|w| visible.is_empty() || visible.contains(&w)));
            }
            if let Some(f) = m.focused() {
                let at = placements.iter().find(|p| p.window_id == f);
                prop_assert_eq!(at.map(|p| p.output_id), Some(m.focused_output()));
            }
            for o in m.outputs() {
                let area = o.usable;
                let shown: Vec<_> = placements.iter().filter(|p| p.output_id == o.id).collect();
                for (i, p) in shown.iter().enumerate() {
                    let r = p.rect;
                    prop_assert!(r.w > 0 && r.h > 0);
                    if p.kind == WindowKind::Floating {
                        prop_assert!(r.x < area.x + area.w && r.x + r.w > area.x);
                        prop_assert!(r.y < area.y + area.h && r.y >= area.y);
                        continue;
                    }
                    prop_assert!(r.x >= area.x && r.y >= area.y);
                    prop_assert!(r.x + r.w <= area.x + area.w && r.y + r.h <= area.y + area.h);
                    for q in shown[i + 1..].iter().filter(|q| q.kind == WindowKind::Tiled) {
                        let s = q.rect;
                        let apart = r.x + r.w <= s.x || s.x + s.w <= r.x
                            || r.y + r.h <= s.y || s.y + s.h <= r.y;
                        prop_assert!(apart, "{:?} overlaps {:?}", p, q);
                    }
                }
            }
        }
    }
}
