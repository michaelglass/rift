//! What the layout engine does with a layout event, from facts: which Space an added window
//! belongs to, whether an event about a claimed window is ignored, how an observed window
//! settles, what a focus event changes, whether a resize applies, and what an app's quit clears.
//! Each kind of event has its own answer type; the engine keeps every payload (windows,
//! workspaces, the layout found) and carries the answers out.

use crate::mode_switch::Mode;

/// Where a window's workspace is, as an added window reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Home<S> {
    /// The window's workspace is on this Space.
    Known(S),
    /// The window has no workspace yet, or its workspace is on no Space.
    Unknown,
}

/// The Space an added window is laid out on: its workspace's, when known, else the one the event
/// reported.
pub fn added_space<S>(reported: S, home: Home<S>) -> S {
    match home {
        Home::Known(space) => space,
        Home::Unknown => reported,
    }
}

/// Whether a window rift holds a claim on is claimed now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimState {
    Held,
    Free,
}

/// What an event is about, as the claim gate reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subject {
    /// A window's addition, suspension, removal or observation, and the window's claim.
    Window(ClaimState),
    /// Anything else.
    Other,
}

/// Whether the engine handles an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    Handle,
    /// The window is claimed: its slot waits, nonparticipating, until the claim is released, and
    /// no ordinary observation reactivates it.
    ClaimHeld,
}

pub fn gate(subject: Subject) -> Gate {
    match subject {
        Subject::Window(ClaimState::Held) => Gate::ClaimHeld,
        Subject::Window(ClaimState::Free) | Subject::Other => Gate::Handle,
    }
}

/// What an observed window's target workspace does to its floating mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// A floating-mode workspace owns floating: the mark goes.
    ClearFloating,
    Keep,
}

pub fn observed_mark(target: Mode) -> Mark {
    match target {
        Mode::Floating => Mark::ClearFloating,
        Mode::Traditional | Mode::Bsp | Mode::Stack | Mode::MasterStack | Mode::Scrolling => {
            Mark::Keep
        }
    }
}

/// Whether an app rule asks for the observed window's focus: `P`, the request (the window and its
/// workspace, and what the engine reads with them), read once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleFocus<P> {
    Requested(P),
    NoRequest,
}

impl<P> RuleFocus<P> {
    /// The request without its payload.
    pub fn word(&self) -> RuleFocus<()> {
        match self {
            RuleFocus::Requested(_) => RuleFocus::Requested(()),
            RuleFocus::NoRequest => RuleFocus::NoRequest,
        }
    }

    pub fn map<Q>(self, f: impl FnOnce(P) -> Q) -> RuleFocus<Q> {
        match self {
            RuleFocus::Requested(p) => RuleFocus::Requested(f(p)),
            RuleFocus::NoRequest => RuleFocus::NoRequest,
        }
    }
}

/// Where an observed window was before: a workspace the engine knew it in, or none (initial
/// discovery, a snapshot's recovery).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Known,
    Discovered,
}

/// Whether the observed window floats, its rule applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Floats {
    Floats,
    Tiles,
}

/// An observed window after its relocation (tried only from a known source to another
/// workspace): it went, or it stayed, with what the settling reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Relocated,
    Stayed {
        source: Source,
        floats: Floats,
        focus: RuleFocus<()>,
    },
}

/// Which trees an observed window that stayed is taken out of before it is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scrub {
    /// A floating window from a known source: out of the target's tree.
    FromTarget,
    /// A tiled window from a known source: nothing to scrub.
    Untouched,
    /// A discovered tiled window: out of every tree but the target's.
    AllButTarget,
    /// A discovered floating window: out of every tree.
    All,
}

/// Whether adding the observed window keeps the target layout's selection where it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preserve {
    /// A tiled window no rule focuses: the selection stays.
    KeepSelection,
    LetGo,
}

/// How an observed window settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    /// The relocation placed it: nothing more.
    Relocated,
    Stayed {
        scrub: Scrub,
        preserve: Preserve,
    },
}

