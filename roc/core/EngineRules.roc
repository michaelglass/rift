## The configuration's choices (`rift_core::rules`): which configured app rule applies to a
## window, from every rule's match in configuration order (the matching itself, regexes and all,
## is the host's); a workspace's layout mode and display preference from the workspace layout
## rules; whether a layout animates.

import pf.Boundary exposing [RulesQuestion, RulesChoice, SelectRuleQuestion, RuleSelectionWire, MatchedOnWire, ObservationWire, FallbackWire, LayoutRulesQuestion, ModeWire, DisplayMatchWire, DisplayRuleWire, AnimatedWire, AnimateWire, AnimatesQuestion, AnimatesWire, FocusTransitionQuestion, TakesFocusWire]

EngineRules := [].{

	choose : RulesQuestion -> RulesChoice
	choose = |question|
		match question {
			Select(q) => Select(select(q))
			Layout(q) => Layout(layout(q))
			Display(candidates) => Display(display(candidates))
			Animate(animated) => Animate(animate(animated))
			Animates(q) => Animates(animates(q))
			Focus(q) => Focus(focus(q))
		}

	## A rule's focus only for a real transition (rediscovery reapplies the same rule).
	focus : FocusTransitionQuestion -> TakesFocusWire
	focus = |q|
		match q.focus {
			Take => if q.workspace_changed or q.floating_changed Take else Leave
			Leave => Leave
		}

	## The last matching rule that sets a layout, else the default.
	layout : LayoutRulesQuestion -> ModeWire
	layout = |q|
		q.candidates.fold(q.default, |acc, candidate|
			match candidate {
				Matched(Set(mode)) => mode
				_ => acc
			})

	## The last matching rule that names displays, by its position.
	display : List(DisplayMatchWire) -> DisplayRuleWire
	display = |candidates|
		candidates.map_with_index(|candidate, position| { candidate, position }).fold(NoPreference, |acc, entry|
			match entry.candidate {
				Matched(Displays) => Rule(entry.position)
				_ => acc
			})

	## A scrolling layout's own setting (on unless set off); any other, the global one.
	animate : AnimatedWire -> AnimateWire
	animate = |animated|
		match animated {
			Scrolling(Unset) => Layout(True)
			Scrolling(Set(on)) => Layout(on)
			_ => Global
		}

	## A layout's own setting stands; the global one, when on, holds unless low power.
	animates : AnimatesQuestion -> AnimatesWire
	animates = |q|
		match q.animate {
			Layout(on) => if on On else Off
			Global => if q.global UnlessLowPower else Off
		}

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
