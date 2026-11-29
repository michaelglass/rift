//! Which route a layout command takes, from facts: each kind of command has its own route type,
//! holding only the outcomes that kind can have and the refusals it can meet, each named for what
//! is wrong. The engine carries the route out with the command's own payloads (windows, directions,
//! amounts), which never cross.

use crate::floats::FullscreenKind;
use crate::mode_switch::Mode;

/// A layout command's kind, without its payload (the protocol's `LayoutCommand`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    NextWindow,
    PrevWindow,
    MoveFocus,
    Ascend,
    Descend,
    MoveNode,
    JoinWindow,
    ConsumeOrExpelWindow,
    ToggleStack,
    ToggleOrientation,
    Balance,
    UnjoinWindows,
    ToggleFocusFloating,
    ToggleWindowFloating,
    ToggleWindowFloatingWithOptions,
    ToggleFullscreen,
    ToggleFullscreenWithinGaps,
    ResizeWindowGrow,
    ResizeWindowShrink,
    ResizeWindowBy,
    ScrollStrip,
    SnapStrip,
    SwitchPresetColumnWidth,
    CenterSelection,
    NextWorkspace,
    PrevWorkspace,
    SwitchToWorkspace,
    MoveWindowToWorkspace,
    SetWorkspaceLayout,
    CreateWorkspace,
    SwitchToLastWorkspace,
    SwapWindows,
    MoveStackTab,
    AdjustMasterRatio,
    AdjustMasterCount,
    PromoteToMaster,
    SwapMasterStack,
    RotateMasterStackNext,
    RotateMasterStackPrev,
}

/// Whether a command forgets the command Space's workspace's remembered native layout before it
/// runs (it edits the layout, so the remembered one is stale), whatever route it then takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forget {
    Workspace,
    Keep,
}

/// A command that edits the layout forgets the remembered native layout; one that moves focus or
/// the view, switches workspaces, or forgets for itself (a stack tab names its own window; a
/// rotation forgets only when it changed something) keeps it. Refused commands included: the
/// forgetting comes first.
pub fn forgets(kind: CommandKind) -> Forget {
    use CommandKind as K;
    match kind {
        K::NextWindow
        | K::PrevWindow
        | K::MoveFocus
        | K::ToggleFocusFloating
        | K::Ascend
        | K::Descend
        | K::ScrollStrip
        | K::MoveStackTab
        | K::NextWorkspace
        | K::PrevWorkspace
        | K::SwitchToWorkspace
        | K::SwitchToLastWorkspace
        | K::CreateWorkspace
        | K::SetWorkspaceLayout
        | K::SnapStrip
        | K::CenterSelection
        | K::RotateMasterStackNext
        | K::RotateMasterStackPrev => Forget::Keep,
        K::MoveNode
        | K::JoinWindow
        | K::ConsumeOrExpelWindow
        | K::ToggleStack
        | K::ToggleOrientation
        | K::Balance
        | K::UnjoinWindows
        | K::ToggleWindowFloating
        | K::ToggleWindowFloatingWithOptions
        | K::ToggleFullscreen
        | K::ToggleFullscreenWithinGaps
        | K::ResizeWindowGrow
        | K::ResizeWindowShrink
        | K::ResizeWindowBy
        | K::SwitchPresetColumnWidth
        | K::MoveWindowToWorkspace
        | K::SwapWindows
        | K::AdjustMasterRatio
        | K::AdjustMasterCount
        | K::PromoteToMaster
        | K::SwapMasterStack => Forget::Workspace,
    }
}

/// Whether a command ends a run of strip scrolls toward a workspace switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scroll {
    /// A strip scroll carries the run on.
    Carry,
    /// Any other command ends it.
    Reset,
}

pub fn scroll(kind: CommandKind) -> Scroll {
    match kind {
        CommandKind::ScrollStrip => Scroll::Carry,
        _ => Scroll::Reset,
    }
}

/// The focused window, as routing reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus<W> {
    Unfocused,
    Floating(W),
    Tiled(W),
}

/// Where a command acts: the command's Space, the workspace it shows and that workspace's layout.
/// `L` is the engine's own handle on the layout found (it never crosses to a Roc core: a route
/// that acts hands it back).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place<L> {
    NoCommandSpace,
    SpaceShowsNoWorkspace,
    WorkspaceHasNoLayout,
    Layout(L),
}

impl<L> Place<L> {
    /// The layout found, or what is missing.
    pub fn located(self) -> Result<L, Placeless> {
        match self {
            Place::NoCommandSpace => Err(Placeless::NoCommandSpace),
            Place::SpaceShowsNoWorkspace => Err(Placeless::SpaceShowsNoWorkspace),
            Place::WorkspaceHasNoLayout => Err(Placeless::WorkspaceHasNoLayout),
            Place::Layout(at) => Ok(at),
        }
    }
}

/// Why a command that needs a layout to act on has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placeless {
    NoCommandSpace,
    SpaceShowsNoWorkspace,
    WorkspaceHasNoLayout,
}

fn layout<L>(place: Place<L>) -> Result<L, Placeless> { place.located() }

/// A command that only needs a layout to act on (a swap, a focus move, a node move, a group edit,
/// the stack and orientation toggles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placed<L> {
    Act(L),
    Refused(Placeless),
}

pub fn placed<L>(place: Place<L>) -> Placed<L> {
    match layout(place) {
        Ok(at) => Placed::Act(at),
        Err(why) => Placed::Refused(why),
    }
}

/// Whether the focused window's own workspace is in the floating mode (its windows float
/// already), or not: it tiles, or the window is in no workspace. Never the command Space's
/// workspace: macOS's active display can move while the window keeps rift's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HomeMode {
    Floating,
    NotFloating,
}

/// A floating toggle's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleFloat<W> {
    /// The focused window floats, leaving its tree.
    Float(W),
    /// The focused floating window rejoins a tree.
    Unfloat(W),
    Refused(ToggleFloatRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleFloatRefusal {
    /// The workspace is in the floating mode: every window floats already.
    WorkspaceIsFloatingMode,
    Unfocused,
}

/// A floating toggle: refused in the floating mode or with no focus; else the focused window
/// floats, or rejoins a tree if it floats already.
/// `focus`: the focused window, with its own workspace's mode.
pub fn toggle_float<W>(focus: Focus<(W, HomeMode)>) -> ToggleFloat<W> {
    match focus {
        Focus::Unfocused => ToggleFloat::Refused(ToggleFloatRefusal::Unfocused),
        Focus::Floating((_, HomeMode::Floating)) | Focus::Tiled((_, HomeMode::Floating)) => {
            ToggleFloat::Refused(ToggleFloatRefusal::WorkspaceIsFloatingMode)
        }
        Focus::Floating((w, HomeMode::NotFloating)) => ToggleFloat::Unfloat(w),
        Focus::Tiled((w, HomeMode::NotFloating)) => ToggleFloat::Float(w),
    }
}

/// The focus, as a fullscreen command reads it: a floating window is fullscreened by the floats
/// (and has a fullscreen of its own now, or none), anything else by the layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenFocus<W> {
    Floating(W, Option<FullscreenKind>),
    NotFloating,
}

/// What a fullscreen command does to a focused floating window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatingFullscreen {
    /// It was not fullscreen: its frame is saved, then it takes the kind asked for.
    Enter,
    /// It was fullscreen of the kind asked for: it leaves.
    Leave,
    /// It was fullscreen of the other kind: it takes this one (its saved frame kept).
    Switch,
}

/// A fullscreen command's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fullscreen<W, L> {
    Floating(W, FloatingFullscreen),
    /// The layout fullscreens its selection.
    Tiled(L),
    Refused(Placeless),
}

/// A fullscreen command of kind `asked`: a floating focus is fullscreened by the floats wherever
/// the command came from; anything else by the layout, which needs one.
pub fn fullscreen<W, L>(
    focus: FullscreenFocus<W>,
    asked: FullscreenKind,
    place: Place<L>,
) -> Fullscreen<W, L> {
    match focus {
        FullscreenFocus::Floating(w, None) => Fullscreen::Floating(w, FloatingFullscreen::Enter),
        FullscreenFocus::Floating(w, Some(now)) if now == asked => {
            Fullscreen::Floating(w, FloatingFullscreen::Leave)
        }
        FullscreenFocus::Floating(w, Some(_)) => {
            Fullscreen::Floating(w, FloatingFullscreen::Switch)
        }
        FullscreenFocus::NotFloating => match layout(place) {
            Ok(at) => Fullscreen::Tiled(at),
            Err(why) => Fullscreen::Refused(why),
        },
    }
}

/// A focus-floating toggle's route: from a floating focus to the tiled windows, else to the
/// floating ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusFloating<L> {
    ToTiled(L),
    ToFloating(L),
    Refused(Placeless),
}

pub fn focus_floating<W, L>(focus: Focus<W>, place: Place<L>) -> FocusFloating<L> {
    match (layout(place), focus) {
        (Err(why), _) => FocusFloating::Refused(why),
        (Ok(at), Focus::Floating(_)) => FocusFloating::ToTiled(at),
        (Ok(at), Focus::Tiled(_) | Focus::Unfocused) => FocusFloating::ToFloating(at),
    }
}

/// The window a focus-floating toggle focuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<W> {
    /// The side's selection.
    Selection(W),
    /// The last of the windows it raises, which then is not raised again.
    LastRaised(W),
    Nothing,
}

/// The side's selection if it has one, else the last window `raised` (taken off them), if any:
/// the windows still to raise, and the target.
pub fn focus_floating_target<W>(mut raised: Vec<W>, selection: Option<W>) -> (Vec<W>, Target<W>) {
    let target = match selection {
        Some(w) => Target::Selection(w),
        None => raised.pop().map_or(Target::Nothing, Target::LastRaised),
    };
    (raised, target)
}

/// Where a window cycle acts: a floating-mode layout (the engine's handle on the floating system,
/// which keeps its own cycle order), another layout, or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CyclePlace<F, L> {
    Placeless(Placeless),
    FloatingLayout(F),
    Layout(L),
}

/// A window cycle's route: the windows it runs through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cycle<F, L> {
    /// The floating-mode layout's own cycle order.
    FloatingLayout(F),
    /// The workspace's floating windows, the focus being one.
    FloatingWindows(L),
    /// The layout's visible windows.
    Visible(L),
    Refused(Placeless),
}

pub fn cycle<W, F, L>(focus: Focus<W>, place: CyclePlace<F, L>) -> Cycle<F, L> {
    match (place, focus) {
        (CyclePlace::Placeless(why), _) => Cycle::Refused(why),
        (CyclePlace::FloatingLayout(system), _) => Cycle::FloatingLayout(system),
        (CyclePlace::Layout(at), Focus::Floating(_)) => Cycle::FloatingWindows(at),
        (CyclePlace::Layout(at), Focus::Tiled(_) | Focus::Unfocused) => Cycle::Visible(at),
    }
}