pub fn settle(outcome: Outcome) -> Settle {
    match outcome {
        Outcome::Relocated => Settle::Relocated,
        Outcome::Stayed { source, floats, focus } => Settle::Stayed {
            scrub: match (source, floats) {
                (Source::Known, Floats::Floats) => Scrub::FromTarget,
                (Source::Known, Floats::Tiles) => Scrub::Untouched,
                (Source::Discovered, Floats::Tiles) => Scrub::AllButTarget,
                (Source::Discovered, Floats::Floats) => Scrub::All,
            },
            preserve: match (floats, focus) {
                (Floats::Tiles, RuleFocus::NoRequest) => Preserve::KeepSelection,
                (Floats::Floats, _) | (Floats::Tiles, RuleFocus::Requested(())) => Preserve::LetGo,
            },
        },
    }
}

/// Whether the workspace a rule focuses is the one its Space shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Showing {
    RequestedWorkspace,
    Another,
}

/// Whether the observation changed what the layout holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutChange {
    Changed,
    Unchanged,
}

/// What an observation's rule focus does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleFocusRoute<W, K> {
    /// The workspace is not shown: the rule's workspace focus is handed on.
    Defer(W, K),
    /// The workspace is shown: the window is focused and raised.
    Commit(W),
    /// No focus asked; the layout changed.
    Changed,
    /// No focus asked; nothing changed.
    Quiet,
}

pub fn rule_focus<W, K>(
    focus: RuleFocus<(W, K, Showing)>,
    change: LayoutChange,
) -> RuleFocusRoute<W, K> {
    match (focus, change) {
        (RuleFocus::Requested((w, k, Showing::Another)), _) => RuleFocusRoute::Defer(w, k),
        (RuleFocus::Requested((w, _, Showing::RequestedWorkspace)), _) => RuleFocusRoute::Commit(w),
        (RuleFocus::NoRequest, LayoutChange::Changed) => RuleFocusRoute::Changed,
        (RuleFocus::NoRequest, LayoutChange::Unchanged) => RuleFocusRoute::Quiet,
    }
}

/// Whether a focused window is already rift's focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusNow {
    AlreadyFocused,
    NotFocused,
}

/// Where the layout's selection is, beside the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionAt {
    /// The selection is this window.
    IsThisWindow,
    /// The selection holds this window and others (a group).
    Contains,
    Elsewhere,
}

/// Where a focused window is, each fact only where it means something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement<W, L> {
    /// Its app is hidden or it is minimized: rift does not take its focus.
    Unavailable,
    Floating(W),
    /// The Space shows no layout.
    NoLayout,
    /// The Space's layout does not hold it.
    NotInLayout,
    InLayout {
        window: W,
        at: L,
        focused: FocusNow,
        selection: SelectionAt,
        mode: Mode,
    },
}

/// Whether the layout's selection moves onto the focused window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectMove {
    Move,
    /// It is the focus already and the selection holds it: the selection (a group) stays.
    Keep,
}

/// Whether a focus event reports a layout change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// The selection moved in a layout whose frames follow it (scrolling, floating).
    Changed,
    Quiet,
}

/// What a focus event does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusedRoute<W, L> {
    Unavailable,
    /// The floats take the focus.
    Floating(W),
    NoLayout,
    NotInLayout,
    Tiled {
        window: W,
        at: L,
        select: SelectMove,
        report: Report,
    },
}

pub fn focused<W, L>(placement: Placement<W, L>) -> FocusedRoute<W, L> {
    match placement {
        Placement::Unavailable => FocusedRoute::Unavailable,
        Placement::Floating(w) => FocusedRoute::Floating(w),
        Placement::NoLayout => FocusedRoute::NoLayout,
        Placement::NotInLayout => FocusedRoute::NotInLayout,
        Placement::InLayout {
            window,
            at,
            focused,
            selection,
            mode,
        } => FocusedRoute::Tiled {
            window,
            at,
            select: match (focused, selection) {
                (FocusNow::AlreadyFocused, SelectionAt::IsThisWindow | SelectionAt::Contains) => {
                    SelectMove::Keep
                }
                (FocusNow::NotFocused, _) | (_, SelectionAt::Elsewhere) => SelectMove::Move,
            },
            report: match (selection, mode) {
                (
                    SelectionAt::Contains | SelectionAt::Elsewhere,
                    Mode::Scrolling | Mode::Floating,
                ) => Report::Changed,
                _ => Report::Quiet,
            },
        },
    }
}

/// Whether a resized window is ordered out (its native departure's transition frames).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ordered {
    OrderedOut,
    Visible,
}

/// Whether a resize applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resized {
    /// An ordered-out window's frames never edit the saved split.
    IgnoredWhileHidden,
    Apply,
}

