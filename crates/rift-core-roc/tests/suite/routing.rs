//! The engine's command routing (`rift_core::routing::choose_route`): the Roc core answers random
//! routing questions of every kind as the Rust core does, every route and refusal of each kind
//! reached.

use std::collections::HashSet;

use rift_core::floats::FullscreenKind;
use rift_core::mode_switch::Mode;
use rift_core::routing::{
    Across, CommandKind as K, CyclePlace, Focus, Follow, FullscreenFocus, HomeMode, ModePlace,
    MoveFacts, Naming, Place, Placeable, Placeless, Remaining, RouteQuestion as Q, SelectCommand,
    Shown, StepFacts, Toward, Which, choose_route,
};

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);

const KINDS: [K; 39] = [
    K::NextWindow,
    K::PrevWindow,
    K::MoveFocus,
    K::Ascend,
    K::Descend,
    K::MoveNode,
    K::JoinWindow,
    K::ConsumeOrExpelWindow,
    K::ToggleStack,
    K::ToggleOrientation,
    K::Balance,
    K::UnjoinWindows,
    K::ToggleFocusFloating,
    K::ToggleWindowFloating,
    K::ToggleWindowFloatingWithOptions,
    K::ToggleFullscreen,
    K::ToggleFullscreenWithinGaps,
    K::ResizeWindowGrow,
    K::ResizeWindowShrink,
    K::ResizeWindowBy,
    K::ScrollStrip,
    K::SnapStrip,
    K::SwitchPresetColumnWidth,
    K::CenterSelection,
    K::NextWorkspace,
    K::PrevWorkspace,
    K::SwitchToWorkspace,
    K::MoveWindowToWorkspace,
    K::SetWorkspaceLayout,
    K::CreateWorkspace,
    K::SwitchToLastWorkspace,
    K::SwapWindows,
    K::MoveStackTab,
    K::AdjustMasterRatio,
    K::AdjustMasterCount,
    K::PromoteToMaster,
    K::SwapMasterStack,
    K::RotateMasterStackNext,
    K::RotateMasterStackPrev,
];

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

    fn coin(&mut self) -> bool { self.below(2) == 0 }

    fn focus(&mut self) -> Focus<()> {
        match self.below(3) {
            0 => Focus::Unfocused,
            1 => Focus::Floating(()),
            _ => Focus::Tiled(()),
        }
    }

    fn placeless(&mut self) -> Placeless {
        match self.below(3) {
            0 => Placeless::NoCommandSpace,
            1 => Placeless::SpaceShowsNoWorkspace,
            _ => Placeless::WorkspaceHasNoLayout,
        }
    }

    fn place(&mut self) -> Place<()> {
        match self.below(5) {
            0 => Place::NoCommandSpace,
            1 => Place::SpaceShowsNoWorkspace,
            2 => Place::WorkspaceHasNoLayout,
            _ => Place::Layout(()),
        }
    }

    fn kind(&mut self) -> FullscreenKind {
        if self.coin() {
            FullscreenKind::Full
        } else {
            FullscreenKind::WithinGaps
        }
    }

    /// A target: none, the current workspace, or another.
    fn which(&mut self) -> Option<Which> {
        match self.below(4) {
            0 => None,
            1 => Some(Which::Current),
            _ => Some(Which::Other),
        }
    }

    fn index(&mut self, len: usize) -> Option<usize> {
        (len > 0 && self.below(3) != 0).then(|| self.below(len as u64) as usize)
    }

    fn question(&mut self) -> Q {
        match self.below(32) {
            0 => Q::Forgets(KINDS[self.below(39) as usize]),
            1 => Q::Scroll(KINDS[self.below(39) as usize]),
            2 => {
                let mode = if self.below(4) == 0 {
                    HomeMode::Floating
                } else {
                    HomeMode::NotFloating
                };
                Q::ToggleFloat(self.focus().map(|()| mode))
            }
            3 => Q::Fullscreen(
                if self.coin() {
                    FullscreenFocus::Floating((), self.coin().then(|| self.kind()))
                } else {
                    FullscreenFocus::NotFloating
                },
                self.kind(),
                self.place(),
            ),
            4 => Q::FocusFloating(self.focus(), self.place()),
            5 => Q::Cycle(self.focus(), match self.below(4) {
                0 => CyclePlace::Placeless(self.placeless()),
                1 => CyclePlace::FloatingLayout(()),
                _ => CyclePlace::Layout(()),
            }),
            6 => Q::Select(
                if self.coin() {
                    SelectCommand::Ascend
                } else {
                    SelectCommand::Descend
                },
                self.focus(),
                self.place(),
            ),
            7 => Q::Resize(self.focus(), self.place()),
            8 => Q::ModeCommand(match self.below(3) {
                0 => ModePlace::Placeless(self.placeless()),
                1 => ModePlace::OfMode(()),
                _ => ModePlace::AnotherMode,
            }),
            9 => Q::Placed(self.place()),
            10 => {
                let len = self.below(6) as usize;
                Q::NextInCycle {
                    len,
                    focused: self.index(len),
                    selected: self.index(len),
                    forward: self.coin(),
                }
            }
            11 => Q::Target {
                raised: self.below(4) as usize,
                selection: self.coin(),
            },
            12 => Q::Spill {
                moved: self.below(3) == 0,
                next: (self.below(4) != 0).then(|| MODES[self.below(6) as usize]),
                toward: if self.coin() {
                    Toward::Start
                } else {
                    Toward::End
                },
            },
            14 => Q::Step(match self.below(4) {
                0 => StepFacts::SpaceShowsNoWorkspace,
                _ => StepFacts::From {
                    current: Which::Current,
                    target: self.which(),
                },
            }),
            15 => Q::Named(if self.coin() {
                Naming::Said(self.coin().then_some(()))
            } else {
                Naming::Shown(self.coin().then_some(()))
            }),
            16 => Q::Move(match self.below(5) {
                0 => MoveFacts::NoMovableWindow,
                1 => MoveFacts::WorkspaceOnNoSpace,
                _ => MoveFacts::Resolved {
                    window: (),
                    from: Which::Current,
                    on: (),
                    to: self.which(),
                },
            }),
            17 => Q::Moved {
                follow: if self.coin() {
                    Follow::Follow
                } else {
                    Follow::Stay
                },
                across: if self.coin() {
                    Across::OtherSpace
                } else {
                    Across::SameSpace
                },
                placeable: if self.below(3) == 0 {
                    Placeable::Unplaceable
                } else {
                    Placeable::Placeable
                },
                shown: match self.below(4) {
                    0 => Shown::Target,
                    1 => Shown::Source(Remaining::First(())),
                    2 => Shown::Source(Remaining::Empty),
                    _ => Shown::Neither,
                },
            },
            18 => Q::FloatingFocus {
                cycled: self.coin().then_some(()),
                tiled: self.below(3) as usize,
            },
            19 => Q::Directional {
                landed: self.coin().then_some(()),
                previous: self.coin().then_some(()),
            },
            20 => Q::Neighbour(match self.below(3) {
                0 => rift_core::focus::Neighbour::NoDisplay,
                1 => rift_core::focus::Neighbour::NoLayout,
                _ => rift_core::focus::Neighbour::Layout(()),
            }),
            21 => Q::Belonging { floating: self.coin() },
            22 => Q::GeometryClear(self.focus()),
            23 => Q::Rejoin(match self.below(3) {
                0 => rift_core::routing::UnfloatFacts::Unassigned,
                1 => rift_core::routing::UnfloatFacts::Unlaid,
                _ => rift_core::routing::UnfloatFacts::Laid { workspace: (), layout: () },
            }),
            24 => Q::Floated(if self.below(3) == 0 {
                rift_core::routing::FloatFacts::Unassigned
            } else {
                rift_core::routing::FloatFacts::Assigned {
                    workspace: (),
                    options: if self.coin() {
                        rift_core::routing::FloatOptions::Custom
                    } else {
                        rift_core::routing::FloatOptions::Default
                    },
                    frame: self.coin().then_some(()),
                }
            }),
            25 => Q::SavedFrame {
                home: if self.coin() {
                    rift_core::routing::FrameHome::Workspace(())
                } else {
                    rift_core::routing::FrameHome::Unassigned
                },
                frame: self.coin().then_some(()),
            },
            26 => Q::Rotated { changed: self.coin() },
            27 => Q::StripScroll {
                edge: self.coin().then_some(()),
            },
            28 => Q::Activate(match self.below(3) {
                0 => rift_core::workspaces::Listing::Unlisted,
                1 => rift_core::workspaces::Listing::Here,
                _ => rift_core::workspaces::Listing::Elsewhere,
            }),
            30 => Q::Moving(if self.coin() {
                rift_core::routing::Asked::Index(self.coin().then_some(()))
            } else {
                rift_core::routing::Asked::Focus(self.coin().then_some(()))
            }),
            31 => Q::Beneath {
                focus: self.coin().then_some(()),
            },
            29 => Q::Initial {
                facts: if self.below(4) == 0 {
                    rift_core::workspaces::InitialFacts::Shown
                } else {
                    rift_core::workspaces::InitialFacts::Unshown {
                        first: self.coin().then_some(()),
                        repair: if self.coin() {
                            rift_core::workspaces::GlobalRepair::Available
                        } else {
                            rift_core::workspaces::GlobalRepair::Unavailable
                        },
                    }
                },
                defaults: rift_core::workspaces::Defaults {
                    count: self.below(14) as usize,
                    default: self.below(14) as usize,
                    max: 1 + self.below(10) as usize,
                },
            },
            _ => Q::Boundary {
                run: self.coin().then(|| self.below(400) as f64 / 400.0),
                excess: self.below(400) as f64 / 400.0,
                threshold: 0.25 + self.below(4) as f64 / 4.0,
            },
        }
    }
}

