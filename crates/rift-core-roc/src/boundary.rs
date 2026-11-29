//! The one place the Rust core's values become the platform's boundary types (`Boundary.roc`,
//! glued into [`abi`]) and back. Every unsafe operation on Roc memory is here: building a tag
//! union's payload, allocating a Roc box, reading a payload after matching its tag, and
//! releasing what Roc answered. Values going in are owned by Roc once handed over (the Roc
//! function consumes its argument); values coming back are read, then released here.

use std::mem::ManuallyDrop;

use rift_core::constraints::{Constraints, ConstraintsEvent, Observed};
use rift_core::display_memory::{DisplayEvent, DisplayMemory, LastSpace};
use rift_core::evictions::{Eviction, EvictionEvent, Evictions};
use rift_core::floats::{Floats, FloatsEvent, FullscreenKind};
use rift_core::focus::{
    self, Follow, MouseRaise, Removal, RemovalFocus, Stay, Unraised, UntrackedFocus,
};
use rift_core::layout::bsp::{self, Bsp};
use rift_core::layout::bsp_tree::{
    Content, Direction as TreeDirection, DropAction, Edit, Edited, Focus as TreeFocus, Focused,
    InsertionPoint, Kind, Layout, Leaf, Members, Memory, Node as TreeNode, Orientation, Parent,
    Participation, Preselect, Query, Resize, ResizeAlong, Side, Split, SplitKind, Tabs,
};
use rift_core::layout::floating::{Floating, Newcomer, Seen};
use rift_core::layout::scrolling::{
    self, Alignment, Column, Navigation, Placed, Row, Settle, Settled, Snap, Spot, Strip, Width,
};
use rift_core::layout::traditional::{self, Traditional};
use rift_core::layout::{Gaps, Size, Sizing, WindowConstraints};
use rift_core::lifecycle::{
    self, Admission as WindowAdmission, AdmissionFacts, AxKind, AxValidity, Change, Departure,
    FactChange, FullscreenRecord, Invalidation, InventoryView, Keep, Manageability, Minimize,
    NativeIdentity, NativeKind, NativeLook, NewWindow, OnTitleChange, Ordering, Presence,
    PresenceEvent, PresenceOutcome, Reading, Report, Retirement, Revalidation, Rule, RuleRun,
    Suitability, TransientOrigin, Veto, WorkspaceMode,
};
use rift_core::main_window::{
    App, Initiator, MainWindowEvent, NativeFocus, Standing as MainStanding,
};
use rift_core::native_memory::{
    Batch, Current, Decided, Decision, NativeEvent, Owned as NativeOwned,
};
use rift_core::persistence::{
    Answered, Crossing, Discovery, Opened, PersistenceEvent, Restore, View as PersistView,
};
use rift_core::plain::{Answers, Fact, Nanos, Plain, Point, Rect, RequestId, Unasked, WindowId};
use rift_core::topology::{
    self, Admission, DiscoveredSpace, DiscoveryStanding, Displays, Hold, MissionControl, Standing,
};
use rift_core::workspaces::{
    self, Destination, Owned, Ownership, Refused, Selector, SkipEmpty, Step, Successor,
    WorkspacesEvent, Wrapping,
};
use rift_core::{
    Answer, Button, Desire, Effect, Event, Note, Plan, Release, Reply, Ungrip, Want, Write,
    camera as cam,
};

use crate::abi;
use crate::bsp_tree::{Answer as TreeAnswer, Event as TreeEvent, LayoutKey, NodeKey, TreeView};

/// A Roc box's header, which the payload's type decides: a type holding refcounted values
/// (lists, boxes) gets a two-word header, any other one word. Each boxed boundary type's
/// helper names its own.
#[derive(Clone, Copy)]
enum Header {
    /// The payload holds refcounted values.
    Refcounted,
}

/// A Roc box holding `value`, allocated as Roc allocates one with `header`.
fn boxed<T>(value: T, header: Header, host: &abi::RocHost) -> *mut T {
    let refcounted = match header {
        Header::Refcounted => true,
    };
    // SAFETY: allocate_box returns room for a `T` behind a box header with its refcount set
    // to one; writing the value initializes it, and Roc takes the box over.
    unsafe {
        let ptr = abi::allocate_box(size_of::<T>(), align_of::<T>(), refcounted, host) as *mut T;
        ptr.write(value);
        ptr
    }
}

/// A boxed BSP node (`BspNode` holds boxes).
fn box_bsp_node(node: abi::BoundaryBspNode, host: &abi::RocHost) -> *mut abi::BoundaryBspNode {
    boxed(node, Header::Refcounted, host)
}

/// A split's boxed children (`BspChildren` holds boxes).
fn box_bsp_children(
    children: abi::BoundaryBspChildren,
    host: &abi::RocHost,
) -> *mut abi::BoundaryBspChildren {
    boxed(children, Header::Refcounted, host)
}

/// A boxed traditional child (`Child` holds a box).
fn box_child(child: abi::BoundaryChild, host: &abi::RocHost) -> *mut abi::BoundaryChild {
    boxed(child, Header::Refcounted, host)
}

/// A boxed traditional node (`TraditionalNode` holds lists and boxes).
fn box_traditional_node(
    node: abi::BoundaryTraditionalNode,
    host: &abi::RocHost,
) -> *mut abi::BoundaryTraditionalNode {
    boxed(node, Header::Refcounted, host)
}

/// A Roc list of `items` (Roc takes it over with the value it is in).
fn list<T: Copy, const REFCOUNTED: bool>(
    items: &[T],
    host: &abi::RocHost,
) -> abi::RocListWith<T, REFCOUNTED> {
    // SAFETY: the list is allocated through the host and its elements copied in; it is handed
    // to Roc inside the argument, which Roc consumes.
    unsafe { abi::RocListWith::from_slice(items, host) }
}

/// One owned reference to a list of plain elements released. The type admits only lists whose
/// elements hold nothing refcounted; a list of refcounted elements is released by its generated
/// deep release (`abi::decref_list_of_...`), never shallowly.
///
/// # Safety
/// `items` must own one live Roc list reference, released once.
pub(crate) unsafe fn release_flat<T>(items: abi::RocListWith<T, false>, host: &abi::RocHost) {
    #[allow(clippy::disallowed_methods)] // the one shallow release, typed to plain elements
    unsafe {
        items.decref(host)
    }
}

/// A tag union value: the union's type, its payload union's type and field, and its tag.
macro_rules! union {
    ($ty:ident, $payload:ident . $field:ident ($value:expr), $tag:expr) => {
        abi::$ty {
            payload: abi::$payload {
                $field: ManuallyDrop::new($value),
            },
            tag: $tag,
        }
    };
    ($ty:ident, $payload:ident . $field:ident, $tag:expr) => {
        abi::$ty {
            payload: abi::$payload { $field: [] },
            tag: $tag,
        }
    };
}

// ---------------------------------------------------------------------------------------------
// Shared geometry.

fn window(window: WindowId) -> abi::BoundaryWindowId {
    abi::BoundaryWindowId {
        pid: window.pid,
        idx: window.idx,
    }
}

fn rect(rect: Rect) -> abi::BoundaryRect {
    abi::BoundaryRect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
    }
}

fn size(size: Size) -> abi::BoundarySize {
    abi::BoundarySize {
        width: size.width(),
        height: size.height(),
    }
}

fn window_constraints(constraints: WindowConstraints) -> abi::BoundaryWindowConstraints {
    use abi::BoundarySizingTag as Tag;
    abi::BoundaryWindowConstraints {
        sizing: match constraints.sizing {
            Sizing::Fixed { min } => {
                union!(
                    BoundarySizing,
                    BoundarySizingPayload.fixed(size(min)),
                    Tag::Fixed
                )
            }
            Sizing::Resizable { advisory_min } => union!(
                BoundarySizing,
                BoundarySizingPayload.resizable(size(advisory_min)),
                Tag::Resizable
            ),
            Sizing::ResizableAtLeastMin { min } => union!(
                BoundarySizing,
                BoundarySizingPayload.resizable_at_least_min(size(min)),
                Tag::ResizableAtLeastMin
            ),
        },
        locked_width: constraints.locked_width,
        locked_height: constraints.locked_height,
        max_width: constraints.max_width,
        max_height: constraints.max_height,
    }
}

fn constraints(constraints: Option<WindowConstraints>) -> abi::BoundaryConstraints {
    use abi::BoundaryConstraintsTag as Tag;
    match constraints {
        Some(known) => union!(
            BoundaryConstraints,
            BoundaryConstraintsPayload.constrained(window_constraints(known)),
            Tag::Constrained
        ),
        None => union!(
            BoundaryConstraints,
            BoundaryConstraintsPayload.unconstrained,
            Tag::Unconstrained
        ),
    }
}

fn gaps(gaps: Gaps) -> abi::BoundaryGaps {
    abi::BoundaryGaps {
        top: gaps.top,
        left: gaps.left,
        bottom: gaps.bottom,
        right: gaps.right,
        horizontal: gaps.horizontal,
        vertical: gaps.vertical,
    }
}

fn from_window(window: abi::BoundaryWindowId) -> WindowId {
    WindowId {
        pid: window.pid,
        idx: window.idx,
    }
}

fn from_rect(rect: abi::BoundaryRect) -> Rect {
    Rect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
    }
}

/// The frames Roc answered, read out and released.
pub(crate) fn frames(
    answer: abi::RocListWith<abi::BoundaryFrame, false>,
    host: &abi::RocHost,
) -> Vec<(WindowId, Rect)> {
    let frames = answer
        .as_slice()
        .iter()
        .map(|frame| (from_window(frame.window), from_rect(frame.frame)))
        .collect();
    // SAFETY: the list is Roc's answer, owned here and read in full above.
    unsafe { release_flat(answer, host) };
    frames
}

/// The rects Roc answered, read out and released.
pub(crate) fn rects(
    answer: abi::RocListWith<abi::BoundaryRect, false>,
    host: &abi::RocHost,
) -> Vec<Rect> {
    let rects = answer.as_slice().iter().copied().map(from_rect).collect();
    // SAFETY: the list is Roc's answer, owned here and read in full above.
    unsafe { release_flat(answer, host) };
    rects
}

// ---------------------------------------------------------------------------------------------
// BSP.

fn bsp_fill(fill: bsp::Fill) -> abi::BoundaryFill {
    match fill {
        bsp::Fill::Tiled => abi::BoundaryFill::Tiled,
        bsp::Fill::Screen => abi::BoundaryFill::Screen,
        bsp::Fill::WithinGaps => abi::BoundaryFill::WithinGaps,
    }
}

fn bsp_node(node: bsp::Node<WindowId>, host: &abi::RocHost) -> abi::BoundaryBspNode {
    use abi::{BoundaryBspChildrenTag as Children, BoundaryBspNodeTag as Node, BoundarySlotTag};
    match node {
        bsp::Node::Split { horizontal, ratio, children } => {
            let children = match children {
                bsp::Children::One(only) => union!(
                    BoundaryBspChildren,
                    BoundaryBspChildrenPayload.one(box_bsp_node(bsp_node(*only, host), host)),
                    Children::One
                ),
                bsp::Children::Two(first, second) => union!(
                    BoundaryBspChildren,
                    BoundaryBspChildrenPayload.two(abi::BoundaryBspChildrenTwoPayload {
                        _0: box_bsp_node(bsp_node(*first, host), host),
                        _1: box_bsp_node(bsp_node(*second, host), host),
                    }),
                    Children::Two
                ),
            };
            union!(
                BoundaryBspNode,
                BoundaryBspNodePayload.split(abi::BoundaryBspSplit {
                    horizontal,
                    ratio,
                    children: box_bsp_children(children, host),
                }),
                Node::Split
            )
        }
        bsp::Node::Leaf { slot, fill, stacked } => {
            let slot = match slot {
                bsp::Slot::Empty => {
                    union!(BoundarySlot, BoundarySlotPayload.empty, BoundarySlotTag::Empty)
                }
                bsp::Slot::Window { window: id, constraints: known } => union!(
                    BoundarySlot,
                    BoundarySlotPayload.window(abi::BoundaryBspWindow {
                        window: window(id),
                        constraints: constraints(known),
                    }),
                    BoundarySlotTag::Window
                ),
            };
            union!(
                BoundaryBspNode,
                BoundaryBspNodePayload.leaf(abi::BoundaryBspLeaf {
                    slot,
                    fill: bsp_fill(fill),
                    stacked
                }),
                Node::Leaf
            )
        }
    }
}

pub(crate) fn bsp_shape(shape: Bsp<WindowId>, host: &abi::RocHost) -> abi::BoundaryBspShape {
    use abi::BoundaryAspectTag as Tag;
    abi::BoundaryBspShape {
        screen: rect(shape.screen),
        gaps: gaps(shape.gaps),
        aspect: match shape.aspect {
            Some(ratio) => union!(BoundaryAspect, BoundaryAspectPayload.aspect(ratio), Tag::Aspect),
            None => union!(BoundaryAspect, BoundaryAspectPayload.free, Tag::Free),
        },
        root: bsp_node(shape.root, host),
    }
}

// ---------------------------------------------------------------------------------------------
// Traditional.

fn traditional_fill(fill: traditional::Fill) -> abi::BoundaryFill {
    match fill {
        traditional::Fill::Tiled => abi::BoundaryFill::Tiled,
        traditional::Fill::Screen => abi::BoundaryFill::Screen,
        traditional::Fill::WithinGaps => abi::BoundaryFill::WithinGaps,
    }
}

fn child(child: traditional::Child<WindowId>, host: &abi::RocHost) -> abi::BoundaryChild {
    abi::BoundaryChild {
        size: child.size,
        node: box_traditional_node(traditional_node(child.node, host), host),
    }
}

fn children(
    children: Vec<traditional::Child<WindowId>>,
    host: &abi::RocHost,
) -> abi::RocList<abi::BoundaryChild> {
    let children: Vec<abi::BoundaryChild> = children.into_iter().map(|c| child(c, host)).collect();
    list(&children, host)
}

fn traditional_node(
    node: traditional::Node<WindowId>,
    host: &abi::RocHost,
) -> abi::BoundaryTraditionalNode {
    use abi::BoundaryTraditionalNodeTag as Tag;
    match node {
        traditional::Node::Window {
            window: id,
            constraints: known,
            fill,
        } => union!(
            BoundaryTraditionalNode,
            BoundaryTraditionalNodePayload.window(abi::BoundaryTraditionalWindow {
                window: window(id),
                constraints: constraints(known),
                fill: traditional_fill(fill),
            }),
            Tag::Window
        ),
        traditional::Node::Axis { horizontal, fill, first, rest } => union!(
            BoundaryTraditionalNode,
            BoundaryTraditionalNodePayload.axis(abi::BoundaryTraditionalAxis {
                horizontal,
                fill: traditional_fill(fill),
                first: box_child(child(*first, host), host),
                rest: children(rest, host),
            }),
            Tag::Axis
        ),
        traditional::Node::Stack {
            label: (),
            horizontal,
            fill,
            before,
            focused,
            after,
        } => union!(
            BoundaryTraditionalNode,
            BoundaryTraditionalNodePayload.stack(abi::BoundaryTraditionalStack {
                horizontal,
                fill: traditional_fill(fill),
                before: children(before, host),
                focused: box_child(child(*focused, host), host),
                after: children(after, host),
            }),
            Tag::Stack
        ),
    }
}

pub(crate) fn traditional_shape(
    shape: Traditional<WindowId>,
    host: &abi::RocHost,
) -> abi::BoundaryTraditionalShape {
    let line = shape.stack_line;
    abi::BoundaryTraditionalShape {
        screen: rect(shape.screen),
        area: rect(shape.area),
        gaps: gaps(shape.gaps),
        stack_offset: shape.stack_offset,
        stack_line: stack_line(line),
        root: traditional_node(shape.root, host),
    }
}

fn stack_line(line: traditional::StackLine) -> abi::BoundaryStackLine {
    abi::BoundaryStackLine {
        thickness: line.thickness,
        spacing: line.spacing,
        top: line.top,
        left: line.left,
    }
}

// ---------------------------------------------------------------------------------------------
// Scrolling.

fn row(row: Row<WindowId>) -> abi::BoundaryRow {
    abi::BoundaryRow {
        window: window(row.window),
        constraints: window_constraints(row.constraints),
        weight: row.weight,
    }
}

fn column(column: Column<WindowId, u64>, host: &abi::RocHost) -> abi::BoundaryColumn {
    use abi::BoundaryWidthTag as Tag;
    let rest: Vec<abi::BoundaryRow> = column.rest.into_iter().map(row).collect();
    abi::BoundaryColumn {
        id: column.id,
        width: match column.width {
            Width::Default => union!(BoundaryWidth, BoundaryWidthPayload.default, Tag::Default),
            Width::Proportion(ratio) => {
                union!(
                    BoundaryWidth,
                    BoundaryWidthPayload.proportion(ratio),
                    Tag::Proportion
                )
            }
            Width::Fixed(width) => {
                union!(BoundaryWidth, BoundaryWidthPayload.exactly(width), Tag::Exactly)
            }
        },
        first: row(column.first),
        rest: list(&rest, host),
    }
}

pub(crate) fn strip(strip: Strip<WindowId, u64>, host: &abi::RocHost) -> abi::BoundaryStrip {
    let widths = strip.widths;
    let rest: Vec<abi::BoundaryColumn> = strip.rest.into_iter().map(|c| column(c, host)).collect();
    abi::BoundaryStrip {
        tiling: rect(strip.tiling),
        column_gap: strip.column_gap,
        row_gap: strip.row_gap,
        widths: abi::BoundaryWidths {
            ratio: widths.ratio,
            min_ratio: widths.min_ratio,
            max_ratio: widths.max_ratio,
            preserve_window_sizes: widths.preserve_window_sizes,
            expand_single_column: widths.expand_single_column,
        },
        alignment: match strip.alignment {
            Alignment::Left => abi::BoundaryAlignment::Left,
            Alignment::Center => abi::BoundaryAlignment::Center,
            Alignment::Right => abi::BoundaryAlignment::Right,
        },
        navigation: match strip.navigation {
            Navigation::Anchored => abi::BoundaryNavigation::Anchored,
            Navigation::Free => abi::BoundaryNavigation::Free,
        },
        first: column(strip.first, host),
        rest: list(&rest, host),
    }
}

fn spot(spot: Spot<u64>) -> abi::BoundarySpot {
    abi::BoundarySpot {
        id: spot.id,
        world_x: spot.world_x,
        width: spot.width,
        anchor: spot.anchor,
    }
}

fn snap(snap: Snap<u64>) -> abi::BoundarySnap {
    abi::BoundarySnap {
        offset: snap.offset,
        column: snap.column,
    }
}

fn placed(placed: Placed<WindowId, u64>, host: &abi::RocHost) -> abi::BoundaryPlaced {
    let rest: Vec<abi::BoundarySpot> = placed.rest.into_iter().map(spot).collect();
    let frames: Vec<abi::BoundaryFrame> = placed
        .frames
        .into_iter()
        .map(|(id, frame)| abi::BoundaryFrame {
            window: window(id),
            frame: rect(frame),
        })
        .collect();
    let (first_snap, rest_snaps) = placed.snaps;
    let rest_snaps: Vec<abi::BoundarySnap> = rest_snaps.into_iter().map(snap).collect();
    let (low, high) = placed.bounds;
    abi::BoundaryPlaced {
        first: spot(placed.first),
        rest: list(&rest, host),
        frames: list(&frames, host),
        first_snap: snap(first_snap),
        rest_snaps: list(&rest_snaps, host),
        low,
        high,
    }
}

fn from_spot(spot: abi::BoundarySpot) -> Spot<u64> {
    Spot {
        id: spot.id,
        world_x: spot.world_x,
        width: spot.width,
        anchor: spot.anchor,
    }
}

fn from_snap(snap: abi::BoundarySnap) -> Snap<u64> {
    Snap {
        offset: snap.offset,
        column: snap.column,
    }
}

/// The placement Roc answered, read out and released.
pub(crate) fn from_placed(
    answer: abi::BoundaryPlaced,
    host: &abi::RocHost,
) -> Placed<WindowId, u64> {
    let placed = Placed {
        first: from_spot(answer.first),
        rest: answer.rest.as_slice().iter().copied().map(from_spot).collect(),
        frames: answer
            .frames
            .as_slice()
            .iter()
            .map(|frame| (from_window(frame.window), from_rect(frame.frame)))
            .collect(),
        snaps: (
            from_snap(answer.first_snap),
            answer.rest_snaps.as_slice().iter().copied().map(from_snap).collect(),
        ),
        bounds: (answer.low, answer.high),
    };
    // SAFETY: the placement is Roc's answer, owned here and read in full above.
    unsafe { answer.decref(host) };
    placed
}

pub(crate) fn settle_question(
    placement: Placed<WindowId, u64>,
    view: f64,
    projected: f64,
    from: f64,
    how: Settle<u64>,
    host: &abi::RocHost,
) -> abi::BoundarySettleQuestion {
    use abi::BoundarySettleTag as Tag;
    abi::BoundarySettleQuestion {
        placed: placed(placement, host),
        view,
        projected,
        from,
        how: match how {
            Settle::Niri => union!(BoundarySettle, BoundarySettlePayload.niri, Tag::Niri),
            Settle::Anchored => {
                union!(BoundarySettle, BoundarySettlePayload.anchored, Tag::Anchored)
            }
            Settle::AnchoredTowards(column) => union!(
                BoundarySettle,
                BoundarySettlePayload.anchored_towards(column),
                Tag::AnchoredTowards
            ),
        },
    }
}

pub(crate) fn from_settled(answer: abi::BoundarySettled) -> Settled<u64> {
    scrolling::Settled {
        column: answer.column,
        offset: answer.offset,
    }
}

pub(crate) fn floating_layout(
    layout: rift_core::layout::floating::Layout<WindowId>,
    host: &abi::RocHost,
) -> abi::BoundaryFloatingLayout {
    use abi::{BoundaryFloatingPlaceTag as PlaceTag, BoundaryFloatingSlotTag as SlotTag};
    use rift_core::layout::floating::{Place, Slot};
    let windows: Vec<abi::BoundaryFloatingSlot> = layout
        .windows
        .into_iter()
        .map(|slot| match slot {
            Slot::LeftOut => union!(
                BoundaryFloatingSlot,
                BoundaryFloatingSlotPayload.left_out,
                SlotTag::LeftOut
            ),
            Slot::In { window: id, place } => {
                let place = match place {
                    Place::Screen => union!(
                        BoundaryFloatingPlace,
                        BoundaryFloatingPlacePayload.screen,
                        PlaceTag::Screen
                    ),
                    Place::WithinGaps => union!(
                        BoundaryFloatingPlace,
                        BoundaryFloatingPlacePayload.within_gaps,
                        PlaceTag::WithinGaps
                    ),
                    Place::Kept(frame) => union!(
                        BoundaryFloatingPlace,
                        BoundaryFloatingPlacePayload.kept(rect(frame)),
                        PlaceTag::Kept
                    ),
                    Place::First(constraints) => union!(
                        BoundaryFloatingPlace,
                        BoundaryFloatingPlacePayload.first(window_constraints(constraints)),
                        PlaceTag::First
                    ),
                };
                union!(
                    BoundaryFloatingSlot,
                    BoundaryFloatingSlotPayload
                        .placed(abi::BoundaryFloatingWindow { window: window(id), place }),
                    SlotTag::Placed
                )
            }
        })
        .collect();
    abi::BoundaryFloatingLayout {
        screen: rect(layout.floating.screen),
        spread: layout.floating.spread,
        gaps: gaps(layout.gaps),
        windows: list(&windows, host),
    }
}

pub(crate) fn translate_question(
    frames: &[(WindowId, Rect)],
    camera: rift_core::layout::scrolling::Camera,
    fullscreen: &[(WindowId, rift_core::layout::scrolling::Fullscreen)],
    host: &abi::RocHost,
) -> abi::BoundaryTranslateQuestion {
    use rift_core::layout::scrolling::{Fullscreen, Parking};
    let frames: Vec<abi::BoundaryFrame> = frames
        .iter()
        .map(|&(id, frame)| abi::BoundaryFrame {
            window: window(id),
            frame: rect(frame),
        })
        .collect();
    let fullscreen: Vec<abi::BoundaryFullscreenWindow> = fullscreen
        .iter()
        .map(|&(id, mode)| abi::BoundaryFullscreenWindow {
            window: window(id),
            mode: match mode {
                Fullscreen::Screen => abi::BoundaryFullscreenMode::Screen,
                Fullscreen::WithinGaps => abi::BoundaryFullscreenMode::WithinGaps,
            },
        })
        .collect();
    abi::BoundaryTranslateQuestion {
        frames: list(&frames, host),
        screen: rect(camera.screen),
        tiling: rect(camera.tiling),
        offset: camera.offset,
        parking: match camera.parking {
            Parking::Park => abi::BoundaryParking::Park,
            Parking::InPlace => abi::BoundaryParking::InPlace,
        },
        fullscreen: list(&fullscreen, host),
    }
}

// ---------------------------------------------------------------------------------------------
// One axis.

pub(crate) fn axis_question(
    items: &[rift_core::layout::axis::AxisConstraints],
    usable: f64,
    host: &abi::RocHost,
) -> abi::BoundaryAxisQuestion {
    use abi::{BoundaryAxisFixedTag as FixedTag, BoundaryAxisMaxTag as MaxTag};
    let items: Vec<abi::BoundaryAxisItem> = items
        .iter()
        .map(|item| abi::BoundaryAxisItem {
            min: item.min,
            fixed: match item.fixed {
                Some(length) => {
                    union!(
                        BoundaryAxisFixed,
                        BoundaryAxisFixedPayload.fixed(length),
                        FixedTag::Fixed
                    )
                }
                None => union!(BoundaryAxisFixed, BoundaryAxisFixedPayload.free, FixedTag::Free),
            },
            max: match item.max {
                Some(length) => {
                    union!(BoundaryAxisMax, BoundaryAxisMaxPayload.max(length), MaxTag::Max)
                }
                None => union!(BoundaryAxisMax, BoundaryAxisMaxPayload.no_max, MaxTag::NoMax),
            },
            weight: item.weight,
            can_grow: item.can_grow,
        })
        .collect();
    abi::BoundaryAxisQuestion {
        items: list(&items, host),
        usable,
    }
}

pub(crate) fn lengths(answer: abi::RocListWith<f64, false>, host: &abi::RocHost) -> Vec<f64> {
    let lengths = answer.as_slice().to_vec();
    // SAFETY: the list is Roc's answer, owned here and read in full above.
    unsafe { release_flat(answer, host) };
    lengths
}

// ---------------------------------------------------------------------------------------------
// Floating.

pub(crate) fn floating_question(
    floating: Floating,
    windows: Vec<Newcomer>,
    host: &abi::RocHost,
) -> abi::BoundaryFloatingQuestion {
    use abi::BoundarySeenTag as Tag;
    let windows: Vec<abi::BoundaryNewcomer> = windows
        .into_iter()
        .map(|newcomer| abi::BoundaryNewcomer {
            constraints: window_constraints(newcomer.constraints),
            seen: match newcomer.seen {
                Seen::Live(frame) => {
                    union!(BoundarySeen, BoundarySeenPayload.live(rect(frame)), Tag::Live)
                }
                Seen::Unseen => union!(BoundarySeen, BoundarySeenPayload.unseen, Tag::Unseen),
            },
        })
        .collect();
    abi::BoundaryFloatingQuestion {
        screen: rect(floating.screen),
        spread: floating.spread,
        windows: list(&windows, host),
    }
}

// ---------------------------------------------------------------------------------------------
// Model-free questions: facts, answers about keys, and decisions.

fn maybe_word(word: Option<u64>) -> abi::BoundaryMaybeWord {
    use abi::BoundaryMaybeWordTag as Tag;
    match word {
        Some(word) => union!(BoundaryMaybeWord, BoundaryMaybeWordPayload.some(word), Tag::Some),
        None => union!(BoundaryMaybeWord, BoundaryMaybeWordPayload.nothing, Tag::Nothing),
    }
}

fn maybe_window(id: Option<WindowId>) -> abi::BoundaryMaybeWindow {
    use abi::BoundaryMaybeWindowTag as Tag;
    match id {
        Some(id) => union!(
            BoundaryMaybeWindow,
            BoundaryMaybeWindowPayload.some_window(window(id)),
            Tag::SomeWindow
        ),
        None => union!(
            BoundaryMaybeWindow,
            BoundaryMaybeWindowPayload.no_window,
            Tag::NoWindow
        ),
    }
}

/// A fact of a given payload type, built by its own function from the payload's conversion.
macro_rules! fact {
    ($name:ident, $from:ty, $ty:ident, $payload:ident, $tag:ident, |$value:ident, $host:ident| $convert:expr) => {
        fn $name(fact: Fact<$from>, $host: &abi::RocHost) -> abi::$ty {
            let _ = $host;
            match fact {
                Fact::Asked($value) => union!($ty, $payload.asked($convert), abi::$tag::Asked),
                Fact::Unasked => union!($ty, $payload.unasked, abi::$tag::Unasked),
            }
        }
    };
}

fact!(
    fact_bool,
    bool,
    BoundaryFactBool,
    BoundaryFactBoolPayload,
    BoundaryFactBoolTag,
    |v, host| v
);
fact!(
    fact_word,
    Option<u64>,
    BoundaryFactWord,
    BoundaryFactWordPayload,
    BoundaryFactWordTag,
    |v, host| maybe_word(v)
);
fact!(
    fact_window,
    Option<WindowId>,
    BoundaryFactWindow,
    BoundaryFactWindowPayload,
    BoundaryFactWindowTag,
    |v, host| maybe_window(v)
);
fact!(
    fact_words,
    Vec<u64>,
    BoundaryFactWords,
    BoundaryFactWordsPayload,
    BoundaryFactWordsTag,
    |v, host| list(&v, host)
);
fact!(
    fact_refusal,
    Option<rift_core::modes::Axis<u64>>,
    BoundaryFactRefusal,
    BoundaryFactRefusalPayload,
    BoundaryFactRefusalTag,
    |v, host| {
        use abi::BoundaryMaybeRefusalTag as Tag;
        match v {
            Some(axis) => union!(
                BoundaryMaybeRefusal,
                BoundaryMaybeRefusalPayload.refusing(refusing_axis(axis)),
                Tag::Refusing
            ),
            None => union!(
                BoundaryMaybeRefusal,
                BoundaryMaybeRefusalPayload.not_refusing,
                Tag::NotRefusing
            ),
        }
    }
);
fact!(
    fact_listing,
    Option<bool>,
    BoundaryFactListing,
    BoundaryFactListingPayload,
    BoundaryFactListingTag,
    |v, host| listing(v)
);
fact!(
    fact_event_class,
    topology::EventClass,
    BoundaryFactEventClass,
    BoundaryFactEventClassPayload,
    BoundaryFactEventClassTag,
    |v, host| match v {
        topology::EventClass::WindowReport => abi::BoundaryEventClass::WindowReport,
        topology::EventClass::WindowInput => abi::BoundaryEventClass::WindowInput,
        topology::EventClass::Other => abi::BoundaryEventClass::Other,
    }
);
fact!(
    fact_origin,
    Option<Point>,
    BoundaryFactOrigin,
    BoundaryFactOriginPayload,
    BoundaryFactOriginTag,
    |v, host| lookup_origin(v)
);
fact!(
    fact_known,
    Option<(i32, u64)>,
    BoundaryFactKnown,
    BoundaryFactKnownPayload,
    BoundaryFactKnownTag,
    |v, host| known(v)
);

fn word_bools(
    answers: Answers<u64, bool>,
    host: &abi::RocHost,
) -> abi::RocListWith<abi::BoundaryWordBool, false> {
    let answers: Vec<_> = answers
        .0
        .into_iter()
        .map(|(key, answer)| abi::BoundaryWordBool { key, answer })
        .collect();
    list(&answers, host)
}

fn window_bools(
    answers: Answers<WindowId, bool>,
    host: &abi::RocHost,
) -> abi::RocListWith<abi::BoundaryWindowBool, false> {
    let answers: Vec<_> = answers
        .0
        .into_iter()
        .map(|(key, answer)| abi::BoundaryWindowBool { key: window(key), answer })
        .collect();
    list(&answers, host)
}

fn window_windows(
    answers: Answers<WindowId, WindowId>,
    host: &abi::RocHost,
) -> abi::RocListWith<abi::BoundaryWindowWindow, false> {
    let answers: Vec<_> = answers
        .0
        .into_iter()
        .map(|(key, answer)| abi::BoundaryWindowWindow {
            key: window(key),
            answer: window(answer),
        })
        .collect();
    list(&answers, host)
}

fn from_maybe_word(word: abi::BoundaryMaybeWord) -> Option<u64> {
    use abi::BoundaryMaybeWordTag as Tag;
    match word.tag {
        // SAFETY: the tag says the payload is a word.
        Tag::Some => Some(unsafe { *word.borrow_payload_some_unchecked() }),
        Tag::Nothing => None,
    }
}

/// A decision, or the fact it read that its question does not carry: each answer union's tag
/// matched, its payload read.
macro_rules! decision {
    ($answer:expr, $tag:ident, |$decided:ident| $convert:expr) => {{
        let answer = $answer;
        match answer.tag {
            abi::$tag::Decided => {
                // SAFETY: the tag says the payload is the decision.
                let $decided = unsafe { answer.borrow_payload_decided_unchecked() };
                Ok($convert)
            }
            // SAFETY: the tag says the payload is the fact's place.
            abi::$tag::Unasked => Err(Unasked {
                fact: unsafe { *answer.borrow_payload_unasked_unchecked() },
            }),
        }
    }};
}

// Focus.

pub(crate) fn removal_question(
    question: focus::plain::RemovalQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryRemovalQuestion {
    use abi::BoundaryRemovalTag as Tag;
    abi::BoundaryRemovalQuestion {
        removal: match question.removal {
            Removal::AppClosed(pid) => union!(
                BoundaryRemoval,
                BoundaryRemovalPayload.app_closed(pid),
                Tag::AppClosed
            ),
            Removal::WindowRemoved(id) => union!(
                BoundaryRemoval,
                BoundaryRemovalPayload.window_removed(window(id)),
                Tag::WindowRemoved
            ),
        },
        focused: maybe_window(question.focused),
        removed_space: fact_word(question.removed_space, host),
        native_focus: fact_window(question.native_focus, host),
        successors: window_windows(question.successors, host),
        inactive: window_bools(question.inactive, host),
    }
}

pub(crate) fn removal_answer(
    answer: abi::BoundaryRemovalAnswer,
) -> Result<RemovalFocus<WindowId, u64>, Unasked> {
    use abi::BoundaryRemovalFocusTag as Tag;
    decision!(answer, BoundaryRemovalAnswerTag, |focus| match focus.tag {
        Tag::Unaffected => RemovalFocus::Unaffected,
        // SAFETY: the tag says the payload is the successor.
        Tag::KeepNative => RemovalFocus::KeepNative(from_window(unsafe {
            *focus.borrow_payload_keep_native_unchecked()
        })),
        // SAFETY: the tag says the payload is the Space.
        Tag::Refocus => RemovalFocus::Refocus(unsafe { *focus.borrow_payload_refocus_unchecked() }),
    })
}

pub(crate) fn candidate_question(
    question: focus::plain::Candidate,
    host: &abi::RocHost,
) -> abi::BoundaryCandidateQuestion {
    abi::BoundaryCandidateQuestion {
        preferred: maybe_word(question.preferred),
        last_focused: fact_word(question.last_focused, host),
        in_workspace: fact_words(question.in_workspace, host),
        visible: word_bools(question.visible, host),
    }
}

pub(crate) fn word_answer(answer: abi::BoundaryWordAnswer) -> Result<Option<u64>, Unasked> {
    decision!(answer, BoundaryWordAnswerTag, |word| from_maybe_word(*word))
}

pub(crate) fn verdict_answer(answer: abi::BoundaryVerdictAnswer) -> Result<bool, Unasked> {
    decision!(answer, BoundaryVerdictAnswerTag, |verdict| *verdict)
}

pub(crate) fn hides_question(
    question: focus::plain::Hides,
    host: &abi::RocHost,
) -> abi::BoundaryHidesQuestion {
    abi::BoundaryHidesQuestion {
        window: question.window,
        main: maybe_word(question.main),
        focused: maybe_word(question.focused),
        in_inactive_workspace: fact_bool(question.in_inactive_workspace, host),
    }
}

fn listing(listed: Option<bool>) -> abi::BoundaryListing {
    use abi::BoundaryListingTag as Tag;
    match listed {
        Some(listed) => union!(
            BoundaryListing,
            BoundaryListingPayload.listed(listed),
            Tag::Listed
        ),
        None => union!(BoundaryListing, BoundaryListingPayload.no_bundle, Tag::NoBundle),
    }
}

pub(crate) fn activation_question(
    question: focus::plain::Activation,
    host: &abi::RocHost,
) -> abi::BoundaryActivationQuestion {
    abi::BoundaryActivationQuestion {
        standard: fact_bool(question.standard, host),
        unavailable: fact_bool(question.unavailable, host),
        space: fact_word(question.space, host),
        workspace: fact_word(question.workspace, host),
        active_workspace: fact_word(question.active_workspace, host),
        pending_window: fact_bool(question.pending_window, host),
        mode_refusal: fact_refusal(question.mode_refusal, host),
        active_space_fullscreen: fact_bool(question.active_space_fullscreen, host),
        unmanageable_source: fact_word(question.unmanageable_source, host),
        blacklisted: fact_listing(question.blacklisted, host),
    }
}

pub(crate) fn follow_answer(
    answer: abi::BoundaryFollowAnswer,
) -> Result<Follow<u64, u64, rift_core::modes::Axis<u64>, u64>, Unasked> {
    use abi::{BoundaryFollowTag as Tag, BoundaryStayTag as Why};
    decision!(answer, BoundaryFollowAnswerTag, |follow| match follow.tag {
        Tag::To => {
            // SAFETY: the tag says the payload is the Space and workspace.
            let to = unsafe { follow.borrow_payload_to_unchecked() };
            Follow::To(to.space, to.workspace)
        }
        Tag::Stay => {
            // SAFETY: the tag says the payload is the reason.
            let why = unsafe { follow.borrow_payload_stay_unchecked() };
            Follow::Stay(match why.tag {
                Why::NotStandard => Stay::NotStandard,
                Why::Unavailable => Stay::Unavailable,
                Why::NoSpace => Stay::NoSpace,
                Why::NoWorkspace => Stay::NoWorkspace,
                Why::AlreadyActive => Stay::AlreadyActive,
                Why::PendingWindow => Stay::PendingWindow,
                // SAFETY: the tag says the payload is the refusing axis.
                Why::Mode => Stay::Mode(from_refusing_axis(unsafe {
                    *why.borrow_payload_mode_unchecked()
                })),
                Why::FullscreenActive => Stay::FullscreenActive,
                // SAFETY: the tag says the payload is the window-server id.
                Why::Unmanageable => {
                    Stay::Unmanageable(unsafe { *why.borrow_payload_unmanageable_unchecked() })
                }
                Why::NoBundleId => Stay::NoBundleId,
                Why::Blacklisted => Stay::Blacklisted,
            })
        }
    })
}

pub(crate) fn display_follow_question(
    question: focus::plain::DisplayFollow,
    host: &abi::RocHost,
) -> abi::BoundaryDisplayFollowQuestion {
    abi::BoundaryDisplayFollowQuestion {
        focused_space: maybe_word(question.focused_space),
        previous: maybe_word(question.previous),
        active: word_bools(question.active, host),
        on_known_display: word_bools(question.on_known_display, host),
    }
}

fn known(known: Option<(i32, u64)>) -> abi::BoundaryKnown {
    use abi::BoundaryKnownTag as Tag;
    match known {
        Some((layer, owner)) => union!(
            BoundaryKnown,
            BoundaryKnownPayload.known(abi::BoundaryKnownWindow { layer, owner }),
            Tag::Known
        ),
        None => union!(BoundaryKnown, BoundaryKnownPayload.unknown, Tag::Unknown),
    }
}

pub(crate) fn untracked_question(
    question: focus::plain::Untracked,
    host: &abi::RocHost,
) -> abi::BoundaryUntrackedQuestion {
    abi::BoundaryUntrackedQuestion {
        under_cursor: maybe_word(question.under_cursor),
        tracked: fact_bool(question.tracked, host),
        known: fact_known(question.known, host),
    }
}

pub(crate) fn untracked_answer(
    answer: abi::BoundaryUntrackedAnswer,
) -> Result<UntrackedFocus<u64, u64>, Unasked> {
    use abi::BoundaryUntrackedFocusTag as Tag;
    decision!(answer, BoundaryUntrackedAnswerTag, |focus| match focus.tag {
        Tag::Nothing => UntrackedFocus::Nothing,
        Tag::SystemSurface => {
            // SAFETY: the tag says the payload is the surface.
            let surface = unsafe { focus.borrow_payload_system_surface_unchecked() };
            UntrackedFocus::SystemSurface {
                layer: surface.layer,
                window: surface.window,
            }
        }
        Tag::MakeKey => {
            // SAFETY: the tag says the payload is the window and its app.
            let key = unsafe { focus.borrow_payload_make_key_unchecked() };
            UntrackedFocus::MakeKey(key.owner, key.window)
        }
    })
}

pub(crate) fn raise_question(
    question: focus::plain::Raise,
    host: &abi::RocHost,
) -> abi::BoundaryRaiseQuestion {
    use abi::{
        BoundaryMaybeFrameTag as FrameTag, BoundaryMaybeLevelsTag as LevelsTag,
        BoundaryPointedTag as Tag,
    };
    let floaters: Vec<_> = question
        .floaters
        .0
        .into_iter()
        .map(|(key, frame)| abi::BoundaryWordFrame {
            key,
            answer: match frame {
                Some(frame) => union!(
                    BoundaryMaybeFrame,
                    BoundaryMaybeFramePayload.frame(rect(frame)),
                    FrameTag::Frame
                ),
                None => union!(
                    BoundaryMaybeFrame,
                    BoundaryMaybeFramePayload.no_frame,
                    FrameTag::NoFrame
                ),
            },
        })
        .collect();
    let levels: Vec<_> = question
        .levels
        .0
        .into_iter()
        .map(|(key, levels)| abi::BoundaryWordLevels {
            key,
            answer: match levels {
                Some((level, sub_level)) => union!(
                    BoundaryMaybeLevels,
                    BoundaryMaybeLevelsPayload
                        .levels(abi::BoundaryWindowLevels { level, sub_level }),
                    LevelsTag::Levels
                ),
                None => union!(
                    BoundaryMaybeLevels,
                    BoundaryMaybeLevelsPayload.no_levels,
                    LevelsTag::NoLevels
                ),
            },
        })
        .collect();
    abi::BoundaryRaiseQuestion {
        window: match question.window {
            Some(window) => union!(
                BoundaryPointed,
                BoundaryPointedPayload.hovered(abi::BoundaryHoveredWindow {
                    frame: rect(window.frame),
                    server: maybe_word(window.server),
                }),
                Tag::Hovered
            ),
            None => union!(BoundaryPointed, BoundaryPointedPayload.untracked, Tag::Untracked),
        },
        space: maybe_word(question.space),
        claimed: fact_bool(question.claimed, host),
        admitted: fact_bool(question.admitted, host),
        floating: fact_bool(question.floating, host),
        active: fact_bool(question.active, host),
        in_active_workspace: fact_bool(question.in_active_workspace, host),
        could_occlude: fact_bool(question.could_occlude, host),
        order: fact_words(question.order, host),
        floaters: list(&floaters, host),
        levels: list(&levels, host),
    }
}

pub(crate) fn raise_answer(answer: abi::BoundaryRaiseAnswer) -> Result<MouseRaise, Unasked> {
    use abi::{BoundaryMouseRaiseTag as Tag, BoundaryUnraised as Why};
    decision!(answer, BoundaryRaiseAnswerTag, |raise| match raise.tag {
        Tag::Raise => MouseRaise::Raise,
        Tag::Skip => MouseRaise::Skip(
            // SAFETY: the tag says the payload is the reason.
            match unsafe { *raise.borrow_payload_skip_unchecked() } {
                Why::Unknown => Unraised::Unknown,
                Why::OutsideAdmission => Unraised::OutsideAdmission,
                Why::NoSpace => Unraised::NoSpace,
                Why::InactiveSpace => Unraised::InactiveSpace,
                Why::OutsideActiveWorkspace => Unraised::OutsideActiveWorkspace,
                Why::BuriesFloater => Unraised::BuriesFloater,
            }
        ),
    })
}

pub(crate) fn desktop_question(
    question: focus::plain::Desktop,
    host: &abi::RocHost,
) -> abi::BoundaryDesktopQuestion {
    abi::BoundaryDesktopQuestion {
        active: question.active,
        workspace_empty: fact_bool(question.workspace_empty, host),
    }
}

// Topology.

pub(crate) fn quarantine_question(
    question: topology::plain::Quarantine,
    host: &abi::RocHost,
) -> abi::BoundaryQuarantineQuestion {
    abi::BoundaryQuarantineQuestion {
        topology: topology_now(question.topology),
        class: fact_event_class(question.class, host),
    }
}

fn lookup_origin(origin: Option<Point>) -> abi::BoundaryLookupOrigin {
    use abi::BoundaryLookupOriginTag as Tag;
    match origin {
        Some(Point { x, y }) => union!(
            BoundaryLookupOrigin,
            BoundaryLookupOriginPayload.at(abi::BoundaryPoint { x, y }),
            Tag::At
        ),
        None => union!(
            BoundaryLookupOrigin,
            BoundaryLookupOriginPayload.nowhere,
            Tag::Nowhere
        ),
    }
}

pub(crate) fn target_question(
    question: topology::plain::Target,
    host: &abi::RocHost,
) -> abi::BoundaryTargetQuestion {
    use abi::BoundaryScreenFoundTag as Tag;
    let screens: Vec<_> = question
        .screen
        .0
        .into_iter()
        .map(|(origin, found)| abi::BoundaryOriginScreen {
            key: lookup_origin(origin),
            answer: match found {
                Some((display, space)) => union!(
                    BoundaryScreenFound,
                    BoundaryScreenFoundPayload.found(abi::BoundaryFoundScreen {
                        display,
                        space: maybe_word(space),
                    }),
                    Tag::Found
                ),
                None => union!(
                    BoundaryScreenFound,
                    BoundaryScreenFoundPayload.not_found,
                    Tag::NotFound
                ),
            },
        })
        .collect();
    abi::BoundaryTargetQuestion {
        source_center: lookup_origin(question.source_center),
        current_center: fact_origin(question.current_center, host),
        screens: list(&screens, host),
        active: word_bools(question.active, host),
    }
}

pub(crate) fn target_answer(
    answer: abi::BoundaryTargetAnswer,
) -> Result<Result<(u64, u64), topology::NoTarget>, Unasked> {
    use abi::BoundaryTargetTag as Tag;
    decision!(answer, BoundaryTargetAnswerTag, |target| match target.tag {
        Tag::Display => {
            // SAFETY: the tag says the payload is the display and its Space.
            let found = unsafe { target.borrow_payload_display_unchecked() };
            Ok((found.display, found.space))
        }
        Tag::DisplayNotFound => Err(topology::NoTarget::DisplayNotFound),
        Tag::SpaceUnavailable => Err(topology::NoTarget::SpaceUnavailable),
    })
}

fn maybe_space(space: Option<u64>) -> abi::BoundaryMaybeSpace {
    use abi::BoundaryMaybeSpaceTag as Tag;
    match space {
        Some(space) => union!(
            BoundaryMaybeSpace,
            BoundaryMaybeSpacePayload.space(space),
            Tag::Space
        ),
        None => union!(
            BoundaryMaybeSpace,
            BoundaryMaybeSpacePayload.no_space,
            Tag::NoSpace
        ),
    }
}

fn from_maybe_space(space: abi::BoundaryMaybeSpace) -> Option<u64> {
    use abi::BoundaryMaybeSpaceTag as Tag;
    match space.tag {
        // SAFETY: the tag says the payload is the Space.
        Tag::Space => Some(unsafe { *space.borrow_payload_space_unchecked() }),
        Tag::NoSpace => None,
    }
}

fact!(
    fact_space,
    Option<u64>,
    BoundaryFactSpace,
    BoundaryFactSpacePayload,
    BoundaryFactSpaceTag,
    |v, host| maybe_space(v)
);

pub(crate) fn discovered_question(
    question: topology::plain::Discovered,
    host: &abi::RocHost,
) -> abi::BoundaryDiscoveredQuestion {
    abi::BoundaryDiscoveredQuestion {
        standing: match question.standing {
            Standing::RecoveringFullscreen => abi::BoundaryStanding::RecoveringFullscreen,
            Standing::Untracked => abi::BoundaryStanding::Untracked,
            Standing::Tracked => abi::BoundaryStanding::Tracked,
        },
        live: fact_words(question.live, host),
        observable: word_bools(question.observable, host),
        recorded: fact_space(question.recorded, host),
        resolved: fact_space(question.resolved, host),
    }
}

pub(crate) fn discovered_answer(
    answer: abi::BoundaryDiscoveredAnswer,
) -> Result<DiscoveredSpace<u64>, Unasked> {
    use abi::BoundaryDiscoveredSpaceTag as Tag;
    decision!(answer, BoundaryDiscoveredAnswerTag, |found| match found.tag {
        // SAFETY: the tag says the payload is the Space.
        Tag::Observed =>
            DiscoveredSpace::Observed(unsafe { *found.borrow_payload_observed_unchecked() }),
        // SAFETY: the tag says the payload is the Space.
        Tag::Live => DiscoveredSpace::Live(unsafe { *found.borrow_payload_live_unchecked() }),
        // SAFETY: the tag says the payload is the fallback.
        Tag::Fallback => DiscoveredSpace::Fallback(from_maybe_space(unsafe {
            *found.borrow_payload_fallback_unchecked()
        })),
    })
}

pub(crate) fn discovery_question(
    question: topology::plain::Discovery,
    host: &abi::RocHost,
) -> abi::BoundaryDiscoveryQuestion {
    abi::BoundaryDiscoveryQuestion {
        standing: match question.standing {
            DiscoveryStanding::FullscreenRecorded => {
                abi::BoundaryDiscoveryStanding::FullscreenRecorded
            }
            DiscoveryStanding::Placeholder => abi::BoundaryDiscoveryStanding::Placeholder,
            DiscoveryStanding::Admissible => abi::BoundaryDiscoveryStanding::Admissible,
        },
        native: maybe_space(question.native),
        assigned: maybe_space(question.assigned),
        by_frame: fact_space(question.by_frame, host),
    }
}

pub(crate) fn discovery_answer(
    answer: abi::BoundaryDiscoveryAnswer,
) -> Result<(Option<u64>, Option<u64>), Unasked> {
    decision!(answer, BoundaryDiscoveryAnswerTag, |spaces| (
        from_maybe_space(spaces.authoritative),
        from_maybe_space(spaces.discovery)
    ))
}

fn displays(displays: Displays<u64, u64>, host: &abi::RocHost) -> abi::BoundaryDisplays {
    use abi::BoundaryScreenTag as Tag;
    let screens: Vec<_> = displays
        .screens
        .into_iter()
        .map(|screen| match screen {
            Some(display) => union!(
                BoundaryScreen,
                BoundaryScreenPayload.display(display),
                Tag::Display
            ),
            None => union!(BoundaryScreen, BoundaryScreenPayload.unnamed, Tag::Unnamed),
        })
        .collect();
    let spaces: Vec<_> = displays
        .spaces
        .into_iter()
        .map(|(display, spaces)| abi::BoundaryDisplaySpaces {
            display,
            spaces: list(&spaces, host),
        })
        .collect();
    abi::BoundaryDisplays {
        screens: list(&screens, host),
        spaces: list(&spaces, host),
    }
}

pub(crate) fn admit_question(
    question: topology::plain::Admit,
    host: &abi::RocHost,
) -> abi::BoundaryAdmitQuestion {
    let incoming = question.incoming;
    let remaps: Vec<_> = incoming
        .remaps
        .into_iter()
        .map(|(old, new)| abi::BoundaryRemap { old, new })
        .collect();
    abi::BoundaryAdmitQuestion {
        mission_control: match question.mission_control {
            MissionControl::Open => abi::BoundaryMissionControl::Open,
            MissionControl::Closed => abi::BoundaryMissionControl::Closed,
        },
        current: displays(question.current, host),
        incoming: abi::BoundaryIncoming {
            displays: displays(incoming.displays, host),
            remaps: list(&remaps, host),
            display_set_changed: incoming.display_set_changed,
            force_refresh: incoming.force_refresh,
            membership_complete: incoming.membership_complete,
        },
    }
}

/// The admission Roc answered, read out and released.
pub(crate) fn from_admission(
    answer: abi::BoundaryAdmission,
    host: &abi::RocHost,
) -> Admission<u64> {
    use abi::BoundaryAdmissionTag as Tag;
    let admission = match answer.tag {
        // SAFETY: the tag says the payload is why it holds.
        Tag::Hold => Admission::Hold(match unsafe { *answer.borrow_payload_hold_unchecked() } {
            abi::BoundaryHold::MissionControl => Hold::MissionControl,
            abi::BoundaryHold::MembershipIncomplete => Hold::MembershipIncomplete,
        }),
        Tag::Commit => {
            // SAFETY: the tag says the payload is the commit.
            let commit = unsafe { answer.borrow_payload_commit_unchecked() };
            Admission::Commit {
                invalidated: commit.invalidated.as_slice().to_vec(),
                lost_local_desktops: commit.lost.as_slice().to_vec(),
            }
        }
    };
    // SAFETY: the admission is Roc's answer, owned here and read in full above.
    unsafe { answer.decref(host) };
    admission
}

pub(crate) fn candidates_question(
    question: topology::plain::Candidates,
    host: &abi::RocHost,
) -> abi::BoundaryCandidatesQuestion {
    use abi::BoundaryTrackedWindowTag as Tag;
    let window_spaces: Vec<_> = question
        .window_spaces
        .into_iter()
        .map(|(server, space)| abi::BoundaryServerSpace { server, space })
        .collect();
    let tracked: Vec<_> = question
        .tracked
        .0
        .into_iter()
        .map(|(key, answer)| abi::BoundaryWordTracked {
            key,
            answer: match answer {
                Some(id) => union!(
                    BoundaryTrackedWindow,
                    BoundaryTrackedWindowPayload.tracked(window(id)),
                    Tag::Tracked
                ),
                None => union!(
                    BoundaryTrackedWindow,
                    BoundaryTrackedWindowPayload.not_tracked,
                    Tag::NotTracked
                ),
            },
        })
        .collect();
    abi::BoundaryCandidatesQuestion {
        window_spaces: list(&window_spaces, host),
        activated: list(&question.activated, host),
        tracked: list(&tracked, host),
        reconcilable: window_bools(question.reconcilable, host),
    }
}

/// The candidates Roc answered, read out and released.
pub(crate) fn candidates_answer(
    answer: abi::BoundaryCandidatesAnswer,
    host: &abi::RocHost,
) -> Result<Vec<(i32, Vec<WindowId>)>, Unasked> {
    let candidates = decision!(answer, BoundaryCandidatesAnswerTag, |apps| apps
        .as_slice()
        .iter()
        .map(|app| (
            app.pid,
            app.windows.as_slice().iter().copied().map(from_window).collect()
        ))
        .collect());
    // SAFETY: the answer is Roc's, owned here and read in full above.
    unsafe { answer.decref(host) };
    candidates
}

// Lifecycle.

fn rule_run(run: RuleRun) -> abi::BoundaryRuleRun {
    match run {
        RuleRun::Admission => abi::BoundaryRuleRun::Admission,
        RuleRun::Reapply => abi::BoundaryRuleRun::Reapply,
    }
}

fn word_spaces(
    answers: Answers<u64, Option<u64>>,
    host: &abi::RocHost,
) -> abi::RocListWith<abi::BoundaryWordSpace, false> {
    let answers: Vec<_> = answers
        .0
        .into_iter()
        .map(|(key, answer)| abi::BoundaryWordSpace {
            key,
            answer: maybe_space(answer),
        })
        .collect();
    list(&answers, host)
}

pub(crate) fn rule_targets_question(
    question: lifecycle::plain::RuleTargets,
    host: &abi::RocHost,
) -> abi::BoundaryRuleTargetsQuestion {
    abi::BoundaryRuleTargetsQuestion {
        windows: list(&question.windows, host),
        run: rule_run(question.run),
        reconcilable: word_bools(question.reconcilable, host),
        spaces: word_spaces(question.spaces, host),
        active: word_bools(question.active, host),
    }
}

/// The rule targets Roc answered, read out and released.
pub(crate) fn rule_targets_answer(
    answer: abi::BoundaryRuleTargetsAnswer,
    host: &abi::RocHost,
) -> Result<Vec<(u64, Vec<u64>)>, Unasked> {
    let targets = decision!(answer, BoundaryRuleTargetsAnswerTag, |groups| groups
        .as_slice()
        .iter()
        .map(|group| (group.space, group.windows.as_slice().to_vec()))
        .collect());
    // SAFETY: the answer is Roc's, owned here and read in full above.
    unsafe { answer.decref(host) };
    targets
}

pub(crate) fn rule_refresh_question(
    question: lifecycle::plain::RuleRefresh,
) -> abi::BoundaryRuleRefreshQuestion {
    let outcome = question.outcome;
    abi::BoundaryRuleRefreshQuestion {
        run: rule_run(question.run),
        outcome: abi::BoundaryRuleOutcome {
            workspace_before: maybe_space(outcome.workspace_before),
            workspace: outcome.workspace,
            floating_before: outcome.floating_before,
            floating: outcome.floating,
            was_ignored: outcome.was_ignored,
            unavailable: outcome.unavailable,
        },
    }
}

pub(crate) fn pointer_target_question(
    question: lifecycle::plain::PointerTarget,
    host: &abi::RocHost,
) -> abi::BoundaryPointerTargetQuestion {
    abi::BoundaryPointerTargetQuestion {
        mode: match question.mode {
            WorkspaceMode::PerDisplay => abi::BoundaryWorkspaceMode::PerDisplay,
            WorkspaceMode::Global => abi::BoundaryWorkspaceMode::Global,
        },
        opened_on: question.opened_on,
        pointer: fact_space(question.pointer, host),
        active: word_bools(question.active, host),
        window: match question.window {
            NewWindow::Untracked => abi::BoundaryNewWindow::Untracked,
            NewWindow::NotStandard => abi::BoundaryNewWindow::NotStandard,
            NewWindow::Standard(()) => abi::BoundaryNewWindow::Standard,
        },
        rule_names_workspace: fact_bool(question.rule_names_workspace, host),
    }
}

pub(crate) fn space_answer(answer: abi::BoundarySpaceAnswer) -> Result<Option<u64>, Unasked> {
    decision!(answer, BoundarySpaceAnswerTag, |space| from_maybe_space(*space))
}

fn origin(origin: TransientOrigin) -> abi::BoundaryOrigin {
    match origin {
        TransientOrigin::Native => abi::BoundaryOrigin::Native,
        TransientOrigin::Heuristic => abi::BoundaryOrigin::Heuristic,
    }
}

pub(crate) fn native_transient_question(
    question: lifecycle::plain::NativeTransient,
    host: &abi::RocHost,
) -> abi::BoundaryNativeTransientQuestion {
    use abi::BoundaryTransientEntryTag as Tag;
    abi::BoundaryNativeTransientQuestion {
        entry: match question.entry {
            Some((from, pid)) => union!(
                BoundaryTransientEntry,
                BoundaryTransientEntryPayload
                    .entry(abi::BoundaryEntryOf { origin: origin(from), pid }),
                Tag::Entry
            ),
            None => union!(
                BoundaryTransientEntry,
                BoundaryTransientEntryPayload.no_entry,
                Tag::NoEntry
            ),
        },
        owner: question.owner,
        exempt: fact_bool(question.exempt, host),
    }
}

pub(crate) fn keeps_transient_question(
    question: lifecycle::plain::KeepsTransient,
) -> abi::BoundaryKeepsTransientQuestion {
    use abi::BoundaryDepartureTag as Tag;
    abi::BoundaryKeepsTransientQuestion {
        departure: match question.departure {
            Departure::Destroyed(gone) => union!(
                BoundaryDeparture,
                BoundaryDeparturePayload.destroyed(maybe_space(gone)),
                Tag::Destroyed
            ),
            Departure::Closed(gone) => union!(
                BoundaryDeparture,
                BoundaryDeparturePayload.closed(gone),
                Tag::Closed
            ),
            Departure::AppGone(pid) => union!(
                BoundaryDeparture,
                BoundaryDeparturePayload.app_gone(pid),
                Tag::AppGone
            ),
        },
        id: question.id,
        origin: origin(question.origin),
        owner: question.owner,
    }
}

pub(crate) fn misplaced_question(
    question: lifecycle::plain::Misplaced,
) -> abi::BoundaryMisplacedQuestion {
    abi::BoundaryMisplacedQuestion {
        assigned: maybe_space(question.assigned),
        native: maybe_space(question.native),
    }
}

pub(crate) fn out_of_view_question(
    question: lifecycle::plain::OutOfView,
    host: &abi::RocHost,
) -> abi::BoundaryOutOfViewQuestion {
    abi::BoundaryOutOfViewQuestion {
        native: maybe_space(question.native),
        assigned: fact_space(question.assigned, host),
        active: word_bools(question.active, host),
        parked: fact_bool(question.parked, host),
    }
}

pub(crate) fn title_change_question(
    question: lifecycle::plain::TitleChange,
    host: &abi::RocHost,
) -> abi::BoundaryTitleChangeQuestion {
    abi::BoundaryTitleChangeQuestion {
        configured: match question.configured {
            OnTitleChange::Reapply => abi::BoundaryOnTitleChange::Reapply,
            OnTitleChange::Ignore => abi::BoundaryOnTitleChange::Ignore,
        },
        space: fact_space(question.space, host),
        active: word_bools(question.active, host),
        reconcilable: fact_bool(question.reconcilable, host),
    }
}

fn manageability(manageability: Manageability) -> abi::BoundaryManageability {
    match manageability {
        Manageability::Manageable => abi::BoundaryManageability::Manageable,
        Manageability::Unmanageable => abi::BoundaryManageability::Unmanageable,
    }
}

fn rule(rule: Rule) -> abi::BoundaryRule {
    match rule {
        Rule::NoRule => abi::BoundaryRule::NoRule,
        Rule::Manage => abi::BoundaryRule::Manage,
        Rule::Ignore => abi::BoundaryRule::Ignore,
    }
}

fn ax_kind(ax: AxKind) -> abi::BoundaryAxKind {
    match ax {
        AxKind::Ordinary => abi::BoundaryAxKind::Ordinary,
        AxKind::DialogWindow => abi::BoundaryAxKind::DialogWindow,
        AxKind::Transient => abi::BoundaryAxKind::Transient,
    }
}

fn native_kind(native: NativeKind) -> abi::BoundaryNativeKind {
    match native {
        NativeKind::Ordinary => abi::BoundaryNativeKind::Ordinary,
        NativeKind::Transient => abi::BoundaryNativeKind::Transient,
    }
}

fn minimize(minimize: Minimize) -> abi::BoundaryMinimize {
    match minimize {
        Minimize::Shown => abi::BoundaryMinimize::Shown,
        Minimize::Minimized => abi::BoundaryMinimize::Minimized,
    }
}

pub(crate) fn admission_facts(facts: AdmissionFacts) -> abi::BoundaryAdmissionFacts {
    abi::BoundaryAdmissionFacts {
        manageability: manageability(facts.manageability),
        rule: rule(facts.rule),
        ax: ax_kind(facts.ax),
        native: native_kind(facts.native),
        minimize: minimize(facts.minimize),
    }
}

fn from_admission_facts(facts: abi::BoundaryAdmissionFacts) -> AdmissionFacts {
    AdmissionFacts {
        manageability: match facts.manageability {
            abi::BoundaryManageability::Manageable => Manageability::Manageable,
            abi::BoundaryManageability::Unmanageable => Manageability::Unmanageable,
        },
        rule: match facts.rule {
            abi::BoundaryRule::NoRule => Rule::NoRule,
            abi::BoundaryRule::Manage => Rule::Manage,
            abi::BoundaryRule::Ignore => Rule::Ignore,
        },
        ax: match facts.ax {
            abi::BoundaryAxKind::Ordinary => AxKind::Ordinary,
            abi::BoundaryAxKind::DialogWindow => AxKind::DialogWindow,
            abi::BoundaryAxKind::Transient => AxKind::Transient,
        },
        native: match facts.native {
            abi::BoundaryNativeKind::Ordinary => NativeKind::Ordinary,
            abi::BoundaryNativeKind::Transient => NativeKind::Transient,
        },
        minimize: match facts.minimize {
            abi::BoundaryMinimize::Shown => Minimize::Shown,
            abi::BoundaryMinimize::Minimized => Minimize::Minimized,
        },
    }
}

fn veto(veto: Veto) -> abi::BoundaryVeto {
    match veto {
        Veto::NativeTransient => abi::BoundaryVeto::NativeTransient,
        Veto::Minimized => abi::BoundaryVeto::Minimized,
        Veto::AxTransient => abi::BoundaryVeto::AxTransient,
        Veto::RuleIgnores => abi::BoundaryVeto::RuleIgnores,
        Veto::Unmanageable => abi::BoundaryVeto::Unmanageable,
    }
}

fn from_veto(veto: abi::BoundaryVeto) -> Veto {
    match veto {
        abi::BoundaryVeto::NativeTransient => Veto::NativeTransient,
        abi::BoundaryVeto::Minimized => Veto::Minimized,
        abi::BoundaryVeto::AxTransient => Veto::AxTransient,
        abi::BoundaryVeto::RuleIgnores => Veto::RuleIgnores,
        abi::BoundaryVeto::Unmanageable => Veto::Unmanageable,
    }
}

pub(crate) fn from_window_admission(admission: abi::BoundaryWindowAdmission) -> WindowAdmission {
    use abi::BoundaryWindowAdmissionTag as Tag;
    match admission.tag {
        Tag::Admitted => WindowAdmission::Admitted,
        // SAFETY: the tag says the payload is the veto.
        Tag::Vetoed => WindowAdmission::Vetoed(from_veto(unsafe {
            *admission.borrow_payload_vetoed_unchecked()
        })),
    }
}

fn reading(reading: Reading) -> abi::BoundaryReading {
    use abi::{BoundaryFactChangeTag as Fact, BoundaryReadingTag as Tag};
    match reading {
        Reading::Live(facts) => union!(
            BoundaryReading,
            BoundaryReadingPayload.live(admission_facts(facts)),
            Tag::Live
        ),
        Reading::Changed(change) => {
            let change = match change {
                FactChange::Manageability(m) => union!(
                    BoundaryFactChange,
                    BoundaryFactChangePayload.manageability(manageability(m)),
                    Fact::Manageability
                ),
                FactChange::Rule(r) => union!(
                    BoundaryFactChange,
                    BoundaryFactChangePayload.rule(rule(r)),
                    Fact::Rule
                ),
                FactChange::Ax(a) => union!(
                    BoundaryFactChange,
                    BoundaryFactChangePayload.ax(ax_kind(a)),
                    Fact::Ax
                ),
                FactChange::Native(n) => union!(
                    BoundaryFactChange,
                    BoundaryFactChangePayload.native(native_kind(n)),
                    Fact::Native
                ),
                FactChange::Minimize(m) => union!(
                    BoundaryFactChange,
                    BoundaryFactChangePayload.minimize(minimize(m)),
                    Fact::Minimize
                ),
            };
            union!(
                BoundaryReading,
                BoundaryReadingPayload.changed(change),
                Tag::Changed
            )
        }
        Reading::Gone => union!(BoundaryReading, BoundaryReadingPayload.gone, Tag::Gone),
    }
}

fn known_facts(facts: Option<AdmissionFacts>) -> abi::BoundaryKnownFacts {
    use abi::BoundaryKnownFactsTag as Tag;
    match facts {
        Some(facts) => union!(
            BoundaryKnownFacts,
            BoundaryKnownFactsPayload.known(admission_facts(facts)),
            Tag::Known
        ),
        None => union!(
            BoundaryKnownFacts,
            BoundaryKnownFactsPayload.no_facts,
            Tag::NoFacts
        ),
    }
}

fn from_known_facts(facts: abi::BoundaryKnownFacts) -> Option<AdmissionFacts> {
    use abi::BoundaryKnownFactsTag as Tag;
    match facts.tag {
        // SAFETY: the tag says the payload is the facts.
        Tag::Known => Some(from_admission_facts(unsafe {
            *facts.borrow_payload_known_unchecked()
        })),
        Tag::NoFacts => None,
    }
}

pub(crate) fn change(change: Option<Change>) -> abi::BoundaryChange {
    use abi::BoundaryChangeTag as Tag;
    match change {
        None => union!(BoundaryChange, BoundaryChangePayload.no_change, Tag::NoChange),
        Some(Change::Admitted) => {
            union!(BoundaryChange, BoundaryChangePayload.admitted, Tag::Admitted)
        }
        Some(Change::Suspended(why)) => union!(
            BoundaryChange,
            BoundaryChangePayload.suspended(veto(why)),
            Tag::Suspended
        ),
    }
}

pub(crate) fn from_change(change: abi::BoundaryChange) -> Option<Change> {
    use abi::BoundaryChangeTag as Tag;
    match change.tag {
        Tag::NoChange => None,
        Tag::Admitted => Some(Change::Admitted),
        // SAFETY: the tag says the payload is the veto.
        Tag::Suspended => Some(Change::Suspended(from_veto(unsafe {
            *change.borrow_payload_suspended_unchecked()
        }))),
    }
}

pub(crate) fn read_question(
    before: Option<AdmissionFacts>,
    read: Reading,
) -> abi::BoundaryReadQuestion {
    abi::BoundaryReadQuestion {
        before: known_facts(before),
        reading: reading(read),
    }
}

pub(crate) fn from_read(
    answer: abi::BoundaryReadAnswer,
) -> (Option<AdmissionFacts>, Option<Change>) {
    (from_known_facts(answer.after), from_change(answer.change))
}

fn presence(presence: Option<Presence>) -> abi::BoundaryPresence {
    use abi::BoundaryPresenceTag as Tag;
    match presence {
        None => union!(
            BoundaryPresence,
            BoundaryPresencePayload.no_presence,
            Tag::NoPresence
        ),
        Some(Presence::Live(facts)) => union!(
            BoundaryPresence,
            BoundaryPresencePayload.live(admission_facts(facts)),
            Tag::Live
        ),
        Some(Presence::Invalidated(facts)) => union!(
            BoundaryPresence,
            BoundaryPresencePayload.invalidated(admission_facts(facts)),
            Tag::Invalidated
        ),
    }
}

fn from_presence(presence: abi::BoundaryPresence) -> Option<Presence> {
    use abi::BoundaryPresenceTag as Tag;
    match presence.tag {
        Tag::NoPresence => None,
        // SAFETY: the tag says the payload is the facts.
        Tag::Live => Some(Presence::Live(from_admission_facts(unsafe {
            *presence.borrow_payload_live_unchecked()
        }))),
        // SAFETY: the tag says the payload is the facts.
        Tag::Invalidated => Some(Presence::Invalidated(from_admission_facts(unsafe {
            *presence.borrow_payload_invalidated_unchecked()
        }))),
    }
}

pub(crate) fn presence_question(
    before: Option<Presence>,
    event: PresenceEvent,
) -> abi::BoundaryPresenceQuestion {
    use abi::BoundaryPresenceEventTag as Tag;
    abi::BoundaryPresenceQuestion {
        before: presence(before),
        event: match event {
            PresenceEvent::Reading(read) => union!(
                BoundaryPresenceEvent,
                BoundaryPresenceEventPayload.reading(reading(read)),
                Tag::Reading
            ),
            PresenceEvent::Invalidate => union!(
                BoundaryPresenceEvent,
                BoundaryPresenceEventPayload.invalidate,
                Tag::Invalidate
            ),
            PresenceEvent::Revalidate => union!(
                BoundaryPresenceEvent,
                BoundaryPresenceEventPayload.revalidate,
                Tag::Revalidate
            ),
        },
    }
}

/// A presence event's answer: the presence after, what the event came to, whether rift manages
/// the window then.
pub(crate) fn from_presence_answer(
    answer: abi::BoundaryPresenceAnswer,
) -> (Option<Presence>, PresenceOutcome, bool) {
    use abi::BoundaryPresenceOutcomeTag as Tag;
    let outcome = answer.outcome;
    let outcome = match outcome.tag {
        // SAFETY: the tag says the payload is the change.
        Tag::Read => {
            PresenceOutcome::Read(from_change(unsafe { *outcome.borrow_payload_read_unchecked() }))
        }
        // SAFETY: the tag says the payload is whether it invalidated.
        Tag::Invalidated => PresenceOutcome::Invalidated(
            if unsafe { *outcome.borrow_payload_invalidated_unchecked() } {
                Invalidation::Invalidated
            } else {
                Invalidation::NoAxState
            },
        ),
        // SAFETY: the tag says the payload is whether it revalidated.
        Tag::Revalidated => PresenceOutcome::Revalidated(
            if unsafe { *outcome.borrow_payload_revalidated_unchecked() } {
                Revalidation::Revalidated
            } else {
                Revalidation::NotInvalidated
            },
        ),
    };
    (from_presence(answer.after), outcome, answer.manages)
}

pub(crate) fn inventory_question(
    question: lifecycle::plain::Inventory,
) -> abi::BoundaryInventoryQuestion {
    use abi::{BoundaryFactEvidenceTag as Evidence, BoundaryNativeIdentityTag as Identity};
    let facts = question.facts;
    abi::BoundaryInventoryQuestion {
        facts: abi::BoundaryInventoryFacts {
            report: match facts.report {
                Report::Reported => abi::BoundaryReport::Reported,
                Report::Omitted => abi::BoundaryReport::Omitted,
            },
            view: match facts.view {
                InventoryView::InView => abi::BoundaryInventoryView::InView,
                InventoryView::OutOfView => abi::BoundaryInventoryView::OutOfView,
            },
            minimize: match facts.minimize {
                Some(Minimize::Shown) => abi::BoundaryInventoryMinimize::Shown,
                Some(Minimize::Minimized) => abi::BoundaryInventoryMinimize::Minimized,
                None => abi::BoundaryInventoryMinimize::NoAxState,
            },
            fullscreen: match facts.fullscreen {
                FullscreenRecord::Recorded => abi::BoundaryFullscreenRecord::Recorded,
                FullscreenRecord::NotRecorded => abi::BoundaryFullscreenRecord::NotRecorded,
            },
            identity: match facts.identity {
                NativeIdentity::Known(id) => union!(
                    BoundaryNativeIdentity,
                    BoundaryNativeIdentityPayload.known(id),
                    Identity::Known
                ),
                NativeIdentity::Unknown => union!(
                    BoundaryNativeIdentity,
                    BoundaryNativeIdentityPayload.unknown,
                    Identity::Unknown
                ),
            },
            validity: match facts.validity {
                AxValidity::Valid => abi::BoundaryAxValidity::Valid,
                AxValidity::Invalidated => abi::BoundaryAxValidity::Invalidated,
            },
        },
        evidence: match question.evidence {
            Fact::Asked(evidence) => union!(
                BoundaryFactEvidence,
                BoundaryFactEvidencePayload.asked(abi::BoundaryNativeEvidence {
                    suitability: match evidence.suitability {
                        Some(Suitability::Suitable) => abi::BoundarySuitability::Suitable,
                        Some(Suitability::Unsuitable) => abi::BoundarySuitability::Unsuitable,
                        None => abi::BoundarySuitability::SuitabilityUnknown,
                    },
                    ordering: match evidence.ordering {
                        Some(Ordering::OrderedIn) => abi::BoundaryOrdering::OrderedIn,
                        Some(Ordering::OrderedOut) => abi::BoundaryOrdering::OrderedOut,
                        None => abi::BoundaryOrdering::OrderingUnknown,
                    },
                    look: match evidence.look {
                        Some(NativeLook::Window) => abi::BoundaryLook::AWindow,
                        Some(NativeLook::NotAWindow) => abi::BoundaryLook::NotAWindow,
                        None => abi::BoundaryLook::LookUnknown,
                    },
                }),
                Evidence::Asked
            ),
            Fact::Unasked => union!(
                BoundaryFactEvidence,
                BoundaryFactEvidencePayload.unasked,
                Evidence::Unasked
            ),
        },
    }
}

pub(crate) fn retirement_answer(
    answer: abi::BoundaryRetirementAnswer,
) -> Result<Retirement, Unasked> {
    use abi::BoundaryRetirementTag as Tag;
    decision!(
        answer,
        BoundaryRetirementAnswerTag,
        |retirement| match retirement.tag {
            Tag::Retire => Retirement::Retire,
            // SAFETY: the tag says the payload is why it keeps the window.
            Tag::Keep =>
                Retirement::Keep(match unsafe { *retirement.borrow_payload_keep_unchecked() } {
                    abi::BoundaryKeep::Reported => Keep::Reported,
                    abi::BoundaryKeep::OutOfView => Keep::OutOfView,
                    abi::BoundaryKeep::NoAxState => Keep::NoAxState,
                    abi::BoundaryKeep::Minimized => Keep::Minimized,
                    abi::BoundaryKeep::Fullscreen => Keep::Fullscreen,
                    abi::BoundaryKeep::NoNativeIdentity => Keep::NoNativeIdentity,
                    abi::BoundaryKeep::NativeOrdering => Keep::NativeOrdering,
                    abi::BoundaryKeep::NoNegativeEvidence => Keep::NoNegativeEvidence,
                }),
        }
    )
}

// Workspaces.

fn workspace_mode(mode: WorkspaceMode) -> abi::BoundaryWorkspaceMode {
    match mode {
        WorkspaceMode::PerDisplay => abi::BoundaryWorkspaceMode::PerDisplay,
        WorkspaceMode::Global => abi::BoundaryWorkspaceMode::Global,
    }
}

fn context(space: u64, visible: Vec<u64>, host: &abi::RocHost) -> abi::BoundaryContext {
    abi::BoundaryContext {
        space,
        visible: list(&visible, host),
    }
}

pub(crate) fn step_question(
    question: workspaces::plain::StepQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryStepQuestion {
    let catalog: Vec<_> = question
        .catalog
        .into_iter()
        .map(|(id, space)| abi::BoundaryCatalogEntry { id, space })
        .collect();
    abi::BoundaryStepQuestion {
        mode: workspace_mode(question.mode),
        catalog: list(&catalog, host),
        context: context(question.space, question.visible, host),
        current: question.current,
        way: match question.way {
            Step::Next => abi::BoundaryWay::Next,
            Step::Previous => abi::BoundaryWay::Previous,
        },
        skip_empty: match question.skip_empty {
            SkipEmpty::Skip => abi::BoundarySkipEmpty::Skip,
            SkipEmpty::Keep => abi::BoundarySkipEmpty::Keep,
        },
        wrapping: match question.wrapping {
            Wrapping::Wrap => abi::BoundaryWrapping::Wrap,
            Wrapping::Stop => abi::BoundaryWrapping::Stop,
        },
        has_windows: word_bools(question.has_windows, host),
    }
}

pub(crate) fn resolve_question(
    question: workspaces::plain::ResolveQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryResolveQuestion {
    use abi::BoundarySelectorTag as Tag;
    let scope: Vec<_> = question
        .scope
        .into_iter()
        .map(|(id, space, name)| abi::BoundaryScopeEntry { id, space, name })
        .collect();
    abi::BoundaryResolveQuestion {
        mode: workspace_mode(question.mode),
        scope: list(&scope, host),
        context: context(question.space, question.visible, host),
        selector: match question.selector {
            Selector::Index(index) => {
                union!(
                    BoundarySelector,
                    BoundarySelectorPayload.index(index as u64),
                    Tag::Index
                )
            }
            Selector::Name(name) => {
                union!(BoundarySelector, BoundarySelectorPayload.name(name), Tag::Name)
            }
        },
    }
}

pub(crate) fn previous_question(
    question: workspaces::plain::PreviousQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryPreviousQuestion {
    abi::BoundaryPreviousQuestion {
        mode: workspace_mode(question.mode),
        context: context(question.space, question.visible, host),
        last: maybe_word(question.last),
        on: fact_word(question.on, host),
    }
}

pub(crate) fn eligible_question(
    question: workspaces::plain::EligibleQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryEligibleQuestion {
    abi::BoundaryEligibleQuestion {
        mode: workspace_mode(question.mode),
        context: context(question.space, question.visible, host),
        on: question.on,
    }
}

pub(crate) fn emits_question(
    question: workspaces::plain::EmitsQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryEmitsQuestion {
    abi::BoundaryEmitsQuestion {
        assigned: maybe_word(question.assigned),
        active: fact_word(question.active, host),
    }
}

pub(crate) fn reached_answer(
    answer: abi::BoundaryReachedAnswer,
) -> Result<Option<(u64, u64)>, Unasked> {
    decision!(answer, BoundaryReachedAnswerTag, |reached| from_reached(
        *reached
    ))
}

pub(crate) fn from_reached(reached: abi::BoundaryReached) -> Option<(u64, u64)> {
    use abi::BoundaryReachedTag as Tag;
    match reached.tag {
        Tag::Reached => {
            // SAFETY: the tag says the payload is the workspace and its Space.
            let at = unsafe { reached.borrow_payload_reached_unchecked() };
            Some((at.workspace, at.space))
        }
        Tag::Unreached => None,
    }
}

fn activation(activation: workspaces::Activation<u64>) -> abi::BoundaryActivation {
    use abi::BoundaryActivationTag as Tag;
    match activation {
        workspaces::Activation::Showing { current, previous, remembered } => union!(
            BoundaryActivation,
            BoundaryActivationPayload.showing(abi::BoundaryShowing {
                current,
                previous: maybe_word(previous),
                remembered: maybe_word(remembered),
            }),
            Tag::Showing
        ),
        workspaces::Activation::Vacant { remembered } => {
            union!(
                BoundaryActivation,
                BoundaryActivationPayload.vacant(maybe_word(remembered)),
                Tag::Vacant
            )
        }
    }
}

fn from_activation(activation: abi::BoundaryActivation) -> workspaces::Activation<u64> {
    use abi::BoundaryActivationTag as Tag;
    match activation.tag {
        Tag::Showing => {
            // SAFETY: the tag says the payload is what the Space shows.
            let showing = unsafe { activation.borrow_payload_showing_unchecked() };
            workspaces::Activation::Showing {
                current: showing.current,
                previous: from_maybe_word(showing.previous),
                remembered: from_maybe_word(showing.remembered),
            }
        }
        Tag::Vacant => workspaces::Activation::Vacant {
            // SAFETY: the tag says the payload is the remembered workspace.
            remembered: from_maybe_word(unsafe { *activation.borrow_payload_vacant_unchecked() }),
        },
    }
}

fn workspace_space(workspace: u64, space: u64) -> abi::BoundaryWorkspaceSpace {
    abi::BoundaryWorkspaceSpace { workspace, space }
}

fn space_activation(space: u64, at: workspaces::Activation<u64>) -> abi::BoundarySpaceActivation {
    abi::BoundarySpaceActivation {
        space,
        activation: activation(at),
    }
}

fn from_catalog(catalog: &abi::RocListWith<abi::BoundaryWorkspaceSpace, false>) -> Vec<(u64, u64)> {
    catalog.as_slice().iter().map(|entry| (entry.workspace, entry.space)).collect()
}

fn from_activations(
    activations: &abi::RocListWith<abi::BoundarySpaceActivation, false>,
) -> Vec<(u64, workspaces::Activation<u64>)> {
    activations
        .as_slice()
        .iter()
        .map(|entry| (entry.space, from_activation(entry.activation)))
        .collect()
}

use rift_core::workspaces::plain::{ClaimFlags, Claimant, FocusFollowsMouse};

fn ownership(ownership: Ownership<u64, Claimant>) -> abi::BoundaryOwnership {
    use abi::{BoundaryDestinationTag as Destination_, BoundaryOwnershipTag as Tag};
    match ownership {
        Ownership::Held => union!(BoundaryOwnership, BoundaryOwnershipPayload.held, Tag::Held),
        Ownership::Assigned(workspace) => {
            union!(
                BoundaryOwnership,
                BoundaryOwnershipPayload.assigned(workspace),
                Tag::Assigned
            )
        }
        Ownership::Claimed { owner, destination } => union!(
            BoundaryOwnership,
            BoundaryOwnershipPayload.claimed(abi::BoundaryClaim {
                owner: owner.owner,
                flags: abi::BoundaryClaimFlags {
                    focus_follows_mouse: match owner.flags.focus_follows_mouse {
                        FocusFollowsMouse::Followed => abi::BoundaryFocusFollowsMouse::Followed,
                        FocusFollowsMouse::Suppressed => abi::BoundaryFocusFollowsMouse::Suppressed,
                    },
                },
                original: owner.original,
                destination: match destination {
                    Destination::Nowhere => union!(
                        BoundaryDestination,
                        BoundaryDestinationPayload.nowhere,
                        Destination_::Nowhere
                    ),
                    Destination::Returns(workspace) => union!(
                        BoundaryDestination,
                        BoundaryDestinationPayload.returns(workspace),
                        Destination_::Returns
                    ),
                },
            }),
            Tag::Claimed
        ),
    }
}

fn from_ownership(ownership: abi::BoundaryOwnership) -> Ownership<u64, Claimant> {
    use abi::{BoundaryDestinationTag as Destination_, BoundaryOwnershipTag as Tag};
    match ownership.tag {
        Tag::Held => Ownership::Held,
        // SAFETY: the tag says the payload is the workspace.
        Tag::Assigned => {
            Ownership::Assigned(unsafe { *ownership.borrow_payload_assigned_unchecked() })
        }
        Tag::Claimed => {
            // SAFETY: the tag says the payload is the claim.
            let claim = unsafe { ownership.borrow_payload_claimed_unchecked() };
            Ownership::Claimed {
                owner: Claimant {
                    owner: claim.owner,
                    flags: ClaimFlags {
                        focus_follows_mouse: match claim.flags.focus_follows_mouse {
                            abi::BoundaryFocusFollowsMouse::Followed => FocusFollowsMouse::Followed,
                            abi::BoundaryFocusFollowsMouse::Suppressed => {
                                FocusFollowsMouse::Suppressed
                            }
                        },
                    },
                    original: claim.original,
                },
                destination: match claim.destination.tag {
                    Destination_::Nowhere => Destination::Nowhere,
                    // SAFETY: the tag says the payload is the workspace.
                    Destination_::Returns => Destination::Returns(unsafe {
                        *claim.destination.borrow_payload_returns_unchecked()
                    }),
                },
            }
        }
    }
}

fn owned(window: u64, owned: Owned<u64, Claimant>) -> abi::BoundaryOwnershipEvent {
    use abi::BoundaryOwnedTag as Tag;
    abi::BoundaryOwnershipEvent {
        window,
        owned: match owned {
            Owned::Unowned => union!(BoundaryOwned, BoundaryOwnedPayload.unowned, Tag::Unowned),
            Owned::Owner(owner) => union!(
                BoundaryOwned,
                BoundaryOwnedPayload.owner(ownership(owner)),
                Tag::Owner
            ),
        },
    }
}

fn from_owners(
    owners: &abi::RocListWith<abi::BoundaryWindowOwnership, false>,
) -> Vec<(u64, Ownership<u64, Claimant>)> {
    owners
        .as_slice()
        .iter()
        .map(|entry| (entry.window, from_ownership(entry.ownership)))
        .collect()
}

pub(crate) fn joined_question(
    question: workspaces::plain::WorkspacesQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryJoinedQuestion {
    let events: Vec<_> = question.events.into_iter().map(joined_event).collect();
    abi::BoundaryJoinedQuestion { events: list(&events, host) }
}

/// A change to the joined workspaces.
pub(crate) fn joined_event(
    event: WorkspacesEvent<u64, u64, u64, Claimant>,
) -> abi::BoundaryJoinedEvent {
    use abi::{BoundaryJoinedEventTag as Tag, BoundarySuccessorTag as Heir};
    match event {
        WorkspacesEvent::Created { workspace, space } => union!(
            BoundaryJoinedEvent,
            BoundaryJoinedEventPayload.created(workspace_space(workspace, space)),
            Tag::Created
        ),
        WorkspacesEvent::Removed { workspace, successor } => union!(
            BoundaryJoinedEvent,
            BoundaryJoinedEventPayload.removed(abi::BoundaryWorkspaceRemoved {
                workspace,
                successor: match successor {
                    Successor::Unassign => union!(
                        BoundarySuccessor,
                        BoundarySuccessorPayload.unassign,
                        Heir::Unassign
                    ),
                    Successor::Into(heir) => union!(
                        BoundarySuccessor,
                        BoundarySuccessorPayload.into(heir),
                        Heir::Into
                    ),
                },
            }),
            Tag::Removed
        ),
        WorkspacesEvent::Moved { workspace, space } => union!(
            BoundaryJoinedEvent,
            BoundaryJoinedEventPayload.moved(workspace_space(workspace, space)),
            Tag::Moved
        ),
        WorkspacesEvent::Activated { space, activation: at } => union!(
            BoundaryJoinedEvent,
            BoundaryJoinedEventPayload.activated(space_activation(space, at)),
            Tag::Activated
        ),
        WorkspacesEvent::Cleared(space) => {
            union!(
                BoundaryJoinedEvent,
                BoundaryJoinedEventPayload.cleared(space),
                Tag::Cleared
            )
        }
        WorkspacesEvent::Owned { window, owned: who } => {
            union!(
                BoundaryJoinedEvent,
                BoundaryJoinedEventPayload.owned(owned(window, who)),
                Tag::Owned
            )
        }
    }
}

/// The joined workspaces Roc answered, read out and released.
pub(crate) fn from_joined(
    answer: abi::BoundaryJoinedView,
    host: &abi::RocHost,
) -> crate::workspaces::JoinedView {
    let view = crate::workspaces::JoinedView {
        outcomes: answer.outcomes.as_slice().iter().map(from_outcome).collect(),
        catalog: from_catalog(&answer.catalog),
        activations: from_activations(&answer.activations),
        owners: from_owners(&answer.owners),
        windows: answer
            .windows
            .as_slice()
            .iter()
            .map(|entry| entry.windows.as_slice().to_vec())
            .collect(),
    };
    // SAFETY: the view is Roc's answer, owned here and read in full above.
    unsafe { answer.decref(host) };
    view
}

/// What an event met: accepted, or why the workspaces refused it.
fn from_outcome(outcome: &abi::BoundaryOutcome) -> Result<(), Refused<u64, u64>> {
    use abi::BoundaryOutcomeTag as Tag;
    match outcome.tag {
        Tag::Accepted => Ok(()),
        // SAFETY (each arm): the tag says what the payload is.
        Tag::Exists => Err(Refused::Exists(unsafe {
            *outcome.borrow_payload_exists_unchecked()
        })),
        Tag::Unknown => Err(Refused::Unknown(unsafe {
            *outcome.borrow_payload_unknown_unchecked()
        })),
        Tag::OwnSuccessor => Err(Refused::OwnSuccessor(unsafe {
            *outcome.borrow_payload_own_successor_unchecked()
        })),
        Tag::Shown => {
            let at = unsafe { outcome.borrow_payload_shown_unchecked() };
            Err(Refused::Shown {
                workspace: at.workspace,
                space: at.space,
            })
        }
    }
}

// The core's events and effects.

fn button(button: Button) -> abi::BoundaryButton {
    match button {
        Button::Left => abi::BoundaryButton::Left,
        Button::Right => abi::BoundaryButton::Right,
    }
}

fn desires(
    desires: Vec<Desire<Plain>>,
    host: &abi::RocHost,
) -> abi::RocListWith<abi::BoundaryDesire, false> {
    let desires: Vec<_> = desires
        .into_iter()
        .map(|desire| abi::BoundaryDesire {
            window: window(desire.window),
            frame: rect(desire.frame),
            request: desire.request.0,
        })
        .collect();
    list(&desires, host)
}

fn sighting(id: WindowId, frame: Rect) -> abi::BoundarySighting {
    abi::BoundarySighting {
        window: window(id),
        frame: rect(frame),
    }
}

fn stamp(now: Nanos, request: RequestId) -> abi::BoundaryStamp {
    abi::BoundaryStamp { now: now.0, request: request.0 }
}

pub(crate) fn event(event: Event<Plain>, host: &abi::RocHost) -> abi::BoundaryEvent {
    use abi::{
        BoundaryAsOfTag as AsOf, BoundaryEventTag as Tag, BoundaryPressOnTag as On,
        BoundaryReleaseOfTag as Up, BoundaryStoppedAtTag as At,
    };
    match event {
        Event::Press { window: on, button: pressed } => union!(
            BoundaryEvent,
            BoundaryEventPayload.press(abi::BoundaryPress {
                on: match on {
                    Some(id) => union!(
                        BoundaryPressOn,
                        BoundaryPressOnPayload.on_window(window(id)),
                        On::OnWindow
                    ),
                    None =>
                        union!(BoundaryPressOn, BoundaryPressOnPayload.on_nothing, On::OnNothing),
                },
                button: button(pressed),
            }),
            Tag::Press
        ),
        Event::Drag { window: id } => {
            union!(BoundaryEvent, BoundaryEventPayload.drag(window(id)), Tag::Drag)
        }
        Event::Release(up) => union!(
            BoundaryEvent,
            BoundaryEventPayload.release(match up {
                Release::Button(released) => union!(
                    BoundaryReleaseOf,
                    BoundaryReleaseOfPayload.button_up(button(released)),
                    Up::ButtonUp
                ),
                Release::Missed =>
                    union!(BoundaryReleaseOf, BoundaryReleaseOfPayload.missed, Up::Missed),
            }),
            Tag::Release
        ),
        Event::LetGo => union!(BoundaryEvent, BoundaryEventPayload.let_go, Tag::LetGo),
        Event::Gone { window: id } => {
            union!(BoundaryEvent, BoundaryEventPayload.gone(window(id)), Tag::Gone)
        }
        Event::Rekeyed { from, to } => union!(
            BoundaryEvent,
            BoundaryEventPayload.rekeyed(abi::BoundaryRekey {
                from: window(from),
                to: window(to)
            }),
            Tag::Rekeyed
        ),
        Event::Seen { window: id, frame } => {
            union!(
                BoundaryEvent,
                BoundaryEventPayload.seen(sighting(id, frame)),
                Tag::Seen
            )
        }
        Event::Ceded { window: id } => {
            union!(BoundaryEvent, BoundaryEventPayload.ceded(window(id)), Tag::Ceded)
        }
        Event::Unseen { window: id } => union!(
            BoundaryEvent,
            BoundaryEventPayload.unseen(window(id)),
            Tag::Unseen
        ),
        Event::Distrust { windows } => {
            let windows: Vec<_> = windows.into_iter().map(window).collect();
            union!(
                BoundaryEvent,
                BoundaryEventPayload.distrust(list(&windows, host)),
                Tag::Distrust
            )
        }
        Event::Arrange { now, want, desires: wanted } => union!(
            BoundaryEvent,
            BoundaryEventPayload.arrange(abi::BoundaryArrangeOf {
                now: now.0,
                want: match want {
                    Want::Arrange => abi::BoundaryWant::Arrange,
                    Want::ArrangePositions => abi::BoundaryWant::ArrangePositions,
                },
                desires: desires(wanted, host),
            }),
            Tag::Arrange
        ),
        Event::Animate { now, desires: wanted } => union!(
            BoundaryEvent,
            BoundaryEventPayload.animate(abi::BoundaryAnimateOf {
                now: now.0,
                desires: desires(wanted, host)
            }),
            Tag::Animate
        ),
        Event::AnimationEnded { now, request } => union!(
            BoundaryEvent,
            BoundaryEventPayload.animation_ended(stamp(now, request)),
            Tag::AnimationEnded
        ),
        Event::AnimationStopped { window: id, request, at } => union!(
            BoundaryEvent,
            BoundaryEventPayload.animation_stopped(abi::BoundaryAnimationStop {
                window: window(id),
                request: request.0,
                at: match at {
                    Some(frame) => union!(
                        BoundaryStoppedAt,
                        BoundaryStoppedAtPayload.stopped_at(rect(frame)),
                        At::StoppedAt
                    ),
                    None => union!(
                        BoundaryStoppedAt,
                        BoundaryStoppedAtPayload.not_published,
                        At::NotPublished
                    ),
                },
            }),
            Tag::AnimationStopped
        ),
        Event::Follow { request, window: id, frame } => union!(
            BoundaryEvent,
            BoundaryEventPayload.follow(abi::BoundaryFollowOf {
                request: request.0,
                window: window(id),
                frame: rect(frame)
            }),
            Tag::Follow
        ),
        Event::Observe {
            now,
            request,
            window: id,
            frame,
            as_of,
        } => union!(
            BoundaryEvent,
            BoundaryEventPayload.observe(abi::BoundaryObservation {
                now: now.0,
                request: request.0,
                window: window(id),
                frame: rect(frame),
                as_of: match as_of {
                    Some(stamped) =>
                        union!(BoundaryAsOf, BoundaryAsOfPayload.as_of(stamped.0), AsOf::AsOf),
                    None => union!(BoundaryAsOf, BoundaryAsOfPayload.unstamped, AsOf::Unstamped),
                },
            }),
            Tag::Observe
        ),
        Event::Tick { now, request } => union!(
            BoundaryEvent,
            BoundaryEventPayload.tick(stamp(now, request)),
            Tag::Tick
        ),
        Event::Forget { window: id } => union!(
            BoundaryEvent,
            BoundaryEventPayload.forget(window(id)),
            Tag::Forget
        ),
        Event::SentOutside { window: id, request } => union!(
            BoundaryEvent,
            BoundaryEventPayload.sent_outside(abi::BoundarySentOutsideOf {
                window: window(id),
                request: request.0
            }),
            Tag::SentOutside
        ),
        Event::WriteFailed {
            now,
            request,
            window: id,
            failed,
        } => union!(
            BoundaryEvent,
            BoundaryEventPayload.write_failed(abi::BoundaryWriteFailure {
                now: now.0,
                request: request.0,
                window: window(id),
                failed: failed.0
            }),
            Tag::WriteFailed
        ),
    }
}

fn from_write(write: &abi::BoundaryWriteEffect) -> Write<Plain> {
    Write::foreign(
        from_window(write.window),
        from_rect(write.frame),
        RequestId(write.request),
    )
}

fn from_effect(effect: &abi::BoundaryEffect) -> Effect<Plain> {
    use abi::BoundaryEffectTag as Tag;
    // SAFETY (each arm): the tag says what the payload is.
    unsafe {
        match effect.tag {
            Tag::Write => Effect::Write(from_write(effect.borrow_payload_write_unchecked())),
            Tag::Animate => {
                let animate = effect.borrow_payload_animate_unchecked();
                Effect::Animate {
                    window: from_window(animate.window),
                    from: from_rect(animate.from),
                    to: from_rect(animate.to),
                    request: RequestId(animate.request),
                }
            }
            Tag::Pending => {
                let pending = effect.borrow_payload_pending_unchecked();
                Effect::Pending {
                    window: from_window(pending.window),
                    target: match pending.target.tag {
                        abi::BoundaryPendingTargetTag::Target => {
                            Some(from_rect(*pending.target.borrow_payload_target_unchecked()))
                        }
                        abi::BoundaryPendingTargetTag::NoTarget => None,
                    },
                }
            }
            Tag::Plan => {
                let plan = effect.borrow_payload_plan_unchecked();
                Effect::Plan(Plan::foreign(
                    RequestId(plan.request),
                    plan.positions.as_slice().iter().map(from_write).collect(),
                    plan.frames.as_slice().iter().map(from_write).collect(),
                ))
            }
            Tag::Queued => Effect::Queued {
                window: from_window(*effect.borrow_payload_queued_unchecked()),
            },
            Tag::Seen => {
                let seen = effect.borrow_payload_seen_unchecked();
                Effect::Seen {
                    window: from_window(seen.window),
                    frame: from_rect(seen.frame),
                }
            }
            Tag::Replied => {
                let replied = effect.borrow_payload_replied_unchecked();
                Effect::Replied {
                    window: from_window(replied.window),
                    reply: match replied.reply {
                        abi::BoundaryReply::NoNews => Reply::NoNews,
                        abi::BoundaryReply::InTransit => Reply::InTransit,
                        abi::BoundaryReply::Acked => Reply::Answered(Answer::Acked),
                        abi::BoundaryReply::Refused => Reply::Answered(Answer::Refused),
                        abi::BoundaryReply::Foreign => Reply::Foreign,
                    },
                }
            }
            Tag::Note => {
                let noted = effect.borrow_payload_note_unchecked();
                Effect::Note {
                    window: from_window(noted.window),
                    note: match noted.note {
                        abi::BoundaryNoteKind::Discarded => Note::Discarded,
                        abi::BoundaryNoteKind::TimedOut => Note::TimedOut,
                        abi::BoundaryNoteKind::GaveUp => Note::GaveUp,
                    },
                }
            }
            Tag::Timer => {
                let armed = effect.borrow_payload_timer_unchecked();
                Effect::Timer(match armed.tag {
                    abi::BoundaryArmedTag::Armed => {
                        Some(Nanos(*armed.borrow_payload_armed_unchecked()))
                    }
                    abi::BoundaryArmedTag::Disarmed => None,
                })
            }
            Tag::Grip => Effect::Grip {
                window: from_window(*effect.borrow_payload_grip_unchecked()),
            },
            Tag::DragBegan => Effect::DragBegan {
                window: from_window(*effect.borrow_payload_drag_began_unchecked()),
            },
            Tag::Ungrip => {
                let ungrip = effect.borrow_payload_ungrip_unchecked();
                Effect::Ungrip {
                    window: from_window(ungrip.window),
                    why: match ungrip.why {
                        abi::BoundaryUngripWhy::Released => Ungrip::Released,
                        abi::BoundaryUngripWhy::LetGo => Ungrip::LetGo,
                        abi::BoundaryUngripWhy::Gone => Ungrip::Gone,
                    },
                    changed: ungrip.changed.as_slice().iter().copied().map(from_window).collect(),
                }
            }
            Tag::Regrip => {
                let regrip = effect.borrow_payload_regrip_unchecked();
                Effect::Regrip {
                    from: from_window(regrip.from),
                    to: from_window(regrip.to),
                }
            }
        }
    }
}

/// The effects Roc decided, read out and released.
pub(crate) fn effects(
    effects: abi::RocList<abi::BoundaryEffect>,
    host: &abi::RocHost,
) -> Vec<Effect<Plain>> {
    let decided = effects.as_slice().iter().map(from_effect).collect();
    // SAFETY: the list is Roc's answer, owned here and read in full above.
    unsafe { abi::decref_list_of_boundary_effect(effects, host) };
    decided
}

// ---------------------------------------------------------------------------------------------
// The machines kept between events. Each machine's box is a type of its own (the glue types
// every box alike), which only that machine's entries make and take; a step takes the box by
// value and gives back its successor, so a box that has been stepped cannot be stepped again.

/// Steps the machine in `slot` by value, putting its successor back: `step` takes the box and
/// returns the next one with the answer. A panic while the slot is moved out aborts, so the
/// moved-out box is never seen (nor dropped twice).
pub(crate) fn in_place<B, A>(slot: &mut B, step: impl FnOnce(B) -> (B, A)) -> A {
    struct AbortOnUnwind;
    impl Drop for AbortOnUnwind {
        fn drop(&mut self) { std::process::abort() }
    }
    let guard = AbortOnUnwind;
    // SAFETY: the box is read out of the slot, stepped, and its successor written back before
    // anything else can reach the slot; a panic in between aborts (the guard), so the slot is
    // never used, nor dropped, while it is moved out.
    let (next, answer) = step(unsafe { std::ptr::read(slot) });
    unsafe { std::ptr::write(slot, next) };
    std::mem::forget(guard);
    answer
}

/// The lifecycle's box, which only Roc can read or free; only the `roc_lifecycle_*` entries
/// make and take one. Dropping it releases the lifecycle.
pub(crate) struct LifecycleBox(abi::RocBox);

impl LifecycleBox {
    pub(crate) fn empty() -> LifecycleBox { LifecycleBox(unsafe { abi::roc_lifecycle_init() }) }

    /// The raw box, handed to Roc: this owner is gone, so its drop does not release it.
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// A reading of `window`'s facts: the lifecycle after it, and the change in its admission.
    pub(crate) fn read(self, window: u64, reading: Reading) -> (LifecycleBox, Option<Change>) {
        let event = abi::BoundaryLifecycleEvent {
            window,
            reading: self::reading(reading),
        };
        // SAFETY: the box is this lifecycle's, given to the step; its successor comes back.
        let stepped = unsafe { abi::roc_lifecycle_step(self.into_raw(), event) };
        (LifecycleBox(stepped.model), from_change(stepped.change))
    }

    /// `window`'s AX element invalidated: whether it had AX state to invalidate.
    pub(crate) fn invalidate(self, window: u64) -> (LifecycleBox, crate::Invalidation) {
        // SAFETY: as in `read`.
        let stepped = unsafe { abi::roc_lifecycle_invalidate(self.into_raw(), window) };
        let invalidation = match stepped.invalidation {
            abi::BoundaryInvalidation::Invalidated => crate::Invalidation::Invalidated,
            abi::BoundaryInvalidation::NoAxState => crate::Invalidation::NoAxState,
        };
        (LifecycleBox(stepped.model), invalidation)
    }

    /// A positive AX observation of `window`: whether it had been invalidated.
    pub(crate) fn revalidate(self, window: u64) -> (LifecycleBox, crate::Revalidation) {
        // SAFETY: as in `read`.
        let stepped = unsafe { abi::roc_lifecycle_revalidate(self.into_raw(), window) };
        let revalidation = match stepped.revalidation {
            abi::BoundaryRevalidation::Revalidated => crate::Revalidation::Revalidated,
            abi::BoundaryRevalidation::NotInvalidated => crate::Revalidation::NotInvalidated,
        };
        (LifecycleBox(stepped.model), revalidation)
    }

    /// Every window with AX state and its presence, in window order.
    pub(crate) fn view(self, host: &abi::RocHost) -> (LifecycleBox, Vec<(u64, Presence)>) {
        // SAFETY: as in `read`; the list is Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_lifecycle_view(self.into_raw()) };
        let mut windows: Vec<(u64, Presence)> = viewed
            .windows
            .as_slice()
            .iter()
            .map(|entry| (entry.window, from_present(entry.presence)))
            .collect();
        unsafe { release_flat(viewed.windows, host) };
        windows.sort_by_key(|&(window, _)| window);
        (LifecycleBox(viewed.model), windows)
    }
}

impl Drop for LifecycleBox {
    fn drop(&mut self) {
        // SAFETY: the box is this lifecycle's and is never used again.
        unsafe { abi::roc_lifecycle_release(self.0) }
    }
}

fn from_present(presence: abi::BoundaryPresent) -> Presence {
    use abi::BoundaryPresentTag as Tag;
    match presence.tag {
        // SAFETY: the tag says the payload is the facts.
        Tag::Live => Presence::Live(from_admission_facts(unsafe {
            *presence.borrow_payload_live_unchecked()
        })),
        // SAFETY: the tag says the payload is the facts.
        Tag::Invalidated => Presence::Invalidated(from_admission_facts(unsafe {
            *presence.borrow_payload_invalidated_unchecked()
        })),
    }
}

// ---------------------------------------------------------------------------------------------
// The workspaces joined, kept between events.

/// The joined workspaces' box, which only Roc can read or free; only the `roc_workspaces_*`
/// entries make and take one. Dropping it releases the workspaces.
pub(crate) struct WorkspacesBox(abi::RocBox);

impl WorkspacesBox {
    pub(crate) fn empty() -> WorkspacesBox { WorkspacesBox(unsafe { abi::roc_workspaces_init() }) }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// A change to the workspaces: the workspaces after it (unchanged if refused), and what the
    /// event met.
    pub(crate) fn step(
        self,
        event: WorkspacesEvent<u64, u64, u64, Claimant>,
    ) -> (WorkspacesBox, Result<(), Refused<u64, u64>>) {
        // SAFETY: the box is these workspaces', given to the step; its successor comes back.
        let stepped = unsafe { abi::roc_workspaces_step(self.into_raw(), joined_event(event)) };
        (WorkspacesBox(stepped.model), from_outcome(&stepped.outcome))
    }

    /// The catalog, every Space's activation, every owned window and each catalogued
    /// workspace's assigned windows.
    pub(crate) fn view(
        self,
        host: &abi::RocHost,
    ) -> (WorkspacesBox, crate::workspaces::WorkspacesView) {
        // SAFETY: as in `step`; the lists are Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_workspaces_view(self.into_raw()) };
        let view = crate::workspaces::WorkspacesView {
            catalog: from_catalog(&viewed.catalog),
            activations: from_activations(&viewed.activations),
            owners: from_owners(&viewed.owners),
            windows: viewed
                .windows
                .as_slice()
                .iter()
                .map(|entry| entry.windows.as_slice().to_vec())
                .collect(),
        };
        unsafe {
            release_flat(viewed.catalog, host);
            release_flat(viewed.activations, host);
            release_flat(viewed.owners, host);
            abi::decref_list_of_boundary_workspace_windows(viewed.windows, host);
        }
        (WorkspacesBox(viewed.model), view)
    }
}

impl Drop for WorkspacesBox {
    fn drop(&mut self) {
        // SAFETY: the box is these workspaces' and is never used again.
        unsafe { abi::roc_workspaces_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// Which window is the main one, kept between events.

fn initiator(initiator: Initiator) -> abi::BoundaryInitiator {
    match initiator {
        Initiator::Rift => abi::BoundaryInitiator::Rift,
        Initiator::Other => abi::BoundaryInitiator::Other,
    }
}

fn from_initiator(initiator: abi::BoundaryInitiator) -> Initiator {
    match initiator {
        abi::BoundaryInitiator::Rift => Initiator::Rift,
        abi::BoundaryInitiator::Other => Initiator::Other,
    }
}

fn app_standing(standing: MainStanding) -> abi::BoundaryAppStanding {
    match standing {
        MainStanding::Frontmost => abi::BoundaryAppStanding::Frontmost,
        MainStanding::Background => abi::BoundaryAppStanding::Background,
    }
}

fn from_app_standing(standing: abi::BoundaryAppStanding) -> MainStanding {
    match standing {
        abi::BoundaryAppStanding::Frontmost => MainStanding::Frontmost,
        abi::BoundaryAppStanding::Background => MainStanding::Background,
    }
}

fn main_window_event(event: MainWindowEvent<u64, u64>) -> abi::BoundaryMainWindowEvent {
    use abi::BoundaryMainWindowEventTag as Tag;
    match event {
        MainWindowEvent::Launched { pid, standing, main_window } => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.launched(abi::BoundaryMainLaunch {
                pid,
                standing: app_standing(standing),
                main_window: maybe_word(main_window),
            }),
            Tag::Launched
        ),
        MainWindowEvent::Terminated(pid) => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.terminated(pid),
            Tag::Terminated
        ),
        MainWindowEvent::Activated(pid, by) => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload
                .activated(abi::BoundaryMainActivation { pid, initiator: initiator(by) }),
            Tag::Activated
        ),
        MainWindowEvent::Deactivated(pid) => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.deactivated(pid),
            Tag::Deactivated
        ),
        MainWindowEvent::GloballyActivated(pid) => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.globally_activated(pid),
            Tag::GloballyActivated
        ),
        MainWindowEvent::GloballyDeactivated(pid) => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.globally_deactivated(pid),
            Tag::GloballyDeactivated
        ),
        MainWindowEvent::MainWindowChanged(pid, window, by) => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.main_window_changed(abi::BoundaryMainWindowChange {
                pid,
                window: maybe_word(window),
                initiator: initiator(by),
            }),
            Tag::MainWindowChanged
        ),
        MainWindowEvent::NativeFocused { pid, window } => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload
                .native_focused(abi::BoundaryFocusedWindow { pid, window }),
            Tag::NativeFocused
        ),
        MainWindowEvent::Replaced { pid, window, replacement } => union!(
            BoundaryMainWindowEvent,
            BoundaryMainWindowEventPayload.replaced(abi::BoundaryMainReplacement {
                pid,
                window,
                replacement: maybe_word(replacement),
            }),
            Tag::Replaced
        ),
    }
}

fn from_native_focus(focus: abi::BoundaryNativeFocus) -> NativeFocus<u64, u64> {
    use abi::{BoundaryNativeFocusTag as Tag, BoundaryReportedFocusTag as Reported};
    match focus.tag {
        Tag::NotYetReported => NativeFocus::NotYetReported,
        Tag::Reported => {
            // SAFETY: the tag says the payload is the reported focus.
            let reported = unsafe { *focus.borrow_payload_reported_unchecked() };
            NativeFocus::Reported(match reported.tag {
                Reported::NoWindow => None,
                Reported::Window => {
                    // SAFETY: the tag says the payload is the window and its app.
                    let focused = unsafe { *reported.borrow_payload_window_unchecked() };
                    Some((focused.pid, focused.window))
                }
            })
        }
    }
}

/// The main windows' box, which only Roc can read or free; only the `roc_main_window_*`
/// entries make and take one. Dropping it releases the main windows.
pub(crate) struct MainWindowsBox(abi::RocBox);

impl MainWindowsBox {
    pub(crate) fn empty() -> MainWindowsBox {
        MainWindowsBox(unsafe { abi::roc_main_window_init() })
    }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// An observed event: the main windows after it, and the window to focus, if it makes one
    /// known.
    pub(crate) fn step(self, event: MainWindowEvent<u64, u64>) -> (MainWindowsBox, Option<u64>) {
        // SAFETY: the box is these main windows', given to the step; its successor comes back.
        let stepped =
            unsafe { abi::roc_main_window_step(self.into_raw(), main_window_event(event)) };
        (MainWindowsBox(stepped.model), from_maybe_word(stepped.focus))
    }

    /// The main window, the native focus, every app in pid order and the globally frontmost
    /// app.
    pub(crate) fn view(
        self,
        host: &abi::RocHost,
    ) -> (MainWindowsBox, crate::main_window::MainWindowsView) {
        // SAFETY: as in `step`; the list is Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_main_window_view(self.into_raw()) };
        let apps = viewed
            .apps
            .as_slice()
            .iter()
            .map(|app| {
                (app.pid, App {
                    standing: from_app_standing(app.standing),
                    last_activation: from_initiator(app.last_activation),
                    main_window: from_maybe_word(app.main_window),
                })
            })
            .collect();
        unsafe { release_flat(viewed.apps, host) };
        let view = crate::main_window::MainWindowsView {
            main_window: from_maybe_word(viewed.main_window),
            native_focus: from_native_focus(viewed.native_focus),
            apps,
            global_frontmost: from_maybe_word(viewed.global_frontmost),
        };
        (MainWindowsBox(viewed.model), view)
    }
}

impl Drop for MainWindowsBox {
    fn drop(&mut self) {
        // SAFETY: the box is these main windows' and is never used again.
        unsafe { abi::roc_main_window_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// Window size constraints.

fn size_observed(observed: Observed) -> abi::BoundarySizeObserved {
    use abi::BoundaryReportedMinTag as Tag;
    abi::BoundarySizeObserved {
        resizable: observed.resizable,
        width: observed.width,
        height: observed.height,
        min: match observed.min {
            Some(min) => union!(
                BoundaryReportedMin,
                BoundaryReportedMinPayload.min(size(min)),
                Tag::Min
            ),
            None => union!(
                BoundaryReportedMin,
                BoundaryReportedMinPayload.no_min,
                Tag::NoMin
            ),
        },
        max_width: observed.max_width,
        max_height: observed.max_height,
    }
}

fn sizes_event(event: ConstraintsEvent<u64, i32>) -> abi::BoundarySizesEvent {
    use abi::BoundarySizesEventTag as Tag;
    match event {
        ConstraintsEvent::Observed {
            window,
            app,
            respect_min_size,
            observed,
        } => union!(
            BoundarySizesEvent,
            BoundarySizesEventPayload.observed(abi::BoundarySizeObservation {
                window,
                pid: app,
                respect_min_size,
                observed: size_observed(observed),
            }),
            Tag::Observed
        ),
        ConstraintsEvent::WidthSet { window, width } => union!(
            BoundarySizesEvent,
            BoundarySizesEventPayload.width_set(abi::BoundarySizeWidth { window, width }),
            Tag::WidthSet
        ),
        ConstraintsEvent::WidthPreserved { window, observed, width } => union!(
            BoundarySizesEvent,
            BoundarySizesEventPayload.width_preserved(abi::BoundarySizePreserve {
                window,
                observed: size_observed(observed),
                width,
            }),
            Tag::WidthPreserved
        ),
        ConstraintsEvent::Retired(window) => union!(
            BoundarySizesEvent,
            BoundarySizesEventPayload.retired(window),
            Tag::Retired
        ),
        ConstraintsEvent::Replaced { from, to } => union!(
            BoundarySizesEvent,
            BoundarySizesEventPayload.replaced(abi::BoundarySizeReplacement { from, to }),
            Tag::Replaced
        ),
        ConstraintsEvent::AppQuit(app) => union!(
            BoundarySizesEvent,
            BoundarySizesEventPayload.app_quit(app),
            Tag::AppQuit
        ),
    }
}

/// A size Roc gives back: normalized, so finite and not negative.
fn from_size(size: abi::BoundarySize) -> Size {
    Size::reported(size.width, size.height).unwrap_or(Size::ZERO)
}

fn from_window_constraints(c: abi::BoundaryWindowConstraints) -> WindowConstraints {
    use abi::BoundarySizingTag as Tag;
    // SAFETY: each arm reads the payload its tag names.
    let sizing = match c.sizing.tag {
        Tag::Fixed => Sizing::Fixed {
            min: from_size(unsafe { *c.sizing.borrow_payload_fixed_unchecked() }),
        },
        Tag::Resizable => Sizing::Resizable {
            advisory_min: from_size(unsafe { *c.sizing.borrow_payload_resizable_unchecked() }),
        },
        Tag::ResizableAtLeastMin => Sizing::ResizableAtLeastMin {
            min: from_size(unsafe { *c.sizing.borrow_payload_resizable_at_least_min_unchecked() }),
        },
    };
    WindowConstraints {
        sizing,
        locked_width: c.locked_width,
        locked_height: c.locked_height,
        max_width: c.max_width,
        max_height: c.max_height,
    }
}

/// The constraints machine's box, which only Roc can read or free; only the `roc_sizes_*`
/// entries make and take one. Dropping it releases the machine.
pub(crate) struct SizesBox(abi::RocBox);

impl SizesBox {
    pub(crate) fn empty() -> SizesBox { SizesBox(unsafe { abi::roc_sizes_init() }) }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// An observed event: the machine after it, and whether the records or app minimums changed.
    pub(crate) fn step(self, event: ConstraintsEvent<u64, i32>) -> (SizesBox, bool) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back.
        let stepped = unsafe { abi::roc_sizes_step(self.into_raw(), sizes_event(event)) };
        (SizesBox(stepped.model), stepped.changed)
    }

    /// Every record and app minimum (in word order) and the revision.
    pub(crate) fn view(self, host: &abi::RocHost) -> (SizesBox, Constraints<u64, i32>) {
        // SAFETY: as in `step`; the lists are Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_sizes_view(self.into_raw()) };
        let windows: Vec<_> = viewed
            .windows
            .as_slice()
            .iter()
            .map(|record| (record.window, from_window_constraints(record.constraints)))
            .collect();
        let minimums: Vec<_> = viewed
            .app_minimums
            .as_slice()
            .iter()
            .map(|m| (m.pid, from_size(m.min)))
            .collect();
        unsafe {
            release_flat(viewed.windows, host);
            release_flat(viewed.app_minimums, host);
        }
        let view = Constraints::from_parts(windows, minimums, viewed.revision);
        (SizesBox(viewed.model), view)
    }
}

impl Drop for SizesBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_sizes_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The display memory.

fn display_event(event: DisplayEvent<u64, u64>) -> abi::BoundaryDisplayEvent {
    use abi::BoundaryDisplayEventTag as Tag;
    match event {
        DisplayEvent::Shown { space, display, last } => union!(
            BoundaryDisplayEvent,
            BoundaryDisplayEventPayload.shown(abi::BoundaryDisplayShown {
                space,
                display,
                last: match last {
                    LastSpace::Follow => abi::BoundaryLastSpace::Follow,
                    LastSpace::Hold => abi::BoundaryLastSpace::Hold,
                },
            }),
            Tag::Shown
        ),
        DisplayEvent::Hidden(space) => union!(
            BoundaryDisplayEvent,
            BoundaryDisplayEventPayload.hidden(space),
            Tag::Hidden
        ),
        DisplayEvent::Remapped { from, to } => union!(
            BoundaryDisplayEvent,
            BoundaryDisplayEventPayload.remapped(abi::BoundaryDisplayRemap { from, to }),
            Tag::Remapped
        ),
        DisplayEvent::Forgotten(space) => union!(
            BoundaryDisplayEvent,
            BoundaryDisplayEventPayload.forgotten(space),
            Tag::Forgotten
        ),
    }
}

/// The display memory's box, which only Roc can read or free; only the `roc_display_memory_*`
/// entries make and take one. Dropping it releases the machine.
pub(crate) struct DisplayMemoryBox(abi::RocBox);

impl DisplayMemoryBox {
    pub(crate) fn empty() -> DisplayMemoryBox {
        DisplayMemoryBox(unsafe { abi::roc_display_memory_init() })
    }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// An event: the machine after it, and whether either map changed.
    pub(crate) fn step(self, event: DisplayEvent<u64, u64>) -> (DisplayMemoryBox, bool) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back.
        let stepped =
            unsafe { abi::roc_display_memory_step(self.into_raw(), display_event(event)) };
        (DisplayMemoryBox(stepped.model), stepped.changed)
    }

    /// Each Space's display and each display's last Space.
    pub(crate) fn view(self, host: &abi::RocHost) -> (DisplayMemoryBox, DisplayMemory<u64, u64>) {
        // SAFETY: as in `step`; the lists are Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_display_memory_view(self.into_raw()) };
        let view = DisplayMemory::from_parts(
            viewed.displays.as_slice().iter().map(|e| (e.space, e.display)),
            viewed.last_spaces.as_slice().iter().map(|e| (e.display, e.space)),
        );
        unsafe {
            release_flat(viewed.displays, host);
            release_flat(viewed.last_spaces, host);
        }
        (DisplayMemoryBox(viewed.model), view)
    }
}

impl Drop for DisplayMemoryBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_display_memory_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The cameras.

/// The cameras as words: layouts, columns and windows.
pub(crate) type WordCameras = cam::Cameras<u64, u64, u64>;
type WordCamera = cam::Camera<u64, u64>;

fn cam_spring(s: cam::Spring) -> abi::BoundaryCamSpring {
    abi::BoundaryCamSpring {
        from: s.from,
        target: s.target,
        velocity: s.velocity,
        current: s.current,
        current_velocity: s.current_velocity,
        started: s.started.0,
        sampled: s.sampled.0,
    }
}

fn cam_bookmark(b: cam::Bookmark<u64>) -> abi::BoundaryCamBookmark {
    abi::BoundaryCamBookmark {
        column: b.column,
        relative_offset: b.relative_offset,
    }
}

fn cam_maybe_bookmark(b: Option<cam::Bookmark<u64>>) -> abi::BoundaryMaybeBookmark {
    use abi::BoundaryMaybeBookmarkTag as Tag;
    match b {
        Some(b) => union!(
            BoundaryMaybeBookmark,
            BoundaryMaybeBookmarkPayload.bookmark(cam_bookmark(b)),
            Tag::Bookmark
        ),
        None => union!(
            BoundaryMaybeBookmark,
            BoundaryMaybeBookmarkPayload.no_bookmark,
            Tag::NoBookmark
        ),
    }
}

fn cam_motion(m: cam::Motion) -> abi::BoundaryCamMotion {
    use abi::BoundaryCamMotionTag as Tag;
    match m {
        cam::Motion::Static(o) => {
            union!(
                BoundaryCamMotion,
                BoundaryCamMotionPayload.r#static(o),
                Tag::Static
            )
        }
        cam::Motion::Pending { from, target } => union!(
            BoundaryCamMotion,
            BoundaryCamMotionPayload.pending(abi::BoundaryCamPending { from, target }),
            Tag::Pending
        ),
        cam::Motion::Animation(s) => union!(
            BoundaryCamMotion,
            BoundaryCamMotionPayload.animation(cam_spring(s)),
            Tag::Animation
        ),
    }
}

fn cam_viewport(v: cam::Viewport) -> abi::BoundaryCamViewport {
    use abi::BoundaryCamViewportTag as Tag;
    match v {
        cam::Viewport::Uninitialized => {
            union!(
                BoundaryCamViewport,
                BoundaryCamViewportPayload.uninitialized,
                Tag::Uninitialized
            )
        }
        cam::Viewport::Gesture(o) => {
            union!(
                BoundaryCamViewport,
                BoundaryCamViewportPayload.gesture(o),
                Tag::Gesture
            )
        }
        cam::Viewport::Resting(rest, motion) => union!(
            BoundaryCamViewport,
            BoundaryCamViewportPayload.resting(abi::BoundaryCamResting {
                rest: match rest {
                    cam::Rest::At => abi::BoundaryCamRest::At,
                    cam::Rest::Centred => abi::BoundaryCamRest::Centred,
                },
                motion: cam_motion(motion),
            }),
            Tag::Resting
        ),
    }
}

/// A Rust camera as Roc holds it (a seed: loaded or restored).
fn cam_camera(c: &WordCamera, host: &abi::RocHost) -> abi::BoundaryCamCamera {
    use abi::BoundaryCamShowingTag as Tag;
    let showing = match *c.showing() {
        cam::Showing::Strip => {
            union!(BoundaryCamShowing, BoundaryCamShowingPayload.strip, Tag::Strip)
        }
        cam::Showing::Fullscreen { window, return_to } => union!(
            BoundaryCamShowing,
            BoundaryCamShowingPayload.fullscreen(abi::BoundaryCamOwed {
                window,
                return_to: cam_bookmark(return_to),
            }),
            Tag::Fullscreen
        ),
    };
    abi::BoundaryCamCamera {
        viewport: cam_viewport(*c.viewport()),
        motion: cam_history(c.motion(), host),
        transient_restore: cam_maybe_bookmark(c.transient_restore()),
        showing,
        restored_view: cam_maybe_bookmark(c.restored_view()),
    }
}

fn cam_history(h: &cam::MotionHistory, host: &abi::RocHost) -> abi::BoundaryCamHistory {
    let samples: Vec<_> = h
        .samples()
        .map(|(time, delta)| abi::BoundaryCamSample { time: time.0, delta })
        .collect();
    abi::BoundaryCamHistory {
        samples: list(&samples, host),
        overscroll: h.overscroll(),
    }
}

fn cam_spans(spans: &cam::Spans<u64>, host: &abi::RocHost) -> abi::BoundaryCamSpans {
    let columns: Vec<_> = (spans.columns.iter())
        .map(|c| abi::BoundaryCamSpan {
            id: c.id,
            world_x: c.world_x,
            width: c.width,
        })
        .collect();
    let snaps: Vec<_> = (spans.snaps.iter())
        .map(|s| abi::BoundaryCamSnap {
            offset: s.offset,
            column: s.column,
        })
        .collect();
    abi::BoundaryCamSpans {
        columns: list(&columns, host),
        low: spans.bounds.0,
        high: spans.bounds.1,
        view: spans.view,
        snaps: list(&snaps, host),
    }
}

fn cam_maybe_spans(
    spans: Option<&cam::Spans<u64>>,
    host: &abi::RocHost,
) -> abi::BoundaryMaybeSpans {
    use abi::BoundaryMaybeSpansTag as Tag;
    match spans {
        Some(spans) => union!(
            BoundaryMaybeSpans,
            BoundaryMaybeSpansPayload.spans(cam_spans(spans, host)),
            Tag::Spans
        ),
        None => union!(
            BoundaryMaybeSpans,
            BoundaryMaybeSpansPayload.no_spans,
            Tag::NoSpans
        ),
    }
}

fn cam_facts(facts: &cam::Facts<u64, u64>, host: &abi::RocHost) -> abi::BoundaryCamFacts {
    let columns: Vec<_> = (facts.columns.iter())
        .map(|c| abi::BoundaryCamFactColumn {
            id: c.id,
            windows: list(&c.windows, host),
        })
        .collect();
    let fullscreen: Vec<u64> = facts.fullscreen.iter().copied().collect();
    abi::BoundaryCamFacts {
        columns: list(&columns, host),
        active_column: facts.active_column as u64,
        selected: maybe_word(facts.selected),
        fullscreen: list(&fullscreen, host),
    }
}

fn cam_settings(settings: cam::CameraSettings) -> abi::BoundaryCamSettings {
    abi::BoundaryCamSettings {
        alignment: match settings.alignment {
            cam::Alignment::Left => abi::BoundaryCamAlignment::Left,
            cam::Alignment::Center => abi::BoundaryCamAlignment::Center,
            cam::Alignment::Right => abi::BoundaryCamAlignment::Right,
        },
        navigation: match settings.navigation {
            cam::Navigation::Niri => abi::BoundaryCamNavigation::Niri,
            cam::Navigation::Anchored => abi::BoundaryCamNavigation::Anchored,
        },
    }
}

fn camera_event(
    event: cam::CameraEvent<u64, u64>,
    host: &abi::RocHost,
) -> abi::BoundaryCameraEvent {
    use abi::BoundaryCameraEventTag as Tag;
    use cam::CameraEvent as E;
    let ms = |spans: &Option<cam::Spans<u64>>| cam_maybe_spans(spans.as_ref(), host);
    match event {
        E::Prepared {
            before,
            spans,
            facts,
            settings,
            now,
        } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.prepared(abi::BoundaryCamPrepared {
                before: ms(&before),
                spans: cam_spans(&spans, host),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
                now: now.0,
            }),
            Tag::Prepared
        ),
        E::Rebuilt { spans, facts, hold, now } => {
            use abi::BoundaryMaybeHeldTag as H;
            let hold = match hold {
                Some(h) => union!(
                    BoundaryMaybeHeld,
                    BoundaryMaybeHeldPayload.hold(abi::BoundaryCamHeld {
                        window: maybe_word(h.window),
                        column: h.column,
                        x: h.x,
                    }),
                    H::Hold
                ),
                None => union!(BoundaryMaybeHeld, BoundaryMaybeHeldPayload.no_hold, H::NoHold),
            };
            union!(
                BoundaryCameraEvent,
                BoundaryCameraEventPayload.rebuilt(abi::BoundaryCamRebuilt {
                    spans: ms(&spans),
                    facts: cam_facts(&facts, host),
                    hold,
                    now: now.0,
                }),
                Tag::Rebuilt
            )
        }
        E::Revealed { spans, facts, settings } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.revealed(abi::BoundaryCamRevealed {
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
            }),
            Tag::Revealed
        ),
        E::Centred { spans, facts } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.centred(abi::BoundaryCamAt {
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
            }),
            Tag::Centred
        ),
        E::Inserting { spans, facts } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.inserting(abi::BoundaryCamAt {
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
            }),
            Tag::Inserting
        ),
        E::WindowRemoved {
            active_removed,
            column_removed,
            spans,
            facts,
            settings,
        } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.window_removed(abi::BoundaryCamRemoved {
                active_removed,
                column_removed,
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
            }),
            Tag::WindowRemoved
        ),
        E::Selected {
            column_changed,
            spans,
            facts,
            settings,
        } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.selected(abi::BoundaryCamSelected {
                column_changed,
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
            }),
            Tag::Selected
        ),
        E::Followed { spans, facts, settings } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.followed(abi::BoundaryCamRevealed {
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
            }),
            Tag::Followed
        ),
        E::TransientForgotten => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.transient_forgotten,
            Tag::TransientForgotten
        ),
        E::ViewForgotten => {
            union!(
                BoundaryCameraEvent,
                BoundaryCameraEventPayload.view_forgotten,
                Tag::ViewForgotten
            )
        }
        E::Replaced { from, to } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.replaced(abi::BoundaryCamPair { from, to }),
            Tag::Replaced
        ),
        E::FullscreenLeft { window, spans, facts } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.fullscreen_left(abi::BoundaryCamLeft {
                window,
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
            }),
            Tag::FullscreenLeft
        ),
        E::FullscreenEntered { window, spans, before, after } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.fullscreen_entered(abi::BoundaryCamEntered {
                window,
                spans: ms(&spans),
                before: cam_facts(&before, host),
                after: cam_facts(&after, host),
            }),
            Tag::FullscreenEntered
        ),
        E::Finished => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.finished,
            Tag::Finished
        ),
        E::Presented { presented, motion, ended } => {
            use abi::BoundaryCamPresentedTag as P;
            let presented = match presented {
                cam::Presented::Gesture(o) => {
                    union!(
                        BoundaryCamPresented,
                        BoundaryCamPresentedPayload.gesture(o),
                        P::Gesture
                    )
                }
                cam::Presented::Still(o) => {
                    union!(
                        BoundaryCamPresented,
                        BoundaryCamPresentedPayload.still(o),
                        P::Still
                    )
                }
                cam::Presented::Moving(s) => union!(
                    BoundaryCamPresented,
                    BoundaryCamPresentedPayload.moving(cam_spring(s)),
                    P::Moving
                ),
            };
            union!(
                BoundaryCameraEvent,
                BoundaryCameraEventPayload.presented(abi::BoundaryCamPresentedEvent {
                    presented,
                    motion: cam_history(&motion, host),
                    ended: match ended {
                        cam::Ended::No => abi::BoundaryCamEnded::No,
                        cam::Ended::Yes => abi::BoundaryCamEnded::Yes,
                    },
                }),
                Tag::Presented
            )
        }
        E::ScrollBy { delta, spans, facts, gap } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.scroll_by(abi::BoundaryCamScroll {
                delta,
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                gap,
            }),
            Tag::ScrollBy
        ),
        E::GestureBegan { now, spans, facts } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.gesture_began(abi::BoundaryCamBegan {
                now: now.0,
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
            }),
            Tag::GestureBegan
        ),
        E::GestureMoved { delta, at, spans } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.gesture_moved(abi::BoundaryCamMoved {
                delta,
                at: at.0,
                spans: ms(&spans),
            }),
            Tag::GestureMoved
        ),
        E::GestureEnded {
            at,
            animate,
            started,
            spans,
            facts,
            settings,
        } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.gesture_ended(abi::BoundaryCamEndedGesture {
                at: at.0,
                animate,
                started: started.0,
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
            }),
            Tag::GestureEnded
        ),
        E::GestureCancelled { spans } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.gesture_cancelled(ms(&spans)),
            Tag::GestureCancelled
        ),
        E::Snapped { spans, facts, settings } => union!(
            BoundaryCameraEvent,
            BoundaryCameraEventPayload.snapped(abi::BoundaryCamRevealed {
                spans: ms(&spans),
                facts: cam_facts(&facts, host),
                settings: cam_settings(settings),
            }),
            Tag::Snapped
        ),
    }
}

fn cameras_event(
    event: cam::CamerasEvent<u64, u64, u64>,
    host: &abi::RocHost,
) -> abi::BoundaryCamerasEvent {
    use abi::BoundaryCamerasEventTag as Tag;
    match event {
        cam::CamerasEvent::Created(layout) => {
            union!(
                BoundaryCamerasEvent,
                BoundaryCamerasEventPayload.created(layout),
                Tag::Created
            )
        }
        cam::CamerasEvent::Cloned { from, to, spans } => union!(
            BoundaryCamerasEvent,
            BoundaryCamerasEventPayload.cloned(abi::BoundaryCamClone {
                from,
                to,
                spans: cam_maybe_spans(spans.as_ref(), host),
            }),
            Tag::Cloned
        ),
        cam::CamerasEvent::Removed(layout) => {
            union!(
                BoundaryCamerasEvent,
                BoundaryCamerasEventPayload.removed(layout),
                Tag::Removed
            )
        }
        cam::CamerasEvent::Seeded { layout, camera } => union!(
            BoundaryCamerasEvent,
            BoundaryCamerasEventPayload.seeded(abi::BoundaryCamSeed {
                layout,
                camera: cam_camera(&camera, host),
            }),
            Tag::Seeded
        ),
        cam::CamerasEvent::Camera(layout, event) => union!(
            BoundaryCamerasEvent,
            BoundaryCamerasEventPayload.camera(abi::BoundaryCamLayoutEvent {
                layout,
                event: camera_event(event, host),
            }),
            Tag::Camera
        ),
    }
}

fn from_cam_spring(s: &abi::BoundaryCamSpring) -> cam::Spring {
    cam::Spring {
        from: s.from,
        target: s.target,
        velocity: s.velocity,
        current: s.current,
        current_velocity: s.current_velocity,
        started: cam::Time(s.started),
        sampled: cam::Time(s.sampled),
    }
}

fn from_cam_viewport(v: &abi::BoundaryCamViewport) -> cam::Viewport {
    use abi::{BoundaryCamMotionTag as M, BoundaryCamViewportTag as Tag};
    // SAFETY: each arm reads the payload its tag names.
    match v.tag {
        Tag::Uninitialized => cam::Viewport::Uninitialized,
        Tag::Gesture => cam::Viewport::Gesture(unsafe { *v.borrow_payload_gesture_unchecked() }),
        Tag::Resting => {
            let r = unsafe { v.borrow_payload_resting_unchecked() };
            let rest = match r.rest {
                abi::BoundaryCamRest::At => cam::Rest::At,
                abi::BoundaryCamRest::Centred => cam::Rest::Centred,
            };
            let motion = match r.motion.tag {
                M::Static => {
                    cam::Motion::Static(unsafe { *r.motion.borrow_payload_static_unchecked() })
                }
                M::Pending => {
                    let p = unsafe { r.motion.borrow_payload_pending_unchecked() };
                    cam::Motion::Pending { from: p.from, target: p.target }
                }
                M::Animation => cam::Motion::Animation(from_cam_spring(unsafe {
                    r.motion.borrow_payload_animation_unchecked()
                })),
            };
            cam::Viewport::Resting(rest, motion)
        }
    }
}

fn from_cam_bookmark(b: &abi::BoundaryMaybeBookmark) -> Option<cam::Bookmark<u64>> {
    match b.tag {
        abi::BoundaryMaybeBookmarkTag::NoBookmark => None,
        abi::BoundaryMaybeBookmarkTag::Bookmark => {
            // SAFETY: the tag says the payload is the bookmark.
            let b = unsafe { b.borrow_payload_bookmark_unchecked() };
            Some(cam::Bookmark {
                column: b.column,
                relative_offset: b.relative_offset,
            })
        }
    }
}

fn from_cam_camera(c: &abi::BoundaryCamCamera) -> WordCamera {
    let motion = cam::MotionHistory::from_parts(
        c.motion.samples.as_slice().iter().map(|s| (cam::Time(s.time), s.delta)),
        c.motion.overscroll,
    );
    let showing = match c.showing.tag {
        abi::BoundaryCamShowingTag::Strip => cam::Showing::Strip,
        abi::BoundaryCamShowingTag::Fullscreen => {
            // SAFETY: the tag says the payload is the return owed.
            let owed = unsafe { c.showing.borrow_payload_fullscreen_unchecked() };
            cam::Showing::Fullscreen {
                window: owed.window,
                return_to: cam::Bookmark {
                    column: owed.return_to.column,
                    relative_offset: owed.return_to.relative_offset,
                },
            }
        }
    };
    cam::Camera::from_parts(
        from_cam_viewport(&c.viewport),
        motion,
        from_cam_bookmark(&c.transient_restore),
        showing,
        from_cam_bookmark(&c.restored_view),
    )
}

fn from_cam_answer(a: &abi::BoundaryCamAnswer) -> cam::Answer<u64> {
    use abi::BoundaryCamAnswerTag as Tag;
    // SAFETY: each arm reads the payload its tag names.
    match a.tag {
        Tag::Nothing => cam::Answer::Nothing,
        Tag::Activate => cam::Answer::Activate(unsafe { *a.borrow_payload_activate_unchecked() }),
        Tag::Began => cam::Answer::Began(unsafe { *a.borrow_payload_began_unchecked() }),
        Tag::Moved => cam::Answer::Moved(unsafe { *a.borrow_payload_moved_unchecked() }),
        Tag::Excess => {
            let e = unsafe { a.borrow_payload_excess_unchecked() };
            let edge = match e.edge {
                abi::BoundaryCamEdge::Left => cam::Edge::Left,
                abi::BoundaryCamEdge::Right => cam::Edge::Right,
            };
            cam::Answer::Excess(edge, e.columns)
        }
        Tag::Released => {
            let r = unsafe { a.borrow_payload_released_unchecked() };
            cam::Answer::Released(cam::Release {
                column: r.column,
                offset: r.offset,
                from_offset: r.from_offset,
                velocity: r.velocity,
            })
        }
    }
}

/// The cameras' box, which only Roc can read or free; only the `roc_cameras_*` entries make and
/// take one. Dropping it releases the machine.
pub(crate) struct CamerasBox(abi::RocBox);

impl CamerasBox {
    pub(crate) fn empty() -> CamerasBox { CamerasBox(unsafe { abi::roc_cameras_init() }) }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// An event: the machine after it, and what the camera answered.
    pub(crate) fn step(
        self,
        event: cam::CamerasEvent<u64, u64, u64>,
        host: &abi::RocHost,
    ) -> (CamerasBox, cam::Answer<u64>) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back. The
        // answer is plain data.
        let stepped = unsafe { abi::roc_cameras_step(self.into_raw(), cameras_event(event, host)) };
        let answer = from_cam_answer(&stepped.answer);
        (CamerasBox(stepped.model), answer)
    }

    /// Every layout's camera.
    pub(crate) fn view(self, host: &abi::RocHost) -> (CamerasBox, WordCameras) {
        // SAFETY: as in `step`; the list is Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_cameras_view(self.into_raw()) };
        let view = cam::Cameras::from_parts(
            viewed.cameras.as_slice().iter().map(|e| (e.layout, from_cam_camera(&e.camera))),
        );
        // The deep release: each camera's motion history holds a list of its own.
        unsafe { abi::decref_list_of_boundary_cam_entry(viewed.cameras, host) };
        (CamerasBox(viewed.model), view)
    }
}

impl Drop for CamerasBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_cameras_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's display and departure choices.

pub(crate) fn engine_display_question(
    question: rift_core::display_memory::DisplayQuestion<u64, u64>,
    host: &abi::RocHost,
) -> abi::BoundaryDisplayQuestion {
    use abi::BoundaryDisplayQuestionTag as Tag;
    use rift_core::display_memory::{DisplayQuestion as Q, Homed};
    use rift_core::native_memory::Origin;
    match question {
        Q::Rehomed(ask) => {
            let on_space: Vec<_> = (ask.0.iter())
                .map(|&(workspace, homed)| abi::BoundaryWorkspaceHomed {
                    workspace,
                    homed: match homed {
                        Homed::Homed => abi::BoundaryHomedWire::Homed,
                        Homed::Homeless => abi::BoundaryHomedWire::Homeless,
                    },
                })
                .collect();
            union!(
                BoundaryDisplayQuestion,
                BoundaryDisplayQuestionPayload.rehomed(list(&on_space, host)),
                Tag::Rehomed
            )
        }
        Q::Resync(ask) => union!(
            BoundaryDisplayQuestion,
            BoundaryDisplayQuestionPayload.resync(abi::BoundaryResyncQuestion {
                changed: ask.changed,
                rehomed: ask.rehomed as u64,
            }),
            Tag::Resync
        ),
        Q::Move(ask) => {
            let origin = match ask.origin {
                Origin::Unassigned => union!(
                    BoundaryOriginWire,
                    BoundaryOriginWirePayload.unassigned,
                    abi::BoundaryOriginWireTag::Unassigned
                ),
                Origin::On(space) => union!(
                    BoundaryOriginWire,
                    BoundaryOriginWirePayload.on(space),
                    abi::BoundaryOriginWireTag::On
                ),
            };
            union!(
                BoundaryDisplayQuestion,
                BoundaryDisplayQuestionPayload
                    .r#move(abi::BoundaryMoveQuestion { origin, target: ask.target }),
                Tag::Move
            )
        }
    }
}

pub(crate) fn engine_display_choice(
    choice: abi::BoundaryDisplayChoice,
    host: &abi::RocHost,
) -> rift_core::display_memory::DisplayChoice<u64> {
    use abi::BoundaryDisplayChoiceTag as Tag;
    use rift_core::display_memory::{DisplayChoice as C, Resync};
    use rift_core::native_memory::Move;
    // SAFETY: each arm reads the payload its tag names.
    match choice.tag {
        Tag::Rehomed => {
            let ids = unsafe { *choice.borrow_payload_rehomed_unchecked() };
            let words = ids.as_slice().to_vec();
            // SAFETY: the list is Roc's answer, owned here and read in full above.
            unsafe { release_flat(ids, host) };
            C::Rehomed(words)
        }
        Tag::Resync => C::Resync(match unsafe { *choice.borrow_payload_resync_unchecked() } {
            abi::BoundaryResyncWire::Resync => Resync::Resync,
            abi::BoundaryResyncWire::Unchanged => Resync::Unchanged,
        }),
        Tag::Move => C::Move(match unsafe { *choice.borrow_payload_move_unchecked() } {
            abi::BoundaryNativeMoveWire::Departure => Move::Departure,
            abi::BoundaryNativeMoveWire::Within => Move::Within,
            abi::BoundaryNativeMoveWire::Unassigned => Move::Unassigned,
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// The layout pass's floating geometry.

fn maybe_extent(size: Option<rift_core::parking::Extent>) -> abi::BoundaryMaybeExtent {
    use abi::BoundaryMaybeExtentTag as Tag;
    match size {
        Some(size) => union!(
            BoundaryMaybeExtent,
            BoundaryMaybeExtentPayload
                .some_extent(abi::BoundaryExtentWire { w: size.w, h: size.h }),
            Tag::SomeExtent
        ),
        None => union!(
            BoundaryMaybeExtent,
            BoundaryMaybeExtentPayload.no_extent,
            Tag::NoExtent
        ),
    }
}

pub(crate) fn engine_geometry_question(
    question: rift_core::floats::GeometryQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryGeometryQuestion {
    use abi::BoundaryGeometryQuestionTag as Tag;
    use rift_core::floats::GeometryQuestion as Q;
    let screens = |screens: &[Rect]| {
        let screens: Vec<_> = screens.iter().copied().map(rect).collect();
        list(&screens, host)
    };
    match question {
        Q::Floating(ask) => union!(
            BoundaryGeometryQuestion,
            BoundaryGeometryQuestionPayload.floating(abi::BoundaryFloatingFrameQuestion {
                screen: rect(ask.screen),
                was: maybe_rect(ask.was),
                size_now: maybe_extent(ask.size_now),
                screens: screens(&ask.screens),
            }),
            Tag::Floating
        ),
        Q::Fullscreen(ask) => union!(
            BoundaryGeometryQuestion,
            BoundaryGeometryQuestionPayload.fullscreen(abi::BoundaryFullscreenFrameQuestion {
                kind: float_fullscreen(ask.kind),
                screen: rect(ask.screen),
                gaps: gaps(ask.gaps),
            }),
            Tag::Fullscreen
        ),
        Q::Inactive(ask) => union!(
            BoundaryGeometryQuestion,
            BoundaryGeometryQuestionPayload.inactive(abi::BoundaryInactiveFrameQuestion {
                screen: rect(ask.screen),
                size_now: maybe_extent(ask.size_now),
                screens: screens(&ask.screens),
            }),
            Tag::Inactive
        ),
        Q::Shown(ask) => union!(
            BoundaryGeometryQuestion,
            BoundaryGeometryQuestionPayload.shown(abi::BoundaryShownQuestion {
                screen: rect(ask.screen),
                frame: rect(ask.frame),
                screens: screens(&ask.screens),
            }),
            Tag::Shown
        ),
    }
}

pub(crate) fn engine_geometry_choice(
    choice: abi::BoundaryGeometryChoice,
) -> rift_core::floats::GeometryChoice {
    use abi::BoundaryGeometryChoiceTag as Tag;
    use rift_core::floats::GeometryChoice as C;
    use rift_core::parking::Visibility;
    // SAFETY: each arm reads the payload its tag names; no payload holds anything refcounted.
    match choice.tag {
        Tag::Floating => {
            C::Floating(from_rect(unsafe { *choice.borrow_payload_floating_unchecked() }))
        }
        Tag::Fullscreen => C::Fullscreen(from_rect(unsafe {
            *choice.borrow_payload_fullscreen_unchecked()
        })),
        Tag::Inactive => {
            C::Inactive(from_rect(unsafe { *choice.borrow_payload_inactive_unchecked() }))
        }
        Tag::Shown => C::Shown(match unsafe { *choice.borrow_payload_shown_unchecked() } {
            abi::BoundaryVisibilityWire::Shown => Visibility::Shown,
            abi::BoundaryVisibilityWire::Parked => Visibility::Parked,
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's mode and restructuring choices.

fn mode_wire(mode: rift_core::mode_switch::Mode) -> abi::BoundaryModeWire {
    use rift_core::mode_switch::Mode;
    match mode {
        Mode::Traditional => abi::BoundaryModeWire::Traditional,
        Mode::Bsp => abi::BoundaryModeWire::Bsp,
        Mode::Stack => abi::BoundaryModeWire::Stack,
        Mode::MasterStack => abi::BoundaryModeWire::MasterStack,
        Mode::Scrolling => abi::BoundaryModeWire::Scrolling,
        Mode::Floating => abi::BoundaryModeWire::Floating,
    }
}

fn widths_wire(widths: rift_core::mode_switch::Widths) -> abi::BoundaryWidthsWire {
    use rift_core::mode_switch::Widths;
    match widths {
        Widths::Preserve => abi::BoundaryWidthsWire::Preserve,
        Widths::Free => abi::BoundaryWidthsWire::Free,
    }
}

fn from_widths_wire(widths: abi::BoundaryWidthsWire) -> rift_core::mode_switch::Widths {
    use rift_core::mode_switch::Widths;
    match widths {
        abi::BoundaryWidthsWire::Preserve => Widths::Preserve,
        abi::BoundaryWidthsWire::Free => Widths::Free,
    }
}

pub(crate) fn engine_mode_question(
    question: rift_core::mode_switch::ModeQuestion<u64>,
    host: &abi::RocHost,
) -> abi::BoundaryModeQuestion {
    use abi::BoundaryModeQuestionTag as Tag;
    use rift_core::mode_switch::{DefaultMode, Laid, ModeQuestion as Q, Parent};
    match question {
        Q::Switch(facts) => {
            let laid_out = match facts.laid_out {
                Laid::Unselected(windows) => union!(
                    BoundaryLaidWire,
                    BoundaryLaidWirePayload.unselected(list(&windows, host)),
                    abi::BoundaryLaidWireTag::Unselected
                ),
                Laid::Selected { before, selected, after } => union!(
                    BoundaryLaidWire,
                    BoundaryLaidWirePayload.selected(abi::BoundaryLaidSelected {
                        before: list(&before, host),
                        selected,
                        after: list(&after, host),
                    }),
                    abi::BoundaryLaidWireTag::Selected
                ),
            };
            union!(
                BoundaryModeQuestion,
                BoundaryModeQuestionPayload.switch(abi::BoundarySwitchFactsWire {
                    current: mode_wire(facts.current),
                    desired: mode_wire(facts.desired),
                    laid_out,
                    unlaid: list(&facts.unlaid, host),
                    floating: list(&facts.floating, host),
                    widths: widths_wire(facts.widths),
                }),
                Tag::Switch
            )
        }
        Q::Resettle(ask) => {
            let previous = match ask.previous {
                Some(mode) => union!(
                    BoundaryMaybeMode,
                    BoundaryMaybeModePayload.some_mode(mode_wire(mode)),
                    abi::BoundaryMaybeModeTag::SomeMode
                ),
                None => union!(
                    BoundaryMaybeMode,
                    BoundaryMaybeModePayload.no_mode,
                    abi::BoundaryMaybeModeTag::NoMode
                ),
            };
            union!(
                BoundaryModeQuestion,
                BoundaryModeQuestionPayload.resettle(abi::BoundaryResettleQuestion {
                    default: match ask.default {
                        DefaultMode::Changed => abi::BoundaryDefaultModeWire::Changed,
                        DefaultMode::Same => abi::BoundaryDefaultModeWire::Same,
                    },
                    current: mode_wire(ask.current),
                    desired: mode_wire(ask.desired),
                    previous,
                }),
                Tag::Resettle
            )
        }
        Q::Orientation(ask) => union!(
            BoundaryModeQuestion,
            BoundaryModeQuestionPayload.orientation(match ask.0 {
                Parent::Stacked => abi::BoundaryParentWire::Stacked,
                Parent::Split => abi::BoundaryParentWire::Split,
            }),
            Tag::Orientation
        ),
        Q::Toggled(ask) => union!(
            BoundaryModeQuestion,
            BoundaryModeQuestionPayload.toggled(list(&ask.0, host)),
            Tag::Toggled
        ),
        Q::Refocus(ask) => union!(
            BoundaryModeQuestion,
            BoundaryModeQuestionPayload.refocus(abi::BoundaryRefocusQuestion {
                raised: list(&ask.raised, host),
                selected: maybe_word(ask.selected),
            }),
            Tag::Refocus
        ),
        Q::Relaid(ask) => union!(
            BoundaryModeQuestion,
            BoundaryModeQuestionPayload.relaid(ask.shown),
            Tag::Relaid
        ),
        Q::Rejoining(ask) => union!(
            BoundaryModeQuestion,
            BoundaryModeQuestionPayload.rejoining(ask.unavailable),
            Tag::Rejoining
        ),
    }
}

fn from_selection_wire(
    selection: abi::BoundarySelectionWire,
) -> rift_core::mode_switch::Selection<u64> {
    use rift_core::mode_switch::Selection;
    match selection.tag {
        // SAFETY: the tag says the payload is a word.
        abi::BoundarySelectionWireTag::Restore => {
            Selection::Restore(unsafe { *selection.borrow_payload_restore_unchecked() })
        }
        abi::BoundarySelectionWireTag::Fresh => Selection::Fresh,
    }
}

/// A list of words Roc answered, read and released.
///
/// # Safety
/// `words` must own one live Roc list reference.
unsafe fn words_released(words: abi::RocListWith<u64, false>, host: &abi::RocHost) -> Vec<u64> {
    let read = words.as_slice().to_vec();
    // SAFETY: the list is Roc's answer, owned here and read in full above.
    unsafe { release_flat(words, host) };
    read
}

pub(crate) fn engine_mode_choice(
    choice: abi::BoundaryModeChoice,
    host: &abi::RocHost,
) -> rift_core::mode_switch::ModeChoice<u64> {
    use abi::BoundaryModeChoiceTag as Tag;
    use rift_core::mode_switch::{
        Arrival, ModeChoice as C, ModeSwitch, OrientationEdit, Resettle, SwitchPlan, ToggledWord,
        Unfloat,
    };
    // SAFETY: each arm reads the payload its tag names, and each list in it is Roc's answer,
    // owned here and released once.
    match choice.tag {
        Tag::Switch => {
            let switch = unsafe { choice.borrow_payload_switch_unchecked() };
            C::Switch(match switch.tag {
                abi::BoundaryModeSwitchWireTag::Unchanged => ModeSwitch::Unchanged,
                abi::BoundaryModeSwitchWireTag::Switch => {
                    let plan = unsafe { switch.borrow_payload_switch_unchecked() };
                    let unfloat = match plan.unfloat.tag {
                        abi::BoundaryUnfloatWireTag::Cleared => Unfloat::Cleared(unsafe {
                            words_released(*plan.unfloat.borrow_payload_cleared_unchecked(), host)
                        }),
                        abi::BoundaryUnfloatWireTag::Kept => Unfloat::Kept,
                    };
                    let arrival = match plan.arrival.tag {
                        abi::BoundaryArrivalWireTag::Spread => Arrival::Spread,
                        abi::BoundaryArrivalWireTag::Scrolling => {
                            Arrival::Scrolling(from_widths_wire(unsafe {
                                *plan.arrival.borrow_payload_scrolling_unchecked()
                            }))
                        }
                        abi::BoundaryArrivalWireTag::Tiled => Arrival::Tiled,
                    };
                    ModeSwitch::Switch(SwitchPlan {
                        unfloat,
                        rejoin: unsafe { words_released(plan.rejoin, host) },
                        arrival,
                        selection: from_selection_wire(plan.selection),
                    })
                }
            })
        }
        Tag::Resettle => {
            C::Resettle(match unsafe { *choice.borrow_payload_resettle_unchecked() } {
                abi::BoundaryResettleWire::Switch => Resettle::Switch,
                abi::BoundaryResettleWire::Keep => Resettle::Keep,
            })
        }
        Tag::Orientation => {
            C::Orientation(match unsafe { *choice.borrow_payload_orientation_unchecked() } {
                abi::BoundaryOrientationEditWire::Restack => OrientationEdit::Restack,
                abi::BoundaryOrientationEditWire::Toggle => OrientationEdit::Toggle,
            })
        }
        Tag::Toggled => C::Toggled(match unsafe { *choice.borrow_payload_toggled_unchecked() } {
            abi::BoundaryToggledWire::Raise => ToggledWord::Raise,
            abi::BoundaryToggledWire::Next => ToggledWord::Next,
        }),
        Tag::Refocus => C::Refocus(from_selection_wire(unsafe {
            *choice.borrow_payload_refocus_unchecked()
        })),
        Tag::Relaid => C::Relaid(match unsafe { *choice.borrow_payload_relaid_unchecked() } {
            abi::BoundaryRelaidWire::Shown => rift_core::mode_switch::Relaid::Shown,
            abi::BoundaryRelaidWire::Hidden => rift_core::mode_switch::Relaid::Hidden,
        }),
        Tag::Rejoining => {
            C::Rejoining(match unsafe { *choice.borrow_payload_rejoining_unchecked() } {
                abi::BoundaryRejoiningWire::Participates => {
                    rift_core::mode_switch::Rejoining::Participates
                }
                abi::BoundaryRejoiningWire::SitsOut => rift_core::mode_switch::Rejoining::SitsOut,
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The engine's command routing.

fn command_kind_wire(kind: rift_core::routing::CommandKind) -> abi::BoundaryCommandKindWire {
    use abi::BoundaryCommandKindWire as W;
    use rift_core::routing::CommandKind as K;
    match kind {
        K::NextWindow => W::NextWindow,
        K::PrevWindow => W::PrevWindow,
        K::MoveFocus => W::MoveFocus,
        K::Ascend => W::Ascend,
        K::Descend => W::Descend,
        K::MoveNode => W::MoveNode,
        K::JoinWindow => W::JoinWindow,
        K::ConsumeOrExpelWindow => W::ConsumeOrExpelWindow,
        K::ToggleStack => W::ToggleStack,
        K::ToggleOrientation => W::ToggleOrientation,
        K::Balance => W::Balance,
        K::UnjoinWindows => W::UnjoinWindows,
        K::ToggleFocusFloating => W::ToggleFocusFloating,
        K::ToggleWindowFloating => W::ToggleWindowFloating,
        K::ToggleWindowFloatingWithOptions => W::ToggleWindowFloatingWithOptions,
        K::ToggleFullscreen => W::ToggleFullscreen,
        K::ToggleFullscreenWithinGaps => W::ToggleFullscreenWithinGaps,
        K::ResizeWindowGrow => W::ResizeWindowGrow,
        K::ResizeWindowShrink => W::ResizeWindowShrink,
        K::ResizeWindowBy => W::ResizeWindowBy,
        K::ScrollStrip => W::ScrollStrip,
        K::SnapStrip => W::SnapStrip,
        K::SwitchPresetColumnWidth => W::SwitchPresetColumnWidth,
        K::CenterSelection => W::CenterSelection,
        K::NextWorkspace => W::NextWorkspace,
        K::PrevWorkspace => W::PrevWorkspace,
        K::SwitchToWorkspace => W::SwitchToWorkspace,
        K::MoveWindowToWorkspace => W::MoveWindowToWorkspace,
        K::SetWorkspaceLayout => W::SetWorkspaceLayout,
        K::CreateWorkspace => W::CreateWorkspace,
        K::SwitchToLastWorkspace => W::SwitchToLastWorkspace,
        K::SwapWindows => W::SwapWindows,
        K::MoveStackTab => W::MoveStackTab,
        K::AdjustMasterRatio => W::AdjustMasterRatio,
        K::AdjustMasterCount => W::AdjustMasterCount,
        K::PromoteToMaster => W::PromoteToMaster,
        K::SwapMasterStack => W::SwapMasterStack,
        K::RotateMasterStackNext => W::RotateMasterStackNext,
        K::RotateMasterStackPrev => W::RotateMasterStackPrev,
    }
}

fn focus_wire(focus: rift_core::routing::Focus<()>) -> abi::BoundaryFocusWire {
    use rift_core::routing::Focus;
    match focus {
        Focus::Unfocused => abi::BoundaryFocusWire::Unfocused,
        Focus::Floating(()) => abi::BoundaryFocusWire::Floating,
        Focus::Tiled(()) => abi::BoundaryFocusWire::Tiled,
    }
}

fn place_wire(place: rift_core::routing::Place<()>) -> abi::BoundaryPlaceWire {
    use rift_core::routing::Place;
    match place {
        Place::NoCommandSpace => abi::BoundaryPlaceWire::NoCommandSpace,
        Place::SpaceShowsNoWorkspace => abi::BoundaryPlaceWire::SpaceShowsNoWorkspace,
        Place::WorkspaceHasNoLayout => abi::BoundaryPlaceWire::WorkspaceHasNoLayout,
        Place::Layout(()) => abi::BoundaryPlaceWire::Layout,
    }
}

fn placeless_wire(why: rift_core::routing::Placeless) -> abi::BoundaryPlacelessWire {
    use rift_core::routing::Placeless;
    match why {
        Placeless::NoCommandSpace => abi::BoundaryPlacelessWire::NoCommandSpace,
        Placeless::SpaceShowsNoWorkspace => abi::BoundaryPlacelessWire::SpaceShowsNoWorkspace,
        Placeless::WorkspaceHasNoLayout => abi::BoundaryPlacelessWire::WorkspaceHasNoLayout,
    }
}

fn from_placeless_wire(why: abi::BoundaryPlacelessWire) -> rift_core::routing::Placeless {
    use rift_core::routing::Placeless;
    match why {
        abi::BoundaryPlacelessWire::NoCommandSpace => Placeless::NoCommandSpace,
        abi::BoundaryPlacelessWire::SpaceShowsNoWorkspace => Placeless::SpaceShowsNoWorkspace,
        abi::BoundaryPlacelessWire::WorkspaceHasNoLayout => Placeless::WorkspaceHasNoLayout,
    }
}

fn maybe_index(index: Option<usize>) -> abi::BoundaryMaybeIndex {
    use abi::BoundaryMaybeIndexTag as Tag;
    match index {
        Some(at) => union!(
            BoundaryMaybeIndex,
            BoundaryMaybeIndexPayload.index(at as u64),
            Tag::Index
        ),
        None => union!(
            BoundaryMaybeIndex,
            BoundaryMaybeIndexPayload.no_index,
            Tag::NoIndex
        ),
    }
}

fn which_wire(which: rift_core::routing::Which) -> abi::BoundaryWhichWire {
    match which {
        rift_core::routing::Which::Current => abi::BoundaryWhichWire::Current,
        rift_core::routing::Which::Other => abi::BoundaryWhichWire::Other,
    }
}

fn from_which_wire(which: abi::BoundaryWhichWire) -> rift_core::routing::Which {
    match which {
        abi::BoundaryWhichWire::Current => rift_core::routing::Which::Current,
        abi::BoundaryWhichWire::Other => rift_core::routing::Which::Other,
    }
}

fn maybe_which(which: Option<rift_core::routing::Which>) -> abi::BoundaryMaybeWhich {
    use abi::BoundaryMaybeWhichTag as Tag;
    match which {
        Some(which) => union!(
            BoundaryMaybeWhich,
            BoundaryMaybeWhichPayload.some_which(which_wire(which)),
            Tag::SomeWhich
        ),
        None => union!(
            BoundaryMaybeWhich,
            BoundaryMaybeWhichPayload.no_which,
            Tag::NoWhich
        ),
    }
}

fn spaces_wire(across: rift_core::routing::Across) -> abi::BoundarySpacesWire {
    match across {
        rift_core::routing::Across::OtherSpace => abi::BoundarySpacesWire::OtherSpace,
        rift_core::routing::Across::SameSpace => abi::BoundarySpacesWire::SameSpace,
    }
}

fn from_spaces_wire(across: abi::BoundarySpacesWire) -> rift_core::routing::Across {
    match across {
        abi::BoundarySpacesWire::OtherSpace => rift_core::routing::Across::OtherSpace,
        abi::BoundarySpacesWire::SameSpace => rift_core::routing::Across::SameSpace,
    }
}

fn placeable_wire(placeable: rift_core::routing::Placeable) -> abi::BoundaryPlaceableWire {
    match placeable {
        rift_core::routing::Placeable::Placeable => abi::BoundaryPlaceableWire::Placeable,
        rift_core::routing::Placeable::Unplaceable => abi::BoundaryPlaceableWire::Unplaceable,
    }
}

fn from_placeable_wire(placeable: abi::BoundaryPlaceableWire) -> rift_core::routing::Placeable {
    match placeable {
        abi::BoundaryPlaceableWire::Placeable => rift_core::routing::Placeable::Placeable,
        abi::BoundaryPlaceableWire::Unplaceable => rift_core::routing::Placeable::Unplaceable,
    }
}

fn remaining_wire(remaining: rift_core::routing::Remaining<()>) -> abi::BoundaryRemainingWire {
    match remaining {
        rift_core::routing::Remaining::First(()) => abi::BoundaryRemainingWire::First,
        rift_core::routing::Remaining::Empty => abi::BoundaryRemainingWire::Empty,
    }
}

fn from_remaining_wire(remaining: abi::BoundaryRemainingWire) -> rift_core::routing::Remaining<()> {
    match remaining {
        abi::BoundaryRemainingWire::First => rift_core::routing::Remaining::First(()),
        abi::BoundaryRemainingWire::Empty => rift_core::routing::Remaining::Empty,
    }
}

pub(crate) fn engine_route_question(
    question: rift_core::routing::RouteQuestion,
) -> abi::BoundaryRouteQuestion {
    use abi::BoundaryRouteQuestionTag as Tag;
    use rift_core::routing::{
        CyclePlace, Focus, FullscreenFocus, HomeMode, ModePlace, RouteQuestion as Q, SelectCommand,
        Toward,
    };
    match question {
        Q::Forgets(kind) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.forgets(command_kind_wire(kind)),
            Tag::Forgets
        ),
        Q::Scroll(kind) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.scroll(command_kind_wire(kind)),
            Tag::Scroll
        ),
        Q::ToggleFloat(focus) => {
            use abi::BoundaryToggleFloatQuestionTag as K;
            let mode = |mode| match mode {
                HomeMode::Floating => abi::BoundaryHomeModeWire::Floating,
                HomeMode::NotFloating => abi::BoundaryHomeModeWire::NotFloating,
            };
            let question = match focus {
                Focus::Unfocused => union!(
                    BoundaryToggleFloatQuestion,
                    BoundaryToggleFloatQuestionPayload.unfocused,
                    K::Unfocused
                ),
                Focus::Floating(m) => union!(
                    BoundaryToggleFloatQuestion,
                    BoundaryToggleFloatQuestionPayload.floating(mode(m)),
                    K::Floating
                ),
                Focus::Tiled(m) => union!(
                    BoundaryToggleFloatQuestion,
                    BoundaryToggleFloatQuestionPayload.tiled(mode(m)),
                    K::Tiled
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.toggle_float(question),
                Tag::ToggleFloat
            )
        }
        Q::Fullscreen(focus, asked, place) => {
            let focus = match focus {
                FullscreenFocus::Floating((), now) => {
                    use abi::BoundaryMaybeFloatFullscreenTag as K;
                    let now = match now {
                        Some(kind) => union!(
                            BoundaryMaybeFloatFullscreen,
                            BoundaryMaybeFloatFullscreenPayload.fullscreen(float_fullscreen(kind)),
                            K::Fullscreen
                        ),
                        None => union!(
                            BoundaryMaybeFloatFullscreen,
                            BoundaryMaybeFloatFullscreenPayload.not_fullscreen,
                            K::NotFullscreen
                        ),
                    };
                    union!(
                        BoundaryFullscreenFocusWire,
                        BoundaryFullscreenFocusWirePayload.floating(now),
                        abi::BoundaryFullscreenFocusWireTag::Floating
                    )
                }
                FullscreenFocus::NotFloating => union!(
                    BoundaryFullscreenFocusWire,
                    BoundaryFullscreenFocusWirePayload.not_floating,
                    abi::BoundaryFullscreenFocusWireTag::NotFloating
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.fullscreen(abi::BoundaryFullscreenRouteQuestion {
                    focus,
                    asked: float_fullscreen(asked),
                    place: place_wire(place),
                }),
                Tag::Fullscreen
            )
        }
        Q::FocusFloating(focus, place) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.focus_floating(abi::BoundaryFocusPlaceQuestion {
                focus: focus_wire(focus),
                place: place_wire(place),
            }),
            Tag::FocusFloating
        ),
        Q::Cycle(focus, place) => {
            use abi::BoundaryCyclePlaceWireTag as K;
            let place = match place {
                CyclePlace::Placeless(why) => union!(
                    BoundaryCyclePlaceWire,
                    BoundaryCyclePlaceWirePayload.placeless(placeless_wire(why)),
                    K::Placeless
                ),
                CyclePlace::FloatingLayout(()) => union!(
                    BoundaryCyclePlaceWire,
                    BoundaryCyclePlaceWirePayload.floating_layout,
                    K::FloatingLayout
                ),
                CyclePlace::Layout(()) => {
                    union!(
                        BoundaryCyclePlaceWire,
                        BoundaryCyclePlaceWirePayload.layout,
                        K::Layout
                    )
                }
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.cycle(abi::BoundaryCycleRouteQuestion {
                    focus: focus_wire(focus),
                    place,
                }),
                Tag::Cycle
            )
        }
        Q::Select(command, focus, place) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.select(abi::BoundarySelectQuestion {
                command: match command {
                    SelectCommand::Ascend => abi::BoundarySelectCommandWire::Ascend,
                    SelectCommand::Descend => abi::BoundarySelectCommandWire::Descend,
                },
                focus: focus_wire(focus),
                place: place_wire(place),
            }),
            Tag::Select
        ),
        Q::Resize(focus, place) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.resize(abi::BoundaryFocusPlaceQuestion {
                focus: focus_wire(focus),
                place: place_wire(place),
            }),
            Tag::Resize
        ),
        Q::ModeCommand(place) => {
            use abi::BoundaryModePlaceWireTag as K;
            let place = match place {
                ModePlace::Placeless(why) => union!(
                    BoundaryModePlaceWire,
                    BoundaryModePlaceWirePayload.placeless(placeless_wire(why)),
                    K::Placeless
                ),
                ModePlace::OfMode(()) => {
                    union!(
                        BoundaryModePlaceWire,
                        BoundaryModePlaceWirePayload.of_mode,
                        K::OfMode
                    )
                }
                ModePlace::AnotherMode => union!(
                    BoundaryModePlaceWire,
                    BoundaryModePlaceWirePayload.another_mode,
                    K::AnotherMode
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.mode_command(place),
                Tag::ModeCommand
            )
        }
        Q::Placed(place) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.placed(place_wire(place)),
            Tag::Placed
        ),
        Q::NextInCycle {
            len,
            focused,
            selected,
            forward,
        } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.next_in_cycle(abi::BoundaryNextInCycleQuestion {
                len: len as u64,
                focused: maybe_index(focused),
                selected: maybe_index(selected),
                forward,
            }),
            Tag::NextInCycle
        ),
        Q::Target { raised, selection } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.target(abi::BoundaryFocusTargetQuestion {
                raised: raised as u64,
                selection,
            }),
            Tag::Target
        ),
        Q::Spill { moved, next, toward } => {
            let next = match next {
                Some(mode) => union!(
                    BoundaryMaybeMode,
                    BoundaryMaybeModePayload.some_mode(mode_wire(mode)),
                    abi::BoundaryMaybeModeTag::SomeMode
                ),
                None => union!(
                    BoundaryMaybeMode,
                    BoundaryMaybeModePayload.no_mode,
                    abi::BoundaryMaybeModeTag::NoMode
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.spill(abi::BoundarySpillQuestion {
                    moved,
                    next,
                    toward: match toward {
                        Toward::Start => abi::BoundarySpillTowardWire::Start,
                        Toward::End => abi::BoundarySpillTowardWire::End,
                    },
                }),
                Tag::Spill
            )
        }
        Q::Boundary { run, excess, threshold } => {
            use abi::BoundaryMaybeRunTag as K;
            let run = match run {
                Some(so_far) => {
                    union!(BoundaryMaybeRun, BoundaryMaybeRunPayload.run(so_far), K::Run)
                }
                None => union!(BoundaryMaybeRun, BoundaryMaybeRunPayload.no_run, K::NoRun),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.boundary(abi::BoundaryBoundaryQuestion {
                    run,
                    excess,
                    threshold,
                }),
                Tag::Boundary
            )
        }
        Q::Step(facts) => {
            use abi::BoundaryStepFactsWireTag as K;
            use rift_core::routing::StepFacts;
            let facts = match facts {
                StepFacts::SpaceShowsNoWorkspace => union!(
                    BoundaryStepFactsWire,
                    BoundaryStepFactsWirePayload.space_shows_no_workspace,
                    K::SpaceShowsNoWorkspace
                ),
                StepFacts::From { current, target } => union!(
                    BoundaryStepFactsWire,
                    BoundaryStepFactsWirePayload.from(abi::BoundaryStepFromWire {
                        current: which_wire(current),
                        target: maybe_which(target),
                    }),
                    K::From
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.step(facts),
                Tag::Step
            )
        }
        Q::Named(naming) => {
            use abi::BoundaryNamingWireTag as K;
            use rift_core::routing::Naming;
            let naming = match naming {
                Naming::Said(found) => union!(
                    BoundaryNamingWire,
                    BoundaryNamingWirePayload.said(found.is_some()),
                    K::Said
                ),
                Naming::Shown(found) => union!(
                    BoundaryNamingWire,
                    BoundaryNamingWirePayload.shown(found.is_some()),
                    K::Shown
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.named(naming),
                Tag::Named
            )
        }
        Q::Move(facts) => {
            use abi::BoundaryMoveFactsWireTag as K;
            use rift_core::routing::MoveFacts;
            let facts = match facts {
                MoveFacts::NoMovableWindow => union!(
                    BoundaryMoveFactsWire,
                    BoundaryMoveFactsWirePayload.no_movable_window,
                    K::NoMovableWindow
                ),
                MoveFacts::WorkspaceOnNoSpace => union!(
                    BoundaryMoveFactsWire,
                    BoundaryMoveFactsWirePayload.workspace_on_no_space,
                    K::WorkspaceOnNoSpace
                ),
                MoveFacts::Resolved { from, to, .. } => union!(
                    BoundaryMoveFactsWire,
                    BoundaryMoveFactsWirePayload.resolved(abi::BoundaryMoveResolvedWire {
                        from: which_wire(from),
                        to: maybe_which(to),
                    }),
                    K::Resolved
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.r#move(facts),
                Tag::Move
            )
        }
        Q::Moved {
            follow,
            across,
            placeable,
            shown,
        } => {
            use abi::BoundaryShownWireTag as K;
            use rift_core::routing::{Follow, Shown};
            let shown = match shown {
                Shown::Target => {
                    union!(BoundaryShownWire, BoundaryShownWirePayload.target, K::Target)
                }
                Shown::Source(remaining) => union!(
                    BoundaryShownWire,
                    BoundaryShownWirePayload.source(remaining_wire(remaining)),
                    K::Source
                ),
                Shown::Neither => {
                    union!(BoundaryShownWire, BoundaryShownWirePayload.neither, K::Neither)
                }
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.moved(abi::BoundaryWindowMovedQuestion {
                    follow: match follow {
                        Follow::Follow => abi::BoundaryFollowWire::Follow,
                        Follow::Stay => abi::BoundaryFollowWire::Stay,
                    },
                    across: spaces_wire(across),
                    placeable: placeable_wire(placeable),
                    shown,
                }),
                Tag::Moved
            )
        }
        Q::FloatingFocus { cycled, tiled } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.floating_focus(abi::BoundaryFloatingFocusQuestion {
                cycled: cycled.is_some(),
                tiled: tiled as u64,
            }),
            Tag::FloatingFocus
        ),
        Q::Directional { landed, previous } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.directional(abi::BoundaryDirectionalQuestion {
                landed: landed.is_some(),
                previous: previous.is_some(),
            }),
            Tag::Directional
        ),
        Q::Neighbour(neighbour) => {
            use rift_core::focus::Neighbour;
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.neighbour(match neighbour {
                    Neighbour::NoDisplay => abi::BoundaryNeighbourWire::NoDisplay,
                    Neighbour::NoLayout => abi::BoundaryNeighbourWire::NoLayout,
                    Neighbour::Layout(()) => abi::BoundaryNeighbourWire::Layout,
                }),
                Tag::Neighbour
            )
        }
        Q::Belonging { floating } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.belonging(floating),
            Tag::Belonging
        ),
        Q::GeometryClear(focus) => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.geometry_clear(focus_wire(focus)),
            Tag::GeometryClear
        ),
        Q::Rejoin(facts) => {
            use rift_core::routing::UnfloatFacts;
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.rejoin(match facts {
                    UnfloatFacts::Unassigned => abi::BoundaryUnfloatFactsWire::Unassigned,
                    UnfloatFacts::Unlaid => abi::BoundaryUnfloatFactsWire::Unlaid,
                    UnfloatFacts::Laid { .. } => abi::BoundaryUnfloatFactsWire::Laid,
                }),
                Tag::Rejoin
            )
        }
        Q::Floated(facts) => {
            use abi::BoundaryFloatFactsWireTag as K;
            use rift_core::routing::{FloatFacts, FloatOptions};
            let facts = match facts {
                FloatFacts::Unassigned => union!(
                    BoundaryFloatFactsWire,
                    BoundaryFloatFactsWirePayload.unassigned,
                    K::Unassigned
                ),
                FloatFacts::Assigned { options, frame, .. } => union!(
                    BoundaryFloatFactsWire,
                    BoundaryFloatFactsWirePayload.assigned(abi::BoundaryFloatAssignedWire {
                        options: match options {
                            FloatOptions::Default => abi::BoundaryFloatOptionsWire::Default,
                            FloatOptions::Custom => abi::BoundaryFloatOptionsWire::Custom,
                        },
                        frame: frame.is_some(),
                    }),
                    K::Assigned
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.floated(facts),
                Tag::Floated
            )
        }
        Q::SavedFrame { home, frame } => {
            use rift_core::routing::FrameHome;
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.saved_frame(abi::BoundarySavedFrameQuestion {
                    home: match home {
                        FrameHome::Unassigned => abi::BoundaryFrameHomeWire::Unassigned,
                        FrameHome::Workspace(()) => abi::BoundaryFrameHomeWire::Workspace,
                    },
                    frame: frame.is_some(),
                }),
                Tag::SavedFrame
            )
        }
        Q::Rotated { changed } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.rotated(changed),
            Tag::Rotated
        ),
        Q::StripScroll { edge } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.strip_scroll(edge.is_some()),
            Tag::StripScroll
        ),
        Q::Activate(listing) => {
            use rift_core::workspaces::Listing;
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.activate(match listing {
                    Listing::Unlisted => abi::BoundaryListingWire::Unlisted,
                    Listing::Here => abi::BoundaryListingWire::Here,
                    Listing::Elsewhere => abi::BoundaryListingWire::Elsewhere,
                }),
                Tag::Activate
            )
        }
        Q::Initial { facts, defaults } => {
            use abi::BoundaryInitialFactsWireTag as K;
            use rift_core::workspaces::{GlobalRepair, InitialFacts};
            let facts = match facts {
                InitialFacts::Shown => union!(
                    BoundaryInitialFactsWire,
                    BoundaryInitialFactsWirePayload.shown,
                    K::Shown
                ),
                InitialFacts::Unshown { first, repair } => union!(
                    BoundaryInitialFactsWire,
                    BoundaryInitialFactsWirePayload.unshown(abi::BoundaryUnshownWire {
                        first: first.is_some(),
                        repair: match repair {
                            GlobalRepair::Available => abi::BoundaryGlobalRepairWire::Available,
                            GlobalRepair::Unavailable => {
                                abi::BoundaryGlobalRepairWire::Unavailable
                            }
                        },
                    }),
                    K::Unshown
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.initial(abi::BoundaryInitialQuestion {
                    facts,
                    count: defaults.count as u64,
                    default: defaults.default as u64,
                    max: defaults.max as u64,
                }),
                Tag::Initial
            )
        }
        Q::Moving(asked) => {
            use abi::BoundaryAskedWireTag as K;
            use rift_core::routing::Asked;
            let asked = match asked {
                Asked::Index(window) => union!(
                    BoundaryAskedWire,
                    BoundaryAskedWirePayload.index(window.is_some()),
                    K::Index
                ),
                Asked::Focus(window) => union!(
                    BoundaryAskedWire,
                    BoundaryAskedWirePayload.focus(window.is_some()),
                    K::Focus
                ),
            };
            union!(
                BoundaryRouteQuestion,
                BoundaryRouteQuestionPayload.moving(asked),
                Tag::Moving
            )
        }
        Q::Beneath { focus } => union!(
            BoundaryRouteQuestion,
            BoundaryRouteQuestionPayload.beneath(focus.is_some()),
            Tag::Beneath
        ),
    }
}

fn from_tiled_refusal(why: abi::BoundaryTiledRefusalWire) -> rift_core::routing::TiledRefusal {
    use rift_core::routing::TiledRefusal;
    match why.tag {
        // SAFETY: the tag says the payload is the missing place.
        abi::BoundaryTiledRefusalWireTag::Placeless => {
            TiledRefusal::Placeless(from_placeless_wire(unsafe {
                *why.borrow_payload_placeless_unchecked()
            }))
        }
        abi::BoundaryTiledRefusalWireTag::FocusIsFloating => TiledRefusal::FocusIsFloating,
    }
}

pub(crate) fn engine_route_choice(
    choice: abi::BoundaryRouteChoice,
) -> rift_core::routing::RouteChoice {
    use abi::BoundaryRouteChoiceTag as Tag;
    use rift_core::routing::{
        Boundary, Cycle, FloatingFullscreen, FocusFloating, Forget, Fullscreen, ModeCommand,
        ModeRefusal, Order, Placed, Resize, RouteChoice as C, Scroll, Select, Spill, Target,
        ToggleFloat, ToggleFloatRefusal,
    };
    // SAFETY: each arm reads the payload its tag names; no payload holds anything refcounted.
    unsafe {
        match choice.tag {
            Tag::Forgets => C::Forgets(match *choice.borrow_payload_forgets_unchecked() {
                abi::BoundaryForgetWire::Workspace => Forget::Workspace,
                abi::BoundaryForgetWire::Keep => Forget::Keep,
            }),
            Tag::Scroll => C::Scroll(match *choice.borrow_payload_scroll_unchecked() {
                abi::BoundaryScrollWire::Carry => Scroll::Carry,
                abi::BoundaryScrollWire::Reset => Scroll::Reset,
            }),
            Tag::ToggleFloat => {
                let w = *choice.borrow_payload_toggle_float_unchecked();
                C::ToggleFloat(match w.tag {
                    abi::BoundaryToggleFloatWireTag::Float => ToggleFloat::Float(()),
                    abi::BoundaryToggleFloatWireTag::Unfloat => ToggleFloat::Unfloat(()),
                    abi::BoundaryToggleFloatWireTag::Refused => {
                        ToggleFloat::Refused(match *w.borrow_payload_refused_unchecked() {
                            abi::BoundaryToggleFloatRefusalWire::WorkspaceIsFloatingMode => {
                                ToggleFloatRefusal::WorkspaceIsFloatingMode
                            }
                            abi::BoundaryToggleFloatRefusalWire::Unfocused => {
                                ToggleFloatRefusal::Unfocused
                            }
                        })
                    }
                })
            }
            Tag::Fullscreen => {
                let w = *choice.borrow_payload_fullscreen_unchecked();
                C::Fullscreen(match w.tag {
                    abi::BoundaryFullscreenWireTag::Floating => Fullscreen::Floating((), match *w
                        .borrow_payload_floating_unchecked()
                    {
                        abi::BoundaryFloatingFullscreenWire::Enter => FloatingFullscreen::Enter,
                        abi::BoundaryFloatingFullscreenWire::Leave => FloatingFullscreen::Leave,
                        abi::BoundaryFloatingFullscreenWire::Switch => FloatingFullscreen::Switch,
                    }),
                    abi::BoundaryFullscreenWireTag::Tiled => Fullscreen::Tiled(()),
                    abi::BoundaryFullscreenWireTag::Refused => Fullscreen::Refused(
                        from_placeless_wire(*w.borrow_payload_refused_unchecked()),
                    ),
                })
            }
            Tag::FocusFloating => {
                let w = *choice.borrow_payload_focus_floating_unchecked();
                C::FocusFloating(match w.tag {
                    abi::BoundaryFocusFloatingWireTag::ToTiled => FocusFloating::ToTiled(()),
                    abi::BoundaryFocusFloatingWireTag::ToFloating => FocusFloating::ToFloating(()),
                    abi::BoundaryFocusFloatingWireTag::Refused => FocusFloating::Refused(
                        from_placeless_wire(*w.borrow_payload_refused_unchecked()),
                    ),
                })
            }
            Tag::Cycle => {
                let w = *choice.borrow_payload_cycle_unchecked();
                C::Cycle(match w.tag {
                    abi::BoundaryCycleWireTag::FloatingLayout => Cycle::FloatingLayout(()),
                    abi::BoundaryCycleWireTag::FloatingWindows => Cycle::FloatingWindows(()),
                    abi::BoundaryCycleWireTag::Visible => Cycle::Visible(()),
                    abi::BoundaryCycleWireTag::Refused => {
                        Cycle::Refused(from_placeless_wire(*w.borrow_payload_refused_unchecked()))
                    }
                })
            }
            Tag::Select => {
                let w = *choice.borrow_payload_select_unchecked();
                C::Select(match w.tag {
                    abi::BoundarySelectWireTag::Ascend => Select::Ascend(()),
                    abi::BoundarySelectWireTag::Descend => Select::Descend(()),
                    abi::BoundarySelectWireTag::Refused => {
                        Select::Refused(from_tiled_refusal(*w.borrow_payload_refused_unchecked()))
                    }
                })
            }
            Tag::Resize => {
                let w = *choice.borrow_payload_resize_unchecked();
                C::Resize(match w.tag {
                    abi::BoundaryResizeWireTag::Resize => Resize::Resize(()),
                    abi::BoundaryResizeWireTag::Refused => {
                        Resize::Refused(from_tiled_refusal(*w.borrow_payload_refused_unchecked()))
                    }
                })
            }
            Tag::ModeCommand => {
                let w = *choice.borrow_payload_mode_command_unchecked();
                C::ModeCommand(match w.tag {
                    abi::BoundaryModeCommandWireTag::Act => ModeCommand::Act(()),
                    abi::BoundaryModeCommandWireTag::Refused => {
                        let why = *w.borrow_payload_refused_unchecked();
                        ModeCommand::Refused(match why.tag {
                            abi::BoundaryModeRefusalWireTag::Placeless => ModeRefusal::Placeless(
                                from_placeless_wire(*why.borrow_payload_placeless_unchecked()),
                            ),
                            abi::BoundaryModeRefusalWireTag::LayoutIsAnotherMode => {
                                ModeRefusal::LayoutIsAnotherMode
                            }
                        })
                    }
                })
            }
            Tag::Placed => {
                let w = *choice.borrow_payload_placed_unchecked();
                C::Placed(match w.tag {
                    abi::BoundaryPlacedWireTag::Act => Placed::Act(()),
                    abi::BoundaryPlacedWireTag::Refused => {
                        Placed::Refused(from_placeless_wire(*w.borrow_payload_refused_unchecked()))
                    }
                })
            }
            Tag::NextInCycle => {
                let w = *choice.borrow_payload_next_in_cycle_unchecked();
                C::NextInCycle(match w.tag {
                    abi::BoundaryMaybeIndexTag::Index => {
                        Some(*w.borrow_payload_index_unchecked() as usize)
                    }
                    abi::BoundaryMaybeIndexTag::NoIndex => None,
                })
            }
            Tag::Target => C::Target(match *choice.borrow_payload_target_unchecked() {
                abi::BoundaryTargetWire::Selection => Target::Selection(()),
                abi::BoundaryTargetWire::LastRaised => Target::LastRaised(()),
                abi::BoundaryTargetWire::Nothing => Target::Nothing,
            }),
            Tag::Spill => {
                let w = *choice.borrow_payload_spill_unchecked();
                C::Spill(match w.tag {
                    abi::BoundarySpillWireTag::Stay => Spill::Stay,
                    abi::BoundarySpillWireTag::Spill => {
                        Spill::Spill(match *w.borrow_payload_spill_unchecked() {
                            abi::BoundaryOrderWire::AsIs => Order::AsIs,
                            abi::BoundaryOrderWire::Reversed => Order::Reversed,
                        })
                    }
                })
            }
            Tag::Boundary => {
                let w = *choice.borrow_payload_boundary_unchecked();
                C::Boundary(match w.tag {
                    abi::BoundaryBoundaryWireTag::Hit => Boundary::Hit,
                    abi::BoundaryBoundaryWireTag::Running => {
                        Boundary::Running(*w.borrow_payload_running_unchecked())
                    }
                })
            }
            Tag::Step => {
                use rift_core::routing::{Step, StepRefusal};
                let w = *choice.borrow_payload_step_unchecked();
                C::Step(match w.tag {
                    abi::BoundaryStepWireTag::Switch => {
                        Step::Switch(from_which_wire(*w.borrow_payload_switch_unchecked()))
                    }
                    abi::BoundaryStepWireTag::Stay => Step::Stay,
                    abi::BoundaryStepWireTag::SpaceShowsNoWorkspace => {
                        Step::Refused(StepRefusal::SpaceShowsNoWorkspace)
                    }
                })
            }
            Tag::Named => {
                use rift_core::routing::{Named, NamedRefusal};
                let w = *choice.borrow_payload_named_unchecked();
                C::Named(match w.tag {
                    abi::BoundaryNamedWireTag::Workspace => Named::Workspace(()),
                    abi::BoundaryNamedWireTag::Refused => {
                        Named::Refused(match *w.borrow_payload_refused_unchecked() {
                            abi::BoundaryNamedRefusalWire::NoSuchWorkspace => {
                                NamedRefusal::NoSuchWorkspace
                            }
                            abi::BoundaryNamedRefusalWire::SpaceShowsNoWorkspace => {
                                NamedRefusal::SpaceShowsNoWorkspace
                            }
                        })
                    }
                })
            }
            Tag::Move => {
                use rift_core::routing::{Move, MoveRefusal};
                let w = *choice.borrow_payload_move_unchecked();
                C::Move(match w.tag {
                    abi::BoundaryRoutedMoveWireTag::Relocate => {
                        let r = *w.borrow_payload_relocate_unchecked();
                        Move::Relocate {
                            window: (),
                            from: from_which_wire(r.from),
                            on: (),
                            to: from_which_wire(r.to),
                        }
                    }
                    abi::BoundaryRoutedMoveWireTag::Refused => {
                        Move::Refused(match *w.borrow_payload_refused_unchecked() {
                            abi::BoundaryMoveRefusalWire::NoMovableWindow => {
                                MoveRefusal::NoMovableWindow
                            }
                            abi::BoundaryMoveRefusalWire::WorkspaceOnNoSpace => {
                                MoveRefusal::WorkspaceOnNoSpace
                            }
                            abi::BoundaryMoveRefusalWire::NoSuchWorkspace => {
                                MoveRefusal::NoSuchWorkspace
                            }
                            abi::BoundaryMoveRefusalWire::AlreadyThere => MoveRefusal::AlreadyThere,
                        })
                    }
                })
            }
            Tag::Moved => {
                use rift_core::routing::Moved;
                let w = *choice.borrow_payload_moved_unchecked();
                C::Moved(match w.tag {
                    abi::BoundaryMovedWireTag::Followed => {
                        let f = *w.borrow_payload_followed_unchecked();
                        Moved::Followed {
                            across: from_spaces_wire(f.across),
                            placeable: from_placeable_wire(f.placeable),
                        }
                    }
                    abi::BoundaryMovedWireTag::Sent => Moved::Sent,
                    abi::BoundaryMovedWireTag::Unplaceable => Moved::Unplaceable,
                    abi::BoundaryMovedWireTag::IntoShown => Moved::IntoShown,
                    abi::BoundaryMovedWireTag::OutOfShown => Moved::OutOfShown(
                        from_remaining_wire(*w.borrow_payload_out_of_shown_unchecked()),
                    ),
                    abi::BoundaryMovedWireTag::BetweenHidden => Moved::BetweenHidden,
                })
            }
            Tag::FloatingFocus => {
                use rift_core::focus::FloatingFocus;
                C::FloatingFocus(match *choice.borrow_payload_floating_focus_unchecked() {
                    abi::BoundaryFloatingFocusWire::Cycled => FloatingFocus::Cycled(()),
                    abi::BoundaryFloatingFocusWire::Tiled => {
                        FloatingFocus::Tiled { window: (), raise: () }
                    }
                    abi::BoundaryFloatingFocusWire::Nowhere => FloatingFocus::Nowhere,
                })
            }
            Tag::Directional => {
                use rift_core::focus::{Directional, Undo};
                let w = *choice.borrow_payload_directional_unchecked();
                C::Directional(match w.tag {
                    abi::BoundaryDirectionalWireTag::Landed => Directional::Landed(()),
                    abi::BoundaryDirectionalWireTag::Missed => {
                        Directional::Missed(match *w.borrow_payload_missed_unchecked() {
                            abi::BoundaryUndoWire::Reselect => Undo::Reselect(()),
                            abi::BoundaryUndoWire::NothingSelected => Undo::NothingSelected,
                        })
                    }
                })
            }
            Tag::Neighbour => {
                use rift_core::focus::NeighbourRoute;
                C::Neighbour(match *choice.borrow_payload_neighbour_unchecked() {
                    abi::BoundaryNeighbourRouteWire::Enter => NeighbourRoute::Enter(()),
                    abi::BoundaryNeighbourRouteWire::GiveUp => NeighbourRoute::GiveUp,
                    abi::BoundaryNeighbourRouteWire::Fallback => NeighbourRoute::Fallback,
                })
            }
            Tag::Belonging => {
                use rift_core::focus::Recorded;
                C::Belonging(match *choice.borrow_payload_belonging_unchecked() {
                    abi::BoundaryRecordedWire::Floating => Recorded::Floating(()),
                    abi::BoundaryRecordedWire::Tiled => Recorded::Tiled(()),
                })
            }
            Tag::GeometryClear => {
                use rift_core::routing::GeometryClear;
                C::GeometryClear(match *choice.borrow_payload_geometry_clear_unchecked() {
                    abi::BoundaryGeometryClearWire::Clear => GeometryClear::Clear(()),
                    abi::BoundaryGeometryClearWire::Nothing => GeometryClear::Nothing,
                })
            }
            Tag::Rejoin => {
                use rift_core::routing::{Rejoin, RejoinRefusal};
                let w = *choice.borrow_payload_rejoin_unchecked();
                C::Rejoin(match w.tag {
                    abi::BoundaryRejoinWireTag::Tree => Rejoin::Tree { workspace: (), layout: () },
                    abi::BoundaryRejoinWireTag::Refused => {
                        Rejoin::Refused(match *w.borrow_payload_refused_unchecked() {
                            abi::BoundaryRejoinRefusalWire::Unassigned => RejoinRefusal::Unassigned,
                            abi::BoundaryRejoinRefusalWire::WorkspaceHasNoLayout => {
                                RejoinRefusal::WorkspaceHasNoLayout
                            }
                        })
                    }
                })
            }
            Tag::Floated => {
                use rift_core::routing::{Floated, Requested};
                let w = *choice.borrow_payload_floated_unchecked();
                C::Floated(match w.tag {
                    abi::BoundaryFloatedWireTag::MarkOnly => Floated::MarkOnly,
                    abi::BoundaryFloatedWireTag::LeaveTree => Floated::LeaveTree {
                        workspace: (),
                        frame: match *w.borrow_payload_leave_tree_unchecked() {
                            abi::BoundaryRequestedWire::AsIs => Requested::AsIs,
                            abi::BoundaryRequestedWire::Store => Requested::Store(()),
                        },
                    },
                })
            }
            Tag::SavedFrame => {
                use rift_core::routing::SavedFrame;
                C::SavedFrame(match *choice.borrow_payload_saved_frame_unchecked() {
                    abi::BoundarySavedFrameWire::Save => {
                        SavedFrame::Save { workspace: (), frame: () }
                    }
                    abi::BoundarySavedFrameWire::Unsaved => SavedFrame::Unsaved,
                })
            }
            Tag::Rotated => {
                use rift_core::routing::Rotated;
                C::Rotated(match *choice.borrow_payload_rotated_unchecked() {
                    abi::BoundaryRotatedWire::Forget => Rotated::Forget(()),
                    abi::BoundaryRotatedWire::Kept => Rotated::Kept,
                })
            }
            Tag::StripScroll => {
                use rift_core::routing::StripScroll;
                C::StripScroll(match *choice.borrow_payload_strip_scroll_unchecked() {
                    abi::BoundaryStripScrollWire::Reset => StripScroll::Reset,
                    abi::BoundaryStripScrollWire::AtEdge => StripScroll::AtEdge(()),
                })
            }
            Tag::Activate => {
                use rift_core::workspaces::{Activate, ActivateRefusal};
                let w = *choice.borrow_payload_activate_unchecked();
                C::Activate(match w.tag {
                    abi::BoundaryActivateWireTag::Show => Activate::Show,
                    abi::BoundaryActivateWireTag::Refused => {
                        Activate::Refused(match *w.borrow_payload_refused_unchecked() {
                            abi::BoundaryActivateRefusalWire::Missing => ActivateRefusal::Missing,
                            abi::BoundaryActivateRefusalWire::Foreign => ActivateRefusal::Foreign,
                        })
                    }
                })
            }
            Tag::Initial => {
                use rift_core::workspaces::Initial;
                let w = *choice.borrow_payload_initial_unchecked();
                C::Initial(match w.tag {
                    abi::BoundaryInitialWireTag::AlreadyShown => Initial::AlreadyShown,
                    abi::BoundaryInitialWireTag::ShowFirst => Initial::ShowFirst(()),
                    abi::BoundaryInitialWireTag::RepairGlobal => Initial::RepairGlobal,
                    abi::BoundaryInitialWireTag::CreateDefaults => {
                        let d = *w.borrow_payload_create_defaults_unchecked();
                        Initial::CreateDefaults {
                            count: d.count as usize,
                            selected: d.selected as usize,
                        }
                    }
                })
            }
            Tag::Moving => {
                use rift_core::routing::Moving;
                C::Moving(match *choice.borrow_payload_moving_unchecked() {
                    abi::BoundaryMovingWire::Window => Moving::Window(()),
                    abi::BoundaryMovingWire::IndexUnresolved => Moving::IndexUnresolved,
                    abi::BoundaryMovingWire::NothingFocused => Moving::NothingFocused,
                })
            }
            Tag::Beneath => {
                use rift_core::focus::Beneath;
                C::Beneath(match *choice.borrow_payload_beneath_unchecked() {
                    abi::BoundaryBeneathWire::LeaveOutFocus => Beneath::LeaveOutFocus,
                    abi::BoundaryBeneathWire::All => Beneath::All,
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The engine's event routing.

pub(crate) fn engine_event_question(
    question: rift_core::event_routing::EventRouteQuestion,
) -> abi::BoundaryEventRouteQuestion {
    use abi::BoundaryEventRouteQuestionTag as Tag;
    use rift_core::event_routing::{
        ClaimState, EventRouteQuestion as Q, FocusNow, FocusOwner, Home, Ordered, Placement,
        SelectionAt, Subject,
    };
    match question {
        Q::Added(home) => union!(
            BoundaryEventRouteQuestion,
            BoundaryEventRouteQuestionPayload.added(match home {
                Home::Known(()) => abi::BoundaryHomeWire::Known,
                Home::Unknown => abi::BoundaryHomeWire::Unknown,
            }),
            Tag::Added
        ),
        Q::Gate(subject) => {
            use abi::BoundarySubjectWireTag as K;
            let subject = match subject {
                Subject::Window(claim) => union!(
                    BoundarySubjectWire,
                    BoundarySubjectWirePayload.window(match claim {
                        ClaimState::Held => abi::BoundaryClaimStateWire::Held,
                        ClaimState::Free => abi::BoundaryClaimStateWire::Free,
                    }),
                    K::Window
                ),
                Subject::Other => {
                    union!(BoundarySubjectWire, BoundarySubjectWirePayload.other, K::Other)
                }
            };
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.gate(subject),
                Tag::Gate
            )
        }
        Q::Focused(placement) => {
            use abi::BoundaryPlacementWireTag as K;
            let placement = match placement {
                Placement::Unavailable => {
                    union!(
                        BoundaryPlacementWire,
                        BoundaryPlacementWirePayload.unavailable,
                        K::Unavailable
                    )
                }
                Placement::Floating(()) => {
                    union!(
                        BoundaryPlacementWire,
                        BoundaryPlacementWirePayload.floating,
                        K::Floating
                    )
                }
                Placement::NoLayout => {
                    union!(
                        BoundaryPlacementWire,
                        BoundaryPlacementWirePayload.no_layout,
                        K::NoLayout
                    )
                }
                Placement::NotInLayout => union!(
                    BoundaryPlacementWire,
                    BoundaryPlacementWirePayload.not_in_layout,
                    K::NotInLayout
                ),
                Placement::InLayout { focused, selection, mode, .. } => union!(
                    BoundaryPlacementWire,
                    BoundaryPlacementWirePayload.in_layout(abi::BoundaryInLayoutWire {
                        focused: match focused {
                            FocusNow::AlreadyFocused => abi::BoundaryFocusNowWire::AlreadyFocused,
                            FocusNow::NotFocused => abi::BoundaryFocusNowWire::NotFocused,
                        },
                        selection: match selection {
                            SelectionAt::IsThisWindow => abi::BoundarySelectionAtWire::IsThisWindow,
                            SelectionAt::Contains => abi::BoundarySelectionAtWire::Contains,
                            SelectionAt::Elsewhere => abi::BoundarySelectionAtWire::Elsewhere,
                        },
                        mode: mode_wire(mode),
                    }),
                    K::InLayout
                ),
            };
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.focused(placement),
                Tag::Focused
            )
        }
        Q::Resized(ordered) => union!(
            BoundaryEventRouteQuestion,
            BoundaryEventRouteQuestionPayload.resized(match ordered {
                Ordered::OrderedOut => abi::BoundaryOrderedWire::OrderedOut,
                Ordered::Visible => abi::BoundaryOrderedWire::Visible,
            }),
            Tag::Resized
        ),
        Q::Leaving(app) => union!(
            BoundaryEventRouteQuestion,
            BoundaryEventRouteQuestionPayload.leaving(match app {
                FocusOwner::Leaving => abi::BoundaryFocusOwnerWire::Leaving,
                FocusOwner::Remaining => abi::BoundaryFocusOwnerWire::Remaining,
                FocusOwner::NoFocus => abi::BoundaryFocusOwnerWire::NoFocus,
            }),
            Tag::Leaving
        ),
        Q::Mark(target) => union!(
            BoundaryEventRouteQuestion,
            BoundaryEventRouteQuestionPayload.mark(mode_wire(target)),
            Tag::Mark
        ),
        Q::Settle(outcome) => {
            use abi::BoundaryOutcomeWireTag as K;
            use rift_core::event_routing::{Floats, Outcome, RuleFocus, Source};
            let outcome = match outcome {
                Outcome::Relocated => {
                    union!(
                        BoundaryOutcomeWire,
                        BoundaryOutcomeWirePayload.relocated,
                        K::Relocated
                    )
                }
                Outcome::Stayed { source, floats, focus } => union!(
                    BoundaryOutcomeWire,
                    BoundaryOutcomeWirePayload.stayed(abi::BoundaryStayedFactsWire {
                        source: match source {
                            Source::Known => abi::BoundarySourceWire::Known,
                            Source::Discovered => abi::BoundarySourceWire::Discovered,
                        },
                        floats: match floats {
                            Floats::Floats => abi::BoundaryFloatsWire::Floats,
                            Floats::Tiles => abi::BoundaryFloatsWire::Tiles,
                        },
                        focus: match focus {
                            RuleFocus::Requested(()) => abi::BoundaryRuleFocusWordWire::Requested,
                            RuleFocus::NoRequest => abi::BoundaryRuleFocusWordWire::NoRequest,
                        },
                    }),
                    K::Stayed
                ),
            };
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.settle(outcome),
                Tag::Settle
            )
        }
        Q::RuleFocus { focus, change } => {
            use abi::BoundaryRuleFocusShowingWireTag as K;
            use rift_core::event_routing::{LayoutChange, RuleFocus, Showing};
            let focus = match focus {
                RuleFocus::Requested(showing) => union!(
                    BoundaryRuleFocusShowingWire,
                    BoundaryRuleFocusShowingWirePayload.requested(match showing {
                        Showing::RequestedWorkspace => abi::BoundaryShowingWire::RequestedWorkspace,
                        Showing::Another => abi::BoundaryShowingWire::Another,
                    }),
                    K::Requested
                ),
                RuleFocus::NoRequest => union!(
                    BoundaryRuleFocusShowingWire,
                    BoundaryRuleFocusShowingWirePayload.no_request,
                    K::NoRequest
                ),
            };
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.rule_focus(abi::BoundaryRuleFocusQuestion {
                    focus,
                    change: match change {
                        LayoutChange::Changed => abi::BoundaryLayoutChangeWire::Changed,
                        LayoutChange::Unchanged => abi::BoundaryLayoutChangeWire::Unchanged,
                    },
                }),
                Tag::RuleFocus
            )
        }
        Q::Membership(assignment) => {
            use rift_core::event_routing::Assignment;
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.membership(match assignment {
                    Assignment::Known { .. } => abi::BoundaryRemovalAssignmentWire::Known,
                    Assignment::Unknown => abi::BoundaryRemovalAssignmentWire::Unknown,
                }),
                Tag::Membership
            )
        }
        Q::Observed(relation) => {
            use rift_core::event_routing::SourceRelation;
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.observed(match relation {
                    SourceRelation::Discovered => abi::BoundarySourceRelationWire::Discovered,
                    SourceRelation::Target => abi::BoundarySourceRelationWire::Target,
                    SourceRelation::Other => abi::BoundarySourceRelationWire::Other,
                }),
                Tag::Observed
            )
        }
        Q::Reselect(kept) => {
            use rift_core::event_routing::Kept;
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload.reselect(match kept {
                    Kept::Nothing => abi::BoundaryKeptWire::Nothing,
                    Kept::Held { .. } => abi::BoundaryKeptWire::Held,
                    Kept::Gone => abi::BoundaryKeptWire::Gone,
                }),
                Tag::Reselect
            )
        }
        Q::Recording { landed, source } => {
            use abi::BoundaryEvictionSourceWireTag as K;
            use rift_core::evictions::Source;
            let source = match source {
                Source::Unlisted => union!(
                    BoundaryEvictionSourceWire,
                    BoundaryEvictionSourceWirePayload.unlisted,
                    K::Unlisted
                ),
                Source::Listed { display, .. } => union!(
                    BoundaryEvictionSourceWire,
                    BoundaryEvictionSourceWirePayload.listed(display.is_some()),
                    K::Listed
                ),
            };
            union!(
                BoundaryEventRouteQuestion,
                BoundaryEventRouteQuestionPayload
                    .recording(abi::BoundaryRecordingQuestion { landed, source }),
                Tag::Recording
            )
        }
    }
}

pub(crate) fn engine_event_choice(
    choice: abi::BoundaryEventRouteChoice,
) -> rift_core::event_routing::EventRouteChoice {
    use abi::BoundaryEventRouteChoiceTag as Tag;
    use rift_core::event_routing::{
        AddedSpace, EventRouteChoice as C, FocusAfterLeaving, FocusedRoute, Gate, Report, Resized,
        SelectMove,
    };
    // SAFETY: each arm reads the payload its tag names; no payload holds anything refcounted.
    unsafe {
        match choice.tag {
            Tag::Added => C::Added(match *choice.borrow_payload_added_unchecked() {
                abi::BoundaryAddedSpaceWire::Reported => AddedSpace::Reported,
                abi::BoundaryAddedSpaceWire::Home => AddedSpace::Home,
            }),
            Tag::Gate => C::Gate(match *choice.borrow_payload_gate_unchecked() {
                abi::BoundaryGateWire::Handle => Gate::Handle,
                abi::BoundaryGateWire::ClaimHeld => Gate::ClaimHeld,
            }),
            Tag::Focused => {
                let w = *choice.borrow_payload_focused_unchecked();
                C::Focused(match w.tag {
                    abi::BoundaryFocusedRouteWireTag::Unavailable => FocusedRoute::Unavailable,
                    abi::BoundaryFocusedRouteWireTag::Floating => FocusedRoute::Floating(()),
                    abi::BoundaryFocusedRouteWireTag::NoLayout => FocusedRoute::NoLayout,
                    abi::BoundaryFocusedRouteWireTag::NotInLayout => FocusedRoute::NotInLayout,
                    abi::BoundaryFocusedRouteWireTag::Tiled => {
                        let t = *w.borrow_payload_tiled_unchecked();
                        FocusedRoute::Tiled {
                            window: (),
                            at: (),
                            select: match t.select {
                                abi::BoundarySelectMoveWire::Move => SelectMove::Move,
                                abi::BoundarySelectMoveWire::Keep => SelectMove::Keep,
                            },
                            report: match t.report {
                                abi::BoundaryReportWire::Changed => Report::Changed,
                                abi::BoundaryReportWire::Quiet => Report::Quiet,
                            },
                        }
                    }
                })
            }
            Tag::Resized => C::Resized(match *choice.borrow_payload_resized_unchecked() {
                abi::BoundaryResizedWire::IgnoredWhileHidden => Resized::IgnoredWhileHidden,
                abi::BoundaryResizedWire::Apply => Resized::Apply,
            }),
            Tag::Leaving => C::Leaving(match *choice.borrow_payload_leaving_unchecked() {
                abi::BoundaryFocusAfterLeavingWire::Clear => FocusAfterLeaving::Clear,
                abi::BoundaryFocusAfterLeavingWire::Keep => FocusAfterLeaving::Keep,
            }),
            Tag::Mark => C::Mark(match *choice.borrow_payload_mark_unchecked() {
                abi::BoundaryMarkWire::ClearFloating => {
                    rift_core::event_routing::Mark::ClearFloating
                }
                abi::BoundaryMarkWire::Keep => rift_core::event_routing::Mark::Keep,
            }),
            Tag::Settle => {
                use rift_core::event_routing::{Preserve, Scrub, Settle};
                let w = *choice.borrow_payload_settle_unchecked();
                C::Settle(match w.tag {
                    abi::BoundarySettleWireTag::Relocated => Settle::Relocated,
                    abi::BoundarySettleWireTag::Stayed => {
                        let stayed = *w.borrow_payload_stayed_unchecked();
                        Settle::Stayed {
                            scrub: match stayed.scrub {
                                abi::BoundaryScrubWire::FromTarget => Scrub::FromTarget,
                                abi::BoundaryScrubWire::Untouched => Scrub::Untouched,
                                abi::BoundaryScrubWire::AllButTarget => Scrub::AllButTarget,
                                abi::BoundaryScrubWire::All => Scrub::All,
                            },
                            preserve: match stayed.preserve {
                                abi::BoundaryPreserveWire::KeepSelection => Preserve::KeepSelection,
                                abi::BoundaryPreserveWire::LetGo => Preserve::LetGo,
                            },
                        }
                    }
                })
            }
            Tag::RuleFocus => {
                use rift_core::event_routing::RuleFocusRoute;
                C::RuleFocus(match *choice.borrow_payload_rule_focus_unchecked() {
                    abi::BoundaryRuleFocusRouteWire::Defer => RuleFocusRoute::Defer((), ()),
                    abi::BoundaryRuleFocusRouteWire::Commit => RuleFocusRoute::Commit(()),
                    abi::BoundaryRuleFocusRouteWire::Changed => RuleFocusRoute::Changed,
                    abi::BoundaryRuleFocusRouteWire::Quiet => RuleFocusRoute::Quiet,
                })
            }
            Tag::Membership => {
                use rift_core::event_routing::MembershipRemoval;
                C::Membership(match *choice.borrow_payload_membership_unchecked() {
                    abi::BoundaryMembershipRemovalWire::FromItsTree => {
                        MembershipRemoval::FromItsTree { workspace: (), space: () }
                    }
                    abi::BoundaryMembershipRemovalWire::ScrubAll => MembershipRemoval::ScrubAll,
                })
            }
            Tag::Observed => {
                use rift_core::event_routing::ObservedSource;
                C::Observed(match *choice.borrow_payload_observed_unchecked() {
                    abi::BoundaryObservedSourceWire::Elsewhere => ObservedSource::Elsewhere(()),
                    abi::BoundaryObservedSourceWire::Here => ObservedSource::Here,
                    abi::BoundaryObservedSourceWire::Discovered => ObservedSource::Discovered,
                })
            }
            Tag::Reselect => {
                use rift_core::event_routing::Reselect;
                C::Reselect(match *choice.borrow_payload_reselect_unchecked() {
                    abi::BoundaryReselectWire::Select => {
                        Reselect::Select { window: (), layout: () }
                    }
                    abi::BoundaryReselectWire::Nothing => Reselect::Nothing,
                })
            }
            Tag::Recording => {
                use rift_core::evictions::{Recorded, RecordingRefusal};
                let w = *choice.borrow_payload_recording_unchecked();
                C::Recording(match w.tag {
                    abi::BoundaryEvictionRecordedWireTag::Record => Recorded::Record,
                    abi::BoundaryEvictionRecordedWireTag::Refused => {
                        Recorded::Refused(match *w.borrow_payload_refused_unchecked() {
                            abi::BoundaryRecordingRefusalWire::Unassigned => {
                                RecordingRefusal::Unassigned
                            }
                            abi::BoundaryRecordingRefusalWire::SourceUnlisted => {
                                RecordingRefusal::SourceUnlisted
                            }
                            abi::BoundaryRecordingRefusalWire::SourceDisplayUnknown => {
                                RecordingRefusal::SourceDisplayUnknown
                            }
                        })
                    }
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's remaining placement choices.

pub(crate) fn engine_place_question(
    question: rift_core::placement::PlaceQuestion<u64, u64>,
    host: &abi::RocHost,
) -> abi::BoundaryPlaceQuestion {
    use abi::BoundaryPlaceQuestionTag as Tag;
    use rift_core::floats::{Centering, Sizing};
    use rift_core::placement::PlaceQuestion as Q;
    match question {
        Q::Addition(f) => {
            let workspace = match f.workspace {
                Some((workspace, family)) => union!(
                    BoundaryMaybeAssigned,
                    BoundaryMaybeAssignedPayload.assigned(abi::BoundaryFamilyAssigned {
                        workspace,
                        family: family_wire(family),
                    }),
                    abi::BoundaryMaybeAssignedTag::Assigned
                ),
                None => union!(
                    BoundaryMaybeAssigned,
                    BoundaryMaybeAssignedPayload.unassigned,
                    abi::BoundaryMaybeAssignedTag::Unassigned
                ),
            };
            let tree = match f.tree {
                Some(t) => union!(
                    BoundaryAdditionTree,
                    BoundaryAdditionTreePayload.tree(t.holds_window),
                    abi::BoundaryAdditionTreeTag::Tree
                ),
                None => union!(
                    BoundaryAdditionTree,
                    BoundaryAdditionTreePayload.no_tree,
                    abi::BoundaryAdditionTreeTag::NoTree
                ),
            };
            union!(
                BoundaryPlaceQuestion,
                BoundaryPlaceQuestionPayload.addition(abi::BoundaryAdditionFactsWire {
                    admitted: f.admitted,
                    fullscreen_suspended: f.fullscreen_suspended,
                    workspace,
                    in_floats: f.in_floats,
                    tree,
                    preserve_widths: f.preserve_widths,
                }),
                Tag::Addition
            )
        }
        Q::WindowMove(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.window_move(abi::BoundaryWindowMoveQuestion {
                from: maybe_word(a.from),
                to: maybe_word(a.to),
            }),
            Tag::WindowMove
        ),
        Q::Landing(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.landing(a.placeable),
            Tag::Landing
        ),
        Q::WorkspaceMove(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.workspace_move(abi::BoundaryWorkspaceMoveQuestion {
                shown: maybe_word(a.shown),
                per_display: a.per_display,
                same_space: a.same_space,
                index: maybe_word(a.index.map(|i| i as u64)),
            }),
            Tag::WorkspaceMove
        ),
        Q::Members(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.members(maybe_word(a.found)),
            Tag::Members
        ),
        Q::MovedFocus(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.moved_focus(abi::BoundaryMovedFocusQuestion {
                preferred: maybe_word(a.preferred),
                moved: list(&a.moved, host),
            }),
            Tag::MovedFocus
        ),
        Q::Claim(a) => {
            let management_override = match a.management_override {
                Some(o) => union!(
                    BoundaryMaybeBool,
                    BoundaryMaybeBoolPayload.some_bool(o),
                    abi::BoundaryMaybeBoolTag::SomeBool
                ),
                None => union!(
                    BoundaryMaybeBool,
                    BoundaryMaybeBoolPayload.no_bool,
                    abi::BoundaryMaybeBoolTag::NoBool
                ),
            };
            union!(
                BoundaryPlaceQuestion,
                BoundaryPlaceQuestionPayload.claim(abi::BoundaryClaimQuestion {
                    claimed: a.claimed,
                    management_override
                }),
                Tag::Claim
            )
        }
        Q::Assignment(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.assignment(abi::BoundaryAssignmentQuestion {
                restored: a.restored,
                reapply: a.reapply,
                rule_names_workspace: a.rule_names_workspace,
            }),
            Tag::Assignment
        ),
        Q::RuleFloat(a) => union!(
            BoundaryPlaceQuestion,
            BoundaryPlaceQuestionPayload.rule_float(abi::BoundaryRuleFloatQuestion {
                placement: match a.placement {
                    rift_core::rules::RulePlacement::Floating =>
                        abi::BoundaryRulePlacementWire::Floating,
                    rift_core::rules::RulePlacement::Tiled => abi::BoundaryRulePlacementWire::Tiled,
                },
                earlier: match a.earlier {
                    rift_core::rules::EarlierRule::Floated => abi::BoundaryEarlierRuleWire::Floated,
                    rift_core::rules::EarlierRule::DidNotFloat => {
                        abi::BoundaryEarlierRuleWire::DidNotFloat
                    }
                },
                was_floating: a.was_floating,
            }),
            Tag::RuleFloat
        ),
        Q::RuleFrame(a) => {
            use abi::BoundaryRuleFrameQuestionTag as K;
            use rift_core::placement::{FrameFacts, Named};
            let named = |named: Named<()>| matches!(named, Named::Named(()));
            let facts = match a.0 {
                FrameFacts::Floating(place) => union!(
                    BoundaryRuleFrameQuestion,
                    BoundaryRuleFrameQuestionPayload.floating(named(place)),
                    K::Floating
                ),
                FrameFacts::Tiled { resize, floats } => union!(
                    BoundaryRuleFrameQuestion,
                    BoundaryRuleFrameQuestionPayload
                        .tiled(abi::BoundaryTiledFrameWire { named: named(resize), floats }),
                    K::Tiled
                ),
            };
            union!(
                BoundaryPlaceQuestion,
                BoundaryPlaceQuestionPayload.rule_frame(facts),
                Tag::RuleFrame
            )
        }
        Q::Frame(a) => {
            let sizing = match a.sizing {
                Sizing::Keep => union!(
                    BoundarySizingWire,
                    BoundarySizingWirePayload.keep,
                    abi::BoundarySizingWireTag::Keep
                ),
                Sizing::Smart => union!(
                    BoundarySizingWire,
                    BoundarySizingWirePayload.smart,
                    abi::BoundarySizingWireTag::Smart
                ),
                Sizing::Dimensions { w, h } => union!(
                    BoundarySizingWire,
                    BoundarySizingWirePayload.dimensions(abi::BoundarySizeWire { w, h }),
                    abi::BoundarySizingWireTag::Dimensions
                ),
            };
            union!(
                BoundaryPlaceQuestion,
                BoundaryPlaceQuestionPayload.frame(abi::BoundaryFrameQuestion {
                    frame: rect(a.frame),
                    screen: rect(a.screen),
                    centering: match a.centering {
                        Centering::Center => abi::BoundaryCenteringWire::Center,
                        Centering::Keep => abi::BoundaryCenteringWire::Keep,
                    },
                    sizing,
                }),
                Tag::Frame
            )
        }
    }
}

pub(crate) fn engine_place_choice(
    choice: abi::BoundaryPlaceChoice,
) -> rift_core::placement::PlaceChoice<u64, u64> {
    use abi::BoundaryPlaceChoiceTag as Tag;
    use rift_core::placement::{
        Addition, Assignment, Claim, Insert, Landing, Manage, MovedFocus, NativeLayout,
        PlaceChoice as C, RuleFloat, RuleFrame, RuleWorkspace, Skipped, Width, WindowMove,
        WindowMoveRefusal, WorkspaceMove, WorkspaceMoveRefusal as WR,
    };
    let width = |w: abi::BoundaryWidthWire| match w {
        abi::BoundaryWidthWire::Preserve => Width::Preserve,
        abi::BoundaryWidthWire::AsIs => Width::AsIs,
    };
    let refusal = |r: abi::BoundaryWorkspaceMoveRefusalWire| match r {
        abi::BoundaryWorkspaceMoveRefusalWire::Nothing => WR::Nothing,
        abi::BoundaryWorkspaceMoveRefusalWire::SameSpace => WR::SameSpace,
        abi::BoundaryWorkspaceMoveRefusalWire::NoIndex => WR::NoIndex,
        abi::BoundaryWorkspaceMoveRefusalWire::NoDestination => WR::NoDestination,
    };
    // SAFETY: each arm reads the payload its tag names.
    match choice.tag {
        Tag::Addition => {
            use abi::BoundaryAdditionWireTag as A;
            let a = unsafe { choice.borrow_payload_addition_unchecked() };
            C::Addition(match a.tag {
                A::Skip => Addition::Skip(match unsafe { *a.borrow_payload_skip_unchecked() } {
                    abi::BoundarySkippedWire::Unadmitted => Skipped::Unadmitted,
                    abi::BoundarySkippedWire::FullscreenSuspended => Skipped::FullscreenSuspended,
                    abi::BoundarySkippedWire::Unassigned => Skipped::Unassigned,
                }),
                A::Float => Addition::Float {
                    workspace: unsafe { *a.borrow_payload_float_unchecked() },
                },
                A::Tile => {
                    let t = unsafe { a.borrow_payload_tile_unchecked() };
                    let insert = match t.insert.tag {
                        abi::BoundaryInsertWidthTag::Present => Insert::Present,
                        abi::BoundaryInsertWidthTag::NoLayout => Insert::NoLayout,
                        abi::BoundaryInsertWidthTag::Add => Insert::Add {
                            layout: (),
                            width: width(unsafe { *t.insert.borrow_payload_add_unchecked() }),
                        },
                    };
                    Addition::Tile { workspace: t.workspace, insert }
                }
                A::IntoFloatingLayout => {
                    let t = unsafe { a.borrow_payload_into_floating_layout_unchecked() };
                    let insert = match t.insert {
                        abi::BoundaryInsertToken::Present => Insert::Present,
                        abi::BoundaryInsertToken::NoLayout => Insert::NoLayout,
                        abi::BoundaryInsertToken::Add => Insert::Add { layout: (), width: () },
                    };
                    Addition::IntoFloatingLayout { workspace: t.workspace, insert }
                }
            })
        }
        Tag::WindowMove => {
            let m = unsafe { choice.borrow_payload_window_move_unchecked() };
            C::WindowMove(match m.tag {
                abi::BoundaryWindowMoveWireTag::Refused => {
                    WindowMove::Refused(match unsafe { *m.borrow_payload_refused_unchecked() } {
                        abi::BoundaryWindowMoveRefusalWire::NotAMember => {
                            WindowMoveRefusal::NotAMember
                        }
                        abi::BoundaryWindowMoveRefusalWire::NoWorkspace => {
                            WindowMoveRefusal::NoWorkspace
                        }
                    })
                }
                abi::BoundaryWindowMoveWireTag::Move => {
                    let ft = unsafe { m.borrow_payload_move_unchecked() };
                    WindowMove::Move { from: ft.from, to: ft.to }
                }
            })
        }
        Tag::Landing => C::Landing(match unsafe { *choice.borrow_payload_landing_unchecked() } {
            abi::BoundaryLandingWire::Hidden => Landing::Hidden,
            abi::BoundaryLandingWire::Focused => Landing::Focused,
        }),
        Tag::WorkspaceMove => {
            let m = unsafe { choice.borrow_payload_workspace_move_unchecked() };
            C::WorkspaceMove(match m.tag {
                abi::BoundaryWorkspaceMoveWireTag::Refused => {
                    WorkspaceMove::Refused(refusal(unsafe {
                        *m.borrow_payload_refused_unchecked()
                    }))
                }
                abi::BoundaryWorkspaceMoveWireTag::Members => {
                    let p = unsafe { m.borrow_payload_members_unchecked() };
                    WorkspaceMove::Members {
                        from: p.from,
                        index: p.index as usize,
                    }
                }
                abi::BoundaryWorkspaceMoveWireTag::Transfer => {
                    WorkspaceMove::Transfer(unsafe { *m.borrow_payload_transfer_unchecked() })
                }
            })
        }
        Tag::Members => {
            let m = unsafe { choice.borrow_payload_members_unchecked() };
            C::Members(match m.tag {
                abi::BoundaryMembersWireTag::To => Ok(unsafe { *m.borrow_payload_to_unchecked() }),
                abi::BoundaryMembersWireTag::Refused => {
                    Err(refusal(unsafe { *m.borrow_payload_refused_unchecked() }))
                }
            })
        }
        Tag::MovedFocus => {
            let f = unsafe { choice.borrow_payload_moved_focus_unchecked() };
            C::MovedFocus(match f.tag {
                abi::BoundaryMovedFocusWireTag::Preferred => {
                    MovedFocus::Preferred(unsafe { *f.borrow_payload_preferred_unchecked() })
                }
                abi::BoundaryMovedFocusWireTag::First => {
                    MovedFocus::First(unsafe { *f.borrow_payload_first_unchecked() })
                }
                abi::BoundaryMovedFocusWireTag::Nothing => MovedFocus::Nothing,
            })
        }
        Tag::Claim => {
            let c = unsafe { choice.borrow_payload_claim_unchecked() };
            C::Claim(match c.tag {
                abi::BoundaryClaimWireTag::Free => Claim::Free,
                abi::BoundaryClaimWireTag::Claimed => {
                    let m = unsafe { c.borrow_payload_claimed_unchecked() };
                    Claim::Claimed {
                        manage: match m.tag {
                            abi::BoundaryManageWireTag::ByRule => Manage::ByRule,
                            abi::BoundaryManageWireTag::Override => {
                                Manage::Override(unsafe { *m.borrow_payload_override_unchecked() })
                            }
                        },
                    }
                }
            })
        }
        Tag::Assignment => {
            let a = unsafe { choice.borrow_payload_assignment_unchecked() };
            C::Assignment(Assignment {
                rule_workspace: match a.rule_workspace {
                    abi::BoundaryRuleWorkspaceWire::Kept => RuleWorkspace::Kept,
                    abi::BoundaryRuleWorkspaceWire::DroppedByRestore => {
                        RuleWorkspace::DroppedByRestore
                    }
                },
                native: match a.native {
                    abi::BoundaryNativeLayoutWire::Forgotten => NativeLayout::Forgotten,
                    abi::BoundaryNativeLayoutWire::Kept => NativeLayout::Kept,
                },
            })
        }
        Tag::RuleFloat => {
            C::RuleFloat(match unsafe { *choice.borrow_payload_rule_float_unchecked() } {
                abi::BoundaryRuleFloatWire::Float => RuleFloat::Float,
                abi::BoundaryRuleFloatWire::Unfloat => RuleFloat::Unfloat,
                abi::BoundaryRuleFloatWire::Keep => RuleFloat::Keep,
            })
        }
        Tag::RuleFrame => {
            C::RuleFrame(match unsafe { *choice.borrow_payload_rule_frame_unchecked() } {
                abi::BoundaryRuleFrameWire::Place => RuleFrame::Place(()),
                abi::BoundaryRuleFrameWire::Resize => RuleFrame::Resize(()),
                abi::BoundaryRuleFrameWire::Keep => RuleFrame::Keep,
            })
        }
        Tag::Frame => C::Frame(from_rect(unsafe { *choice.borrow_payload_frame_unchecked() })),
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's relocation (its token form).

fn family_wire(f: rift_core::placement::Family) -> abi::BoundaryFamilyWire {
    use rift_core::placement::Family as F;
    match f {
        F::Floating => abi::BoundaryFamilyWire::Floating,
        F::Scrolling => abi::BoundaryFamilyWire::Scrolling,
        F::Tiled => abi::BoundaryFamilyWire::Tiled,
    }
}

pub(crate) fn engine_relocation_facts(
    f: rift_core::placement::RelocationFacts<u64, u64, TreeDirection, (), ()>,
) -> abi::BoundaryRelocationFactsWire {
    use rift_core::placement::{Edited, Policy};
    let policy = {
        use abi::BoundaryPolicyWireTag as T;
        match f.policy {
            Policy::Workspace => union!(
                BoundaryPolicyWire,
                BoundaryPolicyWirePayload.workspace,
                T::Workspace
            ),
            Policy::Observed => union!(
                BoundaryPolicyWire,
                BoundaryPolicyWirePayload.observed,
                T::Observed
            ),
            Policy::Drop(edited) => union!(
                BoundaryPolicyWire,
                BoundaryPolicyWirePayload.drop(match edited {
                    Edited::Tree(()) => abi::BoundaryEditedToken::Tree,
                    Edited::NoTree => abi::BoundaryEditedToken::NoTree,
                }),
                T::Drop
            ),
            Policy::Directional(d) => union!(
                BoundaryPolicyWire,
                BoundaryPolicyWirePayload.directional(tree_direction(d)),
                T::Directional
            ),
        }
    };
    let families = {
        use abi::BoundaryMaybeFamiliesTag as T;
        match f.families {
            Some((source, destination)) => union!(
                BoundaryMaybeFamilies,
                BoundaryMaybeFamiliesPayload.families(abi::BoundaryFamiliesWire {
                    source: family_wire(source),
                    destination: family_wire(destination),
                }),
                T::Families
            ),
            None => union!(
                BoundaryMaybeFamilies,
                BoundaryMaybeFamiliesPayload.unknown,
                T::Unknown
            ),
        }
    };
    abi::BoundaryRelocationFactsWire {
        policy,
        source: f.source,
        destination: f.destination,
        families,
        space: f.space,
        destination_space: maybe_word(f.destination_space),
        owner: maybe_word(f.owner),
        projected_floating: f.projected_floating,
        in_floats: f.in_floats,
        has_layout: f.layout.is_some(),
        preserve_widths: f.preserve_widths,
        unavailable: f.unavailable,
        placeable: f.placeable,
    }
}

pub(crate) fn engine_relocation_plan(
    plan: abi::BoundaryRelocationWire,
) -> rift_core::placement::Relocation<TreeDirection, (), ()> {
    use rift_core::placement::{
        Afterwards, Assign, Observed, Placed, Projection, Relocation, RelocationRefusal as R, Width,
    };
    let width = |w: abi::BoundaryWidthWire| match w {
        abi::BoundaryWidthWire::Preserve => Width::Preserve,
        abi::BoundaryWidthWire::AsIs => Width::AsIs,
    };
    // SAFETY: each arm reads the payload its tag names.
    match plan.tag {
        abi::BoundaryRelocationWireTag::Refused => {
            Relocation::Refused(match unsafe { *plan.borrow_payload_refused_unchecked() } {
                abi::BoundaryRelocationRefusalWire::UnknownWorkspace => R::UnknownWorkspace,
                abi::BoundaryRelocationRefusalWire::OtherSpace => R::OtherSpace,
                abi::BoundaryRelocationRefusalWire::OwnedElsewhere => R::OwnedElsewhere,
                abi::BoundaryRelocationRefusalWire::DirectionalWithoutLayout => {
                    R::DirectionalWithoutLayout
                }
            })
        }
        abi::BoundaryRelocationWireTag::Move => {
            let m = unsafe { plan.borrow_payload_move_unchecked() };
            let projection = match m.projection.tag {
                abi::BoundaryProjectionWireTag::Float => Projection::Float {
                    observed: match unsafe { *m.projection.borrow_payload_float_unchecked() } {
                        abi::BoundaryObservedWire::WasMember => Observed::WasMember,
                        abi::BoundaryObservedWire::Moved => Observed::Moved,
                    },
                },
                abi::BoundaryProjectionWireTag::Unfloat => Projection::Unfloat {
                    placed: match unsafe { *m.projection.borrow_payload_unfloat_unchecked() } {
                        abi::BoundaryPlacedToken::Edited => Placed::Edited { tree: (), width: () },
                        abi::BoundaryPlacedToken::Add => Placed::Add { layout: (), width: () },
                        abi::BoundaryPlacedToken::NoLayout => Placed::NoLayout,
                    },
                },
                abi::BoundaryProjectionWireTag::Tile => {
                    let p = unsafe { m.projection.borrow_payload_tile_unchecked() };
                    Projection::Tile {
                        placed: match p.tag {
                            abi::BoundaryPlacedWidthTag::Edited => Placed::Edited {
                                tree: (),
                                width: width(unsafe { *p.borrow_payload_edited_unchecked() }),
                            },
                            abi::BoundaryPlacedWidthTag::Add => Placed::Add {
                                layout: (),
                                width: width(unsafe { *p.borrow_payload_add_unchecked() }),
                            },
                            abi::BoundaryPlacedWidthTag::NoLayout => Placed::NoLayout,
                        },
                    }
                }
                abi::BoundaryProjectionWireTag::Toward => {
                    let t = unsafe { m.projection.borrow_payload_toward_unchecked() };
                    Projection::Toward {
                        direction: from_direction(t.direction),
                        width: width(t.width),
                        layout: (),
                    }
                }
            };
            Relocation::Move {
                assign: match m.assign {
                    abi::BoundaryAssignWire::Already => Assign::Already,
                    abi::BoundaryAssignWire::Assign => Assign::Assign,
                },
                projection,
                afterwards: match m.afterwards {
                    abi::BoundaryAfterwardsWire::Suspended => Afterwards::Suspended,
                    abi::BoundaryAfterwardsWire::Resumed => Afterwards::Resumed,
                    abi::BoundaryAfterwardsWire::AsIs => Afterwards::AsIs,
                },
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's drop choices.

type DropActionOf = rift_core::placement::WindowDropAction<TreeDirection>;

fn drop_action_wire(action: DropActionOf) -> abi::BoundaryDropActionWire {
    use abi::BoundaryDropActionWireTag as Tag;
    use rift_core::placement::WindowDropAction as A;
    match action {
        A::Swap => union!(
            BoundaryDropActionWire,
            BoundaryDropActionWirePayload.swap,
            Tag::Swap
        ),
        A::Stack => union!(
            BoundaryDropActionWire,
            BoundaryDropActionWirePayload.stack,
            Tag::Stack
        ),
        A::Insert(d) => union!(
            BoundaryDropActionWire,
            BoundaryDropActionWirePayload.insert(tree_direction(d)),
            Tag::Insert
        ),
        A::Move(d) => union!(
            BoundaryDropActionWire,
            BoundaryDropActionWirePayload.r#move(tree_direction(d)),
            Tag::Move
        ),
        A::ConsumeOrExpel(d) => union!(
            BoundaryDropActionWire,
            BoundaryDropActionWirePayload.consume_or_expel(tree_direction(d)),
            Tag::ConsumeOrExpel
        ),
    }
}

fn from_drop_action_wire(action: &abi::BoundaryDropActionWire) -> DropActionOf {
    use abi::BoundaryDropActionWireTag as Tag;
    use rift_core::placement::WindowDropAction as A;
    // SAFETY: each arm reads the payload its tag names.
    match action.tag {
        Tag::Swap => A::Swap,
        Tag::Stack => A::Stack,
        Tag::Insert => A::Insert(from_direction(unsafe {
            *action.borrow_payload_insert_unchecked()
        })),
        Tag::Move => A::Move(from_direction(unsafe {
            *action.borrow_payload_move_unchecked()
        })),
        Tag::ConsumeOrExpel => A::ConsumeOrExpel(from_direction(unsafe {
            *action.borrow_payload_consume_or_expel_unchecked()
        })),
    }
}

fn maybe_rect(r: Option<Rect>) -> abi::BoundaryMaybeRect {
    use abi::BoundaryMaybeRectTag as Tag;
    match r {
        Some(r) => union!(
            BoundaryMaybeRect,
            BoundaryMaybeRectPayload.some_rect(rect(r)),
            Tag::SomeRect
        ),
        None => union!(BoundaryMaybeRect, BoundaryMaybeRectPayload.no_rect, Tag::NoRect),
    }
}

fn arrangement_wire(a: rift_core::placement::Arrangement) -> abi::BoundaryArrangementWire {
    use rift_core::placement::Arrangement as A;
    match a {
        A::Floating => abi::BoundaryArrangementWire::Floating,
        A::Stack => abi::BoundaryArrangementWire::Stack,
        A::Tiled => abi::BoundaryArrangementWire::Tiled,
    }
}

fn maybe_slot(slot: Option<&Vec<usize>>, host: &abi::RocHost) -> abi::BoundaryMaybeSlot {
    use abi::BoundaryMaybeSlotTag as Tag;
    match slot {
        Some(path) => {
            let words: Vec<u64> = path.iter().map(|&i| i as u64).collect();
            union!(
                BoundaryMaybeSlot,
                BoundaryMaybeSlotPayload.slot(list(&words, host)),
                Tag::Slot
            )
        }
        None => union!(BoundaryMaybeSlot, BoundaryMaybeSlotPayload.no_slot, Tag::NoSlot),
    }
}

pub(crate) fn engine_drop_question(
    question: rift_core::placement::DropQuestion<u64, u64, TreeDirection>,
    host: &abi::RocHost,
) -> abi::BoundaryDropQuestion {
    use abi::BoundaryDropQuestionTag as Tag;
    use rift_core::placement::{DropQuestion as Q, Laid};
    match question {
        Q::Plan(f) => {
            use abi::BoundaryMaybeDropTargetTag as T;
            let target = match f.target {
                Some(t) => union!(
                    BoundaryMaybeDropTarget,
                    BoundaryMaybeDropTargetPayload.target(abi::BoundaryDropTargetWire {
                        window: t.window,
                        action: drop_action_wire(t.action),
                        in_destination: t.in_destination,
                        floating: t.floating,
                    }),
                    T::Target
                ),
                None => union!(
                    BoundaryMaybeDropTarget,
                    BoundaryMaybeDropTargetPayload.no_target,
                    T::NoTarget
                ),
            };
            union!(
                BoundaryDropQuestion,
                BoundaryDropQuestionPayload.plan(abi::BoundaryDropFactsWire {
                    at: maybe_rect(f.at),
                    destination: f.destination,
                    frame: maybe_rect(f.frame),
                    source: maybe_word(f.source),
                    target,
                    window: f.window,
                    floating: f.floating,
                    laid: match f.laid {
                        Laid::NoSpace => abi::BoundaryLaidToken::NoSpace,
                        Laid::NoLayout => abi::BoundaryLaidToken::NoLayout,
                        Laid::Laid(()) => abi::BoundaryLaidToken::Laid,
                    },
                }),
                Tag::Plan
            )
        }
        Q::Kept(ask) => union!(
            BoundaryDropQuestion,
            BoundaryDropQuestionPayload.kept(abi::BoundaryKeptQuestion {
                before: maybe_slot(ask.before.as_ref(), host),
                after: maybe_slot(ask.after.as_ref(), host),
            }),
            Tag::Kept
        ),
        Q::Action(ask) => union!(
            BoundaryDropQuestion,
            BoundaryDropQuestionPayload.action(abi::BoundaryActionQuestion {
                same_slot: ask.same_slot,
                action: drop_action_wire(ask.action),
                center: drop_action_wire(ask.center),
            }),
            Tag::Action
        ),
        Q::Override(ask) => {
            use abi::BoundaryMaybeArrangementTag as T;
            let shown = match ask.0 {
                Some(a) => union!(
                    BoundaryMaybeArrangement,
                    BoundaryMaybeArrangementPayload.arranged(arrangement_wire(a)),
                    T::Arranged
                ),
                None => union!(
                    BoundaryMaybeArrangement,
                    BoundaryMaybeArrangementPayload.no_arrangement,
                    T::NoArrangement
                ),
            };
            union!(
                BoundaryDropQuestion,
                BoundaryDropQuestionPayload.r#override(shown),
                Tag::Override
            )
        }
        Q::Edit(a) => union!(
            BoundaryDropQuestion,
            BoundaryDropQuestionPayload.edit(arrangement_wire(a)),
            Tag::Edit
        ),
    }
}

pub(crate) fn engine_drop_choice(
    choice: abi::BoundaryDropChoice,
) -> rift_core::placement::DropChoice<u64, u64, TreeDirection> {
    use abi::BoundaryDropChoiceTag as Tag;
    use rift_core::placement::{
        Across, DropChoice, DropEdit, DropPlan, DropRefusal as R, Kept, Override,
    };
    let across = |a: &abi::BoundaryAcrossWire| match a.tag {
        abi::BoundaryAcrossWireTag::Same => Across::Same,
        // SAFETY: the tag names the payload.
        abi::BoundaryAcrossWireTag::Into => Across::Into {
            from: unsafe { *a.borrow_payload_into_unchecked() },
        },
    };
    // SAFETY: each arm reads the payload its tag names.
    match choice.tag {
        Tag::Plan => {
            use abi::BoundaryDropPlanWireTag as P;
            let plan = unsafe { choice.borrow_payload_plan_unchecked() };
            DropChoice::Plan(match plan.tag {
                P::Refused => {
                    DropPlan::Refused(match unsafe { *plan.borrow_payload_refused_unchecked() } {
                        abi::BoundaryDropRefusalWire::NotAMember => R::NotAMember,
                        abi::BoundaryDropRefusalWire::NoDestination => R::NoDestination,
                        abi::BoundaryDropRefusalWire::NoLayout => R::NoLayout,
                        abi::BoundaryDropRefusalWire::FloatWithoutFrame => R::FloatWithoutFrame,
                        abi::BoundaryDropRefusalWire::BadFrame => R::BadFrame,
                        abi::BoundaryDropRefusalWire::FloatOntoTarget => R::FloatOntoTarget,
                        abi::BoundaryDropRefusalWire::FloatUnmoved => R::FloatUnmoved,
                        abi::BoundaryDropRefusalWire::TiledWithFrame => R::TiledWithFrame,
                        abi::BoundaryDropRefusalWire::SelfInsert => R::SelfInsert,
                        abi::BoundaryDropRefusalWire::ForeignTarget => R::ForeignTarget,
                        abi::BoundaryDropRefusalWire::FloatingTarget => R::FloatingTarget,
                        abi::BoundaryDropRefusalWire::InPlace => R::InPlace,
                    })
                }
                P::Float => {
                    let f = unsafe { plan.borrow_payload_float_unchecked() };
                    DropPlan::Float {
                        frame: from_rect(f.frame),
                        across: across(&f.across),
                        place: (),
                    }
                }
                P::Relocate => DropPlan::Relocate {
                    from: unsafe { *plan.borrow_payload_relocate_unchecked() },
                    place: (),
                },
                P::Target => {
                    let t = unsafe { plan.borrow_payload_target_unchecked() };
                    DropPlan::Target {
                        target: t.target,
                        action: from_drop_action_wire(&t.action),
                        across: across(&t.across),
                        place: (),
                    }
                }
            })
        }
        Tag::Kept => DropChoice::Kept(match unsafe { *choice.borrow_payload_kept_unchecked() } {
            abi::BoundaryKeptAnswer::Unchanged => Kept::Unchanged,
            abi::BoundaryKeptAnswer::Moved => Kept::Moved,
        }),
        Tag::Action => DropChoice::Action(from_drop_action_wire(unsafe {
            choice.borrow_payload_action_unchecked()
        })),
        Tag::Override => {
            DropChoice::Override(match unsafe { *choice.borrow_payload_override_unchecked() } {
                abi::BoundaryOverrideAnswer::ByZone => Override::ByZone,
                abi::BoundaryOverrideAnswer::Swap => Override::Swap,
            })
        }
        Tag::Edit => DropChoice::Edit(match unsafe { *choice.borrow_payload_edit_unchecked() } {
            abi::BoundaryDropEditAnswer::Refused => DropEdit::Refused,
            abi::BoundaryDropEditAnswer::Edit => DropEdit::Edit,
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's switching choices.

pub(crate) fn engine_switching_question(
    question: rift_core::workspaces::SwitchQuestion<u64, u64>,
) -> abi::BoundarySwitchQuestion {
    use abi::BoundarySwitchQuestionTag as Tag;
    use rift_core::workspaces::{SwitchQuestion as Q, TransferReason};
    match question {
        Q::Switch(a) => union!(
            BoundarySwitchQuestion,
            BoundarySwitchQuestionPayload.switch(abi::BoundarySwitchToQuestion {
                shown_here: maybe_word(a.shown_here),
                target: a.target,
                back_and_forth: a.back_and_forth,
            }),
            Tag::Switch
        ),
        Q::Arrival(a) => union!(
            BoundarySwitchQuestion,
            BoundarySwitchQuestionPayload.arrival(abi::BoundaryArrivalQuestion {
                asked_from: a.asked_from,
                its_space: a.its_space,
                shown_there: maybe_word(a.shown_there),
                target: a.target,
            }),
            Tag::Arrival
        ),
        Q::Source(reason) => union!(
            BoundarySwitchQuestion,
            BoundarySwitchQuestionPayload.source(match reason {
                TransferReason::Explicit => abi::BoundaryTransferReasonWire::Explicit,
                TransferReason::DisplayArrival => abi::BoundaryTransferReasonWire::DisplayArrival,
                TransferReason::DisplayDeparture =>
                    abi::BoundaryTransferReasonWire::DisplayDeparture,
                TransferReason::Restoration => abi::BoundaryTransferReasonWire::Restoration,
            }),
            Tag::Source
        ),
        Q::Moved(a) => union!(
            BoundarySwitchQuestion,
            BoundarySwitchQuestionPayload.moved(abi::BoundaryMovedQuestion {
                source: a.source,
                target: a.target,
            }),
            Tag::Moved
        ),
    }
}

pub(crate) fn engine_switching_choice(
    choice: abi::BoundarySwitchChoice,
) -> rift_core::workspaces::SwitchChoice<u64> {
    use abi::BoundarySwitchChoiceTag as Tag;
    use rift_core::workspaces::{Arrival, Moved, SourceAfter, Switch, SwitchChoice};
    // SAFETY: each arm reads the payload its tag names.
    match choice.tag {
        Tag::Switch => {
            SwitchChoice::Switch(match unsafe { *choice.borrow_payload_switch_unchecked() } {
                abi::BoundarySwitchAnswer::Stay => Switch::Stay,
                abi::BoundarySwitchAnswer::Back => Switch::Back,
                abi::BoundarySwitchAnswer::Navigate => Switch::Navigate,
            })
        }
        Tag::Arrival => {
            use abi::BoundaryArrivalAnswerTag as A;
            let arrival = unsafe { choice.borrow_payload_arrival_unchecked() };
            SwitchChoice::Arrival(match arrival.tag {
                A::Focus => Arrival::Focus(unsafe { *arrival.borrow_payload_focus_unchecked() }),
                A::Activate => Arrival::Activate,
            })
        }
        Tag::Source => {
            SwitchChoice::Source(match unsafe { *choice.borrow_payload_source_unchecked() } {
                abi::BoundarySourceAfterAnswer::Relaid => SourceAfter::Relaid,
                abi::BoundarySourceAfterAnswer::Untouched => SourceAfter::Untouched,
            })
        }
        Tag::Moved => {
            SwitchChoice::Moved(match unsafe { *choice.borrow_payload_moved_unchecked() } {
                abi::BoundaryMovedAnswer::Across => Moved::Across,
                abi::BoundaryMovedAnswer::InPlace => Moved::InPlace,
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The layout engine's focus choices.

pub(crate) fn engine_focus_question(
    question: rift_core::focus::FocusQuestion<u64, u64>,
    host: &abi::RocHost,
) -> abi::BoundaryFocusQuestion {
    use abi::BoundaryFocusQuestionTag as Tag;
    use rift_core::focus::FocusQuestion as Q;
    let eligible = |e: rift_core::focus::Eligible<u64>| abi::BoundaryEligibleWindow {
        window: e.window,
        belongs: e.belongs,
    };
    let maybe_eligible = |e: Option<rift_core::focus::Eligible<u64>>| {
        use abi::BoundaryMaybeEligibleTag as T;
        match e {
            Some(e) => union!(
                BoundaryMaybeEligible,
                BoundaryMaybeEligiblePayload.candidate(eligible(e)),
                T::Candidate
            ),
            None => union!(
                BoundaryMaybeEligible,
                BoundaryMaybeEligiblePayload.no_candidate,
                T::NoCandidate
            ),
        }
    };
    match question {
        Q::Workspace(f) => {
            let visible: Vec<_> = f.visible.iter().copied().map(eligible).collect();
            union!(
                BoundaryFocusQuestion,
                BoundaryFocusQuestionPayload.workspace(abi::BoundaryWorkspaceFocusQuestion {
                    preferred: maybe_eligible(f.preferred),
                    last_focused: maybe_eligible(f.last_focused),
                    selected: maybe_eligible(f.selected),
                    visible: list(&visible, host),
                    floating: list(&f.floating, host),
                    floating_last_focus: maybe_word(f.floating_last_focus),
                }),
                Tag::Workspace
            )
        }
        Q::Record { workspace, focus } => {
            use abi::BoundaryMaybeCommittedTag as T;
            let focus = match focus {
                Some(c) => union!(
                    BoundaryMaybeCommitted,
                    BoundaryMaybeCommittedPayload.focus(abi::BoundaryCommittedWindow {
                        window: c.window,
                        belongs: c.belongs,
                        floating: c.floating,
                    }),
                    T::Focus
                ),
                None => union!(
                    BoundaryMaybeCommitted,
                    BoundaryMaybeCommittedPayload.no_focus,
                    T::NoFocus
                ),
            };
            union!(
                BoundaryFocusQuestion,
                BoundaryFocusQuestionPayload
                    .record(abi::BoundaryRecordQuestion { workspace, focus }),
                Tag::Record
            )
        }
        Q::Cycle { floating, focused, direction } => union!(
            BoundaryFocusQuestion,
            BoundaryFocusQuestionPayload.cycle(abi::BoundaryCycleQuestion {
                floating: list(&floating, host),
                focused: maybe_word(focused),
                direction: tree_direction(direction),
            }),
            Tag::Cycle
        ),
        Q::Edge { direction, scrolling } => union!(
            BoundaryFocusQuestion,
            BoundaryFocusQuestionPayload.edge(abi::BoundaryEdgeQuestion {
                direction: tree_direction(direction),
                scrolling,
            }),
            Tag::Edge
        ),
        Q::Entry { directional, visible } => union!(
            BoundaryFocusQuestion,
            BoundaryFocusQuestionPayload.entry(abi::BoundaryEntryQuestion {
                directional: maybe_word(directional),
                visible: list(&visible, host),
            }),
            Tag::Entry
        ),
        Q::Fallback {
            first_floating,
            previous,
            first_visible,
        } => union!(
            BoundaryFocusQuestion,
            BoundaryFocusQuestionPayload.fallback(abi::BoundaryFallbackQuestion {
                first_floating: maybe_word(first_floating),
                previous: maybe_word(previous),
                first_visible: maybe_word(first_visible),
            }),
            Tag::Fallback
        ),
        Q::SpaceInDirection { current, direction, candidates } => {
            let candidates: Vec<_> = (candidates.into_iter())
                .map(|(space, r)| abi::BoundarySpaceRect { space, rect: rect(r) })
                .collect();
            union!(
                BoundaryFocusQuestion,
                BoundaryFocusQuestionPayload.space_in_direction(
                    abi::BoundarySpaceInDirectionQuestion {
                        current: rect(current),
                        direction: tree_direction(direction),
                        candidates: list(&candidates, host),
                    }
                ),
                Tag::SpaceInDirection
            )
        }
    }
}

pub(crate) fn engine_focus_choice(
    choice: abi::BoundaryFocusChoice,
) -> rift_core::focus::FocusChoice<u64, u64> {
    use abi::BoundaryFocusChoiceTag as Tag;
    use rift_core::focus::{FocusChoice, FocusRecord, PastTheEdge};
    // SAFETY: each arm reads the payload its tag names.
    match choice.tag {
        Tag::Window => FocusChoice::Window(from_maybe_word(unsafe {
            *choice.borrow_payload_window_unchecked()
        })),
        Tag::Space => FocusChoice::Space(from_maybe_word(unsafe {
            *choice.borrow_payload_space_unchecked()
        })),
        Tag::Edge => FocusChoice::Edge(match unsafe { *choice.borrow_payload_edge_unchecked() } {
            abi::BoundaryPastTheEdge::Stop => PastTheEdge::Stop,
            abi::BoundaryPastTheEdge::NextSpace => PastTheEdge::NextSpace,
        }),
        Tag::Record => {
            use abi::BoundaryFocusRecordAnswerTag as R;
            let record = unsafe { choice.borrow_payload_record_unchecked() };
            FocusChoice::Record(match record.tag {
                R::NoWorkspace => FocusRecord::NoWorkspace,
                R::Cleared => FocusRecord::Cleared,
                R::Floating => {
                    FocusRecord::Floating(unsafe { *record.borrow_payload_floating_unchecked() })
                }
                R::Tiled => FocusRecord::Tiled(unsafe { *record.borrow_payload_tiled_unchecked() }),
            })
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The native memory.

fn native_current(current: Current<u64>, host: &abi::RocHost) -> abi::BoundaryNativeCurrent {
    use abi::BoundaryNativeCurrentTag as Tag;
    match current {
        Current::Unlaid => {
            union!(
                BoundaryNativeCurrent,
                BoundaryNativeCurrentPayload.unlaid,
                Tag::Unlaid
            )
        }
        Current::Laid { candidates, .. } => {
            let candidates: Vec<_> = (candidates.into_iter())
                .map(|c| abi::BoundaryNativeCandidate {
                    window: c.window,
                    in_workspace: c.in_workspace,
                    present: c.present,
                    floating: c.floating,
                })
                .collect();
            union!(
                BoundaryNativeCurrent,
                BoundaryNativeCurrentPayload.laid(list(&candidates, host)),
                Tag::Laid
            )
        }
    }
}

fn native_event(event: NativeEvent<u64, u64>, host: &abi::RocHost) -> abi::BoundaryNativeEvent {
    use abi::BoundaryNativeEventTag as Tag;
    let windows = |workspace, windows: Vec<u64>| abi::BoundaryNativeWindows {
        workspace,
        windows: list(&windows, host),
    };
    match event {
        NativeEvent::Kept { workspace, windows: w } => union!(
            BoundaryNativeEvent,
            BoundaryNativeEventPayload.kept(windows(workspace, w)),
            Tag::Kept
        ),
        NativeEvent::Edited { workspace, windows: w } => union!(
            BoundaryNativeEvent,
            BoundaryNativeEventPayload.edited(windows(workspace, w)),
            Tag::Edited
        ),
        NativeEvent::Forgotten(workspace) => union!(
            BoundaryNativeEvent,
            BoundaryNativeEventPayload.forgotten(workspace),
            Tag::Forgotten
        ),
        NativeEvent::Cleared => {
            union!(
                BoundaryNativeEvent,
                BoundaryNativeEventPayload.cleared,
                Tag::Cleared
            )
        }
        NativeEvent::ReconcileBegan => union!(
            BoundaryNativeEvent,
            BoundaryNativeEventPayload.reconcile_began,
            Tag::ReconcileBegan
        ),
        NativeEvent::ReconcileEnded => union!(
            BoundaryNativeEvent,
            BoundaryNativeEventPayload.reconcile_ended,
            Tag::ReconcileEnded
        ),
        NativeEvent::RestoreAsked {
            workspace,
            returning,
            current,
            held,
        } => union!(
            BoundaryNativeEvent,
            BoundaryNativeEventPayload.restore_asked(abi::BoundaryNativeAsk {
                workspace,
                returning: maybe_word(returning),
                current: native_current(current, host),
                held: list(&held, host),
            }),
            Tag::RestoreAsked
        ),
    }
}

fn from_native_answer(a: &abi::BoundaryNativeAnswer) -> Decided<u64, u64> {
    use abi::BoundaryNativeAnswerTag as Tag;
    // SAFETY: each arm reads the payload its tag names.
    match a.tag {
        Tag::Nothing => Decided::Nothing,
        Tag::Deferred => Decided::Deferred,
        Tag::Restore => {
            let p = unsafe { a.borrow_payload_restore_unchecked() };
            Decided::Restore(Decision {
                remove: p.remove.as_slice().to_vec(),
                ordered: p.ordered.as_slice().to_vec(),
                add: p.add.as_slice().to_vec(),
                spent: p.spent,
            })
        }
        Tag::Waited => {
            Decided::Waited(unsafe { a.borrow_payload_waited_unchecked() }.as_slice().to_vec())
        }
    }
}

/// The native memory's box, which only Roc can read or free; only the `roc_native_*` entries
/// make and take one. Dropping it releases the machine.
pub(crate) struct NativeBox(abi::RocBox);

impl NativeBox {
    pub(crate) fn empty() -> NativeBox { NativeBox(unsafe { abi::roc_native_init() }) }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// An event: the machine after it, and what it answered.
    pub(crate) fn step(
        self,
        event: NativeEvent<u64, u64>,
        host: &abi::RocHost,
    ) -> (NativeBox, Decided<u64, u64>) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back. The
        // answer is read in full, then released (its lists with it).
        let stepped = unsafe { abi::roc_native_step(self.into_raw(), native_event(event, host)) };
        let answer = from_native_answer(&stepped.answer);
        unsafe { stepped.answer.decref(host) };
        (NativeBox(stepped.model), answer)
    }

    /// Which workspaces hold a snapshot, and the batch.
    pub(crate) fn view(self, host: &abi::RocHost) -> (NativeBox, NativeOwned<u64>) {
        // SAFETY: as in `step`; the lists are Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_native_view(self.into_raw()) };
        let held = viewed.held.as_slice().iter().copied().collect();
        let batch = match viewed.batch.tag {
            abi::BoundaryNativeBatchViewTag::Idle => Batch::Idle,
            abi::BoundaryNativeBatchViewTag::Collecting => Batch::Collecting(
                // SAFETY: the tag says the payload is the waiting workspaces.
                unsafe { viewed.batch.borrow_payload_collecting_unchecked() }
                    .as_slice()
                    .iter()
                    .copied()
                    .collect(),
            ),
        };
        unsafe {
            release_flat(viewed.held, host);
            viewed.batch.decref(host);
        }
        (NativeBox(viewed.model), NativeOwned { held, batch })
    }
}

impl Drop for NativeBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_native_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// A startup restore's matching state.

fn persist_view(view: PersistView<u64, u64, u64>, host: &abi::RocHost) -> abi::BoundaryPersistView {
    use abi::BoundaryPersistRestoreTag as Tag;
    let words =
        |set: std::collections::BTreeSet<u64>| list(&set.into_iter().collect::<Vec<_>>(), host);
    let restore = match view.restore {
        Restore::Idle => union!(
            BoundaryPersistRestore,
            BoundaryPersistRestorePayload.idle,
            Tag::Idle
        ),
        Restore::AwaitingTopology { awaiting, discoveries } => union!(
            BoundaryPersistRestore,
            BoundaryPersistRestorePayload.awaiting_topology(abi::BoundaryPersistWait {
                awaiting: words(awaiting),
                discoveries: list(&discoveries, host),
            }),
            Tag::AwaitingTopology
        ),
        Restore::Restoring { awaiting } => union!(
            BoundaryPersistRestore,
            BoundaryPersistRestorePayload.restoring(words(awaiting)),
            Tag::Restoring
        ),
    };
    abi::BoundaryPersistView {
        restore,
        unresolved: words(view.unresolved),
    }
}

fn from_persist_view(view: &abi::BoundaryPersistView) -> PersistView<u64, u64, u64> {
    use abi::BoundaryPersistRestoreTag as Tag;
    let set = |words: &abi::RocListWith<u64, false>| words.as_slice().iter().copied().collect();
    // SAFETY: each arm reads the payload its tag names.
    let restore = match view.restore.tag {
        Tag::Idle => Restore::Idle,
        Tag::AwaitingTopology => {
            let wait = unsafe { view.restore.borrow_payload_awaiting_topology_unchecked() };
            Restore::AwaitingTopology {
                awaiting: set(&wait.awaiting),
                discoveries: wait.discoveries.as_slice().to_vec(),
            }
        }
        Tag::Restoring => Restore::Restoring {
            awaiting: set(unsafe { view.restore.borrow_payload_restoring_unchecked() }),
        },
    };
    PersistView {
        restore,
        unresolved: set(&view.unresolved),
    }
}

fn persist_event(
    crossing: Crossing<u64, u64, u64>,
    host: &abi::RocHost,
) -> abi::BoundaryPersistEvent {
    use abi::BoundaryPersistEventTag as Tag;
    match crossing {
        Crossing::Event(PersistenceEvent::TopologyAwaited { unresolved }) => union!(
            BoundaryPersistEvent,
            BoundaryPersistEventPayload.topology_awaited(list(&unresolved, host)),
            Tag::TopologyAwaited
        ),
        Crossing::Event(PersistenceEvent::Gone(windows)) => union!(
            BoundaryPersistEvent,
            BoundaryPersistEventPayload.gone(list(&windows, host)),
            Tag::Gone
        ),
        Crossing::Event(PersistenceEvent::StillUnresolved(space)) => union!(
            BoundaryPersistEvent,
            BoundaryPersistEventPayload.still_unresolved(space),
            Tag::StillUnresolved
        ),
        Crossing::DiscoveryFinished(discovery) => union!(
            BoundaryPersistEvent,
            BoundaryPersistEventPayload.discovery_finished(discovery),
            Tag::DiscoveryFinished
        ),
        Crossing::TopologyProven => union!(
            BoundaryPersistEvent,
            BoundaryPersistEventPayload.topology_proven,
            Tag::TopologyProven
        ),
    }
}

fn from_persist_answer(a: &abi::BoundaryPersistAnswer) -> Answered<u64, u64> {
    use abi::BoundaryPersistAnswerTag as Tag;
    // SAFETY: each arm reads the payload its tag names.
    match a.tag {
        Tag::Nothing => Answered::Nothing,
        Tag::Discovery => {
            Answered::Discovery(match unsafe { a.borrow_payload_discovery_unchecked() } {
                abi::BoundaryPersistDiscovery::Queued => Discovery::Queued,
                abi::BoundaryPersistDiscovery::Settle => Discovery::Settle,
                abi::BoundaryPersistDiscovery::Nothing => Discovery::Nothing,
            })
        }
        Tag::Proven => {
            let proven = unsafe { a.borrow_payload_proven_unchecked() };
            let opened = match proven.opened.tag {
                abi::BoundaryPersistOpenedTag::NoWait => Opened::NoWait,
                abi::BoundaryPersistOpenedTag::Wait => Opened::Wait(
                    unsafe { proven.opened.borrow_payload_wait_unchecked() }.as_slice().to_vec(),
                ),
            };
            Answered::Proven {
                saved: proven.saved.as_slice().iter().copied().collect(),
                opened,
            }
        }
    }
}

/// The matching state's box, which only Roc can read or free; only the `roc_persist_*` entries
/// make and take one. Dropping it releases the machine.
pub(crate) struct PersistBox(abi::RocBox);

impl PersistBox {
    pub(crate) fn seeded(view: PersistView<u64, u64, u64>, host: &abi::RocHost) -> PersistBox {
        // SAFETY: the view's lists are given to Roc, which owns them from here.
        PersistBox(unsafe { abi::roc_persist_seed(persist_view(view, host)) })
    }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// A change: the machine after it, and what it answered.
    pub(crate) fn step(
        self,
        crossing: Crossing<u64, u64, u64>,
        host: &abi::RocHost,
    ) -> (PersistBox, Answered<u64, u64>) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back. The
        // answer is read in full, then released (its lists with it).
        let stepped =
            unsafe { abi::roc_persist_step(self.into_raw(), persist_event(crossing, host)) };
        let answer = from_persist_answer(&stepped.answer);
        unsafe { stepped.answer.decref(host) };
        (PersistBox(stepped.model), answer)
    }

    /// The whole state.
    pub(crate) fn view(self, host: &abi::RocHost) -> (PersistBox, PersistView<u64, u64, u64>) {
        // SAFETY: as in `step`; the view is Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_persist_view(self.into_raw()) };
        let view = from_persist_view(&viewed.view);
        unsafe { viewed.view.decref(host) };
        (PersistBox(viewed.model), view)
    }
}

impl Drop for PersistBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_persist_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The evictions.

/// The evictions machine as words: windows, displays and workspaces; pids as i32.
pub(crate) type WordEvictions = Evictions<u64, u64, u64>;

fn eviction_event(event: EvictionEvent<u64, i32, u64, u64>) -> abi::BoundaryEvictionEvent {
    use abi::BoundaryEvictionEventTag as Tag;
    match event {
        EvictionEvent::Evicted {
            window,
            from,
            ordinal,
            landed,
            landed_on,
        } => union!(
            BoundaryEvictionEvent,
            BoundaryEvictionEventPayload.evicted(abi::BoundaryEvictionMove {
                window,
                from,
                ordinal,
                landed,
                landed_on: maybe_word(landed_on),
            }),
            Tag::Evicted
        ),
        EvictionEvent::Forgotten(window) => union!(
            BoundaryEvictionEvent,
            BoundaryEvictionEventPayload.forgotten(window),
            Tag::Forgotten
        ),
        EvictionEvent::Replaced { from, to } => union!(
            BoundaryEvictionEvent,
            BoundaryEvictionEventPayload.replaced(abi::BoundaryEvictionPair { from, to }),
            Tag::Replaced
        ),
        EvictionEvent::AppQuit(pid) => union!(
            BoundaryEvictionEvent,
            BoundaryEvictionEventPayload.app_quit(pid),
            Tag::AppQuit
        ),
    }
}

/// The evictions machine's box, which only Roc can read or free; only the `roc_evictions_*`
/// entries make and take one. Dropping it releases the machine.
pub(crate) struct EvictionsBox(abi::RocBox);

impl EvictionsBox {
    pub(crate) fn empty() -> EvictionsBox { EvictionsBox(unsafe { abi::roc_evictions_init() }) }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// An event: the machine after it.
    pub(crate) fn step(self, event: EvictionEvent<u64, i32, u64, u64>) -> (EvictionsBox, ()) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back.
        let stepped = unsafe { abi::roc_evictions_step(self.into_raw(), eviction_event(event)) };
        (EvictionsBox(stepped), ())
    }

    /// Every record.
    pub(crate) fn view(self, host: &abi::RocHost) -> (EvictionsBox, WordEvictions) {
        // SAFETY: as in `step`; the list is Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_evictions_view(self.into_raw()) };
        let view = Evictions::from_parts(viewed.records.as_slice().iter().map(|r| {
            (r.window, Eviction {
                display: r.display,
                ordinal: r.ordinal,
                landed: r.landed,
            })
        }));
        unsafe { release_flat(viewed.records, host) };
        (EvictionsBox(viewed.model), view)
    }
}

impl Drop for EvictionsBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_evictions_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The floating state.

/// The floating machine as words: windows and workspaces, pids as i32, frames as plain rects.
pub(crate) type WordFloats = Floats<u64, u64, Rect>;

fn float_fullscreen(kind: FullscreenKind) -> abi::BoundaryFloatFullscreen {
    match kind {
        FullscreenKind::Full => abi::BoundaryFloatFullscreen::Full,
        FullscreenKind::WithinGaps => abi::BoundaryFloatFullscreen::WithinGaps,
    }
}

fn from_float_fullscreen(kind: abi::BoundaryFloatFullscreen) -> FullscreenKind {
    match kind {
        abi::BoundaryFloatFullscreen::Full => FullscreenKind::Full,
        abi::BoundaryFloatFullscreen::WithinGaps => FullscreenKind::WithinGaps,
    }
}

fn floats_event(event: FloatsEvent<u64, i32, u64, Rect>) -> abi::BoundaryFloatsEvent {
    use abi::BoundaryFloatsEventTag as Tag;
    match event {
        FloatsEvent::Floated(w) => {
            union!(
                BoundaryFloatsEvent,
                BoundaryFloatsEventPayload.floated(w),
                Tag::Floated
            )
        }
        FloatsEvent::Unfloated(w) => {
            union!(
                BoundaryFloatsEvent,
                BoundaryFloatsEventPayload.unfloated(w),
                Tag::Unfloated
            )
        }
        FloatsEvent::Fullscreen(window, kind) => {
            use abi::BoundaryMaybeFloatFullscreenTag as K;
            let kind = match kind {
                Some(kind) => union!(
                    BoundaryMaybeFloatFullscreen,
                    BoundaryMaybeFloatFullscreenPayload.fullscreen(float_fullscreen(kind)),
                    K::Fullscreen
                ),
                None => union!(
                    BoundaryMaybeFloatFullscreen,
                    BoundaryMaybeFloatFullscreenPayload.not_fullscreen,
                    K::NotFullscreen
                ),
            };
            union!(
                BoundaryFloatsEvent,
                BoundaryFloatsEventPayload
                    .fullscreen(abi::BoundaryFloatFullscreenSet { window, kind }),
                Tag::Fullscreen
            )
        }
        FloatsEvent::FloatingFocus(w) => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.floating_focus(maybe_word(w)),
            Tag::FloatingFocus
        ),
        FloatsEvent::Focused(w) => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.focused(maybe_word(w)),
            Tag::Focused
        ),
        FloatsEvent::FocusLeft(w) => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.focus_left(w),
            Tag::FocusLeft
        ),
        FloatsEvent::Replaced { from, to } => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.replaced(abi::BoundaryFloatPair { from, to }),
            Tag::Replaced
        ),
        FloatsEvent::AppQuit(pid) => {
            union!(
                BoundaryFloatsEvent,
                BoundaryFloatsEventPayload.app_quit(pid),
                Tag::AppQuit
            )
        }
        FloatsEvent::FloatingTaken => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.floating_taken,
            Tag::FloatingTaken
        ),
        FloatsEvent::FrameStored {
            workspace,
            window,
            frame,
            if_absent,
        } => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.frame_stored(abi::BoundaryFloatFrame {
                workspace,
                window,
                frame: rect(frame),
                if_absent,
            }),
            Tag::FrameStored
        ),
        FloatsEvent::FramesForgotten(w) => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.frames_forgotten(w),
            Tag::FramesForgotten
        ),
        FloatsEvent::FrameForgotten { workspace, window } => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload
                .frame_forgotten(abi::BoundaryFloatWorkspaceWindow { workspace, window }),
            Tag::FrameForgotten
        ),
        FloatsEvent::WorkspaceForgotten(ws) => union!(
            BoundaryFloatsEvent,
            BoundaryFloatsEventPayload.workspace_forgotten(ws),
            Tag::WorkspaceForgotten
        ),
    }
}

/// The floating machine's box, which only Roc can read or free; only the `roc_floats_*` entries
/// make and take one. Dropping it releases the machine.
pub(crate) struct FloatsBox(abi::RocBox);

impl FloatsBox {
    pub(crate) fn empty() -> FloatsBox { FloatsBox(unsafe { abi::roc_floats_init() }) }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    pub(crate) fn step(self, event: FloatsEvent<u64, i32, u64, Rect>) -> (FloatsBox, ()) {
        // SAFETY: the box is this machine's, given to the step; its successor comes back.
        let model = unsafe { abi::roc_floats_step(self.into_raw(), floats_event(event)) };
        (FloatsBox(model), ())
    }

    /// Everything the machine holds, each list in word order.
    pub(crate) fn view(self, host: &abi::RocHost) -> (FloatsBox, WordFloats) {
        // SAFETY: as in `step`; the lists are Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_floats_view(self.into_raw()) };
        let floats = Floats::from_parts(
            viewed.floating.as_slice().iter().copied(),
            viewed
                .fullscreen
                .as_slice()
                .iter()
                .map(|e| (e.window, from_float_fullscreen(e.kind))),
            from_maybe_word(viewed.floating_focus),
            from_maybe_word(viewed.focused),
            viewed
                .frames
                .as_slice()
                .iter()
                .map(|e| (e.workspace, e.window, from_rect(e.frame))),
        );
        unsafe {
            release_flat(viewed.floating, host);
            release_flat(viewed.fullscreen, host);
            release_flat(viewed.frames, host);
        }
        (FloatsBox(viewed.model), floats)
    }
}

impl Drop for FloatsBox {
    fn drop(&mut self) {
        // SAFETY: the box is this machine's and is never used again.
        unsafe { abi::roc_floats_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The mode table.

fn pointer_now(pointer: rift_core::Pointer<u64>) -> abi::BoundaryPointerNow {
    use abi::BoundaryPointerNowTag as Tag;
    match pointer {
        rift_core::Pointer::Idle => {
            union!(BoundaryPointerNow, BoundaryPointerNowPayload.idle, Tag::Idle)
        }
        rift_core::Pointer::Pressing(window) => union!(
            BoundaryPointerNow,
            BoundaryPointerNowPayload.pressing(window),
            Tag::Pressing
        ),
        rift_core::Pointer::Dragging(window) => union!(
            BoundaryPointerNow,
            BoundaryPointerNowPayload.dragging(window),
            Tag::Dragging
        ),
    }
}

fn from_pointer_now(pointer: abi::BoundaryPointerNow) -> rift_core::Pointer<u64> {
    use abi::BoundaryPointerNowTag as Tag;
    match pointer.tag {
        Tag::Idle => rift_core::Pointer::Idle,
        // SAFETY: the tag says the payload is the window.
        Tag::Pressing => {
            rift_core::Pointer::Pressing(unsafe { *pointer.borrow_payload_pressing_unchecked() })
        }
        // SAFETY: the tag says the payload is the window.
        Tag::Dragging => {
            rift_core::Pointer::Dragging(unsafe { *pointer.borrow_payload_dragging_unchecked() })
        }
    }
}

fn initiative(initiative: rift_core::Initiative) -> abi::BoundaryInitiative {
    use abi::BoundaryInitiativeTag as Tag;
    use rift_core::{Initiative, InputClass};
    match initiative {
        Initiative::UserInput(class) => union!(
            BoundaryInitiative,
            BoundaryInitiativePayload.user_input(match class {
                InputClass::Steering => abi::BoundaryInputClass::Steering,
                InputClass::Arranging => abi::BoundaryInputClass::Arranging,
                InputClass::Inert => abi::BoundaryInputClass::Inert,
                InputClass::Hover => abi::BoundaryInputClass::Hover,
            }),
            Tag::UserInput
        ),
        Initiative::Arrange => {
            union!(
                BoundaryInitiative,
                BoundaryInitiativePayload.arrange,
                Tag::Arrange
            )
        }
        Initiative::RetireWindows => union!(
            BoundaryInitiative,
            BoundaryInitiativePayload.retire_windows,
            Tag::RetireWindows
        ),
        Initiative::SwitchWorkspaceFocus => union!(
            BoundaryInitiative,
            BoundaryInitiativePayload.switch_workspace_focus,
            Tag::SwitchWorkspaceFocus
        ),
        Initiative::WarpFocus => {
            union!(
                BoundaryInitiative,
                BoundaryInitiativePayload.warp_focus,
                Tag::WarpFocus
            )
        }
        Initiative::FollowActivation => union!(
            BoundaryInitiative,
            BoundaryInitiativePayload.follow_activation,
            Tag::FollowActivation
        ),
    }
}

pub(crate) fn modes_question(
    modes: rift_core::modes::Modes<u64>,
    asked: rift_core::Initiative,
) -> abi::BoundaryModesQuestion {
    use rift_core::modes::{
        FocusClaim, Menu, MissionControl, Modal, UserSpaces, Viewport, Wake, WorkspaceSwitch,
    };
    abi::BoundaryModesQuestion {
        initiative: initiative(asked),
        pointer: pointer_now(modes.pointer),
        menu: match modes.menu {
            Menu::Closed => abi::BoundaryMenuNow::Closed,
            Menu::Open => abi::BoundaryMenuNow::Open,
        },
        mission_control: match modes.mission_control {
            MissionControl::Inactive => abi::BoundaryMissionControlNow::Inactive,
            MissionControl::Active => abi::BoundaryMissionControlNow::Active,
        },
        modal: match modes.modal {
            Modal::Clear => abi::BoundaryModalNow::Clear,
            Modal::Frontmost => abi::BoundaryModalNow::Frontmost,
        },
        viewport: match modes.viewport {
            Viewport::Free => abi::BoundaryViewportNow::Free,
            Viewport::Gesturing => abi::BoundaryViewportNow::Gesturing,
        },
        focus_claim: match modes.focus_claim {
            FocusClaim::Free => abi::BoundaryFocusClaimNow::Free,
            FocusClaim::PausesHover => abi::BoundaryFocusClaimNow::PausesHover,
        },
        user_spaces: match modes.user_spaces {
            UserSpaces::Shown => abi::BoundaryUserSpacesNow::Shown,
            UserSpaces::None => abi::BoundaryUserSpacesNow::None,
        },
        wake: match modes.wake {
            Wake::UserPresent => abi::BoundaryWakeNow::UserPresent,
            Wake::AwaitingInput => abi::BoundaryWakeNow::AwaitingInput,
        },
        workspace_switch: match modes.workspace_switch {
            WorkspaceSwitch::Idle => abi::BoundaryWorkspaceSwitchNow::Idle,
            WorkspaceSwitch::Switching => abi::BoundaryWorkspaceSwitchNow::Switching,
        },
        topology: topology_now(modes.topology),
    }
}

fn topology_now(topology: rift_core::modes::Topology) -> abi::BoundaryTopologyNow {
    use rift_core::modes::Topology;
    match topology {
        Topology::Settled => abi::BoundaryTopologyNow::Settled,
        Topology::Unsettled => abi::BoundaryTopologyNow::Unsettled,
    }
}

pub(crate) fn from_mode_verdict(
    verdict: abi::BoundaryModeVerdict,
) -> rift_core::modes::Verdict<u64> {
    use abi::BoundaryModeVerdictTag as Tag;
    use rift_core::modes::Verdict;
    match verdict.tag {
        Tag::Admitted => Verdict::Admitted,
        Tag::Refused => Verdict::Refused(from_refusing_axis(
            // SAFETY: the tag says the payload is the refusing axis.
            unsafe { *verdict.borrow_payload_refused_unchecked() },
        )),
    }
}

fn from_refusing_axis(axis: abi::BoundaryRefusingAxis) -> rift_core::modes::Axis<u64> {
    use abi::BoundaryRefusingAxisTag as AxisTag;
    use rift_core::modes::Axis;
    match axis.tag {
        // SAFETY: the tag says the payload is the pointer.
        AxisTag::Pointer => Axis::Pointer(from_pointer_now(unsafe {
            *axis.borrow_payload_pointer_unchecked()
        })),
        AxisTag::Menu => Axis::Menu,
        AxisTag::MissionControl => Axis::MissionControl,
        AxisTag::Modal => Axis::Modal,
        AxisTag::Viewport => Axis::Viewport,
        AxisTag::FocusClaim => Axis::FocusClaim,
        AxisTag::UserSpaces => Axis::UserSpaces,
        AxisTag::Wake => Axis::Wake,
        AxisTag::WorkspaceSwitch => Axis::WorkspaceSwitch,
        AxisTag::Topology => Axis::Topology,
    }
}

fn refusing_axis(axis: rift_core::modes::Axis<u64>) -> abi::BoundaryRefusingAxis {
    use abi::BoundaryRefusingAxisTag as Tag;
    use rift_core::modes::Axis;
    match axis {
        Axis::Pointer(pointer) => union!(
            BoundaryRefusingAxis,
            BoundaryRefusingAxisPayload.pointer(pointer_now(pointer)),
            Tag::Pointer
        ),
        Axis::Menu => union!(BoundaryRefusingAxis, BoundaryRefusingAxisPayload.menu, Tag::Menu),
        Axis::MissionControl => union!(
            BoundaryRefusingAxis,
            BoundaryRefusingAxisPayload.mission_control,
            Tag::MissionControl
        ),
        Axis::Modal => union!(
            BoundaryRefusingAxis,
            BoundaryRefusingAxisPayload.modal,
            Tag::Modal
        ),
        Axis::Viewport => {
            union!(
                BoundaryRefusingAxis,
                BoundaryRefusingAxisPayload.viewport,
                Tag::Viewport
            )
        }
        Axis::FocusClaim => {
            union!(
                BoundaryRefusingAxis,
                BoundaryRefusingAxisPayload.focus_claim,
                Tag::FocusClaim
            )
        }
        Axis::UserSpaces => {
            union!(
                BoundaryRefusingAxis,
                BoundaryRefusingAxisPayload.user_spaces,
                Tag::UserSpaces
            )
        }
        Axis::Wake => union!(BoundaryRefusingAxis, BoundaryRefusingAxisPayload.wake, Tag::Wake),
        Axis::WorkspaceSwitch => union!(
            BoundaryRefusingAxis,
            BoundaryRefusingAxisPayload.workspace_switch,
            Tag::WorkspaceSwitch
        ),
        Axis::Topology => {
            union!(
                BoundaryRefusingAxis,
                BoundaryRefusingAxisPayload.topology,
                Tag::Topology
            )
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The BSP layout system's trees.

fn insertion(insertion: InsertionPoint) -> abi::BoundaryBspInsertion {
    match insertion {
        InsertionPoint::NextToSelection => abi::BoundaryBspInsertion::NextToSelection,
        InsertionPoint::EndOfTree => abi::BoundaryBspInsertion::EndOfTree,
    }
}

fn from_insertion(insertion: abi::BoundaryBspInsertion) -> InsertionPoint {
    match insertion {
        abi::BoundaryBspInsertion::NextToSelection => InsertionPoint::NextToSelection,
        abi::BoundaryBspInsertion::EndOfTree => InsertionPoint::EndOfTree,
    }
}

fn aspect(ratio: Option<f64>) -> abi::BoundaryAspect {
    use abi::BoundaryAspectTag as Tag;
    match ratio {
        Some(ratio) => union!(BoundaryAspect, BoundaryAspectPayload.aspect(ratio), Tag::Aspect),
        None => union!(BoundaryAspect, BoundaryAspectPayload.free, Tag::Free),
    }
}

fn from_aspect(aspect: abi::BoundaryAspect) -> Option<f64> {
    match aspect.tag {
        // SAFETY: the tag says the payload is the ratio.
        abi::BoundaryAspectTag::Aspect => {
            Some(unsafe { *aspect.borrow_payload_aspect_unchecked() })
        }
        abi::BoundaryAspectTag::Free => None,
    }
}

fn tree_event(event: TreeEvent, host: &abi::RocHost) -> abi::BoundaryBspTreeEvent {
    use abi::BoundaryBspTreeEventTag as Tag;
    match event {
        TreeEvent::CreateLayout => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.create_layout,
            Tag::CreateLayout
        ),
        TreeEvent::CloneLayout(layout) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.clone_layout(layout.0),
            Tag::CloneLayout
        ),
        TreeEvent::RemoveLayout(layout) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.remove_layout(layout.0),
            Tag::RemoveLayout
        ),
        TreeEvent::Participation(window, participation) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.participation(abi::BoundaryBspParticipation {
                window,
                participation: match participation {
                    Participation::TakesPart => abi::BoundaryBspTakesPart::TakesPart,
                    Participation::LeftOut => abi::BoundaryBspTakesPart::LeftOut,
                },
            }),
            Tag::Participation
        ),
        TreeEvent::Insertion(point) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.insertion(insertion(point)),
            Tag::Insertion
        ),
        TreeEvent::AspectRatio(ratio) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.aspect_ratio(aspect(ratio)),
            Tag::AspectRatio
        ),
        TreeEvent::AddWindow(layout, window) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload
                .add_window(abi::BoundaryBspWindowIn { layout: layout.0, window }),
            Tag::AddWindow
        ),
        TreeEvent::RemoveWindow(window) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.remove_window(window),
            Tag::RemoveWindow
        ),
        TreeEvent::ReplaceWindow { from, to } => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.replace_window(abi::BoundaryBspReplacement { from, to }),
            Tag::ReplaceWindow
        ),
        TreeEvent::CloseApp(windows) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.close_app(list(&windows, host)),
            Tag::CloseApp
        ),
        TreeEvent::Edit(layout, edit) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.edit(abi::BoundaryBspEditIn {
                layout: layout.0,
                edit: tree_edit(edit),
            }),
            Tag::Edit
        ),
        TreeEvent::Focus(layout, focus) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.focus(abi::BoundaryBspFocusIn {
                layout: layout.0,
                focus: tree_focus(focus),
            }),
            Tag::Focus
        ),
        TreeEvent::ContainsLayout(layout) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.contains_layout(layout.0),
            Tag::ContainsLayout
        ),
        TreeEvent::WindowParticipates(window) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.window_participates(window),
            Tag::WindowParticipates
        ),
        TreeEvent::SelectedWindow(layout) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.selected_window(layout.0),
            Tag::SelectedWindow
        ),
        TreeEvent::WindowInDirection(layout, direction) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.window_in_direction(abi::BoundaryBspLayoutDirection {
                layout: layout.0,
                direction: tree_direction(direction),
            }),
            Tag::WindowInDirection
        ),
        TreeEvent::ContainsWindow(layout, window) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload
                .contains_window(abi::BoundaryBspWindowIn { layout: layout.0, window }),
            Tag::ContainsWindow
        ),
        TreeEvent::HasAnyFullscreenNode(layout) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.has_any_fullscreen_node(layout.0),
            Tag::HasAnyFullscreenNode
        ),
        TreeEvent::HasWindowsForApp(layout, windows) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.has_windows_for_app(abi::BoundaryBspAppIn {
                layout: layout.0,
                windows: list(&windows, host),
            }),
            Tag::HasWindowsForApp
        ),
        TreeEvent::Windows(layout, query) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.windows(abi::BoundaryBspWindowsQuery {
                layout: layout.0,
                query: tree_query(query),
            }),
            Tag::Windows
        ),
        TreeEvent::CanMoveWindow(layout, window, direction) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.can_move_window(abi::BoundaryBspMoveQuery {
                layout: layout.0,
                window,
                direction: tree_direction(direction),
            }),
            Tag::CanMoveWindow
        ),
        TreeEvent::WindowSlot(layout, window) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload
                .window_slot(abi::BoundaryBspWindowIn { layout: layout.0, window }),
            Tag::WindowSlot
        ),
        TreeEvent::ResizeWindow(layout, window, Resize { old, new, screen, tiling }) => union!(
            BoundaryBspTreeEvent,
            BoundaryBspTreeEventPayload.resize_window(abi::BoundaryBspNativeResize {
                layout: layout.0,
                window,
                old: rect(old),
                new: rect(new),
                screen: rect(screen),
                tiling: rect(tiling),
            }),
            Tag::ResizeWindow
        ),
    }
}

fn from_tree_answer(answer: abi::BoundaryBspTreeAnswer) -> TreeAnswer {
    use abi::BoundaryBspTreeAnswerTag as Tag;
    match answer.tag {
        // SAFETY (each arm): the tag says which payload it is.
        Tag::Layout => {
            TreeAnswer::Layout(LayoutKey(unsafe { *answer.borrow_payload_layout_unchecked() }))
        }
        Tag::Participated => {
            TreeAnswer::Participated(unsafe { *answer.borrow_payload_participated_unchecked() })
        }
        Tag::Done => TreeAnswer::Done,
        Tag::Edited => {
            let edited = unsafe { answer.borrow_payload_edited_unchecked() };
            TreeAnswer::Edited(match edited.tag {
                abi::BoundaryBspEditedTag::Unsupported => Edited::Unsupported,
                abi::BoundaryBspEditedTag::Unchanged => Edited::Unchanged,
                abi::BoundaryBspEditedTag::Changed => Edited::Changed,
                abi::BoundaryBspEditedTag::Raise => Edited::Raise(
                    unsafe { edited.borrow_payload_raise_unchecked() }.as_slice().to_vec(),
                ),
            })
        }
        Tag::Focused => {
            let focused = unsafe { answer.borrow_payload_focused_unchecked() };
            TreeAnswer::Focused(match focused.tag {
                abi::BoundaryBspFocusedTag::Selection => Focused::Selection {
                    handled: unsafe { *focused.borrow_payload_selection_unchecked() },
                },
                abi::BoundaryBspFocusedTag::Movement => {
                    let movement = unsafe { focused.borrow_payload_movement_unchecked() };
                    Focused::Movement {
                        window: from_maybe_word(movement.window),
                        raise: movement.raise.as_slice().to_vec(),
                    }
                }
            })
        }
        Tag::Verdict => TreeAnswer::Verdict(unsafe { *answer.borrow_payload_verdict_unchecked() }),
        Tag::Window => TreeAnswer::Window(from_maybe_word(unsafe {
            *answer.borrow_payload_window_unchecked()
        })),
        Tag::Windows => TreeAnswer::Windows(unsafe {
            answer.borrow_payload_windows_unchecked().as_slice().to_vec()
        }),
        Tag::WindowSlot => {
            let slot = unsafe { answer.borrow_payload_window_slot_unchecked() };
            TreeAnswer::WindowSlot(match slot.tag {
                abi::BoundaryBspSlotTag::NoSlot => None,
                abi::BoundaryBspSlotTag::Slot => Some(
                    unsafe { slot.borrow_payload_slot_unchecked() }
                        .as_slice()
                        .iter()
                        .map(|&side| side as usize)
                        .collect(),
                ),
            })
        }
    }
}

fn tree_direction(direction: TreeDirection) -> abi::BoundaryBspDirection {
    match direction {
        TreeDirection::Left => abi::BoundaryBspDirection::Left,
        TreeDirection::Right => abi::BoundaryBspDirection::Right,
        TreeDirection::Up => abi::BoundaryBspDirection::Up,
        TreeDirection::Down => abi::BoundaryBspDirection::Down,
    }
}

fn tree_orientation(orientation: Orientation) -> abi::BoundaryBspOrientation {
    match orientation {
        Orientation::Horizontal => abi::BoundaryBspOrientation::Horizontal,
        Orientation::Vertical => abi::BoundaryBspOrientation::Vertical,
    }
}

fn tree_edit(edit: Edit<u64>) -> abi::BoundaryBspEdit {
    use abi::BoundaryBspEditTag as Tag;
    match edit {
        Edit::Split(kind) => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.split(match kind {
                SplitKind::Tiled(orientation) => union!(
                    BoundaryBspSplitKind,
                    BoundaryBspSplitKindPayload.tiled(tree_orientation(orientation)),
                    abi::BoundaryBspSplitKindTag::Tiled
                ),
                SplitKind::Stacked => union!(
                    BoundaryBspSplitKind,
                    BoundaryBspSplitKindPayload.stacked,
                    abi::BoundaryBspSplitKindTag::Stacked
                ),
            }),
            Tag::Split
        ),
        Edit::Fullscreen { within_gaps } => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.fullscreen(if within_gaps {
                abi::BoundaryBspFullscreen::WithinGaps
            } else {
                abi::BoundaryBspFullscreen::Screen
            }),
            Tag::Fullscreen
        ),
        Edit::Resize { amount, along } => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.resize(abi::BoundaryBspResize {
                amount,
                along: match along {
                    ResizeAlong::Horizontal => abi::BoundaryBspResizeAlong::Horizontal,
                    ResizeAlong::Vertical => abi::BoundaryBspResizeAlong::Vertical,
                    ResizeAlong::Smart => abi::BoundaryBspResizeAlong::Smart,
                },
            }),
            Tag::Resize
        ),
        Edit::Rebalance => {
            union!(BoundaryBspEdit, BoundaryBspEditPayload.rebalance, Tag::Rebalance)
        }
        Edit::ToggleOrientation => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.toggle_orientation,
            Tag::ToggleOrientation
        ),
        Edit::Move(direction) => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.r#move(tree_direction(direction)),
            Tag::Move
        ),
        Edit::Swap(a, b) => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.swap(abi::BoundaryBspPair { a, b }),
            Tag::Swap
        ),
        Edit::Drop { source, target, action } => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.drop(abi::BoundaryBspDrop {
                source,
                target,
                action: drop_action(action),
            }),
            Tag::Drop
        ),
        Edit::Join(direction) => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.join(tree_direction(direction)),
            Tag::Join
        ),
        Edit::ConsumeOrExpel(direction) => union!(
            BoundaryBspEdit,
            BoundaryBspEditPayload.consume_or_expel(tree_direction(direction)),
            Tag::ConsumeOrExpel
        ),
        Edit::Unjoin => union!(BoundaryBspEdit, BoundaryBspEditPayload.unjoin, Tag::Unjoin),
    }
}

fn drop_action(action: DropAction) -> abi::BoundaryBspDropAction {
    use abi::BoundaryBspDropActionTag as Tag;
    match action {
        DropAction::Swap => {
            union!(
                BoundaryBspDropAction,
                BoundaryBspDropActionPayload.swap,
                Tag::Swap
            )
        }
        DropAction::Stack => {
            union!(
                BoundaryBspDropAction,
                BoundaryBspDropActionPayload.stack,
                Tag::Stack
            )
        }
        DropAction::Insert(direction) => union!(
            BoundaryBspDropAction,
            BoundaryBspDropActionPayload.insert(tree_direction(direction)),
            Tag::Insert
        ),
        DropAction::Move(direction) => union!(
            BoundaryBspDropAction,
            BoundaryBspDropActionPayload.r#move(tree_direction(direction)),
            Tag::Move
        ),
        DropAction::ConsumeOrExpel(direction) => union!(
            BoundaryBspDropAction,
            BoundaryBspDropActionPayload.consume_or_expel(tree_direction(direction)),
            Tag::ConsumeOrExpel
        ),
    }
}

fn tree_focus(focus: TreeFocus<u64>) -> abi::BoundaryBspFocus {
    use abi::BoundaryBspFocusTag as Tag;
    match focus {
        TreeFocus::Select(window) => {
            union!(
                BoundaryBspFocus,
                BoundaryBspFocusPayload.select(window),
                Tag::Select
            )
        }
        TreeFocus::Ascend => union!(BoundaryBspFocus, BoundaryBspFocusPayload.ascend, Tag::Ascend),
        TreeFocus::Descend => {
            union!(BoundaryBspFocus, BoundaryBspFocusPayload.descend, Tag::Descend)
        }
        TreeFocus::Direction(direction) => union!(
            BoundaryBspFocus,
            BoundaryBspFocusPayload.direction(tree_direction(direction)),
            Tag::Direction
        ),
    }
}

fn tree_query(query: Query<u64>) -> abi::BoundaryBspQuery {
    use abi::BoundaryBspQueryTag as Tag;
    match query {
        Query::All => union!(BoundaryBspQuery, BoundaryBspQueryPayload.all, Tag::All),
        Query::Visible => union!(BoundaryBspQuery, BoundaryBspQueryPayload.visible, Tag::Visible),
        Query::Selection => {
            union!(
                BoundaryBspQuery,
                BoundaryBspQueryPayload.selection,
                Tag::Selection
            )
        }
        Query::Stack(window) => {
            union!(
                BoundaryBspQuery,
                BoundaryBspQueryPayload.stack(window),
                Tag::Stack
            )
        }
    }
}

fn from_orientation(orientation: abi::BoundaryBspOrientation) -> Orientation {
    match orientation {
        abi::BoundaryBspOrientation::Horizontal => Orientation::Horizontal,
        abi::BoundaryBspOrientation::Vertical => Orientation::Vertical,
    }
}

fn from_side(side: abi::BoundaryBspSide) -> Side {
    match side {
        abi::BoundaryBspSide::First => Side::First,
        abi::BoundaryBspSide::Second => Side::Second,
    }
}

fn from_direction(direction: abi::BoundaryBspDirection) -> TreeDirection {
    match direction {
        abi::BoundaryBspDirection::Left => TreeDirection::Left,
        abi::BoundaryBspDirection::Right => TreeDirection::Right,
        abi::BoundaryBspDirection::Up => TreeDirection::Up,
        abi::BoundaryBspDirection::Down => TreeDirection::Down,
    }
}

fn from_fill(fill: abi::BoundaryFill) -> bsp::Fill {
    match fill {
        abi::BoundaryFill::Tiled => bsp::Fill::Tiled,
        abi::BoundaryFill::Screen => bsp::Fill::Screen,
        abi::BoundaryFill::WithinGaps => bsp::Fill::WithinGaps,
    }
}

fn from_members(members: &abi::BoundaryBspMembers) -> Members<u64> {
    use abi::BoundaryBspMembersTag as Tag;
    match members.tag {
        // SAFETY (each arm): the tag says which payload it is; the lists are only read.
        Tag::Window => Members::Window(unsafe { *members.borrow_payload_window_unchecked() }),
        Tag::Stack => {
            let tabs = unsafe { members.borrow_payload_stack_unchecked() };
            Members::Stack(Tabs {
                before: tabs.before.as_slice().to_vec(),
                top: tabs.top,
                after: tabs.after.as_slice().to_vec(),
            })
        }
    }
}

fn from_leaf(leaf: &abi::BoundaryBspTreeLeaf) -> Leaf<u64> {
    let content = match leaf.content.tag {
        abi::BoundaryBspContentTag::Empty => Content::Empty,
        abi::BoundaryBspContentTag::Held => {
            // SAFETY: the tag says the payload is the held windows.
            let held = unsafe { leaf.content.borrow_payload_held_unchecked() };
            Content::Held {
                members: from_members(&held.members),
                fill: from_fill(held.fill),
            }
        }
    };
    let preselect = match leaf.preselect.tag {
        abi::BoundaryBspPreselectTag::Unset => Preselect::Unset,
        abi::BoundaryBspPreselectTag::Toward => {
            // SAFETY: the tag says the payload is the direction.
            Preselect::Toward(from_direction(unsafe {
                *leaf.preselect.borrow_payload_toward_unchecked()
            }))
        }
    };
    Leaf { content, preselect }
}

fn from_tree_node(node: &abi::BoundaryBspTreeNode) -> TreeNode<NodeKey, u64> {
    let parent = match node.parent.tag {
        abi::BoundaryBspParentTag::Root => Parent::Root,
        // SAFETY: the tag says the payload is the parent's key.
        abi::BoundaryBspParentTag::Split => {
            Parent::Split(NodeKey(unsafe { *node.parent.borrow_payload_split_unchecked() }))
        }
    };
    let kind = match node.kind.tag {
        abi::BoundaryBspKindTag::Split => {
            // SAFETY: the tag says the payload is the split.
            let split = unsafe { node.kind.borrow_payload_split_unchecked() };
            Kind::Split(Split {
                orientation: from_orientation(split.orientation),
                ratio: split.ratio,
                children: [NodeKey(split.first), NodeKey(split.second)],
                memory: match split.memory.tag {
                    abi::BoundaryBspMemoryTag::Stops => Memory::Stops,
                    abi::BoundaryBspMemoryTag::Toward => {
                        // SAFETY: the tag says the payload is the side.
                        Memory::Toward(from_side(unsafe {
                            *split.memory.borrow_payload_toward_unchecked()
                        }))
                    }
                },
            })
        }
        // SAFETY: the tag says the payload is the leaf.
        abi::BoundaryBspKindTag::Leaf => {
            Kind::Leaf(from_leaf(unsafe { node.kind.borrow_payload_leaf_unchecked() }))
        }
    };
    TreeNode { parent, kind }
}

fn tree_side(side: Side) -> abi::BoundaryBspSide {
    match side {
        Side::First => abi::BoundaryBspSide::First,
        Side::Second => abi::BoundaryBspSide::Second,
    }
}

fn tree_members(members: &Members<u64>, host: &abi::RocHost) -> abi::BoundaryBspMembers {
    use abi::BoundaryBspMembersTag as Tag;
    match members {
        Members::Window(window) => {
            union!(
                BoundaryBspMembers,
                BoundaryBspMembersPayload.window(*window),
                Tag::Window
            )
        }
        Members::Stack(Tabs { before, top, after }) => union!(
            BoundaryBspMembers,
            BoundaryBspMembersPayload.stack(abi::BoundaryBspTabs {
                before: list(before, host),
                top: *top,
                after: list(after, host),
            }),
            Tag::Stack
        ),
    }
}

fn tree_leaf(leaf: &Leaf<u64>, host: &abi::RocHost) -> abi::BoundaryBspTreeLeaf {
    abi::BoundaryBspTreeLeaf {
        content: match &leaf.content {
            Content::Empty => union!(
                BoundaryBspContent,
                BoundaryBspContentPayload.empty,
                abi::BoundaryBspContentTag::Empty
            ),
            Content::Held { members, fill } => union!(
                BoundaryBspContent,
                BoundaryBspContentPayload.held(abi::BoundaryBspHeld {
                    members: tree_members(members, host),
                    fill: bsp_fill(*fill),
                }),
                abi::BoundaryBspContentTag::Held
            ),
        },
        preselect: match leaf.preselect {
            Preselect::Unset => union!(
                BoundaryBspPreselect,
                BoundaryBspPreselectPayload.unset,
                abi::BoundaryBspPreselectTag::Unset
            ),
            Preselect::Toward(direction) => union!(
                BoundaryBspPreselect,
                BoundaryBspPreselectPayload.toward(tree_direction(direction)),
                abi::BoundaryBspPreselectTag::Toward
            ),
        },
    }
}

fn tree_node(node: &TreeNode<NodeKey, u64>, host: &abi::RocHost) -> abi::BoundaryBspTreeNode {
    abi::BoundaryBspTreeNode {
        parent: match node.parent {
            Parent::Root => union!(
                BoundaryBspParent,
                BoundaryBspParentPayload.root,
                abi::BoundaryBspParentTag::Root
            ),
            Parent::Split(above) => union!(
                BoundaryBspParent,
                BoundaryBspParentPayload.split(above.0),
                abi::BoundaryBspParentTag::Split
            ),
        },
        kind: match &node.kind {
            Kind::Split(Split {
                orientation,
                ratio,
                children: [first, second],
                memory,
            }) => union!(
                BoundaryBspKind,
                BoundaryBspKindPayload.split(abi::BoundaryBspTreeSplit {
                    orientation: tree_orientation(*orientation),
                    ratio: *ratio,
                    first: first.0,
                    second: second.0,
                    memory: match memory {
                        Memory::Stops => union!(
                            BoundaryBspMemory,
                            BoundaryBspMemoryPayload.stops,
                            abi::BoundaryBspMemoryTag::Stops
                        ),
                        Memory::Toward(side) => union!(
                            BoundaryBspMemory,
                            BoundaryBspMemoryPayload.toward(tree_side(*side)),
                            abi::BoundaryBspMemoryTag::Toward
                        ),
                    },
                }),
                abi::BoundaryBspKindTag::Split
            ),
            Kind::Leaf(leaf) => union!(
                BoundaryBspKind,
                BoundaryBspKindPayload.leaf(tree_leaf(leaf, host)),
                abi::BoundaryBspKindTag::Leaf
            ),
        },
    }
}

/// A system as the platform holds it, for `roc_bsp_tree_seed`.
fn tree_seed(view: &TreeView, host: &abi::RocHost) -> abi::BoundaryBspTreeSeed {
    let layouts: Vec<abi::BoundaryBspLayoutSlot> = view
        .layouts
        .iter()
        .map(|(held, version)| match held {
            Some(layout) => union!(
                BoundaryBspLayoutSlot,
                BoundaryBspLayoutSlotPayload.occupied(abi::BoundaryBspLayoutHeld {
                    version: *version,
                    root: layout.root.0,
                }),
                abi::BoundaryBspLayoutSlotTag::Occupied
            ),
            None => union!(
                BoundaryBspLayoutSlot,
                BoundaryBspLayoutSlotPayload.vacant(*version),
                abi::BoundaryBspLayoutSlotTag::Vacant
            ),
        })
        .collect();
    let nodes: Vec<abi::BoundaryBspNodeSlot> = view
        .nodes
        .iter()
        .map(|(held, version)| match held {
            Some(node) => union!(
                BoundaryBspNodeSlot,
                BoundaryBspNodeSlotPayload.occupied(abi::BoundaryBspNodeHeld {
                    version: *version,
                    node: tree_node(node, host),
                }),
                abi::BoundaryBspNodeSlotTag::Occupied
            ),
            None => union!(
                BoundaryBspNodeSlot,
                BoundaryBspNodeSlotPayload.vacant(*version),
                abi::BoundaryBspNodeSlotTag::Vacant
            ),
        })
        .collect();
    abi::BoundaryBspTreeSeed {
        layouts: list(&layouts, host),
        layout_free: list(&view.layout_free, host),
        nodes: list(&nodes, host),
        node_free: list(&view.node_free, host),
        left_out: list(&view.left_out, host),
        insertion: insertion(view.insertion),
        aspect: aspect(view.aspect),
    }
}

/// The BSP trees' box, which only Roc can read or free; only the `roc_bsp_tree_*` entries make
/// and take one. Dropping it releases the trees.
pub(crate) struct BspTreeBox(abi::RocBox);

impl BspTreeBox {
    pub(crate) fn new(point: InsertionPoint) -> BspTreeBox {
        BspTreeBox(unsafe { abi::roc_bsp_tree_init(insertion(point)) })
    }

    /// The system `view` holds, which the caller has parsed (`TreeView::tree`).
    pub(crate) fn seeded(view: &TreeView, host: &abi::RocHost) -> BspTreeBox {
        // SAFETY: the seed's lists are allocated through the host and consumed by Roc.
        BspTreeBox(unsafe { abi::roc_bsp_tree_seed(tree_seed(view, host)) })
    }

    /// The raw box, handed to Roc (see [`LifecycleBox::into_raw`]).
    fn into_raw(self) -> abi::RocBox {
        let raw = self.0;
        std::mem::forget(self);
        raw
    }

    /// One operation: the trees after it, and what it answered.
    pub(crate) fn step(self, event: TreeEvent, host: &abi::RocHost) -> (BspTreeBox, TreeAnswer) {
        // SAFETY: the box is these trees', given to the step; its successor comes back. The
        // answer is read, then released.
        let stepped = unsafe { abi::roc_bsp_tree_step(self.into_raw(), tree_event(event, host)) };
        let answer = from_tree_answer(stepped.answer);
        unsafe { stepped.answer.decref(host) };
        (BspTreeBox(stepped.model), answer)
    }

    /// A layout's frames, as the BSP geometry gives them for the trees' own shape: the screen,
    /// the gaps, and every window's constraints the caller knows (by the window's word).
    pub(crate) fn frames(
        self,
        layout: LayoutKey,
        screen: Rect,
        layout_gaps: Gaps,
        known: &[(u64, WindowConstraints)],
        host: &abi::RocHost,
    ) -> (BspTreeBox, Vec<(WindowId, Rect)>) {
        let known: Vec<abi::BoundaryBspKnown> = known
            .iter()
            .map(|&(window, held)| abi::BoundaryBspKnown {
                window,
                constraints: window_constraints(held),
            })
            .collect();
        let question = abi::BoundaryBspFramesQuestion {
            layout: layout.0,
            screen: rect(screen),
            gaps: gaps(layout_gaps),
            known: list(&known, host),
        };
        // SAFETY: as in `step`; the question's list is allocated through the host and consumed
        // by Roc; the frames are Roc's answer, read in full and released by `frames`.
        let framed = unsafe { abi::roc_bsp_tree_frames(self.into_raw(), question) };
        (BspTreeBox(framed.model), frames(framed.frames, host))
    }

    /// Each table's slots and free list, the windows left out in order, the settings.
    pub(crate) fn view(self, host: &abi::RocHost) -> (BspTreeBox, TreeView) {
        // SAFETY: as in `step`; the lists are Roc's answer, owned here, read in full, released.
        let viewed = unsafe { abi::roc_bsp_tree_view(self.into_raw()) };
        let layouts = viewed
            .layouts
            .as_slice()
            .iter()
            .map(|slot| match slot.tag {
                abi::BoundaryBspLayoutSlotTag::Occupied => {
                    // SAFETY: the tag says the payload is the held layout.
                    let held = unsafe { slot.borrow_payload_occupied_unchecked() };
                    (Some(Layout { root: NodeKey(held.root) }), held.version)
                }
                // SAFETY: the tag says the payload is the vacant version.
                abi::BoundaryBspLayoutSlotTag::Vacant => {
                    (None, unsafe { *slot.borrow_payload_vacant_unchecked() })
                }
            })
            .collect();
        let nodes = viewed
            .nodes
            .as_slice()
            .iter()
            .map(|slot| match slot.tag {
                abi::BoundaryBspNodeSlotTag::Occupied => {
                    // SAFETY: the tag says the payload is the held node.
                    let held = unsafe { slot.borrow_payload_occupied_unchecked() };
                    (Some(from_tree_node(&held.node)), held.version)
                }
                // SAFETY: the tag says the payload is the vacant version.
                abi::BoundaryBspNodeSlotTag::Vacant => {
                    (None, unsafe { *slot.borrow_payload_vacant_unchecked() })
                }
            })
            .collect();
        let view = TreeView {
            layouts,
            layout_free: viewed.layout_free.as_slice().to_vec(),
            nodes,
            node_free: viewed.node_free.as_slice().to_vec(),
            left_out: viewed.left_out.as_slice().to_vec(),
            insertion: from_insertion(viewed.insertion),
            aspect: from_aspect(viewed.aspect),
        };
        unsafe {
            release_flat(viewed.layouts, host);
            release_flat(viewed.layout_free, host);
            abi::decref_list_of_boundary_bsp_node_slot(viewed.nodes, host);
            release_flat(viewed.node_free, host);
            release_flat(viewed.left_out, host);
        }
        (BspTreeBox(viewed.model), view)
    }
}

impl Drop for BspTreeBox {
    fn drop(&mut self) {
        // SAFETY: the box is these trees' and is never used again.
        unsafe { abi::roc_bsp_tree_release(self.0) }
    }
}

// ---------------------------------------------------------------------------------------------
// The stack layout system's stacks.

pub(crate) mod stack_tree;

// ---------------------------------------------------------------------------------------------
// The group forest's traditional and master-stack layout systems.

pub(crate) mod group_forest;

// ---------------------------------------------------------------------------------------------
// A scrolling layout's arrangements.

pub(crate) mod columns;

// ---------------------------------------------------------------------------------------------
// The configuration's choices.

pub(crate) fn engine_rules_question(
    question: rift_core::rules::RulesQuestion,
    host: &abi::RocHost,
) -> abi::BoundaryRulesQuestion {
    use abi::BoundaryRulesQuestionTag as Tag;
    use rift_core::rules::{
        Animated, Layout, Match, MatchedOn, Names, Observation, RuleMatch, RulesQuestion as Q,
    };
    match question {
        Q::Select { candidates, observation } => {
            use abi::BoundaryMatchWireTag as K;
            let candidates: Vec<_> = (candidates.iter())
                .map(|candidate| match candidate {
                    Match::Unmatched => {
                        union!(
                            BoundaryMatchWire,
                            BoundaryMatchWirePayload.unmatched,
                            K::Unmatched
                        )
                    }
                    Match::Matched { specificity, on } => union!(
                        BoundaryMatchWire,
                        BoundaryMatchWirePayload.matched(abi::BoundaryMatchedWire {
                            specificity: *specificity as u64,
                            on: match on {
                                MatchedOn::Title => abi::BoundaryMatchedOnWire::Title,
                                MatchedOn::Other => abi::BoundaryMatchedOnWire::Other,
                            },
                        }),
                        K::Matched
                    ),
                })
                .collect();
            union!(
                BoundaryRulesQuestion,
                BoundaryRulesQuestionPayload.select(abi::BoundarySelectRuleQuestion {
                    candidates: list(&candidates, host),
                    observation: match observation {
                        Observation::Discovery => abi::BoundaryObservationWire::Discovery,
                        Observation::TitleChange => abi::BoundaryObservationWire::TitleChange,
                    },
                }),
                Tag::Select
            )
        }
        Q::Layout { candidates, default } => {
            use abi::{BoundaryLayoutMatchWireTag as K, BoundaryLayoutSetWireTag as S};
            let candidates: Vec<_> = (candidates.iter())
                .map(|candidate| match candidate {
                    RuleMatch::Unmatched => union!(
                        BoundaryLayoutMatchWire,
                        BoundaryLayoutMatchWirePayload.unmatched,
                        K::Unmatched
                    ),
                    RuleMatch::Matched(layout) => union!(
                        BoundaryLayoutMatchWire,
                        BoundaryLayoutMatchWirePayload.matched(match layout {
                            Layout::Unset => union!(
                                BoundaryLayoutSetWire,
                                BoundaryLayoutSetWirePayload.unset,
                                S::Unset
                            ),
                            Layout::Set(mode) => union!(
                                BoundaryLayoutSetWire,
                                BoundaryLayoutSetWirePayload.set(mode_wire(*mode)),
                                S::Set
                            ),
                        }),
                        K::Matched
                    ),
                })
                .collect();
            union!(
                BoundaryRulesQuestion,
                BoundaryRulesQuestionPayload.layout(abi::BoundaryLayoutRulesQuestion {
                    candidates: list(&candidates, host),
                    default: mode_wire(default),
                }),
                Tag::Layout
            )
        }
        Q::Display { candidates } => {
            use abi::BoundaryDisplayMatchWireTag as K;
            let candidates: Vec<_> = (candidates.iter())
                .map(|candidate| match candidate {
                    RuleMatch::Unmatched => union!(
                        BoundaryDisplayMatchWire,
                        BoundaryDisplayMatchWirePayload.unmatched,
                        K::Unmatched
                    ),
                    RuleMatch::Matched(names) => union!(
                        BoundaryDisplayMatchWire,
                        BoundaryDisplayMatchWirePayload.matched(match names {
                            Names::Displays => abi::BoundaryNamesWire::Displays,
                            Names::Nothing => abi::BoundaryNamesWire::Nothing,
                        }),
                        K::Matched
                    ),
                })
                .collect();
            union!(
                BoundaryRulesQuestion,
                BoundaryRulesQuestionPayload.display(list(&candidates, host)),
                Tag::Display
            )
        }
        Q::Animate(animated) => {
            use abi::{BoundaryAnimateSettingWireTag as A, BoundaryAnimatedWireTag as K};
            let animated = match animated {
                Animated::Scrolling(setting) => union!(
                    BoundaryAnimatedWire,
                    BoundaryAnimatedWirePayload.scrolling(match setting {
                        None => union!(
                            BoundaryAnimateSettingWire,
                            BoundaryAnimateSettingWirePayload.unset,
                            A::Unset
                        ),
                        Some(on) => union!(
                            BoundaryAnimateSettingWire,
                            BoundaryAnimateSettingWirePayload.set(on),
                            A::Set
                        ),
                    }),
                    K::Scrolling
                ),
                Animated::OtherLayout => union!(
                    BoundaryAnimatedWire,
                    BoundaryAnimatedWirePayload.other_layout,
                    K::OtherLayout
                ),
                Animated::NoWorkspace => union!(
                    BoundaryAnimatedWire,
                    BoundaryAnimatedWirePayload.no_workspace,
                    K::NoWorkspace
                ),
            };
            union!(
                BoundaryRulesQuestion,
                BoundaryRulesQuestionPayload.animate(animated),
                Tag::Animate
            )
        }
        Q::Animates { animate, global } => union!(
            BoundaryRulesQuestion,
            BoundaryRulesQuestionPayload.animates(abi::BoundaryAnimatesQuestion {
                animate: animate_wire(animate),
                global,
            }),
            Tag::Animates
        ),
        Q::Focus {
            focus,
            workspace_changed,
            floating_changed,
        } => union!(
            BoundaryRulesQuestion,
            BoundaryRulesQuestionPayload.focus(abi::BoundaryFocusTransitionQuestion {
                focus: match focus {
                    rift_core::rules::Focus::Take => abi::BoundaryTakesFocusWire::Take,
                    rift_core::rules::Focus::Leave => abi::BoundaryTakesFocusWire::Leave,
                },
                workspace_changed,
                floating_changed,
            }),
            Tag::Focus
        ),
    }
}

fn animate_wire(animate: rift_core::rules::Animate) -> abi::BoundaryAnimateWire {
    use abi::BoundaryAnimateWireTag as K;
    match animate {
        rift_core::rules::Animate::Layout(on) => {
            union!(
                BoundaryAnimateWire,
                BoundaryAnimateWirePayload.layout(on),
                K::Layout
            )
        }
        rift_core::rules::Animate::Global => {
            union!(BoundaryAnimateWire, BoundaryAnimateWirePayload.global, K::Global)
        }
    }
}

fn from_mode_wire(mode: abi::BoundaryModeWire) -> rift_core::mode_switch::Mode {
    use rift_core::mode_switch::Mode;
    match mode {
        abi::BoundaryModeWire::Traditional => Mode::Traditional,
        abi::BoundaryModeWire::Bsp => Mode::Bsp,
        abi::BoundaryModeWire::Stack => Mode::Stack,
        abi::BoundaryModeWire::MasterStack => Mode::MasterStack,
        abi::BoundaryModeWire::Scrolling => Mode::Scrolling,
        abi::BoundaryModeWire::Floating => Mode::Floating,
    }
}

pub(crate) fn engine_rules_choice(
    choice: abi::BoundaryRulesChoice,
) -> rift_core::rules::RulesChoice {
    use abi::BoundaryRulesChoiceTag as Tag;
    use rift_core::rules::{Animate, Animates, DisplayRule, Fallback, RulesChoice as C, Selection};
    // SAFETY: each arm reads the payload its tag names; no payload holds anything refcounted.
    unsafe {
        match choice.tag {
            Tag::Select => {
                let w = *choice.borrow_payload_select_unchecked();
                C::Select(match w.tag {
                    abi::BoundaryRuleSelectionWireTag::NoRule => Selection::NoRule,
                    abi::BoundaryRuleSelectionWireTag::Rule => {
                        let rule = *w.borrow_payload_rule_unchecked();
                        Selection::Rule {
                            position: rule.position as usize,
                            fallback: match rule.fallback {
                                abi::BoundaryFallbackWire::AsIs => Fallback::AsIs,
                                abi::BoundaryFallbackWire::TitleIndependent => {
                                    Fallback::TitleIndependent
                                }
                            },
                        }
                    }
                })
            }
            Tag::Layout => C::Layout(from_mode_wire(*choice.borrow_payload_layout_unchecked())),
            Tag::Display => {
                let w = *choice.borrow_payload_display_unchecked();
                C::Display(match w.tag {
                    abi::BoundaryDisplayRuleWireTag::NoPreference => DisplayRule::NoPreference,
                    abi::BoundaryDisplayRuleWireTag::Rule => {
                        DisplayRule::Rule(*w.borrow_payload_rule_unchecked() as usize)
                    }
                })
            }
            Tag::Animate => {
                let w = *choice.borrow_payload_animate_unchecked();
                C::Animate(match w.tag {
                    abi::BoundaryAnimateWireTag::Layout => {
                        Animate::Layout(*w.borrow_payload_layout_unchecked())
                    }
                    abi::BoundaryAnimateWireTag::Global => Animate::Global,
                })
            }
            Tag::Animates => C::Animates(match *choice.borrow_payload_animates_unchecked() {
                abi::BoundaryAnimatesWire::On => Animates::On,
                abi::BoundaryAnimatesWire::Off => Animates::Off,
                abi::BoundaryAnimatesWire::UnlessLowPower => Animates::UnlessLowPower,
            }),
            Tag::Focus => C::Focus(match *choice.borrow_payload_focus_unchecked() {
                abi::BoundaryTakesFocusWire::Take => rift_core::rules::Focus::Take,
                abi::BoundaryTakesFocusWire::Leave => rift_core::rules::Focus::Leave,
            }),
        }
    }
}
