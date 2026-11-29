//! A startup restore's matching state, kept between changes: the Roc twin (`RocPersistence`)
//! against the Rust machine (`rift_core::persistence::Persistence`). Each run starts from a drawn
//! whole state (a load's awaiting windows, or a wait already holding discoveries, as a re-seed
//! makes) and crosses drawn changes over a few windows and Spaces, so waits open with and without
//! windows, discoveries queue and replay, and matching empties to idle. Every change must answer
//! the same and leave the same state.

use rift_core::persistence::{
    Answered, Crossing, Discovery, Opened, Persistence, PersistenceEvent, Restore, View,
};
use rift_core_roc::{AllocationCount, RocPersistence};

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

    fn chance(&mut self, percent: u64) -> bool { self.below(100) < percent }

    fn words(&mut self, base: u64) -> Vec<u64> {
        (0..self.below(4)).map(|_| base + self.below(5)).collect()
    }

    fn view(&mut self, discovery: &mut u64) -> View<u64, u64, u64> {
        let awaiting = self.words(10).into_iter().collect();
        let restore = match self.below(3) {
            0 => Restore::Idle,
            1 => Restore::Restoring { awaiting },
            _ => Restore::AwaitingTopology {
                awaiting,
                discoveries: (0..self.below(3))
                    .map(|_| {
                        *discovery += 1;
                        *discovery
                    })
                    .collect(),
            },
        };
        View {
            restore,
            unresolved: self.words(900).into_iter().collect(),
        }
    }

    fn crossing(&mut self, discovery: &mut u64) -> Crossing<u64, u64, u64> {
        match self.below(10) {
            0 | 1 => {
                Crossing::Event(PersistenceEvent::TopologyAwaited { unresolved: self.words(900) })
            }
            2..=4 => Crossing::Event(PersistenceEvent::Gone(self.words(10))),
            5 => Crossing::Event(PersistenceEvent::StillUnresolved(900 + self.below(5))),
            6 | 7 => {
                *discovery += 1;
                Crossing::DiscoveryFinished(*discovery)
            }
            _ => Crossing::TopologyProven,
        }
    }
}

#[test]
fn the_roc_matching_state_answers_and_holds_what_the_rust_one_does() {
    let runs: u64 = std::env::var("RIFT_PERSISTENCE_RUNS").map_or(2_000, |n| n.parse().unwrap());
    let mut rng = Rng(0x0A71_0000_0F01);
    let before = AllocationCount::now();
    let (mut steps, mut queued, mut replayed) = (0, 0, 0);
    for run in 0..runs {
        let mut discovery = 0;
        let start = if rng.chance(50) {
            Persistence::loaded(rng.words(10)).view()
        } else {
            rng.view(&mut discovery)
        };
        let mut rust = Persistence::from_view(start.clone());
        let mut roc = RocPersistence::seeded(start.clone());
        assert_eq!(roc.view(), rust.view(), "run {run}: seeded from {start:?}");
        let mut history = Vec::new();
        for step in 0..30 {
            let crossing = rng.crossing(&mut discovery);
            history.push(crossing.clone());
            let expected = rust.cross(crossing.clone());
            assert_eq!(
                roc.cross(crossing),
                expected,
                "run {run} step {step}: the answer from {start:?} after {history:#?}"
            );
            assert_eq!(
                roc.view(),
                rust.view(),
                "run {run} step {step}: the state from {start:?} after {history:#?}"
            );
            steps += 1;
            match expected {
                Answered::Discovery(Discovery::Queued) => queued += 1,
                Answered::Proven {
                    opened: Opened::Wait(discoveries),
                    ..
                } if !discoveries.is_empty() => replayed += 1,
                _ => {}
            }
        }
    }
    assert_eq!(
        AllocationCount::now().live(),
        before.live(),
        "Roc allocations left live"
    );
    assert!(
        queued > 0 && replayed > 0,
        "no queued or no replayed discovery exercised"
    );
    eprintln!("matching state: {steps} steps identical ({queued} queued, {replayed} replays)");
}