/// Where a cycle moves among `len` windows: the one after (or before) the focus, at `focused`,
/// wrapping; with the focus not among them, the selection's place (`selected`, if it is among
/// them), else the first; nowhere among none.
pub fn next_in_cycle(
    len: usize,
    focused: Option<usize>,
    selected: Option<usize>,
    forward: bool,
) -> Option<usize> {
    match focused {
        Some(at) if forward => Some((at + 1) % len),
        Some(at) => Some((at + len - 1) % len),
        None => selected.or((len > 0).then_some(0)),
    }
}

/// A selection move up or down the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectCommand {
    Ascend,
    Descend,
}

/// Why a command about the focused tiled window does not act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TiledRefusal {
    Placeless(Placeless),
    /// The focus floats: the layout's tree does not hold it.
    FocusIsFloating,
}

/// A selection move's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Select<L> {
    Ascend(L),
    Descend(L),
    Refused(TiledRefusal),
}

/// A selection move: descending always acts; ascending is refused while the focus floats.
pub fn select<W, L>(command: SelectCommand, focus: Focus<W>, place: Place<L>) -> Select<L> {
    match (layout(place), command, focus) {
        (Err(why), _, _) => Select::Refused(TiledRefusal::Placeless(why)),
        (Ok(at), SelectCommand::Descend, _) => Select::Descend(at),
        (Ok(_), SelectCommand::Ascend, Focus::Floating(_)) => {
            Select::Refused(TiledRefusal::FocusIsFloating)
        }
        (Ok(at), SelectCommand::Ascend, Focus::Tiled(_) | Focus::Unfocused) => Select::Ascend(at),
    }
}

/// A resize's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize<L> {
    Resize(L),
    Refused(TiledRefusal),
}

/// A resize: refused while the focus floats.
pub fn resize<W, L>(focus: Focus<W>, place: Place<L>) -> Resize<L> {
    match (layout(place), focus) {
        (Err(why), _) => Resize::Refused(TiledRefusal::Placeless(why)),
        (Ok(_), Focus::Floating(_)) => Resize::Refused(TiledRefusal::FocusIsFloating),
        (Ok(at), Focus::Tiled(_) | Focus::Unfocused) => Resize::Resize(at),
    }
}

/// Why a command for one layout mode does not act.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeRefusal {
    Placeless(Placeless),
    /// The layout is of another mode than the command's.
    LayoutIsAnotherMode,
}

/// Where a command for one layout mode acts (the master-stack commands, the strip commands): a
/// layout of that mode (the engine's handle on that mode's system), one of another mode, or none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModePlace<L> {
    Placeless(Placeless),
    OfMode(L),
    AnotherMode,
}

/// A command for one mode's layout: it acts only on a layout of that mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeCommand<L> {
    Act(L),
    Refused(ModeRefusal),
}

pub fn mode_command<L>(place: ModePlace<L>) -> ModeCommand<L> {
    match place {
        ModePlace::Placeless(why) => ModeCommand::Refused(ModeRefusal::Placeless(why)),
        ModePlace::OfMode(system) => ModeCommand::Act(system),
        ModePlace::AnotherMode => ModeCommand::Refused(ModeRefusal::LayoutIsAnotherMode),
    }
}

/// Whether a node move that did not move within its layout spills its selection onto the next
/// display's workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spill {
    /// It moved within the layout, or there is no display that way.
    Stay,
    /// The selection's windows go to the next display, in their order or reversed.
    Spill(Order),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    AsIs,
    /// A traditional layout prepends what it takes, so a move right or down reverses the windows
    /// to keep their order.
    Reversed,
}

/// The direction of a node move, as the spill reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    /// Left or up.
    Start,
    /// Right or down.
    End,
}

/// A node move: whether it `moved` within its layout, and the mode of the next display's workspace
/// that way (none without one).
pub fn spill(moved: bool, next: Option<Mode>, toward: Toward) -> Spill {
    match (moved, next) {
        (true, _) | (false, None) => Spill::Stay,
        (false, Some(Mode::Traditional)) if toward == Toward::End => Spill::Spill(Order::Reversed),
        (false, Some(_)) => Spill::Spill(Order::AsIs),
    }
}

/// A strip scroll that ran past the strip's end: whether the run so far reaches the workspace
/// switch threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Boundary {
    /// The run reaches the threshold: the boundary is hit, and the run ends.
    Hit,
    /// The run goes on, this far.
    Running(f64),
}

/// A scroll's `excess` past the strip's end, added to the run it continues (`run`, the same strip
/// and direction's run so far; none for a new one), against `threshold`.
pub fn boundary(run: Option<f64>, excess: f64, threshold: f64) -> Boundary {
    let accumulated = run.map_or(excess, |run| run + excess);
    if accumulated >= threshold {
        Boundary::Hit
    } else {
        Boundary::Running(accumulated)
    }
}

/// The routing questions of the engine's command door, as words (the wire form a Roc core
/// answers): the same facts with every payload left behind, `()` in each payload's place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RouteQuestion {
    Forgets(CommandKind),
    Scroll(CommandKind),
    ToggleFloat(Focus<HomeMode>),
    Fullscreen(FullscreenFocus<()>, FullscreenKind, Place<()>),
    FocusFloating(Focus<()>, Place<()>),
    Cycle(Focus<()>, CyclePlace<(), ()>),
    Select(SelectCommand, Focus<()>, Place<()>),
    Resize(Focus<()>, Place<()>),
    ModeCommand(ModePlace<()>),
    Placed(Place<()>),
    NextInCycle {
        len: usize,
        focused: Option<usize>,
        selected: Option<usize>,
        forward: bool,
    },
    Target {
        raised: usize,
        selection: bool,
    },
    Spill {
        moved: bool,
        next: Option<Mode>,
        toward: Toward,
    },
    Boundary {
        run: Option<f64>,
        excess: f64,
        threshold: f64,
    },
    /// A workspace step, its workspaces as words: the current one, the target current or other.
    Step(StepFacts<Which>),
    Named(Naming<()>),
    /// A window move, its workspaces as words: the window's current one, the target current or
    /// other.
    Move(MoveFacts<(), Which, ()>),
    Moved {
        follow: Follow,
        across: Across,
        placeable: Placeable,
        shown: Shown<()>,
    },
    /// A floating focus's cycle: whether it reached a window, and how many tiled windows are
    /// visible.
    FloatingFocus {
        cycled: Option<()>,
        tiled: usize,
    },
    Directional {
        landed: Option<()>,
        previous: Option<()>,
    },
    Neighbour(crate::focus::Neighbour<()>),
    Belonging {
        floating: bool,
    },
    GeometryClear(Focus<()>),
    Rejoin(UnfloatFacts<(), ()>),
    Floated(FloatFacts<(), ()>),
    SavedFrame {
        home: FrameHome<()>,
        frame: Option<()>,
    },
    Rotated {
        changed: bool,
    },
    StripScroll {
        edge: Option<()>,
    },
    Activate(crate::workspaces::Listing),
    Initial {
        facts: crate::workspaces::InitialFacts<()>,
        defaults: crate::workspaces::Defaults,
    },
    Moving(Asked<()>),
    Beneath {
        focus: Option<()>,
    },
}

/// A routing answer, as words.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RouteChoice {
    Forgets(Forget),
    Scroll(Scroll),
    ToggleFloat(ToggleFloat<()>),
    Fullscreen(Fullscreen<(), ()>),
    FocusFloating(FocusFloating<()>),
    Cycle(Cycle<(), ()>),
    Select(Select<()>),
    Resize(Resize<()>),
    ModeCommand(ModeCommand<()>),
    Placed(Placed<()>),
    NextInCycle(Option<usize>),
    Target(Target<()>),
    Spill(Spill),
    Boundary(Boundary),
    Step(Step<Which>),
    Named(Named<()>),
    Move(Move<(), Which, ()>),
    Moved(Moved<()>),
    FloatingFocus(crate::focus::FloatingFocus<(), ()>),
    Directional(crate::focus::Directional<()>),
    Neighbour(crate::focus::NeighbourRoute<()>),
    Belonging(crate::focus::Recorded<()>),
    GeometryClear(GeometryClear<()>),
    Rejoin(Rejoin<(), ()>),
    Floated(Floated<(), ()>),
    SavedFrame(SavedFrame<(), ()>),
    Rotated(Rotated<()>),
    StripScroll(StripScroll<()>),
    Activate(crate::workspaces::Activate),
    Initial(crate::workspaces::Initial<()>),
    Moving(Moving<()>),
    Beneath(crate::focus::Beneath),
}

/// The answer to `question`, from the functions above (on words: `()` for every payload).
pub fn choose_route(question: RouteQuestion) -> RouteChoice {
    use RouteQuestion as Q;
    match question {
        Q::Forgets(kind) => RouteChoice::Forgets(forgets(kind)),
        Q::Scroll(kind) => RouteChoice::Scroll(scroll(kind)),
        Q::ToggleFloat(focus) => {
            RouteChoice::ToggleFloat(toggle_float(focus.map(|mode| ((), mode))))
        }
        Q::Fullscreen(focus, asked, place) => {
            RouteChoice::Fullscreen(fullscreen(focus, asked, place))
        }
        Q::FocusFloating(focus, place) => RouteChoice::FocusFloating(focus_floating(focus, place)),
        Q::Cycle(focus, place) => RouteChoice::Cycle(cycle(focus, place)),
        Q::Select(command, focus, place) => RouteChoice::Select(select(command, focus, place)),
        Q::Resize(focus, place) => RouteChoice::Resize(resize(focus, place)),
        Q::ModeCommand(place) => RouteChoice::ModeCommand(mode_command(place)),
        Q::Placed(place) => RouteChoice::Placed(placed(place)),
        Q::NextInCycle {
            len,
            focused,
            selected,
            forward,
        } => RouteChoice::NextInCycle(next_in_cycle(len, focused, selected, forward)),
        Q::Target { raised, selection } => {
            RouteChoice::Target(focus_floating_target(vec![(); raised], selection.then_some(())).1)
        }
        Q::Spill { moved, next, toward } => RouteChoice::Spill(spill(moved, next, toward)),
        Q::Boundary { run, excess, threshold } => {
            RouteChoice::Boundary(boundary(run, excess, threshold))
        }
        Q::Step(facts) => RouteChoice::Step(step(facts)),
        Q::Named(naming) => RouteChoice::Named(named(naming)),
        Q::Move(facts) => RouteChoice::Move(window_move(facts)),
        Q::Moved {
            follow,
            across,
            placeable,
            shown,
        } => RouteChoice::Moved(moved(follow, across, placeable, shown)),
        Q::FloatingFocus { cycled, tiled } => {
            RouteChoice::FloatingFocus(floating_focus_word(cycled, tiled))
        }
        Q::Directional { landed, previous } => {
            RouteChoice::Directional(crate::focus::directional(landed, previous))
        }
        Q::Neighbour(neighbour) => RouteChoice::Neighbour(crate::focus::neighbour(neighbour)),
        Q::Belonging { floating } => {
            RouteChoice::Belonging(crate::focus::belonging_record((), floating))
        }
        Q::GeometryClear(focus) => RouteChoice::GeometryClear(geometry_clear(focus)),
        Q::Rejoin(facts) => RouteChoice::Rejoin(rejoin(facts)),
        Q::Floated(facts) => RouteChoice::Floated(floated(facts)),
        Q::SavedFrame { home, frame } => RouteChoice::SavedFrame(saved_frame(home, frame)),
        Q::Rotated { changed } => RouteChoice::Rotated(rotated((), changed)),
        Q::StripScroll { edge } => RouteChoice::StripScroll(strip_scroll(edge)),
        Q::Activate(listing) => RouteChoice::Activate(listing.activate()),
        Q::Initial { facts, defaults } => {
            RouteChoice::Initial(crate::workspaces::initial(facts, defaults))
        }
        Q::Moving(asked) => RouteChoice::Moving(moving(asked)),
        Q::Beneath { focus } => RouteChoice::Beneath(crate::focus::beneath(focus)),
    }
}

