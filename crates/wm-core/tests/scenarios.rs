use proptest::prelude::*;
use wm_core::*;

const AREA: Rect = Rect {
    x: 0,
    y: 0,
    w: 1000,
    h: 600,
};

fn model() -> Model {
    Model::new(
        AREA,
        LayoutParams {
            gap_inner: 0,
            gap_outer: 0,
            split_ratio: 0.5,
        },
    )
}

fn rect(m: &Model, id: WindowId) -> Rect {
    m.placements()
        .into_iter()
        .find(|p| p.window_id == id)
        .expect("visible")
        .rect
}

fn focus(m: &mut Model, id: WindowId) {
    m.apply(&Command::Focus { window_id: id }).unwrap();
}

fn resize(m: &mut Model, direction: Direction) -> Outcome {
    m.apply(&Command::Resize {
        direction,
        amount: 20,
    })
    .unwrap()
}

#[test]
fn dwindle_alternates_by_shape() {
    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    assert_eq!(rect(&m, a), Rect::new(0, 0, 500, 600));
    assert_eq!(rect(&m, b), Rect::new(500, 0, 500, 300));
    assert_eq!(rect(&m, c), Rect::new(500, 300, 500, 300));
}

#[test]
fn split_next_applies_once() {
    let mut m = model();
    m.add_window();
    m.apply(&Command::SplitNext {
        axis: Some(Axis::Vertical),
    })
    .unwrap();
    let b = m.add_window();
    assert_eq!(rect(&m, b), Rect::new(0, 300, 1000, 300));
    let c = m.add_window();
    assert_eq!(rect(&m, c), Rect::new(500, 300, 500, 300));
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
    m.apply(&Command::SplitNext {
        axis: Some(Axis::Vertical),
    })
    .unwrap();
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
    m.apply(&Command::SplitNext {
        axis: Some(Axis::Horizontal),
    })
    .unwrap();
    let c = m.add_window();
    focus(&mut m, b);
    resize(&mut m, Direction::Right);
    assert_eq!(
        (rect(&m, a).w, rect(&m, b).w, rect(&m, c).w),
        (500, 270, 230)
    );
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
    m.apply(&Command::Swap {
        direction: Direction::Right,
    })
    .unwrap();
    assert_eq!((rect(&m, b).w, rect(&m, a).x), (520, 520));

    let mut m = model();
    let (a, b, c) = (m.add_window(), m.add_window(), m.add_window());
    focus(&mut m, a);
    m.apply(&Command::Move {
        direction: Direction::Right,
    })
    .unwrap();
    assert_eq!(rect(&m, b), Rect::new(0, 0, 500, 300));
    assert_eq!(rect(&m, a), Rect::new(500, 0, 500, 300));
    assert_eq!(rect(&m, c), Rect::new(0, 300, 1000, 300));
}

#[test]
fn edge_insertion_ignores_tile_shape() {
    let ids: Vec<_> = (1..=4).map(WindowId).collect();
    let p = LayoutParams {
        gap_inner: 0,
        gap_outer: 0,
        split_ratio: 0.5,
    };
    let mut t = Tree::default();
    t.insert(ids[0], None, None, AREA, &p);
    assert!(t.insert_beside(ids[1], ids[0], Direction::Up, 0.5));
    assert_eq!(
        t.rect_of(ids[1], AREA, &p),
        Some(Rect::new(0, 0, 1000, 300))
    );
    assert!(t.insert_beside(ids[2], ids[0], Direction::Left, 0.5));
    assert_eq!(
        t.rect_of(ids[2], AREA, &p),
        Some(Rect::new(0, 300, 500, 300))
    );
    assert!(t.insert_at_root(ids[3], Direction::Left, 0.5));
    assert_eq!(t.rect_of(ids[3], AREA, &p), Some(Rect::new(0, 0, 500, 600)));
    assert!(!t.insert_at_root(ids[3], Direction::Left, 0.5));
}