pub fn resized(ordered: Ordered) -> Resized {
    match ordered {
        Ordered::OrderedOut => Resized::IgnoredWhileHidden,
        Ordered::Visible => Resized::Apply,
    }
}

/// Whose window a focus record holds, beside what is leaving (a quitting app, a removed window).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusOwner {
    Leaving,
    Remaining,
    NoFocus,
}

/// Whether something leaving clears a focus record that holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusAfterLeaving {
    Clear,
    Keep,
}

pub fn focus_after_leaving(focused: FocusOwner) -> FocusAfterLeaving {
    match focused {
        FocusOwner::Leaving => FocusAfterLeaving::Clear,
        FocusOwner::Remaining | FocusOwner::NoFocus => FocusAfterLeaving::Keep,
    }
}

/// How much a window's removal takes, by the event's kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// The window is gone: its layout membership, floating mark and frames, workspace assignment
    /// and persisted identity.
    Full,
    /// Only its layout membership: its floating state stays (a floating window leaving a tree).
    KeepFloating,
}

/// Where a removed window's workspace is, as its layout membership's removal reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assignment<K, S> {
    Known {
        workspace: K,
        space: S,
    },
    /// The store has dropped the record (after a window's destruction, say).
    Unknown,
}

/// How a removed window leaves the layouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembershipRemoval<K, S> {
    /// Out of its workspace's tree (that workspace's last focus cleared if it was this window).
    FromItsTree { workspace: K, space: S },
    /// Its assignment unknown, every tree is scrubbed and rebalanced (each last focus cleared if
    /// it was this window): membership is only a projection.
    ScrubAll,
}

pub fn membership_removal<K, S>(assignment: Assignment<K, S>) -> MembershipRemoval<K, S> {
    match assignment {
        Assignment::Known { workspace, space } => {
            MembershipRemoval::FromItsTree { workspace, space }
        }
        Assignment::Unknown => MembershipRemoval::ScrubAll,
    }
}

/// Which Space an added window takes, as a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddedSpace {
    Reported,
    Home,
}

impl<S> Home<S> {
    pub fn map<T>(self, f: impl FnOnce(S) -> T) -> Home<T> {
        match self {
            Home::Known(s) => Home::Known(f(s)),
            Home::Unknown => Home::Unknown,
        }
    }
}

impl<W, L> Placement<W, L> {
    /// The placement as a word: what it is, not which window or layout.
    pub fn word(&self) -> Placement<(), ()> {
        match self {
            Placement::Unavailable => Placement::Unavailable,
            Placement::Floating(_) => Placement::Floating(()),
            Placement::NoLayout => Placement::NoLayout,
            Placement::NotInLayout => Placement::NotInLayout,
            Placement::InLayout { focused, selection, mode, .. } => Placement::InLayout {
                window: (),
                at: (),
                focused: *focused,
                selection: *selection,
                mode: *mode,
            },
        }
    }
}

/// Event routing's questions, as words (the wire form a Roc core answers): every payload left
/// behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventRouteQuestion {
    Added(Home<()>),
    Gate(Subject),
    Focused(Placement<(), ()>),
    Resized(Ordered),
    Leaving(FocusOwner),
    Mark(Mode),
    Settle(Outcome),
    /// The rule's request without its window and workspace, but with whether that workspace is
    /// shown.
    RuleFocus {
        focus: RuleFocus<Showing>,
        change: LayoutChange,
    },
    Membership(Assignment<(), ()>),
    Observed(SourceRelation),
    Reselect(Kept<(), ()>),
    Recording {
        landed: bool,
        source: crate::evictions::Source<()>,
    },
}

/// An event routing answer, as words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventRouteChoice {
    Added(AddedSpace),
    Gate(Gate),
    Focused(FocusedRoute<(), ()>),
    Resized(Resized),
    Leaving(FocusAfterLeaving),
    Mark(Mark),
    Settle(Settle),
    RuleFocus(RuleFocusRoute<(), ()>),
    Membership(MembershipRemoval<(), ()>),
    Observed(ObservedSource<()>),
    Reselect(Reselect<(), ()>),
    Recording(crate::evictions::Recorded),
}

