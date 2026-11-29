//! The configuration's choices (`rift_core::rules::choose_rules`): the Roc core selects the app
//! rule that applies as the Rust core does, for random candidate lists, every answer reached.

use std::collections::HashSet;

use rift_core::rules::{
    Fallback, Match, MatchedOn, Observation, RulesChoice, RulesQuestion, Selection, choose_rules,
};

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

    fn question(&mut self) -> RulesQuestion {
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
        let RulesChoice::Select(selection) = rust;
        seen.insert(match selection {
            Selection::NoRule => "none",
            Selection::Rule { fallback: Fallback::AsIs, .. } => "as is",
            Selection::Rule {
                fallback: Fallback::TitleIndependent,
                ..
            } => "title-independent",
        });
    }
    assert!(seen.len() == 3 || cases < 1000, "answers reached: {seen:?}");
    eprintln!(
        "engine rules: {cases} questions answered alike ({} answers)",
        seen.len()
    );
}