impl<W> Focus<W> {
    pub fn map<V>(self, f: impl FnOnce(W) -> V) -> Focus<V> {
        match self {
            Focus::Unfocused => Focus::Unfocused,
            Focus::Floating(w) => Focus::Floating(f(w)),
            Focus::Tiled(w) => Focus::Tiled(f(w)),
        }
    }

    /// The focus as a word: what it is, not which window.
    pub fn word(&self) -> Focus<()> {
        match self {
            Focus::Unfocused => Focus::Unfocused,
            Focus::Floating(_) => Focus::Floating(()),
            Focus::Tiled(_) => Focus::Tiled(()),
        }
    }
}

impl<L> Place<L> {
    pub fn word(&self) -> Place<()> {
        match self {
            Place::NoCommandSpace => Place::NoCommandSpace,
            Place::SpaceShowsNoWorkspace => Place::SpaceShowsNoWorkspace,
            Place::WorkspaceHasNoLayout => Place::WorkspaceHasNoLayout,
            Place::Layout(_) => Place::Layout(()),
        }
    }
}

impl<F, L> CyclePlace<F, L> {
    pub fn word(&self) -> CyclePlace<(), ()> {
        match self {
            CyclePlace::Placeless(why) => CyclePlace::Placeless(*why),
            CyclePlace::FloatingLayout(_) => CyclePlace::FloatingLayout(()),
            CyclePlace::Layout(_) => CyclePlace::Layout(()),
        }
    }
}

impl<L> ModePlace<L> {
    pub fn word(&self) -> ModePlace<()> {
        match self {
            ModePlace::Placeless(why) => ModePlace::Placeless(*why),
            ModePlace::OfMode(_) => ModePlace::OfMode(()),
            ModePlace::AnotherMode => ModePlace::AnotherMode,
        }
    }
}

impl<W> FullscreenFocus<W> {
    pub fn word(&self) -> FullscreenFocus<()> {
        match self {
            FullscreenFocus::Floating(_, now) => FullscreenFocus::Floating((), *now),
            FullscreenFocus::NotFloating => FullscreenFocus::NotFloating,
        }
    }
}

/// One routing question with its own answer type: its facts with their payloads, its word form,
/// and [`RouteChoice`]. The Rust core decides on the word form (`word`); a Roc core answers a word
/// too; `fill` consumes the facts and moves their payloads (a window, the layout found, a borrowed
/// system) into the variant a word names, the only place a payload is attached.
pub trait RouteAsk: Sized {
    type Answer;
    type Word: Copy + PartialEq + std::fmt::Debug;
    /// The wire this ask crosses on (the command routing's, the event routing's).
    type Question: Copy + std::fmt::Debug;
    type Choice: Copy + std::fmt::Debug;

    fn question(&self) -> Self::Question;

    /// The Rust core's word: its functions on these facts with every payload left behind.
    fn word(&self) -> Self::Word;

    /// The Rust core's answer, on the facts themselves.
    fn answer(self) -> Self::Answer;

    /// The answer `word` names, these facts' payloads moved into it; the facts back if it names a
    /// variant whose payload they do not have.
    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self>;

    fn choice(word: Self::Word) -> Self::Choice;

    /// The word of this kind a choice holds; none for a choice of another kind.
    fn of(choice: Self::Choice) -> Option<Self::Word>;
}

macro_rules! route_word {
    ($kind:ident, $word:ty) => {
        type Choice = RouteChoice;
        type Question = RouteQuestion;

        fn choice(word: $word) -> RouteChoice { RouteChoice::$kind(word) }

        fn of(choice: RouteChoice) -> Option<$word> {
            match choice {
                RouteChoice::$kind(word) => Some(word),
                _ => None,
            }
        }
    };
}

/// Whether a command forgets the remembered native layout.
pub struct ForgetsAsk(pub CommandKind);

/// Whether a command ends a run of strip scrolls.
pub struct ScrollAsk(pub CommandKind);

pub struct NextInCycleAsk {
    pub len: usize,
    pub focused: Option<usize>,
    pub selected: Option<usize>,
    pub forward: bool,
}

pub struct SpillAsk {
    pub moved: bool,
    pub next: Option<Mode>,
    pub toward: Toward,
}

pub struct BoundaryAsk {
    pub run: Option<f64>,
    pub excess: f64,
    pub threshold: f64,
}

impl RouteAsk for ForgetsAsk {
    type Answer = Forget;
    type Word = Forget;

    route_word!(Forgets, Forget);

    fn question(&self) -> RouteQuestion { RouteQuestion::Forgets(self.0) }

    fn word(&self) -> Forget { forgets(self.0) }

    fn answer(self) -> Forget { forgets(self.0) }

    fn fill(self, word: Forget) -> Result<Forget, Self> { Ok(word) }
}

impl RouteAsk for ScrollAsk {
    type Answer = Scroll;
    type Word = Scroll;

    route_word!(Scroll, Scroll);

    fn question(&self) -> RouteQuestion { RouteQuestion::Scroll(self.0) }

    fn word(&self) -> Scroll { scroll(self.0) }

    fn answer(self) -> Scroll { scroll(self.0) }

    fn fill(self, word: Scroll) -> Result<Scroll, Self> { Ok(word) }
}

impl RouteAsk for SpillAsk {
    type Answer = Spill;
    type Word = Spill;

    route_word!(Spill, Spill);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Spill {
            moved: self.moved,
            next: self.next,
            toward: self.toward,
        }
    }

    fn word(&self) -> Spill { spill(self.moved, self.next, self.toward) }

    fn answer(self) -> Spill { self.word() }

    fn fill(self, word: Spill) -> Result<Spill, Self> { Ok(word) }
}

impl RouteAsk for BoundaryAsk {
    type Answer = Boundary;
    type Word = Boundary;

    route_word!(Boundary, Boundary);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Boundary {
            run: self.run,
            excess: self.excess,
            threshold: self.threshold,
        }
    }

    fn word(&self) -> Boundary { boundary(self.run, self.excess, self.threshold) }

    fn answer(self) -> Boundary { self.word() }

    fn fill(self, word: Boundary) -> Result<Boundary, Self> { Ok(word) }
}

/// A cycle's next window, as a place among the windows: a place past them is one the facts do not
/// have.
impl RouteAsk for NextInCycleAsk {
    type Answer = Option<usize>;
    type Word = Option<usize>;

    route_word!(NextInCycle, Option<usize>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::NextInCycle {
            len: self.len,
            focused: self.focused,
            selected: self.selected,
            forward: self.forward,
        }
    }

    fn word(&self) -> Option<usize> {
        next_in_cycle(self.len, self.focused, self.selected, self.forward)
    }

    fn answer(self) -> Option<usize> { self.word() }

    fn fill(self, word: Option<usize>) -> Result<Option<usize>, Self> {
        match word {
            Some(at) if at >= self.len => Err(self),
            _ => Ok(word),
        }
    }
}

/// The focused window, with its own workspace's mode.
pub struct ToggleFloatAsk<W>(pub Focus<(W, HomeMode)>);

impl<W> ToggleFloatAsk<W> {
    /// The focus with the mode, the window left behind.
    fn modes(&self) -> Focus<HomeMode> {
        match &self.0 {
            Focus::Unfocused => Focus::Unfocused,
            Focus::Floating((_, mode)) => Focus::Floating(*mode),
            Focus::Tiled((_, mode)) => Focus::Tiled(*mode),
        }
    }
}

impl<W> RouteAsk for ToggleFloatAsk<W> {
    type Answer = ToggleFloat<W>;
    type Word = ToggleFloat<()>;

    route_word!(ToggleFloat, ToggleFloat<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::ToggleFloat(self.modes()) }

    fn word(&self) -> ToggleFloat<()> { toggle_float(self.modes().map(|mode| ((), mode))) }

    fn answer(self) -> ToggleFloat<W> { toggle_float(self.0) }

    fn fill(self, word: ToggleFloat<()>) -> Result<ToggleFloat<W>, Self> {
        match (word, self.0) {
            (ToggleFloat::Refused(why), _) => Ok(ToggleFloat::Refused(why)),
            (ToggleFloat::Float(()), Focus::Floating((w, _)) | Focus::Tiled((w, _))) => {
                Ok(ToggleFloat::Float(w))
            }
            (ToggleFloat::Unfloat(()), Focus::Floating((w, _)) | Focus::Tiled((w, _))) => {
                Ok(ToggleFloat::Unfloat(w))
            }
            (_, focus) => Err(Self(focus)),
        }
    }
}

pub struct FullscreenAsk<W, L> {
    pub focus: FullscreenFocus<W>,
    pub asked: FullscreenKind,
    pub place: Place<L>,
}

impl<W, L> RouteAsk for FullscreenAsk<W, L> {
    type Answer = Fullscreen<W, L>;
    type Word = Fullscreen<(), ()>;

    route_word!(Fullscreen, Fullscreen<(), ()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Fullscreen(self.focus.word(), self.asked, self.place.word())
    }

    fn word(&self) -> Fullscreen<(), ()> {
        fullscreen(self.focus.word(), self.asked, self.place.word())
    }

    fn answer(self) -> Fullscreen<W, L> { fullscreen(self.focus, self.asked, self.place) }

    fn fill(self, word: Fullscreen<(), ()>) -> Result<Fullscreen<W, L>, Self> {
        let Self { focus, asked, place } = self;
        match (word, focus, place) {
            (Fullscreen::Refused(why), _, _) => Ok(Fullscreen::Refused(why)),
            (Fullscreen::Floating((), how), FullscreenFocus::Floating(w, _), _) => {
                Ok(Fullscreen::Floating(w, how))
            }
            (Fullscreen::Tiled(()), _, Place::Layout(at)) => Ok(Fullscreen::Tiled(at)),
            (_, focus, place) => Err(Self { focus, asked, place }),
        }
    }
}

pub struct FocusFloatingAsk<W, L> {
    pub focus: Focus<W>,
    pub place: Place<L>,
}

impl<W, L> RouteAsk for FocusFloatingAsk<W, L> {
    type Answer = FocusFloating<L>;
    type Word = FocusFloating<()>;

    route_word!(FocusFloating, FocusFloating<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::FocusFloating(self.focus.word(), self.place.word())
    }

    fn word(&self) -> FocusFloating<()> { focus_floating(self.focus.word(), self.place.word()) }

