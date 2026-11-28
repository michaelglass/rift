//! Where a window rift is not showing is parked: just past an edge of its screen, a point of it
//! left on the screen, and clear of the other displays as far as one corner allows.

use crate::plain::Rect;

/// How much of a parked window stays on its screen.
pub const REVEAL: f64 = 1.0;
/// A window showing at most this much of its screen, across or down, reads as parked.
const VISIBLE_THRESHOLD: f64 = 3.0;

/// A window's size: all parking reads of it (its place comes from the screen).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extent {
    pub w: f64,
    pub h: f64,
}

impl Extent {
    /// The size taken for a window whose frame is not known.
    pub const UNKNOWN: Self = Self { w: 500.0, h: 500.0 };

    pub fn of(frame: Rect) -> Self { Self { w: frame.w, h: frame.h } }
}

/// The bottom corner a window is parked past first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Corner {
    BottomLeft,
    #[default]
    BottomRight,
}

impl Corner {
    pub fn opposite(self) -> Self {
        match self {
            Self::BottomLeft => Self::BottomRight,
            Self::BottomRight => Self::BottomLeft,
        }
    }
}

fn max_x(r: Rect) -> f64 { r.x + r.w }

fn max_y(r: Rect) -> f64 { r.y + r.h }

fn at_corner(screen: Rect, size: Extent, corner: Corner) -> Rect {
    let x = match corner {
        Corner::BottomLeft => screen.x - size.w + REVEAL,
        Corner::BottomRight => max_x(screen) - REVEAL,
    };
    Rect {
        x,
        y: max_y(screen) - REVEAL,
        w: size.w,
        h: size.h,
    }
}

fn overlap(a: Rect, b: Rect) -> f64 {
    let width = (max_x(a).min(max_x(b)) - a.x.max(b.x)).max(0.0);
    let height = (max_y(a).min(max_y(b)) - a.y.max(b.y)).max(0.0);
    width * height
}

/// Where a window of `size` is parked off `screen`: past the `preferred` bottom corner, else the other one,
/// else just past either side edge (top-aligned, no taller than the screen), whichever overlaps
/// the other displays (`screens`, which may hold `screen` itself) least; the first such on a tie.
pub fn parked(screen: Rect, size: Extent, preferred: Corner, screens: &[Rect]) -> Rect {
    let overlapping = |candidate: Rect| {
        screens
            .iter()
            .filter(|other| **other != screen)
            .map(|other| overlap(candidate, *other))
            .sum::<f64>()
    };
    // A bottom corner lands on any display stacked below; parking just past the side edge,
    // top-aligned and no taller than the display, avoids that.
    let bottom = [preferred, preferred.opposite()].map(|corner| at_corner(screen, size, corner));
    let side = bottom.map(|rect| Rect {
        y: screen.y,
        h: size.h.min(screen.h),
        ..rect
    });
    // Each candidate scored once; the first of equals is kept.
    let first = (bottom[0], overlapping(bottom[0]));
    bottom
        .into_iter()
        .skip(1)
        .chain(side)
        .map(|candidate| (candidate, overlapping(candidate)))
        .fold(first, |best, next| {
            if next.1.total_cmp(&best.1).is_lt() {
                next
            } else {
                best
            }
        })
        .0
}

/// Whether `window` is parked off `screen`: it shows at most a few points of it across or down,
/// or it sits exactly where either corner would park it.
pub fn is_parked(screen: Rect, window: Rect, screens: &[Rect]) -> bool {
    // Most parked windows expose at most a point: that check first, before scoring parking
    // places against every other display.
    let visible_width = (max_x(window).min(max_x(screen)) - window.x.max(screen.x)).max(0.0);
    let visible_height = (max_y(window).min(max_y(screen)) - window.y.max(screen.y)).max(0.0);
    visible_width <= VISIBLE_THRESHOLD
        || visible_height <= VISIBLE_THRESHOLD
        || [Corner::BottomLeft, Corner::BottomRight]
            .into_iter()
            .any(|corner| parked(screen, Extent::of(window), corner, screens) == window)
}

/// Whether a window shows on its screen or is parked off it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Shown,
    Parked,
}

/// [`is_parked`], named.
pub fn visibility(screen: Rect, window: Rect, screens: &[Rect]) -> Visibility {
    if is_parked(screen, window, screens) {
        Visibility::Parked
    } else {
        Visibility::Shown
    }
}

/// Where a window of a workspace not shown on `screen` goes: parked past the bottom-right corner,
/// at its size now ([`Extent::UNKNOWN`] when that is not known).
pub fn inactive(screen: Rect, size_now: Option<Extent>, screens: &[Rect]) -> Rect {
    parked(
        screen,
        size_now.unwrap_or(Extent::UNKNOWN),
        Corner::BottomRight,
        screens,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect { Rect { x, y, w, h } }

    const SIZE: Extent = Extent { w: 300.0, h: 200.0 };

    #[test]
    fn a_lone_screen_parks_past_the_preferred_bottom_corner() {
        let screen = rect(0.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            parked(screen, SIZE, Corner::BottomRight, &[screen]),
            rect(999.0, 799.0, 300.0, 200.0)
        );
        assert_eq!(
            parked(screen, SIZE, Corner::BottomLeft, &[screen]),
            rect(-299.0, 799.0, 300.0, 200.0)
        );
    }

    #[test]
    fn a_display_to_the_right_sends_the_window_left() {
        let screen = rect(0.0, 0.0, 1000.0, 800.0);
        let right = rect(1000.0, 0.0, 1000.0, 800.0);
        assert_eq!(
            parked(screen, SIZE, Corner::BottomRight, &[screen, right]),
            rect(-299.0, 799.0, 300.0, 200.0)
        );
    }

    #[test]
    fn a_display_below_sends_the_window_past_a_side_edge() {
        let screen = rect(0.0, 0.0, 1000.0, 800.0);
        let below = rect(-2000.0, 800.0, 5000.0, 800.0);
        let tall = Extent { w: 300.0, h: 900.0 };
        assert_eq!(
            parked(screen, tall, Corner::BottomRight, &[screen, below]),
            rect(999.0, 0.0, 300.0, 800.0)
        );
    }

    #[test]
    fn a_parked_window_reads_as_parked_and_a_shown_one_does_not() {
        let screen = rect(0.0, 0.0, 1000.0, 800.0);
        assert!(!is_parked(screen, rect(100.0, 100.0, 300.0, 200.0), &[screen]));
        assert!(is_parked(
            screen,
            parked(screen, SIZE, Corner::BottomLeft, &[screen]),
            &[screen]
        ));
        // Three points showing is parked; three and a half is shown.
        assert!(is_parked(screen, rect(997.0, 100.0, 300.0, 200.0), &[screen]));
        assert!(!is_parked(screen, rect(996.5, 100.0, 300.0, 200.0), &[screen]));
        assert!(is_parked(screen, rect(100.0, 797.0, 300.0, 200.0), &[screen]));
        assert!(!is_parked(screen, rect(100.0, 796.5, 300.0, 200.0), &[screen]));
    }

    #[test]
    fn an_inactive_window_parks_at_its_size_or_as_an_unknown_square() {
        let screen = rect(50.0, 20.0, 1000.0, 800.0);
        assert_eq!(
            inactive(screen, None, &[screen]),
            rect(1049.0, 819.0, 500.0, 500.0)
        );
        assert_eq!(
            inactive(screen, Some(SIZE), &[screen]),
            rect(1049.0, 819.0, 300.0, 200.0)
        );
    }
}
