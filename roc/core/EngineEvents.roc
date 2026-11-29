## The engine's event routing (`rift_core::event_routing::choose_event`): what the engine does with
## a layout event, from facts with every payload left behind (the engine puts back the window, the
## layout found or the Space).

import pf.Boundary exposing [EventRouteQuestion, EventRouteChoice, PlacementWire, FocusedRouteWire]

EngineEvents := [].{

	choose : EventRouteQuestion -> EventRouteChoice
	choose = |question|
		match question {
			Added(home) =>
				match home {
					Known => Added(Home)
					Unknown => Added(Reported)
				}
			Gate(subject) =>
				match subject {
					Window(Held) => Gate(ClaimHeld)
					_ => Gate(Handle)
				}
			Focused(placement) => Focused(focused(placement))
			Resized(ordered) =>
				match ordered {
					OrderedOut => Resized(IgnoredWhileHidden)
					Visible => Resized(Apply)
				}
			AppQuit(quitting) =>
				match quitting {
					QuittingApp => AppQuit(Clear)
					_ => AppQuit(Keep)
				}
			Mark(target) =>
				match target {
					Floating => Mark(ClearFloating)
					_ => Mark(Keep)
				}
			Settle(outcome) =>
				match outcome {
					Relocated => Settle(Relocated)
					Stayed(facts) => {
						scrub = match facts.source {
							Known =>
								match facts.floats {
									Floats => FromTarget
									Tiles => Untouched
								}
							Discovered =>
								match facts.floats {
									Floats => All
									Tiles => AllButTarget
								}
						}
						preserve = match facts.floats {
							Tiles =>
								match facts.focus {
									NoRequest => KeepSelection
									Requested => LetGo
								}
							Floats => LetGo
						}
						Settle(Stayed({ scrub, preserve }))
					}
				}
			Membership(assignment) =>
				match assignment {
					Known => Membership(FromItsTree)
					Unknown => Membership(ScrubAll)
				}
			Observed(relation) =>
				match relation {
					Discovered => Observed(Discovered)
					Target => Observed(Here)
					Other => Observed(Elsewhere)
				}
			Reselect(kept) =>
				match kept {
					Held => Reselect(Select)
					_ => Reselect(Nothing)
				}
			RuleFocus(q) =>
				match q.focus {
					Requested(Another) => RuleFocus(Defer)
					Requested(RequestedWorkspace) => RuleFocus(Commit)
					NoRequest =>
						match q.change {
							Changed => RuleFocus(Changed)
							Unchanged => RuleFocus(Quiet)
						}
				}
		}

	## A focus event: the selection moves unless the window is the focus already and the selection
	## holds it; a moved selection is reported where frames follow it (scrolling, floating).
	focused : PlacementWire -> FocusedRouteWire
	focused = |placement|
		match placement {
			Unavailable => Unavailable
			Floating => Floating
			NoLayout => NoLayout
			NotInLayout => NotInLayout
			InLayout(at) => {
				holds = match at.selection {
					Elsewhere => False
					_ => True
				}
				select = match at.focused {
					AlreadyFocused => if holds Keep else Move
					NotFocused => Move
				}
				moved = match at.selection {
					IsThisWindow => False
					_ => True
				}
				follows = match at.mode {
					Scrolling => True
					Floating => True
					_ => False
				}
				Tiled({ select, report: if moved and follows Changed else Quiet })
			}
		}
}