/// The answer to `question`, from the functions above.
pub fn choose_event(question: EventRouteQuestion) -> EventRouteChoice {
    match question {
        EventRouteQuestion::Added(home) => EventRouteChoice::Added(added_space(
            AddedSpace::Reported,
            home.map(|()| AddedSpace::Home),
        )),
        EventRouteQuestion::Gate(subject) => EventRouteChoice::Gate(gate(subject)),
        EventRouteQuestion::Focused(placement) => EventRouteChoice::Focused(focused(placement)),
        EventRouteQuestion::Resized(ordered) => EventRouteChoice::Resized(resized(ordered)),
        EventRouteQuestion::Leaving(app) => EventRouteChoice::Leaving(focus_after_leaving(app)),
        EventRouteQuestion::Mark(target) => EventRouteChoice::Mark(observed_mark(target)),
        EventRouteQuestion::Settle(outcome) => EventRouteChoice::Settle(settle(outcome)),
        EventRouteQuestion::RuleFocus { focus, change } => {
            EventRouteChoice::RuleFocus(rule_focus(focus.map(|showing| ((), (), showing)), change))
        }
        EventRouteQuestion::Membership(assignment) => {
            EventRouteChoice::Membership(membership_removal(assignment))
        }
        EventRouteQuestion::Observed(relation) => {
            EventRouteChoice::Observed(relation_word(relation))
        }
        EventRouteQuestion::Reselect(kept) => EventRouteChoice::Reselect(reselect(kept)),
        EventRouteQuestion::Recording { landed, source } => {
            EventRouteChoice::Recording(recorded_word(landed, source))
        }
    }
}

macro_rules! event_word {
    ($kind:ident, $word:ty) => {
        type Choice = EventRouteChoice;
        type Question = EventRouteQuestion;

        fn choice(word: $word) -> EventRouteChoice { EventRouteChoice::$kind(word) }

        fn of(choice: EventRouteChoice) -> Option<$word> {
            match choice {
                EventRouteChoice::$kind(word) => Some(word),
                _ => None,
            }
        }
    };
}

/// An added window's Space: the reported one, or its workspace's (a word naming its workspace's
/// when the facts know none is one they cannot fill).
pub struct AddedAsk<S> {
    pub reported: S,
    pub home: Home<S>,
}

impl<S> crate::routing::RouteAsk for AddedAsk<S> {
    type Answer = S;
    type Word = AddedSpace;

    event_word!(Added, AddedSpace);

    fn question(&self) -> EventRouteQuestion {
        EventRouteQuestion::Added(match &self.home {
            Home::Known(_) => Home::Known(()),
            Home::Unknown => Home::Unknown,
        })
    }

    fn word(&self) -> AddedSpace {
        let home = match &self.home {
            Home::Known(_) => Home::Known(AddedSpace::Home),
            Home::Unknown => Home::Unknown,
        };
        added_space(AddedSpace::Reported, home)
    }

    fn answer(self) -> S { added_space(self.reported, self.home) }

    fn fill(self, word: AddedSpace) -> Result<S, Self> {
        match (word, self.home) {
            (AddedSpace::Reported, _) => Ok(self.reported),
            (AddedSpace::Home, Home::Known(space)) => Ok(space),
            (AddedSpace::Home, Home::Unknown) => Err(Self {
                reported: self.reported,
                home: Home::Unknown,
            }),
        }
    }
}

/// An ask whose facts hold no payload: its word is its answer.
macro_rules! plain_event {
    ($ask:ident, $fact:ty, $kind:ident, $answer:ty, $f:path) => {
        pub struct $ask(pub $fact);

        impl crate::routing::RouteAsk for $ask {
            type Answer = $answer;
            type Word = $answer;

            event_word!($kind, $answer);

            fn question(&self) -> EventRouteQuestion { EventRouteQuestion::$kind(self.0) }

            fn word(&self) -> $answer { $f(self.0) }

            fn answer(self) -> $answer { $f(self.0) }

            fn fill(self, word: $answer) -> Result<$answer, Self> { Ok(word) }
        }
    };
}

plain_event!(GateAsk, Subject, Gate, Gate, gate);
plain_event!(ResizedAsk, Ordered, Resized, Resized, resized);
plain_event!(
    LeavingAsk,
    FocusOwner,
    Leaving,
    FocusAfterLeaving,
    focus_after_leaving
);
plain_event!(MarkAsk, Mode, Mark, Mark, observed_mark);
plain_event!(SettleAsk, Outcome, Settle, Settle, settle);

