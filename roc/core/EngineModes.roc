## The layout engine's mode and restructuring choices (`rift_core::mode_switch::choose_mode`):
## what a mode switch does, whether a settings change re-settles a workspace, and what the
## orientation and stack toggles do. Windows are one word each.

import pf.Boundary exposing [ModeQuestion, ModeChoice, SwitchFactsWire, ModeSwitchWire, ResettleQuestion, ResettleWire, SelectionWire, ModeWire]

EngineModes := [].{

	choose : ModeQuestion -> ModeChoice
	choose = |question|
		match question {
			Switch(facts) => Switch(mode_switch(facts))
			Resettle(q) => Resettle(resettle(q))
			Relaid(shown) => if shown Relaid(Shown) else Relaid(Hidden)
			Rejoining(unavailable) => if unavailable Rejoining(SitsOut) else Rejoining(Participates)
			Orientation(parent) =>
				match parent {
					Stacked => Orientation(Restack)
					Split => Orientation(Toggle)
				}
			Toggled(touched) => if touched.is_empty() Toggled(Next) else Toggled(Raise)
			Refocus(q) =>
				match q.selected {
					Some(w) => if q.raised.is_empty() Refocus(Fresh) else Refocus(Restore(w))
					Nothing => Refocus(Fresh)
				}
		}

	is_floating_mode : ModeWire -> Bool
	is_floating_mode = |mode|
		match mode {
			Floating => True
			_ => False
		}

	same_mode : ModeWire, ModeWire -> Bool
	same_mode = |a, b|
		match (a, b) {
			(Traditional, Traditional) => True
			(Bsp, Bsp) => True
			(Stack, Stack) => True
			(MasterStack, MasterStack) => True
			(Scrolling, Scrolling) => True
			(Floating, Floating) => True
			_ => False
		}

	## Into or out of the floating mode every mark goes and every window rejoins; otherwise the
	## floating windows (never the layout's own) stay out. The selection is restored.
	mode_switch : SwitchFactsWire -> ModeSwitchWire
	mode_switch = |facts|
		if same_mode(facts.current, facts.desired) {
			Unchanged
		} else {
			parts = match facts.laid_out {
				Unselected(windows) => { windows, selected: Nothing }
				Selected(laid) => { windows: laid.before.append(laid.selected).concat(laid.after), selected: Some(laid.selected) }
			}
			arrival = match facts.desired {
				Floating => Spread
				Scrolling => Scrolling(facts.widths)
				_ => Tiled
			}
			selection : SelectionWire
			selection = match parts.selected {
				Some(w) => Restore(w)
				Nothing => Fresh
			}
			if is_floating_mode(facts.current) or is_floating_mode(facts.desired) {
				order = parts.windows.concat(facts.unlaid)
				Switch({ unfloat: Cleared(order), rejoin: order, arrival, selection })
			} else {
				tiled = facts.unlaid.keep_if(|w| !facts.floating.contains(w))
				Switch({ unfloat: Kept, rejoin: parts.windows.concat(tiled), arrival, selection })
			}
		}

	## A workspace re-settles only when the default mode stayed, it is not in the mode its rules
	## now give, and they gave it another before.
	resettle : ResettleQuestion -> ResettleWire
	resettle = |q|
		match q.default {
			Changed => Keep
			Same =>
				match q.previous {
					NoMode => Keep
					SomeMode(previous) =>
						if !same_mode(q.current, q.desired) and !same_mode(previous, q.desired) Switch else Keep
				}
		}
}
