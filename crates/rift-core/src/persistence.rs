//! A startup restore's matching state (persistence slice P1): which saved windows still await a
//! live identity, whether the restore is still waiting for the display topology, and the saved
//! Spaces not proven to exist. The saved entries themselves (fingerprints, slots, frames) stay
//! with the engine, keyed by `K`; this machine refers to them only by key. An explicit restore
//! matches within one call and leaves nothing awaiting, so its windows never enter this state;
//! only the startup candidates it removes do.

use std::collections::BTreeSet;

/// Whether a startup restore is matching, and what only matters while it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restore<K: Ord, D> {
    Idle,
    /// Saved destinations mean nothing until a complete topology is seen: the windows wait, and
    /// application discoveries that finish meanwhile are kept to replay (never empty: the last
    /// window gone, it is idle).
    AwaitingTopology {
        awaiting: BTreeSet<K>,
        discoveries: Vec<D>,
    },
    /// Saved windows awaiting a live identity (never empty).
    Restoring {
        awaiting: BTreeSet<K>,
    },
}

/// The machine: the restore, and the saved Spaces not proven to exist (their own lifetime: a
/// saved Space on a display that is not connected stays unresolved after matching ends, so its
/// workspaces survive for a display that may return).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persistence<K: Ord, S: Ord, D> {
    restore: Restore<K, D>,
    unresolved: BTreeSet<S>,
}

impl<K: Ord, S: Ord, D> Default for Persistence<K, S, D> {
    fn default() -> Self {
        Persistence {
            restore: Restore::Idle,
            unresolved: BTreeSet::new(),
        }
    }
}

/// What the engine tells the machine (the events that answer have their own methods:
/// [`Persistence::discovery_finished`], [`Persistence::topology_proven`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersistenceEvent<K, S> {
    /// The startup restore waits for the topology: its windows wait, and every saved Space is
    /// unresolved until proven.
    TopologyAwaited { unresolved: Vec<S> },
    /// Saved windows matched, discarded or forgotten.
    Gone(Vec<K>),
    /// A saved Space that the proof left unresolved.
    StillUnresolved(S),
}

/// What a finished discovery does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Discovery {
    /// Kept for the topology's arrival.
    Queued,
    /// Its application's unmatched windows are settled now.
    Settle,
    /// Nothing is restoring.
    Nothing,
}

/// Every change the machine takes, as one value (the Roc twin's crossing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Crossing<K, S, D> {
    Event(PersistenceEvent<K, S>),
    DiscoveryFinished(D),
    TopologyProven,
}

/// What a crossing answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answered<S: Ord, D> {
    Nothing,
    Discovery(Discovery),
    Proven {
        saved: BTreeSet<S>,
        opened: Opened<D>,
    },
}

/// The machine's whole state, as the twins compare and re-seed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View<K: Ord, S: Ord, D> {
    pub restore: Restore<K, D>,
    pub unresolved: BTreeSet<S>,
}

/// Whether the topology opened the startup's wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened<D> {
    /// The startup restore was waiting: its windows settle, then these discoveries replay.
    Wait(Vec<D>),
    NoWait,
}

impl<K: Ord, S: Ord, D> Persistence<K, S, D> {
    /// A loaded snapshot's saved windows, awaiting a match (none: idle).
    pub fn loaded(windows: impl IntoIterator<Item = K>) -> Self {
        let awaiting: BTreeSet<K> = windows.into_iter().collect();
        let restore = if awaiting.is_empty() {
            Restore::Idle
        } else {
            Restore::Restoring { awaiting }
        };
        Persistence {
            restore,
            unresolved: BTreeSet::new(),
        }
    }

    /// The machine with exactly `view`'s state (an empty awaiting set is idle).
    pub fn from_view(view: View<K, S, D>) -> Self {
        let restore = match view.restore {
            Restore::AwaitingTopology { awaiting, .. } | Restore::Restoring { awaiting }
                if awaiting.is_empty() =>
            {
                Restore::Idle
            }
            restore => restore,
        };
        Persistence {
            restore,
            unresolved: view.unresolved,
        }
    }

    pub fn view(&self) -> View<K, S, D>
    where
        K: Clone,
        S: Clone,
        D: Clone, {
        View {
            restore: self.restore.clone(),
            unresolved: self.unresolved.clone(),
        }
    }

    /// Any change, answered as one value.
    pub fn cross(&mut self, crossing: Crossing<K, S, D>) -> Answered<S, D> {
        match crossing {
            Crossing::Event(event) => {
                self.step(event);
                Answered::Nothing
            }
            Crossing::DiscoveryFinished(discovery) => {
                Answered::Discovery(self.discovery_finished(discovery))
            }
            Crossing::TopologyProven => {
                let (saved, opened) = self.topology_proven();
                Answered::Proven { saved, opened }
            }
        }
    }