    fn answer(self) -> FocusFloating<L> { focus_floating(self.focus, self.place) }

    fn fill(self, word: FocusFloating<()>) -> Result<FocusFloating<L>, Self> {
        let Self { focus, place } = self;
        match (word, place) {
            (FocusFloating::Refused(why), _) => Ok(FocusFloating::Refused(why)),
            (FocusFloating::ToTiled(()), Place::Layout(at)) => Ok(FocusFloating::ToTiled(at)),
            (FocusFloating::ToFloating(()), Place::Layout(at)) => Ok(FocusFloating::ToFloating(at)),
            (_, place) => Err(Self { focus, place }),
        }
    }
}

pub struct CycleAsk<W, F, L> {
    pub focus: Focus<W>,
    pub place: CyclePlace<F, L>,
}

impl<W, F, L> RouteAsk for CycleAsk<W, F, L> {
    type Answer = Cycle<F, L>;
    type Word = Cycle<(), ()>;

    route_word!(Cycle, Cycle<(), ()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Cycle(self.focus.word(), self.place.word())
    }

    fn word(&self) -> Cycle<(), ()> { cycle(self.focus.word(), self.place.word()) }

    fn answer(self) -> Cycle<F, L> { cycle(self.focus, self.place) }

    fn fill(self, word: Cycle<(), ()>) -> Result<Cycle<F, L>, Self> {
        let Self { focus, place } = self;
        match (word, place) {
            (Cycle::Refused(why), _) => Ok(Cycle::Refused(why)),
            (Cycle::FloatingLayout(()), CyclePlace::FloatingLayout(system)) => {
                Ok(Cycle::FloatingLayout(system))
            }
            (Cycle::FloatingWindows(()), CyclePlace::Layout(at)) => Ok(Cycle::FloatingWindows(at)),
            (Cycle::Visible(()), CyclePlace::Layout(at)) => Ok(Cycle::Visible(at)),
            (_, place) => Err(Self { focus, place }),
        }
    }
}

pub struct SelectAsk<W, L> {
    pub command: SelectCommand,
    pub focus: Focus<W>,
    pub place: Place<L>,
}

impl<W, L> RouteAsk for SelectAsk<W, L> {
    type Answer = Select<L>;
    type Word = Select<()>;

    route_word!(Select, Select<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Select(self.command, self.focus.word(), self.place.word())
    }

    fn word(&self) -> Select<()> { select(self.command, self.focus.word(), self.place.word()) }

    fn answer(self) -> Select<L> { select(self.command, self.focus, self.place) }

    fn fill(self, word: Select<()>) -> Result<Select<L>, Self> {
        let Self { command, focus, place } = self;
        match (word, place) {
            (Select::Refused(why), _) => Ok(Select::Refused(why)),
            (Select::Ascend(()), Place::Layout(at)) => Ok(Select::Ascend(at)),
            (Select::Descend(()), Place::Layout(at)) => Ok(Select::Descend(at)),
            (_, place) => Err(Self { command, focus, place }),
        }
    }
}

pub struct ResizeAsk<W, L> {
    pub focus: Focus<W>,
    pub place: Place<L>,
}

impl<W, L> RouteAsk for ResizeAsk<W, L> {
    type Answer = Resize<L>;
    type Word = Resize<()>;

    route_word!(Resize, Resize<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Resize(self.focus.word(), self.place.word())
    }

    fn word(&self) -> Resize<()> { resize(self.focus.word(), self.place.word()) }

    fn answer(self) -> Resize<L> { resize(self.focus, self.place) }

    fn fill(self, word: Resize<()>) -> Result<Resize<L>, Self> {
        let Self { focus, place } = self;
        match (word, place) {
            (Resize::Refused(why), _) => Ok(Resize::Refused(why)),
            (Resize::Resize(()), Place::Layout(at)) => Ok(Resize::Resize(at)),
            (_, place) => Err(Self { focus, place }),
        }
    }
}

pub struct ModeCommandAsk<L>(pub ModePlace<L>);

impl<L> RouteAsk for ModeCommandAsk<L> {
    type Answer = ModeCommand<L>;
    type Word = ModeCommand<()>;

    route_word!(ModeCommand, ModeCommand<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::ModeCommand(self.0.word()) }

    fn word(&self) -> ModeCommand<()> { mode_command(self.0.word()) }

    fn answer(self) -> ModeCommand<L> { mode_command(self.0) }

    fn fill(self, word: ModeCommand<()>) -> Result<ModeCommand<L>, Self> {
        match (word, self.0) {
            (ModeCommand::Refused(why), _) => Ok(ModeCommand::Refused(why)),
            (ModeCommand::Act(()), ModePlace::OfMode(system)) => Ok(ModeCommand::Act(system)),
            (_, place) => Err(Self(place)),
        }
    }
}

pub struct PlacedAsk<L>(pub Place<L>);

impl<L> RouteAsk for PlacedAsk<L> {
    type Answer = Placed<L>;
    type Word = Placed<()>;

    route_word!(Placed, Placed<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Placed(self.0.word()) }

    fn word(&self) -> Placed<()> { placed(self.0.word()) }

    fn answer(self) -> Placed<L> { placed(self.0) }

    fn fill(self, word: Placed<()>) -> Result<Placed<L>, Self> {
        match (word, self.0) {
            (Placed::Refused(why), _) => Ok(Placed::Refused(why)),
            (Placed::Act(()), Place::Layout(at)) => Ok(Placed::Act(at)),
            (_, place) => Err(Self(place)),
        }
    }
}

pub struct TargetAsk<W> {
    pub raised: Vec<W>,
    pub selection: Option<W>,
}

impl<W> RouteAsk for TargetAsk<W> {
    type Answer = (Vec<W>, Target<W>);
    type Word = Target<()>;

    route_word!(Target, Target<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Target {
            raised: self.raised.len(),
            selection: self.selection.is_some(),
        }
    }

    fn word(&self) -> Target<()> {
        focus_floating_target(vec![(); self.raised.len()], self.selection.as_ref().map(|_| ())).1
    }

    fn answer(self) -> (Vec<W>, Target<W>) { focus_floating_target(self.raised, self.selection) }

    fn fill(self, word: Target<()>) -> Result<(Vec<W>, Target<W>), Self> {
        let Self { mut raised, selection } = self;
        match (word, selection) {
            (Target::Nothing, _) => Ok((raised, Target::Nothing)),
            (Target::Selection(()), Some(w)) => Ok((raised, Target::Selection(w))),
            (Target::LastRaised(()), selection) => match raised.pop() {
                Some(w) => Ok((raised, Target::LastRaised(w))),
                None => Err(Self { raised, selection }),
            },
            (Target::Selection(()), None) => Err(Self { raised, selection: None }),
        }
    }
}

/// A workspace step's facts (the next or previous workspace): the workspace the command's Space
/// shows and the one the step reaches (none past the end).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepFacts<K> {
    SpaceShowsNoWorkspace,
    From { current: K, target: Option<K> },
}

/// A workspace step's route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step<K> {
    Switch(K),
    /// The step reaches no other workspace.
    Stay,
    Refused(StepRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepRefusal {
    SpaceShowsNoWorkspace,
}

pub fn step<K: PartialEq>(facts: StepFacts<K>) -> Step<K> {
    match facts {
        StepFacts::SpaceShowsNoWorkspace => Step::Refused(StepRefusal::SpaceShowsNoWorkspace),
        StepFacts::From { current, target: Some(target) } if target != current => {
            Step::Switch(target)
        }
        StepFacts::From { .. } => Step::Stay,
    }
}

/// A command naming a workspace (a switch to one by index, a layout set on one).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named<K> {
    Workspace(K),
    Refused(NamedRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedRefusal {
    /// The index or name resolves to no workspace.
    NoSuchWorkspace,
    /// No workspace was named and the command's Space shows none.
    SpaceShowsNoWorkspace,
}

/// How a command names its workspace: resolved from what it said, or the one its Space shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Naming<K> {
    Said(Option<K>),
    Shown(Option<K>),
}

pub fn named<K>(naming: Naming<K>) -> Named<K> {
    match naming {
        Naming::Said(Some(k)) | Naming::Shown(Some(k)) => Named::Workspace(k),
        Naming::Said(None) => Named::Refused(NamedRefusal::NoSuchWorkspace),
        Naming::Shown(None) => Named::Refused(NamedRefusal::SpaceShowsNoWorkspace),
    }
}

/// A window move to a workspace, its facts as far as they go: the window (the one named, else the
/// focused one), the workspace it is in, the Space that workspace is on (`S`, the engine's: it
/// never crosses), and the target the command resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveFacts<W, K, S> {
    /// The window named or focused is none, or one rift may not move (unassigned, claimed).
    NoMovableWindow,
    /// The window's workspace is on no Space.
    WorkspaceOnNoSpace,
    Resolved {
        window: W,
        from: K,
        on: S,
        to: Option<K>,
    },
}

/// A window move's route, before the move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move<W, K, S> {
    Relocate { window: W, from: K, on: S, to: K },
    Refused(MoveRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveRefusal {
    NoMovableWindow,
    WorkspaceOnNoSpace,
    NoSuchWorkspace,
    /// The window is in the target workspace already.
    AlreadyThere,
}

pub fn window_move<W, K: PartialEq, S>(facts: MoveFacts<W, K, S>) -> Move<W, K, S> {
    match facts {
        MoveFacts::NoMovableWindow => Move::Refused(MoveRefusal::NoMovableWindow),
        MoveFacts::WorkspaceOnNoSpace => Move::Refused(MoveRefusal::WorkspaceOnNoSpace),
        MoveFacts::Resolved { to: None, .. } => Move::Refused(MoveRefusal::NoSuchWorkspace),
        MoveFacts::Resolved { from, to: Some(to), .. } if to == from => {
            Move::Refused(MoveRefusal::AlreadyThere)
        }
        MoveFacts::Resolved { window, from, on, to: Some(to) } => {
            Move::Relocate { window, from, on, to }
        }
    }
}

/// Whether a window move takes the user along to the target workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Follow {
    Follow,
    Stay,
}

/// Whether the target workspace is on another Space than the one the window left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Across {
    OtherSpace,
    SameSpace,
}

/// Whether the moved window can be placed (shown and focused) where it went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placeable {
    Placeable,
    Unplaceable,
}

/// The windows left in the workspace the window left, as the move reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remaining<W> {
    First(W),
    Empty,
}

/// Which of the two workspaces the window's former Space shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown<W> {
    /// The target: the window arrives in view.
    Target,
    /// The workspace it left, and what remains there.
    Source(Remaining<W>),
    Neither,
}

/// What a window move does once the window has moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moved<W> {
    /// The target is shown and the user follows it (the window focused if it can be placed); a
    /// move across Spaces transfers the window.
    Followed {
        across: Across,
        placeable: Placeable,
    },
    /// Not following, to another Space: the window is transferred.
    Sent,
    /// The window cannot be placed: nothing more.
    Unplaceable,
    /// The target is the shown workspace: the window is focused.
    IntoShown,
    /// The window left the shown workspace: focus clears there, then moves to what remains, or,
    /// with nothing left, the target remembers the window.
    OutOfShown(Remaining<W>),
    /// Neither workspace is shown: the target remembers the window.
    BetweenHidden,
}