#[test]
fn workspaces_are_dynamic() {
    let mut m = model();
    let a = m.add_window();
    let go = |m: &mut Model, n| {
        m.apply(&Command::SelectWorkspace {
            workspace: WorkspaceId(n),
        })
    };
    go(&mut m, 5).unwrap();
    assert!(m.placements().is_empty());
    go(&mut m, 1).unwrap();
    assert_eq!(m.workspaces().count(), 1, "empty workspace 5 is gone");
    m.apply(&Command::MoveToWorkspace {
        workspace: WorkspaceId(3),
    })
    .unwrap();
    assert_eq!(m.workspace_of(a), Some(WorkspaceId(3)));
    assert_eq!(m.focused(), None);
    focus(&mut m, a);
    assert_eq!(m.active_workspace(), WorkspaceId(3));
    let before = m.revision();
    assert!(go(&mut m, 0).is_err());
    assert_eq!(m.revision(), before);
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
    Close(usize),
    Do(Command),
}

fn op() -> impl Strategy<Value = Op> {
    let ws = || (1u32..5).prop_map(WorkspaceId);
    let axis = prop_oneof![
        Just(None),
        Just(Some(Axis::Horizontal)),
        Just(Some(Axis::Vertical))
    ];
    prop_oneof![
        3 => Just(Op::Open),
        1 => any::<usize>().prop_map(Op::Close),
        1 => (0u64..12).prop_map(|n| Op::Do(Command::Focus { window_id: WindowId(n) })),
        1 => direction().prop_map(|direction| Op::Do(Command::FocusDirection { direction })),
        1 => direction().prop_map(|direction| Op::Do(Command::Swap { direction })),
        1 => direction().prop_map(|direction| Op::Do(Command::Move { direction })),
        2 => (direction(), 1i32..400)
            .prop_map(|(direction, amount)| Op::Do(Command::Resize { direction, amount })),
        1 => axis.prop_map(|axis| Op::Do(Command::SplitNext { axis })),
        1 => ws().prop_map(|workspace| Op::Do(Command::SelectWorkspace { workspace })),
        1 => ws().prop_map(|workspace| Op::Do(Command::MoveToWorkspace { workspace })),
    ]
}

proptest! {
    #[test]
    fn invariants_hold(ops in proptest::collection::vec(op(), 1..60)) {
        let area = Rect::new(-300, 40, 3840, 2400);
        let params = LayoutParams { gap_inner: 2, gap_outer: 4, split_ratio: 0.5 };
        let mut m = Model::new(area, params);
        let mut open: Vec<WindowId> = Vec::new();
        for op in ops {
            match op {
                Op::Open if open.len() < 10 => open.push(m.add_window()),
                Op::Open => {}
                Op::Close(n) if !open.is_empty() => {
                    let id = open.remove(n % open.len());
                    prop_assert!(m.remove_window(id));
                }
                Op::Close(_) => {}
                Op::Do(c) => {
                    let (rev, before) = (m.revision(), m.placements());
                    if !matches!(m.apply(&c), Ok(Outcome::Changed)) {
                        prop_assert_eq!(rev, m.revision());
                        prop_assert_eq!(before, m.placements());
                    }
                }
            }

            let mut all: Vec<_> = m.workspaces().flat_map(|(_, t)| t.windows()).collect();
            all.sort();
            let mut expected = open.clone();
            expected.sort();
            prop_assert_eq!(all, expected);

            let tiles = m.placements();
            prop_assert_eq!(m.focused().is_some(), !tiles.is_empty());
            if let Some(f) = m.focused() {
                prop_assert!(tiles.iter().any(|p| p.window_id == f));
            }
            for (i, p) in tiles.iter().enumerate() {
                let r = p.rect;
                prop_assert!(r.w > 0 && r.h > 0);
                prop_assert!(r.x >= area.x && r.y >= area.y);
                prop_assert!(r.x + r.w <= area.x + area.w && r.y + r.h <= area.y + area.h);
                for q in &tiles[i + 1..] {
                    let s = q.rect;
                    let apart = r.x + r.w <= s.x || s.x + s.w <= r.x
                        || r.y + r.h <= s.y || s.y + s.h <= r.y;
                    prop_assert!(apart, "{:?} overlaps {:?}", p, q);
                }
            }
        }
    }
}
