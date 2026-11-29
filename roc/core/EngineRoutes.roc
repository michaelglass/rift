## The engine's command routing (`rift_core::routing::choose_route`): which route a command takes,
## from facts with every payload left behind (the engine puts back the window, the layout found
## or the system a route acts on).

import pf.Boundary exposing [RouteQuestion, RouteChoice, DefaultsWire, CommandKindWire, ForgetWire, PlaceWire, PlacelessWire, FocusWire, MaybeIndex, MaybeMode, SpillWire, BoundaryWire, MaybeRun, FloatFullscreen, SpillTowardWire, WhichWire]

EngineRoutes := [].{

	choose : RouteQuestion -> RouteChoice
	choose = |question|
		match question {
			Forgets(kind) => Forgets(forgets(kind))
			Scroll(kind) =>
				match kind {
					ScrollStrip => Scroll(Carry)
					_ => Scroll(Reset)
				}
			ToggleFloat(q) =>
				match q {
					Unfocused => ToggleFloat(Refused(Unfocused))
					Floating(Floating) => ToggleFloat(Refused(WorkspaceIsFloatingMode))
					Tiled(Floating) => ToggleFloat(Refused(WorkspaceIsFloatingMode))
					Floating(NotFloating) => ToggleFloat(Unfloat)
					Tiled(NotFloating) => ToggleFloat(Float)
				}
			Fullscreen(q) =>
				match q.focus {
					Floating(NotFullscreen) => Fullscreen(Floating(Enter))
					Floating(Fullscreen(now)) =>
						if same_fullscreen(now, q.asked) Fullscreen(Floating(Leave)) else Fullscreen(Floating(Switch))
					NotFloating =>
						match placeless(q.place) {
							Ok(why) => Fullscreen(Refused(why))
							Err(Located) => Fullscreen(Tiled)
						}
				}
			FocusFloating(q) =>
				match placeless(q.place) {
					Ok(why) => FocusFloating(Refused(why))
					Err(Located) =>
						match q.focus {
							Floating => FocusFloating(ToTiled)
							_ => FocusFloating(ToFloating)
						}
				}
			Cycle(q) =>
				match q.place {
					Placeless(why) => Cycle(Refused(why))
					FloatingLayout => Cycle(FloatingLayout)
					Layout =>
						match q.focus {
							Floating => Cycle(FloatingWindows)
							_ => Cycle(Visible)
						}
				}
			Select(q) =>
				match placeless(q.place) {
					Ok(why) => Select(Refused(Placeless(why)))
					Err(Located) =>
						match q.command {
							Descend => Select(Descend)
							Ascend =>
								match q.focus {
									Floating => Select(Refused(FocusIsFloating))
									_ => Select(Ascend)
								}
						}
				}
			Resize(q) =>
				match placeless(q.place) {
					Ok(why) => Resize(Refused(Placeless(why)))
					Err(Located) =>
						match q.focus {
							Floating => Resize(Refused(FocusIsFloating))
							_ => Resize(Resize)
						}
				}
			ModeCommand(place) =>
				match place {
					Placeless(why) => ModeCommand(Refused(Placeless(why)))
					OfMode => ModeCommand(Act)
					AnotherMode => ModeCommand(Refused(LayoutIsAnotherMode))
				}
			Placed(place) =>
				match placeless(place) {
					Ok(why) => Placed(Refused(why))
					Err(Located) => Placed(Act)
				}
			NextInCycle(q) => NextInCycle(next_in_cycle(q.len, q.focused, q.selected, q.forward))
			Target(q) =>
				if q.selection Target(Selection) else if q.raised > 0 Target(LastRaised) else Target(Nothing)
			Spill(q) => Spill(spill(q.moved, q.next, q.toward))
			Boundary(q) => Boundary(boundary(q.run, q.excess, q.threshold))
			Step(facts) =>
				match facts {
					SpaceShowsNoWorkspace => Step(SpaceShowsNoWorkspace)
					From(from) =>
						match from.target {
							SomeWhich(target) => if same_which(target, from.current) Step(Stay) else Step(Switch(target))
							NoWhich => Step(Stay)
						}
				}
			Named(naming) =>
				match naming {
					Said(found) => if found Named(Workspace) else Named(Refused(NoSuchWorkspace))
					Shown(found) => if found Named(Workspace) else Named(Refused(SpaceShowsNoWorkspace))
				}
			Move(facts) =>
				match facts {
					NoMovableWindow => Move(Refused(NoMovableWindow))
					WorkspaceOnNoSpace => Move(Refused(WorkspaceOnNoSpace))
					Resolved(resolved) =>
						match resolved.to {
							NoWhich => Move(Refused(NoSuchWorkspace))
							SomeWhich(to) =>
								if same_which(to, resolved.from) Move(Refused(AlreadyThere)) else Move(Relocate({ from: resolved.from, to }))
						}
				}
			FloatingFocus(q) =>
				if q.cycled FloatingFocus(Cycled) else if q.tiled > 0 FloatingFocus(Tiled) else FloatingFocus(Nowhere)
			Directional(q) =>
				if q.landed Directional(Landed) else if q.previous Directional(Missed(Reselect)) else Directional(Missed(NothingSelected))
			Neighbour(neighbour) =>
				match neighbour {
					NoDisplay => Neighbour(Fallback)
					NoLayout => Neighbour(GiveUp)
					Layout => Neighbour(Enter)
				}
			Belonging(floating) => if floating Belonging(Floating) else Belonging(Tiled)
			GeometryClear(focus) =>
				match focus {
					Unfocused => GeometryClear(Nothing)
					_ => GeometryClear(Clear)
				}
			Rejoin(facts) =>
				match facts {
					Unassigned => Rejoin(Refused(Unassigned))
					Unlaid => Rejoin(Refused(WorkspaceHasNoLayout))
					Laid => Rejoin(Tree)
				}
			Floated(facts) =>
				match facts {
					Unassigned => Floated(MarkOnly)
					Assigned(assigned) =>
						match assigned.options {
							Custom => if assigned.frame Floated(LeaveTree(Store)) else Floated(LeaveTree(AsIs))
							Default => Floated(LeaveTree(AsIs))
						}
				}
			SavedFrame(q) =>
				match q.home {
					Workspace => if q.frame SavedFrame(Save) else SavedFrame(Unsaved)
					Unassigned => SavedFrame(Unsaved)
				}
			Rotated(changed) => if changed Rotated(Forget) else Rotated(Kept)
			StripScroll(at_edge) => if at_edge StripScroll(AtEdge) else StripScroll(Reset)
			Activate(listing) =>
				match listing {
					Unlisted => Activate(Refused(Missing))
					Here => Activate(Show)
					Elsewhere => Activate(Refused(Foreign))
				}
			Initial(q) =>
				match q.facts {
					Shown => Initial(AlreadyShown)
					Unshown(unshown) =>
						if unshown.first {
							Initial(ShowFirst)
						} else {
							match unshown.repair {
								Available => Initial(RepairGlobal)
								Unavailable => Initial(CreateDefaults(defaults(q.count, q.default, q.max)))
							}
						}
				}
			Moving(asked) =>
				match asked {
					Index(found) => if found Moving(Window) else Moving(IndexUnresolved)
					Focus(found) => if found Moving(Window) else Moving(NothingFocused)
				}
			Beneath(focused) => if focused Beneath(LeaveOutFocus) else Beneath(All)
			Moved(q) =>
				match q.follow {
					Follow => Moved(Followed({ across: q.across, placeable: q.placeable }))
					Stay =>
						match q.across {
							OtherSpace => Moved(Sent)
							SameSpace =>
								match q.placeable {
									Unplaceable => Moved(Unplaceable)
									Placeable =>
										match q.shown {
											Target => Moved(IntoShown)
											Source(remaining) => Moved(OutOfShown(remaining))
											Neither => Moved(BetweenHidden)
										}
								}
						}
				}
		}


	## The default set: `count` clamped to 1..max, `default` to the set.
	defaults : U64, U64, U64 -> DefaultsWire
	defaults = |count, default, max| {
		clamped = if count < 1 1 else if count > max max else count
		selected = if default < clamped - 1 default else clamped - 1
		{ count: clamped, selected }
	}
	same_which : WhichWire, WhichWire -> Bool
	same_which = |a, b|
		match a {
			Current =>
				match b {
					Current => True
					Other => False
				}
			Other =>
				match b {
					Current => False
					Other => True
				}
		}

	## What is missing for a command that needs a layout (`Ok`), or that one was found.
	placeless : PlaceWire -> Try(PlacelessWire, [Located])
	placeless = |place|
		match place {
			NoCommandSpace => Ok(NoCommandSpace)
			SpaceShowsNoWorkspace => Ok(SpaceShowsNoWorkspace)
			WorkspaceHasNoLayout => Ok(WorkspaceHasNoLayout)
			Layout => Err(Located)
		}

	same_fullscreen : FloatFullscreen, FloatFullscreen -> Bool
	same_fullscreen = |a, b|
		match a {
			Full =>
				match b {
					Full => True
					WithinGaps => False
				}
			WithinGaps =>
				match b {
					Full => False
					WithinGaps => True
				}
		}

	next_in_cycle : U64, MaybeIndex, MaybeIndex, Bool -> MaybeIndex
	next_in_cycle = |len, focused, selected, forward|
		match focused {
			Index(at) => if forward Index((at + 1) % len) else Index((at + len - 1) % len)
			NoIndex =>
				match selected {
					Index(at) => Index(at)
					NoIndex => if len > 0 Index(0) else NoIndex
				}
		}

	spill : Bool, MaybeMode, SpillTowardWire -> SpillWire
	spill = |moved, next, toward|
		if moved {
			Stay
		} else {
			match next {
				NoMode => Stay
				SomeMode(Traditional) =>
					match toward {
						End => Spill(Reversed)
						Start => Spill(AsIs)
					}
				SomeMode(_) => Spill(AsIs)
			}
		}

	boundary : MaybeRun, F64, F64 -> BoundaryWire
	boundary = |run, excess, threshold| {
		accumulated = match run {
			Run(so_far) => so_far + excess
			NoRun => excess
		}
		if accumulated >= threshold Hit else Running(accumulated)
	}

	forgets : CommandKindWire -> ForgetWire
	forgets = |kind|
		match kind {
			NextWindow => Keep
			PrevWindow => Keep
			MoveFocus => Keep
			ToggleFocusFloating => Keep
			Ascend => Keep
			Descend => Keep
			ScrollStrip => Keep
			MoveStackTab => Keep
			NextWorkspace => Keep
			PrevWorkspace => Keep
			SwitchToWorkspace => Keep
			SwitchToLastWorkspace => Keep
			CreateWorkspace => Keep
			SetWorkspaceLayout => Keep
			SnapStrip => Keep
			CenterSelection => Keep
			RotateMasterStackNext => Keep
			RotateMasterStackPrev => Keep
			_ => Workspace
		}
}
