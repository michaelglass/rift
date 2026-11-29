## A startup restore's matching state (`rift_core::persistence`), as the Roc core owns it: which
## saved windows await a live identity, whether the restore waits for the display topology (and
## the discoveries kept meanwhile), and the saved Spaces not proven to exist. The saved entries
## stay with the host, which refers to them by key. Saved windows, Spaces and discoveries are one
## word each.

import pf.Boundary exposing [PersistView, PersistEvent, PersistAnswer, PersistRestore, PersistOpened]

## Idle, waiting for the topology, or matching; a non-empty awaiting set in either.
Restore : [Idle, AwaitingTopology({ awaiting : Set(U64), discoveries : List(U64) }), Restoring(Set(U64))]

Kept : { restore : Restore, unresolved : Set(U64) }

Persistence := [].{

	## The machine with exactly `view`'s state (an empty awaiting set is idle).
	seed : PersistView -> Kept
	seed = |whole| {
		restore =
			match whole.restore {
				Idle => Idle
				AwaitingTopology(wait) =>
					if wait.awaiting.is_empty() Idle else AwaitingTopology({ awaiting: Set.from_list(wait.awaiting), discoveries: wait.discoveries })
				Restoring(awaiting) =>
					if awaiting.is_empty() Idle else Restoring(Set.from_list(awaiting))
			}
		{ restore, unresolved: Set.from_list(whole.unresolved) }
	}

	step : Kept, PersistEvent -> (Kept, PersistAnswer)
	step = |kept, event|
		match event {
			TopologyAwaited(unresolved) => {
				restore =
					match kept.restore {
						Restoring(awaiting) => AwaitingTopology({ awaiting, discoveries: [] })
						AwaitingTopology(wait) => AwaitingTopology(wait)
						Idle => Idle
					}
				({ restore, unresolved: Set.from_list(unresolved) }, Nothing)
			}
			Gone(windows) => {
				without = |awaiting| windows.fold(awaiting, |set, window| set.remove(window))
				restore =
					match kept.restore {
						AwaitingTopology(wait) => {
							awaiting = without(wait.awaiting)
							if awaiting.is_empty() Idle else AwaitingTopology({ ..wait, awaiting })
						}
						Restoring(awaiting) => {
							left = without(awaiting)
							if left.is_empty() Idle else Restoring(left)
						}
						Idle => Idle
					}
				({ ..kept, restore }, Nothing)
			}
			StillUnresolved(space) => ({ ..kept, unresolved: kept.unresolved.insert(space) }, Nothing)
			DiscoveryFinished(discovery) =>
				match kept.restore {
					AwaitingTopology(wait) =>
						({ ..kept, restore: AwaitingTopology({ ..wait, discoveries: wait.discoveries.append(discovery) }) }, Discovery(Queued))
					Restoring(_) => (kept, Discovery(Settle))
					Idle => (kept, Discovery(Nothing))
				}
			TopologyProven => {
				(restore, opened) =
					match kept.restore {
						AwaitingTopology(wait) => (Restoring(wait.awaiting), Wait(wait.discoveries))
						Restoring(awaiting) => (Restoring(awaiting), NoWait)
						Idle => (Idle, NoWait)
					}
				proven = { saved: ascending(kept.unresolved.to_list()), opened }
				({ restore, unresolved: Set.empty() }, Proven(proven))
			}
		}

	ascending : List(U64) -> List(U64)
	ascending = |words| words.sort_with(|a, b| if a < b Before else if a > b After else Same)

	view : Kept -> PersistView
	view = |kept| {
		restore : PersistRestore
		restore =
			match kept.restore {
				Idle => Idle
				AwaitingTopology(wait) => AwaitingTopology({ awaiting: ascending(wait.awaiting.to_list()), discoveries: wait.discoveries })
				Restoring(awaiting) => Restoring(ascending(awaiting.to_list()))
			}
		{ restore, unresolved: ascending(kept.unresolved.to_list()) }
	}
}