pub fn moved<W>(follow: Follow, across: Across, placeable: Placeable, shown: Shown<W>) -> Moved<W> {
    match (follow, across, placeable, shown) {
        (Follow::Follow, across, placeable, _) => Moved::Followed { across, placeable },
        (Follow::Stay, Across::OtherSpace, _, _) => Moved::Sent,
        (Follow::Stay, Across::SameSpace, Placeable::Unplaceable, _) => Moved::Unplaceable,
        (Follow::Stay, Across::SameSpace, Placeable::Placeable, Shown::Target) => Moved::IntoShown,
        (Follow::Stay, Across::SameSpace, Placeable::Placeable, Shown::Source(remaining)) => {
            Moved::OutOfShown(remaining)
        }
        (Follow::Stay, Across::SameSpace, Placeable::Placeable, Shown::Neither) => {
            Moved::BetweenHidden
        }
    }
}

/// A workspace as a word: the current one (the command's Space's, or the moving window's), or
/// another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Current,
    Other,
}

/// `other` beside `current`.
fn which<K: PartialEq>(current: &K, other: &K) -> Which {
    if other == current {
        Which::Current
    } else {
        Which::Other
    }
}

pub struct StepAsk<K>(pub StepFacts<K>);

impl<K> StepAsk<K> {
    fn labelled(&self) -> StepFacts<Which>
    where K: PartialEq {
        match &self.0 {
            StepFacts::SpaceShowsNoWorkspace => StepFacts::SpaceShowsNoWorkspace,
            StepFacts::From { current, target } => StepFacts::From {
                current: Which::Current,
                target: target.as_ref().map(|target| which(current, target)),
            },
        }
    }
}

impl<K: PartialEq> RouteAsk for StepAsk<K> {
    type Answer = Step<K>;
    type Word = Step<Which>;

    route_word!(Step, Step<Which>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Step(self.labelled()) }

    fn word(&self) -> Step<Which> { step(self.labelled()) }

    fn answer(self) -> Step<K> { step(self.0) }

    /// A switch to `Current` is to the current workspace, to `Other` the target.
    fn fill(self, word: Step<Which>) -> Result<Step<K>, Self> {
        match (word, self.0) {
            (Step::Stay, _) => Ok(Step::Stay),
            (Step::Refused(why), _) => Ok(Step::Refused(why)),
            (Step::Switch(Which::Current), StepFacts::From { current, .. }) => {
                Ok(Step::Switch(current))
            }
            (Step::Switch(Which::Other), StepFacts::From { current, target: Some(target) })
                if target != current =>
            {
                Ok(Step::Switch(target))
            }
            (_, facts) => Err(Self(facts)),
        }
    }
}

pub struct NamedAsk<K>(pub Naming<K>);

impl<K> NamedAsk<K> {
    fn unit(&self) -> Naming<()> {
        match &self.0 {
            Naming::Said(k) => Naming::Said(k.as_ref().map(|_| ())),
            Naming::Shown(k) => Naming::Shown(k.as_ref().map(|_| ())),
        }
    }
}

impl<K> RouteAsk for NamedAsk<K> {
    type Answer = Named<K>;
    type Word = Named<()>;

    route_word!(Named, Named<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Named(self.unit()) }

    fn word(&self) -> Named<()> { named(self.unit()) }

    fn answer(self) -> Named<K> { named(self.0) }

    fn fill(self, word: Named<()>) -> Result<Named<K>, Self> {
        match (word, self.0) {
            (Named::Refused(why), _) => Ok(Named::Refused(why)),
            (Named::Workspace(()), Naming::Said(Some(k)) | Naming::Shown(Some(k))) => {
                Ok(Named::Workspace(k))
            }
            (_, naming) => Err(Self(naming)),
        }
    }
}

pub struct MoveAsk<W, K, S>(pub MoveFacts<W, K, S>);

impl<W, K: PartialEq, S> MoveAsk<W, K, S> {
    fn labelled(&self) -> MoveFacts<(), Which, ()> {
        match &self.0 {
            MoveFacts::NoMovableWindow => MoveFacts::NoMovableWindow,
            MoveFacts::WorkspaceOnNoSpace => MoveFacts::WorkspaceOnNoSpace,
            MoveFacts::Resolved { from, to, .. } => MoveFacts::Resolved {
                window: (),
                from: Which::Current,
                on: (),
                to: to.as_ref().map(|to| which(from, to)),
            },
        }
    }
}

impl<W, K: PartialEq, S> RouteAsk for MoveAsk<W, K, S> {
    type Answer = Move<W, K, S>;
    type Word = Move<(), Which, ()>;

    route_word!(Move, Move<(), Which, ()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Move(self.labelled()) }

    fn word(&self) -> Move<(), Which, ()> { window_move(self.labelled()) }

    fn answer(self) -> Move<W, K, S> { window_move(self.0) }

    /// A relocation from `Current` to `Other`: from the window's workspace to the target. Any other
    /// pairing names workspaces the facts do not hold apart.
    fn fill(self, word: Move<(), Which, ()>) -> Result<Move<W, K, S>, Self> {
        match (word, self.0) {
            (Move::Refused(why), _) => Ok(Move::Refused(why)),
            (
                Move::Relocate {
                    from: Which::Current,
                    to: Which::Other,
                    ..
                },
                MoveFacts::Resolved { window, from, on, to: Some(to) },
            ) if to != from => Ok(Move::Relocate { window, from, on, to }),
            (_, facts) => Err(Self(facts)),
        }
    }
}

pub struct MovedAsk<W> {
    pub follow: Follow,
    pub across: Across,
    pub placeable: Placeable,
    pub shown: Shown<W>,
}

impl<W> MovedAsk<W> {
    fn unit_shown(&self) -> Shown<()> {
        match &self.shown {
            Shown::Target => Shown::Target,
            Shown::Source(Remaining::First(_)) => Shown::Source(Remaining::First(())),
            Shown::Source(Remaining::Empty) => Shown::Source(Remaining::Empty),
            Shown::Neither => Shown::Neither,
        }
    }
}

impl<W> RouteAsk for MovedAsk<W> {
    type Answer = Moved<W>;
    type Word = Moved<()>;

    route_word!(Moved, Moved<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Moved {
            follow: self.follow,
            across: self.across,
            placeable: self.placeable,
            shown: self.unit_shown(),
        }
    }

    fn word(&self) -> Moved<()> {
        moved(self.follow, self.across, self.placeable, self.unit_shown())
    }

    fn answer(self) -> Moved<W> { moved(self.follow, self.across, self.placeable, self.shown) }

    fn fill(self, word: Moved<()>) -> Result<Moved<W>, Self> {
        let Self {
            follow,
            across,
            placeable,
            shown,
        } = self;
        match (word, shown) {
            (Moved::Followed { across, placeable }, _) => Ok(Moved::Followed { across, placeable }),
            (Moved::Sent, _) => Ok(Moved::Sent),
            (Moved::Unplaceable, _) => Ok(Moved::Unplaceable),
            (Moved::IntoShown, _) => Ok(Moved::IntoShown),
            (Moved::BetweenHidden, _) => Ok(Moved::BetweenHidden),
            (Moved::OutOfShown(Remaining::Empty), _) => Ok(Moved::OutOfShown(Remaining::Empty)),
            (Moved::OutOfShown(Remaining::First(())), Shown::Source(Remaining::First(w))) => {
                Ok(Moved::OutOfShown(Remaining::First(w)))
            }
            (_, shown) => Err(Self {
                follow,
                across,
                placeable,
                shown,
            }),
        }
    }
}

/// A floating cycle's answer as a word: the same function on `()` windows.
fn floating_focus_word(cycled: Option<()>, tiled: usize) -> crate::focus::FloatingFocus<(), ()> {
    use crate::focus::FloatingFocus;
    match crate::focus::after_floating_cycle(cycled, vec![(); tiled]) {
        FloatingFocus::Cycled(()) => FloatingFocus::Cycled(()),
        FloatingFocus::Tiled { .. } => FloatingFocus::Tiled { window: (), raise: () },
        FloatingFocus::Nowhere => FloatingFocus::Nowhere,
    }
}

/// What a floating focus does once its cycle has answered: the tiled windows are the facts' own,
/// moved into the route.
pub struct FloatingFocusAsk<W> {
    pub cycled: Option<W>,
    pub tiled: Vec<W>,
}

impl<W: Copy> RouteAsk for FloatingFocusAsk<W> {
    type Answer = crate::focus::FloatingFocus<W>;
    type Word = crate::focus::FloatingFocus<(), ()>;

    route_word!(FloatingFocus, crate::focus::FloatingFocus<(), ()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::FloatingFocus {
            cycled: self.cycled.map(|_| ()),
            tiled: self.tiled.len(),
        }
    }

    fn word(&self) -> Self::Word { floating_focus_word(self.cycled.map(|_| ()), self.tiled.len()) }

    fn answer(self) -> Self::Answer { crate::focus::after_floating_cycle(self.cycled, self.tiled) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::focus::FloatingFocus;
        match (word, self.cycled, self.tiled.first().copied()) {
            (FloatingFocus::Nowhere, ..) => Ok(FloatingFocus::Nowhere),
            (FloatingFocus::Cycled(()), Some(window), _) => Ok(FloatingFocus::Cycled(window)),
            (FloatingFocus::Tiled { .. }, _, Some(window)) => {
                Ok(FloatingFocus::Tiled { window, raise: self.tiled })
            }
            _ => Err(self),
        }
    }
}

/// What the layout's directional focus came to: the windows are the facts' own.
pub struct DirectionalAsk<W> {
    pub landed: Option<W>,
    pub previous: Option<W>,
}

impl<W: Copy> RouteAsk for DirectionalAsk<W> {
    type Answer = crate::focus::Directional<W>;
    type Word = crate::focus::Directional<()>;

    route_word!(Directional, crate::focus::Directional<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Directional {
            landed: self.landed.map(|_| ()),
            previous: self.previous.map(|_| ()),
        }
    }

    fn word(&self) -> Self::Word {
        crate::focus::directional(self.landed.map(|_| ()), self.previous.map(|_| ()))
    }

    fn answer(self) -> Self::Answer { crate::focus::directional(self.landed, self.previous) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::focus::{Directional, Undo};
        match (word, self.landed, self.previous) {
            (Directional::Landed(()), Some(window), _) => Ok(Directional::Landed(window)),
            (Directional::Missed(Undo::Reselect(())), _, Some(window)) => {
                Ok(Directional::Missed(Undo::Reselect(window)))
            }
            (Directional::Missed(Undo::NothingSelected), ..) => {
                Ok(Directional::Missed(Undo::NothingSelected))
            }
            _ => Err(self),
        }
    }
}

/// The display a directional focus would cross to: the layout found is the facts' own.
pub struct NeighbourAsk<L>(pub crate::focus::Neighbour<L>);

impl<L> RouteAsk for NeighbourAsk<L> {
    type Answer = crate::focus::NeighbourRoute<L>;
    type Word = crate::focus::NeighbourRoute<()>;

