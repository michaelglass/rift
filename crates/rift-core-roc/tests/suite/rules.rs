//! The configuration's choices (`rift_core::rules::choose_rules`): the Roc core selects the app
//! rule that applies as the Rust core does, for random candidate lists, every answer reached.

use std::collections::HashSet;

use rift_core::mode_switch::Mode;
use rift_core::rules::{
    Animate, Animated, Animates, DisplayRule, Fallback, Focus, Layout, Match, MatchedOn, Names,
    Observation, RuleMatch, RulesChoice, RulesQuestion, Selection, choose_rules,
};

const MODES: [Mode; 6] = [
    Mode::Traditional,
    Mode::Bsp,
    Mode::Stack,
    Mode::MasterStack,
    Mode::Scrolling,
    Mode::Floating,
];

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

    fn mode(&mut self) -> Mode { MODES[self.below(6) as usize] }

    fn question(&mut self) -> RulesQuestion {
        match self.below(6) {
            0 => self.select(),
            5 => RulesQuestion::Focus {
                focus: if self.below(2) == 0 {
                    Focus::Take
                } else {
                    Focus::Leave
                },
                workspace_changed: self.below(2) == 0,
                floating_changed: self.below(2) == 0,
            },
            1 => {
                let len = self.below(6) as usize;
                let candidates = (0..len)
                    .map(|_| match self.below(3) {
                        0 => RuleMatch::Unmatched,
                        1 => RuleMatch::Matched(Layout::Unset),
                        _ => RuleMatch::Matched(Layout::Set(self.mode())),
                    })
                    .collect();
                RulesQuestion::Layout {
                    candidates,
                    default: self.mode(),
                }
            }
            2 => {
                let len = self.below(6) as usize;
                let candidates = (0..len)
                    .map(|_| match self.below(3) {
                        0 => RuleMatch::Unmatched,
                        1 => RuleMatch::Matched(Names::Nothing),
                        _ => RuleMatch::Matched(Names::Displays),
                    })
                    .collect();
                RulesQuestion::Display { candidates }
            }
            3 => RulesQuestion::Animate(match self.below(4) {
                0 => Animated::Scrolling(None),
                1 => Animated::Scrolling(Some(self.below(2) == 0)),
                2 => Animated::OtherLayout,
                _ => Animated::NoWorkspace,
            }),
            _ => RulesQuestion::Animates {
                animate: if self.below(2) == 0 {
                    Animate::Global
                } else {
                    Animate::Layout(self.below(2) == 0)
                },
                global: self.below(2) == 0,
            },
        }
    }

    fn select(&mut self) -> RulesQuestion {
        let len = self.below(9) as usize;
        let candidates = (0..len)
            .map(|_| match self.below(3) {
                0 => Match::Unmatched,
                _ => Match::Matched {
                    specificity: 1 + self.below(4) as usize,
                    on: if self.below(2) == 0 {
                        MatchedOn::Title
                    } else {
                        MatchedOn::Other
                    },
                },
            })
            .collect();
        RulesQuestion::Select {
            candidates,
            observation: if self.below(2) == 0 {
                Observation::Discovery
            } else {
                Observation::TitleChange
            },
        }
    }
}

#[test]
fn the_roc_core_makes_the_rule_selection_as_the_rust_core_does() {
    let cases: u64 =
        std::env::var("RIFT_ENGINE_RULES_CASES").map_or(20_000, |n| n.parse().unwrap());
    let mut rng = Rng(0x2u64 << 60 | 0xC0F1_6000_0001);
    let mut seen = HashSet::new();
    for case in 0..cases {
        let question = rng.question();
        let rust = choose_rules(question.clone());
        let roc = rift_core_roc::rules::engine_rules(question.clone());
        assert_eq!(roc, rust, "case {case}: {question:?}");
        seen.insert(match rust {
            RulesChoice::Select(Selection::NoRule) => "select none",
            RulesChoice::Select(Selection::Rule { fallback: Fallback::AsIs, .. }) => "select as is",
            RulesChoice::Select(Selection::Rule {
                fallback: Fallback::TitleIndependent,
                ..
            }) => "select title-independent",
            RulesChoice::Layout(_) => "layout",
            RulesChoice::Display(DisplayRule::NoPreference) => "display none",
            RulesChoice::Display(DisplayRule::Rule(_)) => "display rule",
            RulesChoice::Animate(Animate::Layout(_)) => "animate layout",
            RulesChoice::Animate(Animate::Global) => "animate global",
            RulesChoice::Animates(Animates::On) => "animates on",
            RulesChoice::Animates(Animates::Off) => "animates off",
            RulesChoice::Animates(Animates::UnlessLowPower) => "animates unless low power",
            RulesChoice::Focus(Focus::Take) => "focus take",
            RulesChoice::Focus(Focus::Leave) => "focus leave",
        });
    }
    assert!(seen.len() == 13 || cases < 1000, "answers reached: {seen:?}");
    eprintln!(
        "engine rules: {cases} questions answered alike ({} answers)",
        seen.len()
    );
}
