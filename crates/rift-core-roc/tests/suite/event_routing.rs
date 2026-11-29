//! The engine's event routing (`rift_core::event_routing::choose_event`): the Roc core answers
//! random questions of every kind as the Rust core does, every answer of each kind reached.

use std::collections::HashSet;

use rift_core::event_routing::{
    ClaimState, EventRouteQuestion as Q, Floats, FocusNow, FocusOwner, Home, LayoutChange, Ordered,
    Outcome, Placement, RuleFocus, SelectionAt, Showing, Source, Subject, choose_event,
};
use rift_core::mode_switch::Mode;

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

const MODES: [Mode; 6] = [
    Mode::Traditional,
    Mode::Bsp,
    Mode::Stack,
    Mode::MasterStack,
    Mode::Scrolling,
    Mode::Floating,
];

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> u64 { self.next() % n }

    fn question(&mut self) -> Q {
        match self.below(12) {
            0 => Q::Added(if self.below(2) == 0 {
                Home::Known(())
            } else {
                Home::Unknown
            }),
            1 => Q::Gate(match self.below(3) {
                0 => Subject::Window(ClaimState::Held),
                1 => Subject::Window(ClaimState::Free),
                _ => Subject::Other,
            }),
            2 => Q::Focused(match self.below(6) {
                0 => Placement::Unavailable,
                1 => Placement::Floating(()),
                2 => Placement::NoLayout,
                3 => Placement::NotInLayout,
                _ => Placement::InLayout {
                    window: (),
                    at: (),
                    focused: if self.below(2) == 0 {
                        FocusNow::AlreadyFocused
                    } else {
                        FocusNow::NotFocused
                    },
                    selection: match self.below(3) {
                        0 => SelectionAt::IsThisWindow,
                        1 => SelectionAt::Contains,
                        _ => SelectionAt::Elsewhere,
                    },
                    mode: MODES[self.below(6) as usize],
                },
            }),
            3 => Q::Resized(if self.below(2) == 0 {
                Ordered::OrderedOut
            } else {
                Ordered::Visible
            }),
            4 => Q::Leaving(match self.below(3) {
                0 => FocusOwner::Leaving,
                1 => FocusOwner::Remaining,
                _ => FocusOwner::NoFocus,
            }),
            5 => Q::Mark(MODES[self.below(6) as usize]),
            6 => Q::Settle(if self.below(4) == 0 {
                Outcome::Relocated
            } else {
                Outcome::Stayed {
                    source: if self.below(2) == 0 {
                        Source::Known
                    } else {
                        Source::Discovered
                    },
                    floats: if self.below(2) == 0 {
                        Floats::Floats
                    } else {
                        Floats::Tiles
                    },
                    focus: if self.below(2) == 0 {
                        RuleFocus::Requested(())
                    } else {
                        RuleFocus::NoRequest
                    },
                }
            }),
            11 => Q::Recording {
                landed: self.below(4) != 0,
                source: if self.below(3) == 0 {
                    rift_core::evictions::Source::Unlisted
                } else {
                    rift_core::evictions::Source::Listed {
                        ordinal: self.below(4),
                        display: (self.below(3) != 0).then_some(()),
                    }
                },
            },
            9 => Q::Observed(match self.below(3) {
                0 => rift_core::event_routing::SourceRelation::Discovered,
                1 => rift_core::event_routing::SourceRelation::Target,
                _ => rift_core::event_routing::SourceRelation::Other,
            }),
            10 => Q::Reselect(match self.below(3) {
                0 => rift_core::event_routing::Kept::Nothing,
                1 => rift_core::event_routing::Kept::Held { window: (), layout: () },
                _ => rift_core::event_routing::Kept::Gone,
            }),
            8 => Q::Membership(if self.below(2) == 0 {
                rift_core::event_routing::Assignment::Known { workspace: (), space: () }
            } else {
                rift_core::event_routing::Assignment::Unknown
            }),
            _ => Q::RuleFocus {
                focus: match self.below(3) {
                    0 => RuleFocus::Requested(Showing::RequestedWorkspace),
                    1 => RuleFocus::Requested(Showing::Another),
                    _ => RuleFocus::NoRequest,
                },
                change: if self.below(2) == 0 {
                    LayoutChange::Changed
                } else {
                    LayoutChange::Unchanged
                },
            },
        }
    }
}

#[test]
fn the_roc_core_routes_the_engines_events_as_the_rust_core_does() {
    let cases: u64 =
        std::env::var("RIFT_ENGINE_EVENT_CASES").map_or(20_000, |n| n.parse().unwrap());
    let mut rng = Rng(0xE7E7_0001_2026);
    let mut seen = HashSet::new();
    for case in 0..cases {
        let question = rng.question();
        let rust = choose_event(question);
        let roc = rift_core_roc::event_routing::engine_event(question);
        assert_eq!(roc, rust, "case {case}: {question:?}");
        seen.insert(format!("{rust:?}"));
    }
    // Added 2, Gate 2, Focused 4 + Tiled (select x report: 4), Resized 2, Leaving 2, Mark 2,
    // Settle 1 + Stayed (4 scrubs, preserve where it can vary: 6), RuleFocus 4, Membership 2,
    // Observed 3, Reselect 2, Recording 4.
    assert!(seen.len() >= 39 || cases < 1000, "answers reached: {seen:?}");
    eprintln!(
        "engine event: {cases} questions answered alike ({} answers)",
        seen.len()
    );
}
