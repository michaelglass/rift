## The layout pass's floating geometry (`rift_core::floats::choose_geometry`, over
## `rift_core::parking`): a floating window's frame, a fullscreen floating window's, where an
## inactive workspace's window is parked, and whether a frame is parked. Bit for bit with the
## Rust: its float helpers are `Geometry`'s.

import pf.Boundary exposing [GeometryQuestion, GeometryChoice, Rect, MaybeRect, MaybeExtent, ExtentWire, Gaps, FloatFullscreen]
import Geometry
import Scrolling

EngineGeometry := [].{

	choose : GeometryQuestion -> GeometryChoice
	choose = |question|
		match question {
			Floating(q) => Floating(floating_frame(q.screen, q.was, q.size_now, q.screens))
			Fullscreen(q) => Fullscreen(fullscreen_frame(q.kind, q.screen, q.gaps))
			Inactive(q) => Inactive(parked(q.screen, size_or_unknown(q.size_now), BottomRight, q.screens))
			Shown(q) => Shown(if is_parked(q.screen, q.frame, q.screens) Parked else Shown)
		}

	## How much of a parked window stays on its screen.
	reveal : F64
	reveal = 1.0

	## A window showing at most this much of its screen, across or down, reads as parked.
	visible_threshold : F64
	visible_threshold = 3.0

	## The size taken for a window whose frame is not known.
	unknown : ExtentWire
	unknown = { w: 500.0, h: 500.0 }

	size_or_unknown : MaybeExtent -> ExtentWire
	size_or_unknown = |size|
		match size {
			SomeExtent(known) => known
			NoExtent => unknown
		}

	same_rect : Rect, Rect -> Bool
	same_rect = |a, b| a.x == b.x and a.y == b.y and a.w == b.w and a.h == b.h

	max_x : Rect -> F64
	max_x = |r| r.x + r.w

	max_y : Rect -> F64
	max_y = |r| r.y + r.h

	at_corner : Rect, ExtentWire, [BottomLeft, BottomRight] -> Rect
	at_corner = |screen, size, corner| {
		x = match corner {
			BottomLeft => screen.x - size.w + reveal
			BottomRight => max_x(screen) - reveal
		}
		{ x, y: max_y(screen) - reveal, w: size.w, h: size.h }
	}

	overlap : Rect, Rect -> F64
	overlap = |a, b| {
		width = Geometry.max(Geometry.min(max_x(a), max_x(b)) - Geometry.max(a.x, b.x), 0.0)
		height = Geometry.max(Geometry.min(max_y(a), max_y(b)) - Geometry.max(a.y, b.y), 0.0)
		width * height
	}

	opposite : [BottomLeft, BottomRight] -> [BottomLeft, BottomRight]
	opposite = |corner|
		match corner {
			BottomLeft => BottomRight
			BottomRight => BottomLeft
		}

	## Where a window of `size` is parked off `screen`: the preferred bottom corner, the other,
	## then just past either side edge (top-aligned, no taller than the screen), whichever
	## overlaps the other displays least; the first of equals.
	parked : Rect, ExtentWire, [BottomLeft, BottomRight], List(Rect) -> Rect
	parked = |screen, size, preferred, screens| {
		others = screens.keep_if(|other| !same_rect(other, screen))
		overlapping = |candidate| Geometry.sum(others.map(|other| overlap(candidate, other)))
		first = at_corner(screen, size, preferred)
		second = at_corner(screen, size, opposite(preferred))
		side = |rect| { ..rect, y: screen.y, h: Geometry.min(size.h, screen.h) }
		start = { best: first, least: Scrolling.total_order(overlapping(first)) }
		[second, side(first), side(second)].fold(
			start,
			|acc, candidate| {
				score = Scrolling.total_order(overlapping(candidate))
				if score < acc.least { best: candidate, least: score } else acc
			},
		).best
	}

	## Whether `window` is parked off `screen`: it shows at most a few points of it across or
	## down, or it sits exactly where either corner would park it.
	is_parked : Rect, Rect, List(Rect) -> Bool
	is_parked = |screen, window, screens| {
		visible_width = Geometry.max(Geometry.min(max_x(window), max_x(screen)) - Geometry.max(window.x, screen.x), 0.0)
		visible_height = Geometry.max(Geometry.min(max_y(window), max_y(screen)) - Geometry.max(window.y, screen.y), 0.0)
		size = { w: window.w, h: window.h }
		visible_width <= visible_threshold
		or visible_height <= visible_threshold
		or same_rect(parked(screen, size, BottomLeft, screens), window)
		or same_rect(parked(screen, size, BottomRight, screens), window)
	}

	## A floating window's frame: where it was unless parked off the screen, else centred at its
	## size now (the unknown square when that is not known).
	floating_frame : Rect, MaybeRect, MaybeExtent, List(Rect) -> Rect
	floating_frame = |screen, was, size_now, screens| {
		centred = |{}| {
			size = size_or_unknown(size_now)
			{ x: screen.x + screen.w / 2.0 - size.w / 2.0, y: screen.y + screen.h / 2.0 - size.h / 2.0, w: size.w, h: size.h }
		}
		match was {
			SomeRect(frame) => if is_parked(screen, frame, screens) centred({}) else frame
			NoRect => centred({})
		}
	}

	## A fullscreen floating window's frame: the screen, or the screen inside its outer gaps.
	fullscreen_frame : FloatFullscreen, Rect, Gaps -> Rect
	fullscreen_frame = |kind, screen, gaps|
		match kind {
			Full => screen
			WithinGaps => { x: screen.x + gaps.left, y: screen.y + gaps.top, w: screen.w - gaps.left - gaps.right, h: screen.h - gaps.top - gaps.bottom }
		}
}
