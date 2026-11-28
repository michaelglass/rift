use objc2_core_foundation::{CGPoint, CGRect};
/// The bottom corner a window is parked past first: the core's.
pub use rift_core::parking::Corner as HideCorner;

use crate::layout_engine::core_geometry::{cg_rect, core_rect};

/// Physical scrolling constraint, prepared once from the display topology.
/// Free edges retain one point; edges facing another display contain the window.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollingDisplayBounds {
    screen: CGRect,
    left: bool,
    right: bool,
}

impl ScrollingDisplayBounds {
    pub(crate) fn for_screen(
        screen: CGRect,
        screens: impl IntoIterator<Item = CGRect>,
    ) -> Option<Self> {
        let mut bounds = Self {
            screen,
            left: false,
            right: false,
        };
        for other in screens.into_iter().filter(|other| *other != screen) {
            if other.max().y <= screen.origin.y || other.origin.y >= screen.max().y {
                continue;
            }
            bounds.left |= other.origin.x < screen.origin.x;
            bounds.right |= other.max().x > screen.max().x;
        }
        Some(bounds)
    }

    pub(crate) fn resize_origin(self, frame: CGRect) -> Option<CGPoint> {
        (frame.origin.x < self.screen.origin.x || frame.max().x > self.screen.max().x).then_some(
            CGPoint::new(
                if self.right {
                    self.screen.origin.x
                } else {
                    self.screen.max().x - HiddenWindowPlacement::REVEAL_PX
                },
                self.screen.origin.y,
            ),
        )
    }

    pub(crate) fn apply(self, mut frame: CGRect) -> CGRect {
        let left = if self.left {
            self.screen.origin.x
        } else {
            self.screen.origin.x - frame.size.width + HiddenWindowPlacement::REVEAL_PX
        };
        let right = if self.right {
            (self.screen.max().x - frame.size.width).max(self.screen.origin.x)
        } else {
            self.screen.max().x - HiddenWindowPlacement::REVEAL_PX
        };
        frame.origin.x = frame.origin.x.clamp(left.min(right), right);
        frame.origin.y = frame.origin.y.clamp(
            self.screen.origin.y,
            (self.screen.max().y - frame.size.height).max(self.screen.origin.y),
        );
        frame
    }
}

/// Where windows rift is not showing are parked, in rift's geometry: the core's
/// [`rift_core::parking`].
pub struct HiddenWindowPlacement;

impl HiddenWindowPlacement {
    pub(crate) const REVEAL_PX: f64 = rift_core::parking::REVEAL;

    pub fn calculate(
        screen: CGRect,
        window: CGRect,
        preferred_corner: HideCorner,
        other_screens: &[CGRect],
    ) -> CGRect {
        let screens: Vec<_> = other_screens.iter().copied().map(core_rect).collect();
        cg_rect(rift_core::parking::parked(
            core_rect(screen),
            rift_core::parking::Extent::of(core_rect(window)),
            preferred_corner,
            &screens,
        ))
    }

    pub fn is_hidden(screen: CGRect, window: CGRect, other_screens: &[CGRect]) -> bool {
        let screens: Vec<_> = other_screens.iter().copied().map(core_rect).collect();
        rift_core::parking::is_parked(core_rect(screen), core_rect(window), &screens)
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::{CGPoint, CGSize};

    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
        CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
    }

    fn intersection_area(a: CGRect, b: CGRect) -> f64 {
        let width = (a.max().x.min(b.max().x) - a.origin.x.max(b.origin.x)).max(0.0);
        let height = (a.max().y.min(b.max().y) - a.origin.y.max(b.origin.y)).max(0.0);
        width * height
    }

    #[test]
    fn scrolling_retains_its_display_across_topologies_and_rounding() {
        let screen = rect(-1200.5, -900.5, 1000.0, 800.0);
        for neighbor in [
            rect(-1200.5, -1900.5, 1500.0, 1000.0),
            rect(-1200.5, -100.5, 1500.0, 1000.0),
            rect(-2200.5, -900.5, 1000.0, 800.0),
            rect(-200.5, -900.5, 1000.0, 800.0),
            rect(-250.5, -150.5, 1000.0, 800.0),
        ] {
            let bounds = ScrollingDisplayBounds::for_screen(screen, [neighbor]).unwrap();
            for scale in [1.0_f64, 2.0] {
                for x in [-3000.25, -1250.25, -200.25, 1000.25] {
                    let frame =
                        bounds.apply(rect((x * scale).round() / scale, -900.5, 499.5, 700.0));
                    let own = intersection_area(screen, frame);
                    assert!(own > 0.0);
                    assert!(intersection_area(neighbor, frame) <= own);
                }
            }
        }
    }

    #[test]
    fn anchors_to_requested_corner() {
        let hidden = HiddenWindowPlacement::calculate(
            rect(0.0, 0.0, 1000.0, 800.0),
            rect(10.0, 20.0, 200.0, 100.0),
            HideCorner::BottomRight,
            &[],
        );
        assert_eq!(hidden, rect(999.0, 799.0, 200.0, 100.0));
    }

    #[test]
    fn avoids_an_adjacent_monitor() {
        let screen = rect(0.0, 0.0, 1000.0, 800.0);
        let hidden = HiddenWindowPlacement::calculate(
            screen,
            rect(0.0, 0.0, 200.0, 100.0),
            HideCorner::BottomRight,
            &[rect(1000.0, 0.0, 1000.0, 800.0)],
        );
        assert_eq!(hidden.origin.x, -199.0);
    }

    #[test]
    fn parks_beside_the_display_when_another_display_sits_below() {
        let upper = rect(81.0, -1049.0, 1920.0, 1049.0);
        let lower = rect(0.0, 40.0, 2056.0, 1289.0);
        let window = rect(16.0, 100.0, 1007.0, 1219.0);
        let hidden =
            HiddenWindowPlacement::calculate(upper, window, HideCorner::BottomRight, &[lower]);
        assert_eq!(hidden, rect(2000.0, -1049.0, 1007.0, 1049.0));
        assert!(HiddenWindowPlacement::is_hidden(upper, hidden, &[lower]));
    }
}