    route_word!(Neighbour, crate::focus::NeighbourRoute<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Neighbour(self.unit()) }

    fn word(&self) -> Self::Word { crate::focus::neighbour(self.unit()) }

    fn answer(self) -> Self::Answer { crate::focus::neighbour(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::focus::{Neighbour, NeighbourRoute};
        match (word, self.0) {
            (NeighbourRoute::GiveUp, _) => Ok(NeighbourRoute::GiveUp),
            (NeighbourRoute::Fallback, _) => Ok(NeighbourRoute::Fallback),
            (NeighbourRoute::Enter(()), Neighbour::Layout(at)) => Ok(NeighbourRoute::Enter(at)),
            (_, neighbour) => Err(Self(neighbour)),
        }
    }
}

impl<L> NeighbourAsk<L> {
    fn unit(&self) -> crate::focus::Neighbour<()> {
        use crate::focus::Neighbour;
        match &self.0 {
            Neighbour::NoDisplay => Neighbour::NoDisplay,
            Neighbour::NoLayout => Neighbour::NoLayout,
            Neighbour::Layout(_) => Neighbour::Layout(()),
        }
    }
}

/// Where a belonging window's focus is recorded: the window is the facts' own.
pub struct BelongingAsk<W> {
    pub window: W,
    pub floating: bool,
}

impl<W> RouteAsk for BelongingAsk<W> {
    type Answer = crate::focus::Recorded<W>;
    type Word = crate::focus::Recorded<()>;

    route_word!(Belonging, crate::focus::Recorded<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Belonging { floating: self.floating } }

    fn word(&self) -> Self::Word { crate::focus::belonging_record((), self.floating) }

    fn answer(self) -> Self::Answer { crate::focus::belonging_record(self.window, self.floating) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::focus::Recorded;
        Ok(match word {
            Recorded::Floating(()) => Recorded::Floating(self.window),
            Recorded::Tiled(()) => Recorded::Tiled(self.window),
        })
    }
}

/// The floating display geometry the floating toggle clears: the focused window's, whatever the
/// toggle then does (a refused toggle included).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeometryClear<W> {
    Clear(W),
    Nothing,
}

pub fn geometry_clear<W>(focus: Focus<W>) -> GeometryClear<W> {
    match focus {
        Focus::Unfocused => GeometryClear::Nothing,
        Focus::Floating(window) | Focus::Tiled(window) => GeometryClear::Clear(window),
    }
}

/// A window being unfloated, as its own workspace reads it (never the command's Space: macOS's
/// active display can move while the window keeps rift's focus).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnfloatFacts<K, L> {
    Unassigned,
    /// Its workspace has no active layout.
    Unlaid,
    Laid {
        workspace: K,
        layout: L,
    },
}

/// What unfloating a window does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejoin<K, L> {
    /// It stays floating: there is no tree for it to rejoin.
    Refused(RejoinRefusal),
    /// It rejoins its workspace's tree, then leaves the floating set.
    Tree { workspace: K, layout: L },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejoinRefusal {
    Unassigned,
    WorkspaceHasNoLayout,
}

pub fn rejoin<K, L>(facts: UnfloatFacts<K, L>) -> Rejoin<K, L> {
    match facts {
        UnfloatFacts::Unassigned => Rejoin::Refused(RejoinRefusal::Unassigned),
        UnfloatFacts::Unlaid => Rejoin::Refused(RejoinRefusal::WorkspaceHasNoLayout),
        UnfloatFacts::Laid { workspace, layout } => Rejoin::Tree { workspace, layout },
    }
}

/// Whether the floating toggle asked for a frame (a centre or a size) or only the toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatOptions {
    Default,
    Custom,
}

/// A window being floated, as its assignment reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatFacts<K, F> {
    /// In no workspace: no tree to leave.
    Unassigned,
    /// `frame`: what the requested frame is made from (the home display's centre, the
    /// workspace's size, the window's frame), if all of it is known.
    Assigned {
        workspace: K,
        options: FloatOptions,
        frame: Option<F>,
    },
}

/// What floating a window does besides marking it floating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Floated<K, F> {
    MarkOnly,
    /// It leaves its workspace's tree; a requested frame is stored for it there.
    LeaveTree {
        workspace: K,
        frame: Requested<F>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requested<F> {
    AsIs,
    Store(F),
}

pub fn floated<K, F>(facts: FloatFacts<K, F>) -> Floated<K, F> {
    match facts {
        FloatFacts::Unassigned => Floated::MarkOnly,
        FloatFacts::Assigned { workspace, options, frame } => Floated::LeaveTree {
            workspace,
            frame: match (options, frame) {
                (FloatOptions::Custom, Some(frame)) => Requested::Store(frame),
                (FloatOptions::Default, _) | (FloatOptions::Custom, None) => Requested::AsIs,
            },
        },
    }
}

/// The workspace a floating window's frame is kept under: its own (never the command Space's).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameHome<K> {
    Unassigned,
    Workspace(K),
}

/// Whether entering floating fullscreen saves the frame before it (only entering does; a switch
/// between kinds never does).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedFrame<K, F> {
    Save { workspace: K, frame: F },
    Unsaved,
}

pub fn saved_frame<K, F>(home: FrameHome<K>, frame: Option<F>) -> SavedFrame<K, F> {
    match (home, frame) {
        (FrameHome::Workspace(workspace), Some(frame)) => SavedFrame::Save { workspace, frame },
        (FrameHome::Unassigned, _) | (FrameHome::Workspace(_), None) => SavedFrame::Unsaved,
    }
}

/// What a master-stack rotation does about the workspace's native snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotated<K> {
    /// The order changed: the snapshot is forgotten.
    Forget(K),
    Kept,
}

pub fn rotated<K>(workspace: K, changed: bool) -> Rotated<K> {
    if changed {
        Rotated::Forget(workspace)
    } else {
        Rotated::Kept
    }
}

/// What a strip scroll does with the run toward the workspace switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripScroll<E> {
    /// The scroll stayed within the strip: the run resets.
    Reset,
    /// It went past an edge (`E`, which edge and by how much): the boundary decides.
    AtEdge(E),
}

pub fn strip_scroll<E>(edge: Option<E>) -> StripScroll<E> {
    match edge {
        None => StripScroll::Reset,
        Some(edge) => StripScroll::AtEdge(edge),
    }
}

/// The floating geometry the toggle clears: the focused window is the facts' own.
pub struct GeometryClearAsk<W>(pub Focus<W>);

impl<W> RouteAsk for GeometryClearAsk<W> {
    type Answer = GeometryClear<W>;
    type Word = GeometryClear<()>;

    route_word!(GeometryClear, GeometryClear<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::GeometryClear(self.0.word()) }

    fn word(&self) -> Self::Word { geometry_clear(self.0.word()) }

    fn answer(self) -> Self::Answer { geometry_clear(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (GeometryClear::Nothing, _) => Ok(GeometryClear::Nothing),
            (GeometryClear::Clear(()), Focus::Floating(w) | Focus::Tiled(w)) => {
                Ok(GeometryClear::Clear(w))
            }
            (_, focus) => Err(Self(focus)),
        }
    }
}

impl<K, L> UnfloatFacts<K, L> {
    pub fn word(&self) -> UnfloatFacts<(), ()> {
        match self {
            UnfloatFacts::Unassigned => UnfloatFacts::Unassigned,
            UnfloatFacts::Unlaid => UnfloatFacts::Unlaid,
            UnfloatFacts::Laid { .. } => UnfloatFacts::Laid { workspace: (), layout: () },
        }
    }
}

/// What unfloating does: the workspace and layout are the facts' own.
pub struct RejoinAsk<K, L>(pub UnfloatFacts<K, L>);

impl<K, L> RouteAsk for RejoinAsk<K, L> {
    type Answer = Rejoin<K, L>;
    type Word = Rejoin<(), ()>;

    route_word!(Rejoin, Rejoin<(), ()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Rejoin(self.0.word()) }

    fn word(&self) -> Self::Word { rejoin(self.0.word()) }

    fn answer(self) -> Self::Answer { rejoin(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (Rejoin::Refused(why), _) => Ok(Rejoin::Refused(why)),
            (Rejoin::Tree { .. }, UnfloatFacts::Laid { workspace, layout }) => {
                Ok(Rejoin::Tree { workspace, layout })
            }
            (_, facts) => Err(Self(facts)),
        }
    }
}

impl<K, F> FloatFacts<K, F> {
    pub fn word(&self) -> FloatFacts<(), ()> {
        match self {
            FloatFacts::Unassigned => FloatFacts::Unassigned,
            FloatFacts::Assigned { options, frame, .. } => FloatFacts::Assigned {
                workspace: (),
                options: *options,
                frame: frame.as_ref().map(|_| ()),
            },
        }
    }
}

/// What floating does: the workspace and the requested frame's facts are the facts' own.
pub struct FloatedAsk<K, F>(pub FloatFacts<K, F>);

impl<K, F> RouteAsk for FloatedAsk<K, F> {
    type Answer = Floated<K, F>;
    type Word = Floated<(), ()>;

    route_word!(Floated, Floated<(), ()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Floated(self.0.word()) }

    fn word(&self) -> Self::Word { floated(self.0.word()) }

    fn answer(self) -> Self::Answer { floated(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (Floated::MarkOnly, _) => Ok(Floated::MarkOnly),
            (
                Floated::LeaveTree { frame: Requested::AsIs, .. },
                FloatFacts::Assigned { workspace, .. },
            ) => Ok(Floated::LeaveTree {
                workspace,
                frame: Requested::AsIs,
            }),
            (
                Floated::LeaveTree {
                    frame: Requested::Store(()), ..
                },
                FloatFacts::Assigned {
                    workspace, frame: Some(frame), ..
                },
            ) => Ok(Floated::LeaveTree {
                workspace,
                frame: Requested::Store(frame),
            }),
            (_, facts) => Err(Self(facts)),
        }
    }
}

/// Whether entering floating fullscreen saves the frame: the workspace and frame are the facts'
/// own.
pub struct SavedFrameAsk<K, F> {
    pub home: FrameHome<K>,
    pub frame: Option<F>,
}

impl<K, F> SavedFrameAsk<K, F> {
    fn home_word(&self) -> FrameHome<()> {
        match self.home {
            FrameHome::Unassigned => FrameHome::Unassigned,
            FrameHome::Workspace(_) => FrameHome::Workspace(()),
        }
    }
}

impl<K, F> RouteAsk for SavedFrameAsk<K, F> {
    type Answer = SavedFrame<K, F>;
    type Word = SavedFrame<(), ()>;

    route_word!(SavedFrame, SavedFrame<(), ()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::SavedFrame {
            home: self.home_word(),
            frame: self.frame.as_ref().map(|_| ()),
        }
    }

    fn word(&self) -> Self::Word { saved_frame(self.home_word(), self.frame.as_ref().map(|_| ())) }