/// An observation's rule focus: the window and its workspace are the request's own, moved into
/// the route.
pub struct RuleFocusAsk<W, K> {
    pub focus: RuleFocus<(W, K, Showing)>,
    pub change: LayoutChange,
}

impl<W, K> RuleFocusAsk<W, K> {
    fn showing(&self) -> RuleFocus<Showing> {
        match &self.focus {
            RuleFocus::Requested((_, _, showing)) => RuleFocus::Requested(*showing),
            RuleFocus::NoRequest => RuleFocus::NoRequest,
        }
    }
}

impl<W, K> crate::routing::RouteAsk for RuleFocusAsk<W, K> {
    type Answer = RuleFocusRoute<W, K>;
    type Word = RuleFocusRoute<(), ()>;

    event_word!(RuleFocus, RuleFocusRoute<(), ()>);

    fn question(&self) -> EventRouteQuestion {
        EventRouteQuestion::RuleFocus {
            focus: self.showing(),
            change: self.change,
        }
    }

    fn word(&self) -> RuleFocusRoute<(), ()> {
        rule_focus(self.showing().map(|showing| ((), (), showing)), self.change)
    }

    fn answer(self) -> RuleFocusRoute<W, K> { rule_focus(self.focus, self.change) }

    fn fill(self, word: RuleFocusRoute<(), ()>) -> Result<RuleFocusRoute<W, K>, Self> {
        let Self { focus, change } = self;
        match (word, focus) {
            (RuleFocusRoute::Changed, _) => Ok(RuleFocusRoute::Changed),
            (RuleFocusRoute::Quiet, _) => Ok(RuleFocusRoute::Quiet),
            (RuleFocusRoute::Defer((), ()), RuleFocus::Requested((w, k, _))) => {
                Ok(RuleFocusRoute::Defer(w, k))
            }
            (RuleFocusRoute::Commit(()), RuleFocus::Requested((w, _, _))) => {
                Ok(RuleFocusRoute::Commit(w))
            }
            (_, focus) => Err(Self { focus, change }),
        }
    }
}

/// A focus event: the window and the layout found are the facts' own, moved into the route.
pub struct FocusedAsk<W, L>(pub Placement<W, L>);

impl<W, L> crate::routing::RouteAsk for FocusedAsk<W, L> {
    type Answer = FocusedRoute<W, L>;
    type Word = FocusedRoute<(), ()>;

    event_word!(Focused, FocusedRoute<(), ()>);

    fn question(&self) -> EventRouteQuestion { EventRouteQuestion::Focused(self.0.word()) }

    fn word(&self) -> FocusedRoute<(), ()> { focused(self.0.word()) }

    fn answer(self) -> FocusedRoute<W, L> { focused(self.0) }

    fn fill(self, word: FocusedRoute<(), ()>) -> Result<FocusedRoute<W, L>, Self> {
        match (word, self.0) {
            (FocusedRoute::Unavailable, _) => Ok(FocusedRoute::Unavailable),
            (FocusedRoute::NoLayout, _) => Ok(FocusedRoute::NoLayout),
            (FocusedRoute::NotInLayout, _) => Ok(FocusedRoute::NotInLayout),
            (FocusedRoute::Floating(()), Placement::Floating(w)) => Ok(FocusedRoute::Floating(w)),
            (
                FocusedRoute::Tiled { select, report, .. },
                Placement::InLayout { window, at, .. },
            ) => Ok(FocusedRoute::Tiled { window, at, select, report }),
            (_, placement) => Err(Self(placement)),
        }
    }
}

/// How a removed window leaves the layouts: its workspace and Space are the facts' own.
pub struct MembershipAsk<K, S>(pub Assignment<K, S>);

impl<K, S> MembershipAsk<K, S> {
    fn unit(&self) -> Assignment<(), ()> {
        match &self.0 {
            Assignment::Known { .. } => Assignment::Known { workspace: (), space: () },
            Assignment::Unknown => Assignment::Unknown,
        }
    }
}

impl<K, S> crate::routing::RouteAsk for MembershipAsk<K, S> {
    type Answer = MembershipRemoval<K, S>;
    type Word = MembershipRemoval<(), ()>;

    event_word!(Membership, MembershipRemoval<(), ()>);

    fn question(&self) -> EventRouteQuestion { EventRouteQuestion::Membership(self.unit()) }

    fn word(&self) -> Self::Word { membership_removal(self.unit()) }

