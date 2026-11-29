## The configuration's choices (`rift_core::rules`): which configured app rule applies to a
## window, from every rule's match in configuration order (the matching itself, regexes and all,
## is the host's).

import pf.Boundary exposing [SelectRuleQuestion, RuleSelectionWire, MatchedOnWire, ObservationWire, FallbackWire]

EngineRules := [].{

	## The most specific matching rule, the earlier on a tie; on a title change, one that does
	## not match on the title is its fallback.
	select : SelectRuleQuestion -> RuleSelectionWire
	select = |q| {
		best = q.candidates.map_with_index(|candidate, position| { candidate, position }).fold(NoBest, |acc, entry|
			match entry.candidate {
				Unmatched => acc
				Matched(m) =>
					match acc {
						NoBest => Best({ position: entry.position, specificity: m.specificity, on: m.on })
						Best(b) => if m.specificity > b.specificity Best({ position: entry.position, specificity: m.specificity, on: m.on }) else acc
					}
			})
		match best {
			NoBest => NoRule
			Best(b) => Rule({ position: b.position, fallback: fallback(q.observation, b.on) })
		}
	}

	fallback : ObservationWire, MatchedOnWire -> FallbackWire
	fallback = |observation, on|
		match observation {
			Discovery => AsIs
			TitleChange =>
				match on {
					Title => AsIs
					Other => TitleIndependent
				}
		}
}
