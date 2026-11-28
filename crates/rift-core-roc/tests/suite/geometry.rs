//! The layout pass's floating geometry (`rift_core::floats::choose_geometry`, over
//! `rift_core::parking`): the Roc core answers random questions as the Rust core does, on
//! screens with neighbours left, right, above and below, with frames shown, half-hidden, a few
//! points from parked and parked exactly where a corner puts them.

use rift_core::floats::{
    FloatingAsk, FullscreenAsk, FullscreenKind, GeometryQuestion as Q, InactiveAsk, ShownAsk,
    choose_geometry,
};
use rift_core::layout::Gaps;
use rift_core::parking::{Corner, Extent, parked};
use rift_core::plain::Rect;
use rift_core_roc::AllocationCount;

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 { self.next() % n }

    /// A coordinate or length on half points.
    fn half(&mut self, n: u64) -> f64 { self.below(2 * n) as f64 / 2.0 }

    fn screen(&mut self) -> Rect {
        Rect {
            x: self.half(400) - 200.0,
            y: self.half(200) - 100.0,
            w: 800.0 + self.half(1200),
            h: 600.0 + self.half(800),
        }
    }

    /// The screen and the displays around it: none, or some of left, right, above, below and one
    /// overlapping.
    fn screens(&mut self, screen: Rect) -> Vec<Rect> {
        let mut screens = vec![screen];
        for side in 0..5 {
            if self.below(3) != 0 {
                continue;
            }
            let (w, h) = (600.0 + self.half(1400), 500.0 + self.half(900));
            screens.push(match side {
                0 => Rect {
                    x: screen.x - w,
                    y: screen.y + self.half(200) - 100.0,
                    w,
                    h,
                },
                1 => Rect {
                    x: screen.x + screen.w,
                    y: screen.y + self.half(200) - 100.0,
                    w,
                    h,
                },
                2 => Rect {
                    x: screen.x + self.half(400) - 200.0,
                    y: screen.y - h,
                    w,
                    h,
                },
                3 => Rect {
                    x: screen.x + self.half(400) - 200.0,
                    y: screen.y + screen.h,
                    w,
                    h,
                },
                _ => Rect {
                    x: screen.x + self.half(300),
                    y: screen.y + self.half(300),
                    w,
                    h,
                },
            });
        }
        if self.below(4) == 0 {
            screens.retain(|s| *s != screen);
        }
        screens
    }

    fn size(&mut self) -> Extent {
        Extent {
            w: 50.0 + self.half(1500),
            h: 50.0 + self.half(1200),
        }
    }

    fn maybe_size(&mut self) -> Option<Extent> { (self.below(4) != 0).then(|| self.size()) }

    /// A frame on or about the screen: shown, past an edge, a few points from parked, or parked
    /// where a corner puts it.
    fn frame(&mut self, screen: Rect, screens: &[Rect]) -> Rect {
        let size = self.size();
        match self.below(5) {
            0 | 1 => Rect {
                x: screen.x + self.half(screen.w as u64),
                y: screen.y + self.half(screen.h as u64),
                w: size.w,
                h: size.h,
            },
            2 => Rect {
                // A few points showing at the right or bottom edge.
                x: screen.x + screen.w - self.half(6),
                y: screen.y + screen.h - self.half(6),
                w: size.w,
                h: size.h,
            },
            3 => Rect {
                x: screen.x - size.w + self.half(6),
                y: screen.y + self.half(screen.h as u64),
                w: size.w,
                h: size.h,
            },
            _ => {
                let corner = if self.below(2) == 0 {
                    Corner::BottomLeft
                } else {
                    Corner::BottomRight
                };
                parked(screen, size, corner, screens)
            }
        }
    }

    fn gaps(&mut self) -> Gaps {
        Gaps {
            top: self.half(40),
            left: self.half(40),
            bottom: self.half(40),
            right: self.half(40),
            horizontal: self.half(20),
            vertical: self.half(20),
        }
    }

    fn question(&mut self) -> Q {
        let screen = self.screen();
        let screens = self.screens(screen);
        match self.below(4) {
            0 => Q::Floating(FloatingAsk {
                screen,
                was: (self.below(5) != 0).then(|| self.frame(screen, &screens)),
                size_now: self.maybe_size(),
                screens,
            }),
            1 => Q::Fullscreen(FullscreenAsk {
                kind: if self.below(2) == 0 {
                    FullscreenKind::Full
                } else {
                    FullscreenKind::WithinGaps
                },
                screen,
                gaps: self.gaps(),
            }),
            2 => Q::Inactive(InactiveAsk {
                screen,
                size_now: self.maybe_size(),
                screens,
            }),
            _ => Q::Shown(ShownAsk {
                frame: self.frame(screen, &screens),
                screen,
                screens,
            }),
        }
    }
}

#[test]
fn the_roc_core_answers_the_floating_geometry_as_the_rust_core_does() {
    use rift_core::floats::GeometryChoice as C;
    use rift_core::parking::Visibility;
    let cases: u64 =
        std::env::var("RIFT_ENGINE_GEOMETRY_CASES").map_or(20_000, |n| n.parse().unwrap());
    let mut rng = Rng(0x6E0_F10A_7000);
    let before = AllocationCount::now();
    let (mut parked_seen, mut shown_seen, mut kept, mut centred) = (0, 0, 0, 0);
    for case in 0..cases {
        let question = rng.question();
        let rust = choose_geometry(&question);
        let roc = rift_core_roc::geometry::engine_geometry(question.clone());
        assert_eq!(roc, rust, "case {case}: {question:?}");
        match (&question, rust) {
            (_, C::Shown(Visibility::Parked)) => parked_seen += 1,
            (_, C::Shown(Visibility::Shown)) => shown_seen += 1,
            (Q::Floating(FloatingAsk { was: Some(was), .. }), C::Floating(frame))
                if *was == frame =>
            {
                kept += 1;
            }
            (Q::Floating(_), C::Floating(_)) => centred += 1,
            _ => {}
        }
    }
    assert_eq!(
        AllocationCount::now().live(),
        before.live(),
        "Roc allocations left live"
    );
    assert!(
        parked_seen > 0 && shown_seen > 0 && kept > 0 && centred > 0,
        "a branch not exercised: parked {parked_seen}, shown {shown_seen}, kept {kept}, centred {centred}"
    );
    eprintln!(
        "engine geometry: {cases} questions answered alike (parked {parked_seen}, shown {shown_seen}, kept {kept}, centred {centred})"
    );
}