    fn answer(self) -> Self::Answer { membership_removal(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (MembershipRemoval::ScrubAll, _) => Ok(MembershipRemoval::ScrubAll),
            (MembershipRemoval::FromItsTree { .. }, Assignment::Known { workspace, space }) => {
                Ok(MembershipRemoval::FromItsTree { workspace, space })
            }
            (_, assignment) => Err(Self(assignment)),
        }
    }
}

/// Where an observed window comes from, as its relocation reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedSource<K> {
    /// A known workspace other than the target: a relocation is tried.
    Elsewhere(K),
    /// The target itself.
    Here,
    /// No known source (first discovery or a snapshot's recovery).
    Discovered,
}

pub fn observed_source<K: PartialEq>(source: Option<K>, target: &K) -> ObservedSource<K> {
    match source {
        None => ObservedSource::Discovered,
        Some(source) if &source == target => ObservedSource::Here,
        Some(source) => ObservedSource::Elsewhere(source),
    }
}

/// The selection an observed window's settling kept, as the layout reads it afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept<W, L> {
    Nothing,
    /// The layout still holds it.
    Held {
        window: W,
        layout: L,
    },
    /// It is gone from the layout.
    Gone,
}

/// Whether the kept selection is selected again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reselect<W, L> {
    Select { window: W, layout: L },
    Nothing,
}

pub fn reselect<W, L>(kept: Kept<W, L>) -> Reselect<W, L> {
    match kept {
        Kept::Held { window, layout } => Reselect::Select { window, layout },
        Kept::Nothing | Kept::Gone => Reselect::Nothing,
    }
}

/// An observed window's source as a word: how it relates to the target (the comparison the
/// facts' workspaces make, made before they are left behind).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceRelation {
    Discovered,
    Target,
    Other,
}

/// Where an observed window comes from: the workspaces are the facts' own.
pub struct ObservedSourceAsk<K> {
    pub source: Option<K>,
    pub target: K,
}

impl<K: PartialEq> ObservedSourceAsk<K> {
    fn relation(&self) -> SourceRelation {
        match &self.source {
            None => SourceRelation::Discovered,
            Some(source) if source == &self.target => SourceRelation::Target,
            Some(_) => SourceRelation::Other,
        }
    }
}

impl<K: PartialEq> crate::routing::RouteAsk for ObservedSourceAsk<K> {
    type Answer = ObservedSource<K>;
    type Word = ObservedSource<()>;

    event_word!(Observed, ObservedSource<()>);

    fn question(&self) -> EventRouteQuestion { EventRouteQuestion::Observed(self.relation()) }

    fn word(&self) -> Self::Word { relation_word(self.relation()) }

    fn answer(self) -> Self::Answer { observed_source(self.source, &self.target) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.source) {
            (ObservedSource::Discovered, _) => Ok(ObservedSource::Discovered),
            (ObservedSource::Here, _) => Ok(ObservedSource::Here),
            (ObservedSource::Elsewhere(()), Some(source)) => Ok(ObservedSource::Elsewhere(source)),
            (_, source) => Err(Self { source, target: self.target }),
        }
    }
}

/// [`observed_source`] on a relation word (its workspaces compared before they were left behind).
pub fn relation_word(relation: SourceRelation) -> ObservedSource<()> {
    match relation {
        SourceRelation::Discovered => ObservedSource::Discovered,
        SourceRelation::Target => ObservedSource::Here,
        SourceRelation::Other => ObservedSource::Elsewhere(()),
    }
}

impl<W, L> Kept<W, L> {
    fn word(&self) -> Kept<(), ()> {
        match self {
            Kept::Nothing => Kept::Nothing,
            Kept::Held { .. } => Kept::Held { window: (), layout: () },
            Kept::Gone => Kept::Gone,
        }
    }
}

/// Whether the kept selection is selected again: the window and layout are the facts' own.
pub struct ReselectAsk<W, L>(pub Kept<W, L>);

impl<W, L> crate::routing::RouteAsk for ReselectAsk<W, L> {
    type Answer = Reselect<W, L>;
    type Word = Reselect<(), ()>;

    event_word!(Reselect, Reselect<(), ()>);

    fn question(&self) -> EventRouteQuestion { EventRouteQuestion::Reselect(self.0.word()) }

    fn word(&self) -> Self::Word { reselect(self.0.word()) }

