//! The layout engine's mode and restructuring choices (`rift_core::mode_switch::choose_mode`):
//! the Roc core answers random questions as the Rust core does: switches between every pair of
//! modes (the same one too), with floating windows outside the layout, settings changes, and the
//! orientation and stack toggles.

use rift_core::mode_switch::{
    DefaultMode, Laid, Mode, ModeChoice as C, ModeQuestion as Q, ModeSwitch, OrientationAsk,
    Parent, RefocusAsk, ResettleAsk, SwitchFacts, ToggledAsk, Unfloat, Widths, choose_mode,
};
use rift_core_roc::AllocationCount;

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

    fn mode(&mut self) -> Mode { MODES[self.below(6) as usize] }

    /// Some of the windows 1..=10, in a random order, none twice.
    fn windows(&mut self) -> Vec<u64> {
        let mut all: Vec<u64> = (1..=10).collect();
        for i in (1..all.len()).rev() {
            all.swap(i, self.below(i as u64 + 1) as usize);
        }
        all.truncate(self.below(8) as usize);
        all
    }

    fn switch(&mut self) -> SwitchFacts<u64> {
        let current = self.mode();
        let desired = if self.below(5) == 0 {
            current
        } else {
            self.mode()
        };
        let mut laid = self.windows();
        let split = (laid.len() / 2 + self.below(2) as usize).min(laid.len());
        let unlaid = laid.split_off(split);
        let laid_out = if laid.is_empty() || self.below(4) == 0 {
            Laid::Unselected(laid)
        } else {
            let at = self.below(laid.len() as u64) as usize;
            let after = laid.split_off(at + 1);
            let selected = laid.pop().expect("a window at the selection");
            Laid::Selected { before: laid, selected, after }
        };
        // A layout holds no floating window: only the windows it does not show can float.
        let floating = unlaid.iter().copied().filter(|_| self.below(2) == 0).collect();
        SwitchFacts {
            current,
            desired,
            laid_out,
            unlaid,
            floating,
            widths: if self.below(2) == 0 {
                Widths::Preserve
            } else {
                Widths::Free
            },
        }
    }

    fn question(&mut self) -> Q<u64> {
        match self.below(7) {
            0 | 1 => Q::Switch(self.switch()),
            5 => Q::Relaid(rift_core::mode_switch::RelaidAsk { shown: self.below(2) == 0 }),
            6 => Q::Rejoining(rift_core::mode_switch::RejoiningAsk {
                unavailable: self.below(2) == 0,
            }),
            2 => Q::Resettle(ResettleAsk {
                default: if self.below(3) == 0 {
                    DefaultMode::Changed
                } else {
                    DefaultMode::Same
                },
                current: self.mode(),
                desired: self.mode(),
                previous: (self.below(4) != 0).then(|| self.mode()),
            }),
            3 => match self.below(2) {
                0 => Q::Orientation(OrientationAsk(if self.below(2) == 0 {
                    Parent::Stacked
                } else {
                    Parent::Split
                })),
                _ => Q::Toggled(ToggledAsk(self.windows())),
            },
            _ => Q::Refocus(RefocusAsk {
                raised: self.windows(),
                selected: (self.below(3) != 0).then(|| 1 + self.below(10)),
            }),
        }
    }
}

#[test]
fn the_roc_core_makes_the_engines_mode_choices_as_the_rust_core_does() {
    let cases: u64 = std::env::var("RIFT_ENGINE_MODE_CASES").map_or(20_000, |n| n.parse().unwrap());
    let mut rng = Rng(0x30DE_5A1C_7000);
    let before = AllocationCount::now();
    let (mut unchanged, mut cleared, mut kept) = (0, 0, 0);
    for case in 0..cases {
        let question = rng.question();
        let rust = choose_mode(question.clone());
        let roc = rift_core_roc::mode_switch::engine_mode(question.clone());
        assert_eq!(roc, rust, "case {case}: {question:?}");
        match rust {
            C::Switch(ModeSwitch::Unchanged) => unchanged += 1,
            C::Switch(ModeSwitch::Switch(plan)) => match plan.unfloat {
                Unfloat::Cleared(_) => cleared += 1,
                Unfloat::Kept => kept += 1,
            },
            _ => {}
        }
    }
    assert_eq!(
        AllocationCount::now().live(),
        before.live(),
        "Roc allocations left live"
    );
    assert!(
        unchanged > 0 && cleared > 0 && kept > 0,
        "a switch not exercised: unchanged {unchanged}, cleared {cleared}, kept {kept}"
    );
    eprintln!(
        "engine mode: {cases} questions answered alike (unchanged {unchanged}, cleared {cleared}, kept {kept})"
    );
}