#[test]
fn the_roc_core_routes_the_engines_commands_as_the_rust_core_does() {
    let cases: u64 =
        std::env::var("RIFT_ENGINE_ROUTE_CASES").map_or(20_000, |n| n.parse().unwrap());
    let mut rng = Rng(0x7007_E5C0_0001);
    let mut seen = HashSet::new();
    for case in 0..cases {
        let question = rng.question();
        let rust = choose_route(question);
        let roc = rift_core_roc::routing::engine_route(question);
        assert_eq!(roc, rust, "case {case}: {question:?}");
        // Each kind's answer, payloads aside, by its variant name.
        let debug = format!("{rust:?}");
        let shape: String =
            debug.split(|c| c == '(' || c == ' ').take(2).collect::<Vec<_>>().join(" ");
        seen.insert(shape);
    }
    // Every kind answered, and more than one answer for each kind with a choice.
    for kind in [
        "Step",
        "Named",
        "Move",
        "Moved",
        "FloatingFocus",
        "Directional",
        "Neighbour",
        "Belonging",
        "GeometryClear",
        "Rejoin",
        "Floated",
        "SavedFrame",
        "Rotated",
        "StripScroll",
        "Activate",
        "Initial",
        "Moving",
        "Beneath",
        "Forgets",
        "Scroll",
        "ToggleFloat",
        "Fullscreen",
        "FocusFloating",
        "Cycle",
        "Select",
        "Resize",
        "ModeCommand",
        "Placed",
        "NextInCycle",
        "Target",
        "Spill",
        "Boundary",
    ] {
        let answers = seen.iter().filter(|s| s.starts_with(kind)).count();
        assert!(
            answers > 1 || cases < 1000,
            "{kind}: only {answers} answer shape(s) in {seen:?}"
        );
    }
    eprintln!(
        "engine route: {cases} questions answered alike ({} answer shapes)",
        seen.len()
    );
}