    fn answer(self) -> Self::Answer { reselect(self.0) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        match (word, self.0) {
            (Reselect::Nothing, _) => Ok(Reselect::Nothing),
            (Reselect::Select { .. }, Kept::Held { window, layout }) => {
                Ok(Reselect::Select { window, layout })
            }
            (_, kept) => Err(Self(kept)),
        }
    }
}

/// [`crate::evictions::recording`] on words: whether the window landed, and its source.
pub fn recorded_word(
    landed: bool,
    source: crate::evictions::Source<()>,
) -> crate::evictions::Recorded {
    use crate::evictions::{Landed, recording};
    recording(
        landed.then_some(Landed {
            workspace: (),
            display: None::<()>,
        }),
        source,
    )
    .word()
}

/// Whether a display departure's move of a window is recorded: the displays, position and
/// landing are the facts' own.
pub struct RecordingAsk<D, Ws> {
    pub landed: Option<crate::evictions::Landed<Ws, D>>,
    pub source: crate::evictions::Source<D>,
}

impl<D, Ws> crate::routing::RouteAsk for RecordingAsk<D, Ws> {
    type Answer = crate::evictions::Recording<D, Ws>;
    type Word = crate::evictions::Recorded;

    event_word!(Recording, crate::evictions::Recorded);

    fn question(&self) -> EventRouteQuestion {
        EventRouteQuestion::Recording {
            landed: self.landed.is_some(),
            source: self.source.word(),
        }
    }

    fn word(&self) -> Self::Word { recorded_word(self.landed.is_some(), self.source.word()) }

    fn answer(self) -> Self::Answer { crate::evictions::recording(self.landed, self.source) }

