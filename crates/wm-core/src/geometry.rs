use serde::{Deserialize, Serialize};

/// The axis along which a split places its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    /// Children sit side by side; the divider is a vertical line.
    Horizontal,
    /// Children are stacked; the divider is a horizontal line.
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn axis(self) -> Axis {
        match self {
            Direction::Left | Direction::Right => Axis::Horizontal,
            Direction::Up | Direction::Down => Axis::Vertical,
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Direction::Left => Direction::Right,
            Direction::Right => Direction::Left,
            Direction::Up => Direction::Down,
            Direction::Down => Direction::Up,
        }
    }

    /// Whether this direction points towards larger coordinates.
    pub fn is_forward(self) -> bool {
        matches!(self, Direction::Right | Direction::Down)
    }
}

/// A rectangle in global logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// With another size. The edges in `anchor` stay, else the left and top.
    pub fn resized(self, w: i32, h: i32, anchor: &[Direction]) -> Self {
        let dx = if anchor.contains(&Direction::Right) { self.w - w } else { 0 };
        let dy = if anchor.contains(&Direction::Down) { self.h - h } else { 0 };
        Self { x: self.x + dx, y: self.y + dy, w, h }
    }

    /// Shrinks every side by `by`, never going below 1x1.
    pub fn inset(self, by: i32) -> Self {
        Self {
            x: self.x + by,
            y: self.y + by,
            w: (self.w - 2 * by).max(1),
            h: (self.h - 2 * by).max(1),
        }
    }

    pub fn contains(self, x: f64, y: f64) -> bool {
        x >= self.x as f64
            && y >= self.y as f64
            && x < (self.x + self.w) as f64
            && y < (self.y + self.h) as f64
    }

    pub fn center(self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }

    /// A rectangle of this size centred on `point`.
    pub fn centered_on(self, point: (i32, i32)) -> Self {
        Self { x: point.0 - self.w / 2, y: point.1 - self.h / 2, ..self }
    }

    /// Shrinks and shifts so the whole rectangle lies inside `area`.
    pub fn fit_into(self, area: Rect) -> Self {
        let (w, h) = (self.w.clamp(1, area.w.max(1)), self.h.clamp(1, area.h.max(1)));
        Self {
            x: self.x.clamp(area.x, area.x + area.w.max(1) - w),
            y: self.y.clamp(area.y, area.y + area.h.max(1) - h),
            w,
            h,
        }
    }

    /// Shifts so that at least `margin` pixels stay reachable inside `area`,
    /// and the top edge never leaves it.
    pub fn keep_reachable(self, area: Rect, margin: i32) -> Self {
        let (mx, my) = (margin.min(self.w).min(area.w), margin.min(self.h).min(area.h));
        Self {
            x: self.x.clamp(area.x + mx - self.w, area.x + area.w - mx),
            y: self.y.clamp(area.y, area.y + area.h - my),
            ..self
        }
    }

    pub(crate) fn length(self, axis: Axis) -> i32 {
        match axis {
            Axis::Horizontal => self.w,
            Axis::Vertical => self.h,
        }
    }

    /// Start and end coordinates along `axis`.
    pub(crate) fn span(self, axis: Axis) -> (i32, i32) {
        match axis {
            Axis::Horizontal => (self.x, self.x + self.w),
            Axis::Vertical => (self.y, self.y + self.h),
        }
    }
}