    fn answer(self) -> Self::Answer { saved_frame(self.home, self.frame) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.home, self.frame) {
            (SavedFrame::Unsaved, ..) => Ok(SavedFrame::Unsaved),
            (SavedFrame::Save { .. }, FrameHome::Workspace(workspace), Some(frame)) => {
                Ok(SavedFrame::Save { workspace, frame })
            }
            (_, home, frame) => Err(Self { home, frame }),
        }
    }
}

/// Whether a rotation forgets the native snapshot: the workspace is the facts' own.
pub struct RotatedAsk<K> {
    pub workspace: K,
    pub changed: bool,
}

impl<K> RouteAsk for RotatedAsk<K> {
    type Answer = Rotated<K>;
    type Word = Rotated<()>;

    route_word!(Rotated, Rotated<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Rotated { changed: self.changed } }

    fn word(&self) -> Self::Word { rotated((), self.changed) }

    fn answer(self) -> Self::Answer { rotated(self.workspace, self.changed) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        Ok(match word {
            Rotated::Forget(()) => Rotated::Forget(self.workspace),
            Rotated::Kept => Rotated::Kept,
        })
    }
}

/// What a strip scroll does with the run: the edge is the facts' own.
pub struct StripScrollAsk<E>(pub Option<E>);

impl<E> RouteAsk for StripScrollAsk<E> {
    type Answer = StripScroll<E>;
    type Word = StripScroll<()>;

    route_word!(StripScroll, StripScroll<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::StripScroll {
            edge: self.0.as_ref().map(|_| ()),
        }
    }

    fn word(&self) -> Self::Word { strip_scroll(self.0.as_ref().map(|_| ())) }

    fn answer(self) -> Self::Answer { strip_scroll(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (StripScroll::Reset, _) => Ok(StripScroll::Reset),
            (StripScroll::AtEdge(()), Some(edge)) => Ok(StripScroll::AtEdge(edge)),
            (_, edge) => Err(Self(edge)),
        }
    }
}

/// Whether a Space may show a workspace: the comparison of its home with the Space is made
/// before the Spaces are left behind.
pub struct ActivateAsk<S> {
    pub home: Option<S>,
    pub space: S,
}

impl<S: PartialEq> ActivateAsk<S> {
    fn listing(&self) -> crate::workspaces::Listing {
        use crate::workspaces::Listing;
        match &self.home {
            None => Listing::Unlisted,
            Some(home) if home == &self.space => Listing::Here,
            Some(_) => Listing::Elsewhere,
        }
    }
}

impl<S: PartialEq> RouteAsk for ActivateAsk<S> {
    type Answer = crate::workspaces::Activate;
    type Word = crate::workspaces::Activate;

    route_word!(Activate, crate::workspaces::Activate);

    fn question(&self) -> RouteQuestion { RouteQuestion::Activate(self.listing()) }

    fn word(&self) -> Self::Word { self.listing().activate() }

    fn answer(self) -> Self::Answer { crate::workspaces::activate(self.home, self.space) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> { Ok(word) }
}

/// A Space's first showing: its first workspace is the facts' own.
pub struct InitialAsk<K> {
    pub facts: crate::workspaces::InitialFacts<K>,
    pub defaults: crate::workspaces::Defaults,
}

impl<K> InitialAsk<K> {
    fn facts_word(&self) -> crate::workspaces::InitialFacts<()> {
        use crate::workspaces::InitialFacts;
        match &self.facts {
            InitialFacts::Shown => InitialFacts::Shown,
            InitialFacts::Unshown { first, repair } => InitialFacts::Unshown {
                first: first.as_ref().map(|_| ()),
                repair: *repair,
            },
        }
    }
}

impl<K> RouteAsk for InitialAsk<K> {
    type Answer = crate::workspaces::Initial<K>;
    type Word = crate::workspaces::Initial<()>;

    route_word!(Initial, crate::workspaces::Initial<()>);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Initial {
            facts: self.facts_word(),
            defaults: self.defaults,
        }
    }

    fn word(&self) -> Self::Word { crate::workspaces::initial(self.facts_word(), self.defaults) }

    fn answer(self) -> Self::Answer { crate::workspaces::initial(self.facts, self.defaults) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::workspaces::{Initial, InitialFacts};
        match (word, self.facts) {
            (Initial::AlreadyShown, _) => Ok(Initial::AlreadyShown),
            (Initial::RepairGlobal, _) => Ok(Initial::RepairGlobal),
            (Initial::CreateDefaults { count, selected }, _) => {
                Ok(Initial::CreateDefaults { count, selected })
            }
            (Initial::ShowFirst(()), InitialFacts::Unshown { first: Some(first), .. }) => {
                Ok(Initial::ShowFirst(first))
            }
            (_, facts) => Err(Self { facts, defaults: self.defaults }),
        }
    }
}

/// Which window a move to a workspace asks for: an explicit index (resolved, or not), else rift's
/// floating focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked<W> {
    Index(Option<W>),
    Focus(Option<W>),
}

/// The window a move to a workspace moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moving<W> {
    Window(W),
    /// An index named no window: it never falls back to the focus.
    IndexUnresolved,
    NothingFocused,
}

pub fn moving<W>(asked: Asked<W>) -> Moving<W> {
    match asked {
        Asked::Index(Some(window)) | Asked::Focus(Some(window)) => Moving::Window(window),
        Asked::Index(None) => Moving::IndexUnresolved,
        Asked::Focus(None) => Moving::NothingFocused,
    }
}

impl<W> Asked<W> {
    fn word(&self) -> Asked<()> {
        match self {
            Asked::Index(window) => Asked::Index(window.as_ref().map(|_| ())),
            Asked::Focus(window) => Asked::Focus(window.as_ref().map(|_| ())),
        }
    }
}

/// The window a move to a workspace moves: the window is the facts' own.
pub struct MovingAsk<W>(pub Asked<W>);

impl<W> RouteAsk for MovingAsk<W> {
    type Answer = Moving<W>;
    type Word = Moving<()>;

    route_word!(Moving, Moving<()>);

    fn question(&self) -> RouteQuestion { RouteQuestion::Moving(self.0.word()) }

    fn word(&self) -> Self::Word { moving(self.0.word()) }

    fn answer(self) -> Self::Answer { moving(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (Moving::IndexUnresolved, _) => Ok(Moving::IndexUnresolved),
            (Moving::NothingFocused, _) => Ok(Moving::NothingFocused),
            (Moving::Window(()), Asked::Index(Some(window)) | Asked::Focus(Some(window))) => {
                Ok(Moving::Window(window))
            }
            (_, asked) => Err(Self(asked)),
        }
    }
}

/// The floating windows raised beneath the focus: the windows and the focus are the facts' own.
pub struct BeneathAsk<W> {
    pub floating: Vec<W>,
    pub focus: Option<W>,
}

impl<W: PartialEq> RouteAsk for BeneathAsk<W> {
    type Answer = Vec<W>;
    type Word = crate::focus::Beneath;

    route_word!(Beneath, crate::focus::Beneath);

    fn question(&self) -> RouteQuestion {
        RouteQuestion::Beneath {
            focus: self.focus.as_ref().map(|_| ()),
        }
    }

    fn word(&self) -> Self::Word { crate::focus::beneath(self.focus.as_ref().map(|_| ())) }