    pub fn step(&mut self, event: PersistenceEvent<K, S>) {
        match event {
            PersistenceEvent::TopologyAwaited { unresolved } => {
                self.unresolved = unresolved.into_iter().collect();
                self.restore = match std::mem::replace(&mut self.restore, Restore::Idle) {
                    Restore::Restoring { awaiting } => Restore::AwaitingTopology {
                        awaiting,
                        discoveries: Vec::new(),
                    },
                    other => other,
                };
            }
            PersistenceEvent::Gone(windows) => {
                if let Restore::AwaitingTopology { awaiting, .. }
                | Restore::Restoring { awaiting } = &mut self.restore
                {
                    for window in &windows {
                        awaiting.remove(window);
                    }
                    if awaiting.is_empty() {
                        self.restore = Restore::Idle;
                    }
                }
            }
            PersistenceEvent::StillUnresolved(space) => {
                self.unresolved.insert(space);
            }
        }
    }

    /// An application's discovery finished.
    pub fn discovery_finished(&mut self, discovery: D) -> Discovery {
        match &mut self.restore {
            Restore::AwaitingTopology { discoveries, .. } => {
                discoveries.push(discovery);
                Discovery::Queued
            }
            Restore::Restoring { .. } => Discovery::Settle,
            Restore::Idle => Discovery::Nothing,
        }
    }

    /// A complete topology was seen: the saved Spaces are taken to be proven again (each still
    /// unresolved is told back), and the startup's wait opens.
    pub fn topology_proven(&mut self) -> (BTreeSet<S>, Opened<D>) {
        let saved = std::mem::take(&mut self.unresolved);
        let opened = match std::mem::replace(&mut self.restore, Restore::Idle) {
            Restore::AwaitingTopology { awaiting, discoveries } => {
                self.restore = Restore::Restoring { awaiting };
                Opened::Wait(discoveries)
            }
            other => {
                self.restore = other;
                Opened::NoWait
            }
        };
        (saved, opened)
    }

    /// Whether live windows are matched against saved ones now.
    pub fn restoring(&self) -> bool { matches!(self.restore, Restore::Restoring { .. }) }

    /// Whether the startup restore's windows wait for the topology.
    pub fn waits_for_topology(&self) -> bool {
        matches!(self.restore, Restore::AwaitingTopology { .. })
    }

    pub fn unresolved(&self, space: &S) -> bool { self.unresolved.contains(space) }

    pub fn any_unresolved(&self) -> bool { !self.unresolved.is_empty() }

    pub fn unresolved_spaces(&self) -> &BTreeSet<S> { &self.unresolved }

    pub fn unresolved_count(&self) -> usize { self.unresolved.len() }

    pub fn restore(&self) -> &Restore<K, D> { &self.restore }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Machine = Persistence<u8, u8, char>;

    #[test]
    fn a_startup_restore_waits_for_the_topology_then_matches() {
        let mut machine = Machine::loaded([1, 2]);
        assert!(machine.restoring());
        machine.step(PersistenceEvent::TopologyAwaited { unresolved: vec![10, 11] });
        assert!(machine.waits_for_topology() && !machine.restoring());
        assert!(machine.unresolved(&10));
        assert_eq!(machine.discovery_finished('a'), Discovery::Queued);
        assert_eq!(
            machine.topology_proven(),
            ([10, 11].into(), Opened::Wait(vec!['a']))
        );
        assert!(machine.restoring() && !machine.any_unresolved());
        machine.step(PersistenceEvent::StillUnresolved(11));
        assert_eq!(machine.discovery_finished('b'), Discovery::Settle);
        machine.step(PersistenceEvent::Gone(vec![1, 2]));
        assert_eq!(machine.restore(), &Restore::Idle);
        assert!(machine.unresolved(&11), "unresolved outlives matching");
        assert_eq!(machine.discovery_finished('c'), Discovery::Nothing);
    }

    #[test]
    fn a_startup_with_nothing_to_match_is_idle_but_still_proves_its_spaces() {
        let mut machine = Machine::loaded([]);
        machine.step(PersistenceEvent::TopologyAwaited { unresolved: vec![10] });
        assert_eq!(machine.restore(), &Restore::Idle);
        assert!(machine.unresolved(&10));
        assert_eq!(machine.topology_proven(), ([10].into(), Opened::NoWait));
    }

    #[test]
    fn a_wait_whose_windows_all_go_is_idle_and_replays_nothing() {
        let mut machine = Machine::loaded([1]);
        machine.step(PersistenceEvent::TopologyAwaited { unresolved: vec![10] });
        machine.discovery_finished('a');
        machine.step(PersistenceEvent::Gone(vec![1]));
        assert_eq!(machine.restore(), &Restore::Idle);
        assert_eq!(machine.discovery_finished('b'), Discovery::Nothing);
        assert_eq!(machine.topology_proven(), ([10].into(), Opened::NoWait));
    }
}