    fn fill(self, word: Self::Word) -> Result<Self::Answer, Self> {
        use crate::evictions::{Recorded, Recording, Source};
        match (word, self.landed, self.source) {
            (Recorded::Refused(why), ..) => Ok(Recording::Refused(why)),
            (Recorded::Record, Some(landed), Source::Listed { ordinal, display: Some(from) }) => {
                Ok(Recording::Record { from, ordinal, landed })
            }
            (_, landed, source) => Err(Self { landed, source }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_added_window_takes_its_workspaces_space_when_known() {
        assert_eq!(added_space(1u8, Home::Known(2)), 2);
        assert_eq!(added_space(1u8, Home::Unknown), 1);
    }

    #[test]
    fn an_event_about_a_claimed_window_is_ignored() {
        assert_eq!(gate(Subject::Window(ClaimState::Held)), Gate::ClaimHeld);
        assert_eq!(gate(Subject::Window(ClaimState::Free)), Gate::Handle);
        assert_eq!(gate(Subject::Other), Gate::Handle);
    }

    #[test]
    fn a_floating_mode_target_clears_the_floating_mark() {
        assert_eq!(observed_mark(Mode::Floating), Mark::ClearFloating);
        assert_eq!(observed_mark(Mode::Bsp), Mark::Keep);
    }

    #[test]
    fn an_observed_window_settles_by_where_it_came_from_and_whether_it_floats() {
        let stayed = |source, floats, focus| settle(Outcome::Stayed { source, floats, focus });
        assert_eq!(settle(Outcome::Relocated), Settle::Relocated);
        assert_eq!(
            stayed(Source::Known, Floats::Floats, RuleFocus::NoRequest),
            Settle::Stayed {
                scrub: Scrub::FromTarget,
                preserve: Preserve::LetGo
            }
        );
        assert_eq!(
            stayed(Source::Known, Floats::Tiles, RuleFocus::NoRequest),
            Settle::Stayed {
                scrub: Scrub::Untouched,
                preserve: Preserve::KeepSelection
            }
        );
        assert_eq!(
            stayed(Source::Discovered, Floats::Tiles, RuleFocus::Requested(())),
            Settle::Stayed {
                scrub: Scrub::AllButTarget,
                preserve: Preserve::LetGo
            }
        );
        assert_eq!(
            stayed(Source::Discovered, Floats::Floats, RuleFocus::NoRequest),
            Settle::Stayed {
                scrub: Scrub::All,
                preserve: Preserve::LetGo
            }
        );
    }

    #[test]
    fn a_rule_focus_commits_on_a_shown_workspace_and_defers_otherwise() {
        use LayoutChange::{Changed, Unchanged};
        let asked = |showing| RuleFocus::Requested((7u32, 3u8, showing));
        assert_eq!(
            rule_focus(asked(Showing::Another), Unchanged),
            RuleFocusRoute::Defer(7, 3)
        );
        assert_eq!(
            rule_focus(asked(Showing::RequestedWorkspace), Changed),
            RuleFocusRoute::Commit(7)
        );
        assert_eq!(
            rule_focus::<u32, u8>(RuleFocus::NoRequest, Changed),
            RuleFocusRoute::Changed
        );
        assert_eq!(
            rule_focus::<u32, u8>(RuleFocus::NoRequest, Unchanged),
            RuleFocusRoute::Quiet
        );
    }

    #[test]
    fn a_focus_event_moves_the_selection_unless_it_holds_the_focus_already() {
        use FocusNow::{AlreadyFocused, NotFocused};
        use SelectionAt::*;
        let tiled = |now, selection, mode| {
            focused(Placement::InLayout {
                window: 7u32,
                at: 'L',
                focused: now,
                selection,
                mode,
            })
        };
        assert_eq!(tiled(AlreadyFocused, Contains, Mode::Bsp), FocusedRoute::Tiled {
            window: 7,
            at: 'L',
            select: SelectMove::Keep,
            report: Report::Quiet
        });
        assert_eq!(
            tiled(NotFocused, Elsewhere, Mode::Scrolling),
            FocusedRoute::Tiled {
                window: 7,
                at: 'L',
                select: SelectMove::Move,
                report: Report::Changed
            }
        );
        assert_eq!(
            tiled(AlreadyFocused, Elsewhere, Mode::Floating),
            FocusedRoute::Tiled {
                window: 7,
                at: 'L',
                select: SelectMove::Move,
                report: Report::Changed
            }
        );
        assert_eq!(
            tiled(NotFocused, IsThisWindow, Mode::Scrolling),
            FocusedRoute::Tiled {
                window: 7,
                at: 'L',
                select: SelectMove::Move,
                report: Report::Quiet
            }
        );
        assert_eq!(
            focused(Placement::<u32, char>::Unavailable),
            FocusedRoute::Unavailable
        );
        assert_eq!(
            focused(Placement::<u32, char>::Floating(7)),
            FocusedRoute::Floating(7)
        );
        assert_eq!(focused(Placement::<u32, char>::NoLayout), FocusedRoute::NoLayout);
        assert_eq!(
            focused(Placement::<u32, char>::NotInLayout),
            FocusedRoute::NotInLayout
        );
    }

    #[test]
    fn a_resize_applies_unless_the_window_is_ordered_out_and_a_quit_clears_its_apps_focus() {
        assert_eq!(resized(Ordered::OrderedOut), Resized::IgnoredWhileHidden);
        assert_eq!(resized(Ordered::Visible), Resized::Apply);
        assert_eq!(
            focus_after_leaving(FocusOwner::Leaving),
            FocusAfterLeaving::Clear
        );
        assert_eq!(
            focus_after_leaving(FocusOwner::Remaining),
            FocusAfterLeaving::Keep
        );
        assert_eq!(focus_after_leaving(FocusOwner::NoFocus), FocusAfterLeaving::Keep);
    }
}

#[cfg(test)]
mod removal_tests {
    use super::*;

    #[test]
    fn a_removal_with_no_known_workspace_scrubs_every_tree() {
        assert_eq!(
            membership_removal(Assignment::Known { workspace: 1u8, space: 'S' }),
            MembershipRemoval::FromItsTree { workspace: 1, space: 'S' }
        );
        assert_eq!(
            membership_removal(Assignment::<u8, char>::Unknown),
            MembershipRemoval::ScrubAll
        );
    }
}

#[cfg(test)]
mod observed_tests {
    use super::*;

    #[test]
    fn an_observed_window_relocates_only_from_elsewhere_and_reselects_only_what_is_held() {
        assert_eq!(observed_source(Some(2u8), &1), ObservedSource::Elsewhere(2));
        assert_eq!(observed_source(Some(1u8), &1), ObservedSource::Here);
        assert_eq!(observed_source(None, &1u8), ObservedSource::Discovered);
        assert_eq!(
            reselect(Kept::Held { window: 'w', layout: 'L' }),
            Reselect::Select { window: 'w', layout: 'L' }
        );
        assert_eq!(reselect(Kept::<char, char>::Gone), Reselect::Nothing);
        assert_eq!(reselect(Kept::<char, char>::Nothing), Reselect::Nothing);
    }
}