    fn answer(self) -> Self::Answer {
        crate::focus::raised_beneath_focus(self.floating, self.focus.as_ref())
    }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::focus::Beneath;
        match (word, self.focus) {
            (Beneath::All, _) => Ok(self.floating),
            (Beneath::LeaveOutFocus, Some(focus)) => {
                Ok(self.floating.into_iter().filter(|window| window != &focus).collect())
            }
            (Beneath::LeaveOutFocus, None) => Err(Self {
                floating: self.floating,
                focus: None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAYOUT: Place<u8> = Place::Layout(7);
    const TILED: Focus<u32> = Focus::Tiled(1);
    const FLOATING: Focus<u32> = Focus::Floating(1);
    const UNFOCUSED: Focus<u32> = Focus::Unfocused;

    #[test]
    fn layout_edits_forget_and_only_strip_scrolls_carry_the_run() {
        assert_eq!(forgets(CommandKind::ResizeWindowGrow), Forget::Workspace);
        assert_eq!(forgets(CommandKind::ToggleWindowFloating), Forget::Workspace);
        assert_eq!(forgets(CommandKind::MoveFocus), Forget::Keep);
        assert_eq!(forgets(CommandKind::RotateMasterStackNext), Forget::Keep);
        assert_eq!(scroll(CommandKind::ScrollStrip), Scroll::Carry);
        assert_eq!(scroll(CommandKind::SnapStrip), Scroll::Reset);
    }

    #[test]
    fn a_command_needing_a_layout_names_what_is_missing() {
        assert_eq!(placed(LAYOUT), Placed::Act(7));
        assert_eq!(
            placed(Place::<u8>::NoCommandSpace),
            Placed::Refused(Placeless::NoCommandSpace)
        );
        assert_eq!(
            placed(Place::<u8>::SpaceShowsNoWorkspace),
            Placed::Refused(Placeless::SpaceShowsNoWorkspace)
        );
        assert_eq!(
            placed(Place::<u8>::WorkspaceHasNoLayout),
            Placed::Refused(Placeless::WorkspaceHasNoLayout)
        );
    }

    #[test]
    fn the_floating_toggle_floats_unfloats_or_says_why_not() {
        use ToggleFloatRefusal::*;
        let with = |mode| TILED.map(|w| (w, mode));
        assert_eq!(
            toggle_float(with(HomeMode::Floating)),
            ToggleFloat::Refused(WorkspaceIsFloatingMode)
        );
        assert_eq!(
            toggle_float(FLOATING.map(|w| (w, HomeMode::Floating))),
            ToggleFloat::Refused(WorkspaceIsFloatingMode)
        );
        assert_eq!(
            toggle_float(UNFOCUSED.map(|w| (w, HomeMode::NotFloating))),
            ToggleFloat::Refused(Unfocused)
        );
        assert_eq!(
            toggle_float(FLOATING.map(|w| (w, HomeMode::NotFloating))),
            ToggleFloat::Unfloat(1)
        );
        assert_eq!(toggle_float(with(HomeMode::NotFloating)), ToggleFloat::Float(1));
    }

    #[test]
    fn a_floating_focus_is_fullscreened_by_the_floats_anywhere() {
        use FullscreenKind::{Full, WithinGaps};
        let floating = |now| {
            fullscreen(
                FullscreenFocus::Floating(1u32, now),
                Full,
                Place::<u8>::NoCommandSpace,
            )
        };
        assert_eq!(
            floating(None),
            Fullscreen::Floating(1, FloatingFullscreen::Enter)
        );
        assert_eq!(
            floating(Some(Full)),
            Fullscreen::Floating(1, FloatingFullscreen::Leave)
        );
        assert_eq!(
            floating(Some(WithinGaps)),
            Fullscreen::Floating(1, FloatingFullscreen::Switch)
        );
        assert_eq!(
            fullscreen(FullscreenFocus::<u32>::NotFloating, Full, LAYOUT),
            Fullscreen::Tiled(7)
        );
        assert_eq!(
            fullscreen(
                FullscreenFocus::<u32>::NotFloating,
                Full,
                Place::<u8>::WorkspaceHasNoLayout
            ),
            Fullscreen::Refused(Placeless::WorkspaceHasNoLayout)
        );
    }

    #[test]
    fn focus_floating_goes_to_the_other_side() {
        assert_eq!(focus_floating(FLOATING, LAYOUT), FocusFloating::ToTiled(7));
        assert_eq!(focus_floating(TILED, LAYOUT), FocusFloating::ToFloating(7));
        assert_eq!(focus_floating(UNFOCUSED, LAYOUT), FocusFloating::ToFloating(7));
        assert_eq!(
            focus_floating(TILED, Place::<u8>::NoCommandSpace),
            FocusFloating::Refused(Placeless::NoCommandSpace)
        );
        assert_eq!(
            focus_floating_target(vec![1u32, 2], Some(9)),
            (vec![1, 2], Target::Selection(9))
        );
        assert_eq!(
            focus_floating_target(vec![1u32, 2], None),
            (vec![1], Target::LastRaised(2))
        );
        assert_eq!(
            focus_floating_target(Vec::<u32>::new(), None),
            (vec![], Target::Nothing)
        );
    }

    #[test]
    fn a_cycle_runs_through_the_windows_its_focus_is_among() {
        let other = CyclePlace::<char, u8>::Layout(7);
        assert_eq!(
            cycle(TILED, CyclePlace::<char, u8>::FloatingLayout('f')),
            Cycle::FloatingLayout('f')
        );
        assert_eq!(cycle(FLOATING, other), Cycle::FloatingWindows(7));
        assert_eq!(cycle(TILED, other), Cycle::Visible(7));
        assert_eq!(
            cycle(
                TILED,
                CyclePlace::<char, u8>::Placeless(Placeless::NoCommandSpace)
            ),
            Cycle::Refused(Placeless::NoCommandSpace)
        );
        assert_eq!(next_in_cycle(3, Some(2), None, true), Some(0));
        assert_eq!(next_in_cycle(3, Some(0), None, false), Some(2));
        assert_eq!(next_in_cycle(3, None, Some(1), true), Some(1));
        assert_eq!(next_in_cycle(3, None, None, true), Some(0));
        assert_eq!(next_in_cycle(0, None, None, true), None);
    }

    #[test]
    fn ascending_and_resizing_refuse_a_floating_focus() {
        assert_eq!(
            select(SelectCommand::Descend, FLOATING, LAYOUT),
            Select::Descend(7)
        );
        assert_eq!(
            select(SelectCommand::Ascend, FLOATING, LAYOUT),
            Select::Refused(TiledRefusal::FocusIsFloating)
        );
        assert_eq!(select(SelectCommand::Ascend, TILED, LAYOUT), Select::Ascend(7));
        assert_eq!(
            resize(FLOATING, LAYOUT),
            Resize::Refused(TiledRefusal::FocusIsFloating)
        );
        assert_eq!(resize(UNFOCUSED, LAYOUT), Resize::Resize(7));
    }

    #[test]
    fn a_mode_command_acts_only_on_its_mode() {
        assert_eq!(mode_command(ModePlace::OfMode(7u8)), ModeCommand::Act(7));
        assert_eq!(
            mode_command(ModePlace::<u8>::AnotherMode),
            ModeCommand::Refused(ModeRefusal::LayoutIsAnotherMode)
        );
        assert_eq!(
            mode_command(ModePlace::<u8>::Placeless(Placeless::SpaceShowsNoWorkspace)),
            ModeCommand::Refused(ModeRefusal::Placeless(Placeless::SpaceShowsNoWorkspace))
        );
    }

    #[test]
    fn an_unmoved_node_spills_onto_the_next_display_keeping_its_order() {
        assert_eq!(spill(true, Some(Mode::Bsp), Toward::End), Spill::Stay);
        assert_eq!(spill(false, None, Toward::End), Spill::Stay);
        assert_eq!(
            spill(false, Some(Mode::Traditional), Toward::End),
            Spill::Spill(Order::Reversed)
        );
        assert_eq!(
            spill(false, Some(Mode::Traditional), Toward::Start),
            Spill::Spill(Order::AsIs)
        );
        assert_eq!(
            spill(false, Some(Mode::Bsp), Toward::End),
            Spill::Spill(Order::AsIs)
        );
    }

    #[test]
    fn a_workspace_step_switches_only_to_another_workspace() {
        assert_eq!(
            step(StepFacts::<u8>::SpaceShowsNoWorkspace),
            Step::Refused(StepRefusal::SpaceShowsNoWorkspace)
        );
        assert_eq!(
            step(StepFacts::From { current: 1u8, target: Some(2) }),
            Step::Switch(2)
        );
        assert_eq!(
            step(StepFacts::From { current: 1u8, target: Some(1) }),
            Step::Stay
        );
        assert_eq!(step(StepFacts::From { current: 1u8, target: None }), Step::Stay);
    }

    #[test]
    fn a_named_workspace_says_why_it_is_missing() {
        assert_eq!(named(Naming::Said(Some(3u8))), Named::Workspace(3));
        assert_eq!(named(Naming::Shown(Some(3u8))), Named::Workspace(3));
        assert_eq!(
            named(Naming::<u8>::Said(None)),
            Named::Refused(NamedRefusal::NoSuchWorkspace)
        );
        assert_eq!(
            named(Naming::<u8>::Shown(None)),
            Named::Refused(NamedRefusal::SpaceShowsNoWorkspace)
        );
    }

    #[test]
    fn a_window_move_is_refused_for_what_is_missing_or_already_true() {
        let resolved = |to| MoveFacts::Resolved {
            window: 9u32,
            from: 1u8,
            on: 'a',
            to,
        };
        assert_eq!(window_move(resolved(Some(2))), Move::Relocate {
            window: 9,
            from: 1,
            on: 'a',
            to: 2
        });
        assert_eq!(
            window_move(resolved(Some(1))),
            Move::Refused(MoveRefusal::AlreadyThere)
        );
        assert_eq!(
            window_move(resolved(None)),
            Move::Refused(MoveRefusal::NoSuchWorkspace)
        );
        assert_eq!(
            window_move(MoveFacts::<u32, u8, char>::NoMovableWindow),
            Move::Refused(MoveRefusal::NoMovableWindow)
        );
        assert_eq!(
            window_move(MoveFacts::<u32, u8, char>::WorkspaceOnNoSpace),
            Move::Refused(MoveRefusal::WorkspaceOnNoSpace)
        );
    }

    #[test]
    fn a_moved_window_is_followed_sent_focused_or_remembered() {
        use Across::{OtherSpace, SameSpace};
        use Placeable::Unplaceable;
        let (follow, stay) = (Follow::Follow, Follow::Stay);
        let placeable = Placeable::Placeable;
        let m = |f, a, p, s: Shown<u32>| moved(f, a, p, s);
        assert_eq!(
            m(follow, SameSpace, Unplaceable, Shown::Neither),
            Moved::Followed {
                across: SameSpace,
                placeable: Unplaceable
            }
        );
        assert_eq!(
            m(follow, OtherSpace, placeable, Shown::Target),
            Moved::Followed { across: OtherSpace, placeable }
        );
        assert_eq!(m(stay, OtherSpace, placeable, Shown::Target), Moved::Sent);
        assert_eq!(
            m(stay, SameSpace, Unplaceable, Shown::Target),
            Moved::Unplaceable
        );
        assert_eq!(m(stay, SameSpace, placeable, Shown::Target), Moved::IntoShown);
        assert_eq!(
            m(stay, SameSpace, placeable, Shown::Source(Remaining::First(4))),
            Moved::OutOfShown(Remaining::First(4))
        );
        assert_eq!(
            m(stay, SameSpace, placeable, Shown::Neither),
            Moved::BetweenHidden
        );
    }

    #[test]
    fn a_scroll_run_hits_the_boundary_at_the_threshold() {
        assert_eq!(boundary(None, 0.4, 1.0), Boundary::Running(0.4));
        assert_eq!(boundary(Some(0.6), 0.4, 1.0), Boundary::Hit);
        assert_eq!(boundary(Some(0.2), 0.25, 1.0), Boundary::Running(0.45));
    }
}

#[cfg(test)]
mod body_tests {
    use super::*;

    #[test]
    fn the_command_bodies_choose_by_their_facts() {
        assert_eq!(geometry_clear(Focus::Floating(1u8)), GeometryClear::Clear(1));
        assert_eq!(geometry_clear(Focus::Tiled(1u8)), GeometryClear::Clear(1));
        assert_eq!(geometry_clear(Focus::<u8>::Unfocused), GeometryClear::Nothing);
        assert_eq!(
            rejoin(UnfloatFacts::<u8, char>::Unassigned),
            Rejoin::Refused(RejoinRefusal::Unassigned)
        );
        assert_eq!(
            rejoin(UnfloatFacts::<u8, char>::Unlaid),
            Rejoin::Refused(RejoinRefusal::WorkspaceHasNoLayout)
        );
        assert_eq!(
            rejoin(UnfloatFacts::Laid { workspace: 1u8, layout: 'L' }),
            Rejoin::Tree { workspace: 1, layout: 'L' }
        );
        assert_eq!(floated(FloatFacts::<u8, char>::Unassigned), Floated::MarkOnly);
        let assigned =
            |options, frame| floated(FloatFacts::Assigned { workspace: 1u8, options, frame });
        assert_eq!(assigned(FloatOptions::Custom, Some('F')), Floated::LeaveTree {
            workspace: 1,
            frame: Requested::Store('F')
        });
        assert_eq!(assigned(FloatOptions::Custom, None), Floated::LeaveTree {
            workspace: 1,
            frame: Requested::AsIs
        });
        assert_eq!(assigned(FloatOptions::Default, Some('F')), Floated::LeaveTree {
            workspace: 1,
            frame: Requested::AsIs
        });
        assert_eq!(
            saved_frame(FrameHome::Workspace(1u8), Some('F')),
            SavedFrame::Save { workspace: 1, frame: 'F' }
        );
        assert_eq!(
            saved_frame(FrameHome::Workspace(1u8), None::<char>),
            SavedFrame::Unsaved
        );
        assert_eq!(
            saved_frame(FrameHome::<u8>::Unassigned, Some('F')),
            SavedFrame::Unsaved
        );
        assert_eq!(rotated(1u8, true), Rotated::Forget(1));
        assert_eq!(rotated(1u8, false), Rotated::Kept);
        assert_eq!(strip_scroll(Some('E')), StripScroll::AtEdge('E'));
        assert_eq!(strip_scroll(None::<char>), StripScroll::Reset);
    }
}

#[cfg(test)]
mod moving_tests {
    use super::*;

    #[test]
    fn an_explicit_index_never_falls_back_to_the_focus() {
        assert_eq!(moving(Asked::Index(Some(3u8))), Moving::Window(3));
        assert_eq!(moving(Asked::Index(None::<u8>)), Moving::IndexUnresolved);
        assert_eq!(moving(Asked::Focus(Some(4u8))), Moving::Window(4));
        assert_eq!(moving(Asked::Focus(None::<u8>)), Moving::NothingFocused);
    }
}
