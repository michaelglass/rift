//! Decisions about virtual workspaces (which one a command reaches, where stepping goes), as
//! pure functions of the catalog the platform keeps. Generic over the platform's workspace id
//! `K` and Space `S`.

use crate::lifecycle::WorkspaceMode;

/// Where a workspace command is given: the Space it acts from, and the Spaces visible now (none
/// known: only the acting Space).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context<'a, S> {
    pub space: S,
    pub visible: &'a [S],
}

/// Whether a workspace on `on` is reachable from `context`: per display, only the acting
/// Space's; globally, any visible Space's (the acting Space's when none is known).
pub fn eligible<S: Copy + PartialEq>(mode: WorkspaceMode, context: Context<'_, S>, on: S) -> bool {
    match mode {
        WorkspaceMode::PerDisplay => on == context.space,
        WorkspaceMode::Global => {
            context.visible.contains(&on) || (context.visible.is_empty() && on == context.space)
        }
    }
}

/// Which way stepping goes through the catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Next,
    Previous,
}

/// Whether stepping passes over workspaces with no windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipEmpty {
    Skip,
    Keep,
}

/// Whether stepping past the end comes back round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapping {
    Wrap,
    Stop,
}

/// The workspace a step from `current` reaches, through `catalog` (each workspace with its
/// Space, in catalog order): the next eligible one that way (non-empty if skipping), else, when
/// wrapping, the first from the other end (`current` itself if it is the only candidate).
/// Nothing if `current` is not an eligible catalog workspace.
pub fn step<K: Copy + PartialEq, S: Copy + PartialEq>(
    mode: WorkspaceMode,
    catalog: &[(K, S)],
    context: Context<'_, S>,
    current: K,
    way: Step,
    skip_empty: SkipEmpty,
    wrapping: Wrapping,
    has_windows: impl Fn(K) -> bool,
) -> Option<K> {
    let reachable = |&(_, on): &(K, S)| eligible(mode, context, on);
    if !catalog.iter().any(|entry| entry.0 == current && reachable(entry)) {
        return None;
    }
    let counts = |id| match skip_empty {
        SkipEmpty::Keep => true,
        SkipEmpty::Skip => has_windows(id),
    };
    let ordered: Box<dyn Iterator<Item = &(K, S)>> = match way {
        Step::Next => Box::new(catalog.iter()),
        Step::Previous => Box::new(catalog.iter().rev()),
    };
    let mut crossed = false;
    let mut wrapped = None;
    for &(id, _) in ordered.filter(|entry| reachable(entry)) {
        if id == current {
            crossed = true;
            if wrapped.is_none() && counts(id) {
                wrapped = Some(id);
            }
        } else if counts(id) {
            if crossed {
                return Some(id);
            }
            wrapped.get_or_insert(id);
        }
    }
    match wrapping {
        Wrapping::Wrap => wrapped,
        Wrapping::Stop => None,
    }
}

/// How a command names a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selector<N> {
    /// Its place in the scope.
    Index(usize),
    Name(N),
}

/// The workspace `selector` names in `scope` (the workspaces in the acting Space's namespace,
/// with their Space and name, in catalog order), if it is reachable from `context`.
pub fn resolve<K: Copy, S: Copy + PartialEq, N: PartialEq>(
    mode: WorkspaceMode,
    scope: &[(K, S, N)],
    context: Context<'_, S>,
    selector: &Selector<N>,
) -> Option<(K, S)> {
    let (id, on, _) = match selector {
        Selector::Index(index) => scope.get(*index)?,
        Selector::Name(name) => scope.iter().find(|(_, _, candidate)| candidate == name)?,
    };
    eligible(mode, context, *on).then_some((*id, *on))
}

/// The workspace navigation history points at, as a target: `last` (the acting Space's
/// previous workspace) on the Space it is on now, if that is reachable.
pub fn previous<K: Copy, S: Copy + PartialEq>(
    mode: WorkspaceMode,
    context: Context<'_, S>,
    last: Option<K>,
    space_of: impl FnOnce(K) -> Option<S>,
) -> Option<(K, S)> {
    let id = last?;
    let on = space_of(id)?;
    eligible(mode, context, on).then_some((id, on))
}

/// What switching to a workspace does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// It is shown on the acting Space already, and back-and-forth is off.
    Stay,
    /// It is shown on the acting Space already: back-and-forth goes to the previous one.
    Back,
    /// It goes to the workspace.
    Navigate,
}

/// What switching to `target` from a Space showing `shown_here` does.
pub fn switch<K: PartialEq>(shown_here: Option<K>, target: K, back_and_forth: bool) -> Switch {
    match (shown_here == Some(target), back_and_forth) {
        (false, _) => Switch::Navigate,
        (true, true) => Switch::Back,
        (true, false) => Switch::Stay,
    }
}

/// How a workspace navigated to arrives, once the catalog shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival<S> {
    /// It was shown on its own Space already, asked from another: that Space takes focus, and
    /// nothing is shown anew.
    Focus(S),
    /// It is shown anew on its Space (laid out, its windows raised).
    Activate,
}

/// How `target`, on `its_space` (which showed `shown_there` before), arrives when asked from
/// `asked_from`.
pub fn arrival<K: PartialEq, S: Copy + PartialEq>(
    shown_there: Option<K>,
    target: K,
    asked_from: S,
    its_space: S,
) -> Arrival<S> {
    if shown_there == Some(target) && asked_from != its_space {
        Arrival::Focus(its_space)
    } else {
        Arrival::Activate
    }
}

/// Why a workspace moves to another Space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferReason {
    /// A command moved it.
    Explicit,
    /// Its home display arrived.
    DisplayArrival,
    /// Its display departed.
    DisplayDeparture,
    /// A restored layout put it back.
    Restoration,
}

/// What a transfer does to the Space it leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceAfter {
    /// An explicit move: the source is laid out again at its size and its display is re-homed.
    Relaid,
    /// A display change or a restoration: the source is left as the display machinery leaves it.
    Untouched,
}

/// What a transfer for `reason` does to its source Space.
pub fn source_after(reason: TransferReason) -> SourceAfter {
    match reason {
        TransferReason::Explicit => SourceAfter::Relaid,
        TransferReason::DisplayArrival
        | TransferReason::DisplayDeparture
        | TransferReason::Restoration => SourceAfter::Untouched,
    }
}

/// Whether a transfer's windows changed Space (reported as transferred) or stayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moved {
    Across,
    InPlace,
}

/// Whether a transfer from `source` to `target` moves its windows across Spaces.
pub fn moved<S: PartialEq>(source: S, target: S) -> Moved {
    if source == target {
        Moved::InPlace
    } else {
        Moved::Across
    }
}

/// The layout engine's switching choices, as a question (the wire form a Roc core answers):
/// workspaces `K` and Spaces `S`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchQuestion<K, S> {
    Switch(SwitchAsk<K>),
    Arrival(ArrivalAsk<K, S>),
    Source(TransferReason),
    Moved(MovedAsk<S>),
}

/// A switching choice's answer, in its wire form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchChoice<S> {
    Switch(Switch),
    Arrival(Arrival<S>),
    Source(SourceAfter),
    Moved(Moved),
}

/// The answer to `question`, from the functions above (the wire form's).
pub fn choose_switching<K: Copy + PartialEq, S: Copy + PartialEq + std::fmt::Debug>(
    question: SwitchQuestion<K, S>,
) -> SwitchChoice<S> {
    match question {
        SwitchQuestion::Switch(ask) => SwitchChoice::Switch(WorkspaceAsk::<K, S>::answer(&ask)),
        SwitchQuestion::Arrival(ask) => SwitchChoice::Arrival(ask.answer()),
        SwitchQuestion::Source(reason) => {
            SwitchChoice::Source(WorkspaceAsk::<K, S>::answer(&reason))
        }
        SwitchQuestion::Moved(ask) => SwitchChoice::Moved(WorkspaceAsk::<K, S>::answer(&ask)),
    }
}

impl<K: Copy, S: Copy> SwitchQuestion<K, S> {
    /// The question with its workspaces and Spaces renamed (a twin's words).
    pub fn map<K2, S2>(self, k: impl Fn(K) -> K2, s: impl Fn(S) -> S2) -> SwitchQuestion<K2, S2> {
        match self {
            SwitchQuestion::Switch(a) => SwitchQuestion::Switch(SwitchAsk {
                shown_here: a.shown_here.map(&k),
                target: k(a.target),
                back_and_forth: a.back_and_forth,
            }),
            SwitchQuestion::Arrival(a) => SwitchQuestion::Arrival(ArrivalAsk {
                shown_there: a.shown_there.map(&k),
                target: k(a.target),
                asked_from: s(a.asked_from),
                its_space: s(a.its_space),
            }),
            SwitchQuestion::Source(reason) => SwitchQuestion::Source(reason),
            SwitchQuestion::Moved(a) => SwitchQuestion::Moved(MovedAsk {
                source: s(a.source),
                target: s(a.target),
            }),
        }
    }
}

impl<S: Copy> SwitchChoice<S> {
    /// The answer with its Spaces renamed; none where a word names nothing.
    pub fn map<S2>(self, s: impl Fn(S) -> Option<S2>) -> Option<SwitchChoice<S2>> {
        Some(match self {
            SwitchChoice::Switch(switch) => SwitchChoice::Switch(switch),
            SwitchChoice::Arrival(Arrival::Focus(space)) => {
                SwitchChoice::Arrival(Arrival::Focus(s(space)?))
            }
            SwitchChoice::Arrival(Arrival::Activate) => SwitchChoice::Arrival(Arrival::Activate),
            SwitchChoice::Source(source) => SwitchChoice::Source(source),
            SwitchChoice::Moved(moved) => SwitchChoice::Moved(moved),
        })
    }
}

/// One kind of switching question with its own answer: callers see `Answer`, never a
/// [`SwitchChoice`]; `of` is where a choice of another kind is caught (none: a twin's bug).
pub trait WorkspaceAsk<K, S> {
    type Answer: Copy + PartialEq + std::fmt::Debug;
    /// The Rust core's answer.
    fn answer(&self) -> Self::Answer;
    /// The question in its wire form.
    fn question(self) -> SwitchQuestion<K, S>;
    /// An answer in its wire form.
    fn choice(answer: Self::Answer) -> SwitchChoice<S>;
    /// A wire answer as this kind's answer; none for a choice of another kind.
    fn of(choice: SwitchChoice<S>) -> Option<Self::Answer>;
}

/// [`switch`]'s facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchAsk<K> {
    pub shown_here: Option<K>,
    pub target: K,
    pub back_and_forth: bool,
}

/// [`arrival`]'s facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrivalAsk<K, S> {
    pub shown_there: Option<K>,
    pub target: K,
    pub asked_from: S,
    pub its_space: S,
}

/// [`moved`]'s facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovedAsk<S> {
    pub source: S,
    pub target: S,
}

impl<K: Copy + PartialEq, S> WorkspaceAsk<K, S> for SwitchAsk<K> {
    type Answer = Switch;

    fn answer(&self) -> Switch { switch(self.shown_here, self.target, self.back_and_forth) }

    fn question(self) -> SwitchQuestion<K, S> { SwitchQuestion::Switch(self) }

    fn choice(answer: Switch) -> SwitchChoice<S> { SwitchChoice::Switch(answer) }

    fn of(choice: SwitchChoice<S>) -> Option<Switch> {
        match choice {
            SwitchChoice::Switch(switch) => Some(switch),
            SwitchChoice::Arrival(_) | SwitchChoice::Source(_) | SwitchChoice::Moved(_) => None,
        }
    }
}

impl<K: Copy + PartialEq, S: Copy + PartialEq + std::fmt::Debug> WorkspaceAsk<K, S>
    for ArrivalAsk<K, S>
{
    type Answer = Arrival<S>;

    fn answer(&self) -> Arrival<S> {
        arrival(self.shown_there, self.target, self.asked_from, self.its_space)
    }

    fn question(self) -> SwitchQuestion<K, S> { SwitchQuestion::Arrival(self) }

    fn choice(answer: Arrival<S>) -> SwitchChoice<S> { SwitchChoice::Arrival(answer) }

    fn of(choice: SwitchChoice<S>) -> Option<Arrival<S>> {
        match choice {
            SwitchChoice::Arrival(arrival) => Some(arrival),
            SwitchChoice::Switch(_) | SwitchChoice::Source(_) | SwitchChoice::Moved(_) => None,
        }
    }
}

impl<K, S> WorkspaceAsk<K, S> for TransferReason {
    type Answer = SourceAfter;

    fn answer(&self) -> SourceAfter { source_after(*self) }

    fn question(self) -> SwitchQuestion<K, S> { SwitchQuestion::Source(self) }

    fn choice(answer: SourceAfter) -> SwitchChoice<S> { SwitchChoice::Source(answer) }

    fn of(choice: SwitchChoice<S>) -> Option<SourceAfter> {
        match choice {
            SwitchChoice::Source(source) => Some(source),
            SwitchChoice::Switch(_) | SwitchChoice::Arrival(_) | SwitchChoice::Moved(_) => None,
        }
    }
}

impl<K, S: PartialEq + Copy> WorkspaceAsk<K, S> for MovedAsk<S> {
    type Answer = Moved;

    fn answer(&self) -> Moved { moved(self.source, self.target) }

    fn question(self) -> SwitchQuestion<K, S> { SwitchQuestion::Moved(self) }

    fn choice(answer: Moved) -> SwitchChoice<S> { SwitchChoice::Moved(answer) }

    fn of(choice: SwitchChoice<S>) -> Option<Moved> {
        match choice {
            SwitchChoice::Moved(moved) => Some(moved),
            SwitchChoice::Switch(_) | SwitchChoice::Arrival(_) | SwitchChoice::Source(_) => None,
        }
    }
}

/// Whether window discovery emits a window it found on a Space: unless the window is assigned
/// to a workspace and the Space's active workspace (asked only then) is another one. A window
/// with no assignment, or a Space with no active workspace, is emitted.
pub fn emits_window<K: PartialEq>(assigned: Option<K>, active: impl FnOnce() -> Option<K>) -> bool {
    match assigned {
        None => true,
        Some(assigned) => active().is_none_or(|active| active == assigned),
    }
}

/// What a native Space shows (the platform's `SpaceActivation`, in the core's terms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activation<K> {
    Showing {
        current: K,
        previous: Option<K>,
        remembered: Option<K>,
    },
    Vacant {
        remembered: Option<K>,
    },
}

/// Who places a window, when somebody does: a workspace, or an external owner holding where
/// the window returns to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ownership<K, O> {
    Assigned(K),
    Claimed {
        owner: O,
        destination: Destination<K>,
    },
    /// Under the user's hand and placed by no workspace (a workspace transfer would have
    /// carried it off); the drop places it.
    Held,
}

/// Where a claimed window returns to when its claim ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination<K> {
    Returns(K),
    Nowhere,
}

/// A window's ownership, or that nobody places it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owned<K, O> {
    Unowned,
    Owner(Ownership<K, O>),
}

/// Who takes a removed workspace's windows and claims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Successor<K> {
    /// This workspace: its windows are assigned to it, its claims return to it.
    Into(K),
    /// Nobody: its windows are unowned, its claims return nowhere.
    Unassign,
}

/// A change to the workspaces, as the platform makes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacesEvent<W, K, S, O> {
    /// A workspace was created on a Space, at the end of the catalog.
    Created { workspace: K, space: S },
    /// A workspace was removed; its windows and claims go to the successor, and no Space's
    /// history or memory names it any more.
    Removed {
        workspace: K,
        successor: Successor<K>,
    },
    /// A workspace moved to another Space.
    Moved { workspace: K, space: S },
    /// What a Space shows now.
    Activated { space: S, activation: Activation<K> },
    /// A Space has no activation any more.
    Cleared(S),
    /// Who places a window now.
    Owned { window: W, owned: Owned<K, O> },
}

/// Why the workspaces refused an event: each would leave something naming a workspace the
/// catalog lacks, or a workspace twice. A refusal changes nothing; it is a bug in the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused<K, S> {
    /// The workspace is in the catalog already.
    Exists(K),
    /// The event names a workspace the catalog lacks.
    Unknown(K),
    /// The workspace would succeed itself.
    OwnSuccessor(K),
    /// A Space still shows the workspace: clear or change what it shows first.
    Shown { workspace: K, space: S },
}

/// The workspaces as the core keeps them: the catalog (each workspace once, with its Space, in
/// catalog order), what each Space shows, and who places each window. Every workspace an
/// activation or an ownership names is in the catalog: the step refuses anything else, and a
/// removal hands its windows and claims on in the same step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspaces<W, K, S, O> {
    catalog: Vec<(K, S)>,
    activations: Vec<(S, Activation<K>)>,
    owners: std::collections::BTreeMap<W, Ownership<K, O>>,
    /// The windows assigned to each workspace, derived from `owners` by the step.
    assigned: std::collections::BTreeMap<K, std::collections::BTreeSet<W>>,
}

impl<W, K, S, O> Default for Workspaces<W, K, S, O> {
    fn default() -> Self {
        Workspaces {
            catalog: Vec::new(),
            activations: Vec::new(),
            owners: std::collections::BTreeMap::new(),
            assigned: std::collections::BTreeMap::new(),
        }
    }
}

impl<W: Copy + Ord, K: Copy + Ord, S: Copy + PartialEq, O: Copy> Workspaces<W, K, S, O> {
    pub fn step(&mut self, event: WorkspacesEvent<W, K, S, O>) -> Result<(), Refused<K, S>> {
        self.admit(event)?;
        self.apply(event);
        Ok(())
    }

    fn known(&self, workspace: K) -> Result<(), Refused<K, S>> {
        match self.catalog.iter().any(|(id, _)| *id == workspace) {
            true => Ok(()),
            false => Err(Refused::Unknown(workspace)),
        }
    }

    fn admit(&self, event: WorkspacesEvent<W, K, S, O>) -> Result<(), Refused<K, S>> {
        match event {
            WorkspacesEvent::Created { workspace, .. } => match self.known(workspace) {
                Ok(()) => Err(Refused::Exists(workspace)),
                Err(_) => Ok(()),
            },
            WorkspacesEvent::Removed { workspace, successor } => {
                self.known(workspace)?;
                if let Successor::Into(heir) = successor {
                    if heir == workspace {
                        return Err(Refused::OwnSuccessor(workspace));
                    }
                    self.known(heir)?;
                }
                match self.activations.iter().find(|(_, activation)| {
                    matches!(activation, Activation::Showing { current, .. } if *current == workspace)
                }) {
                    Some((space, _)) => Err(Refused::Shown { workspace, space: *space }),
                    None => Ok(()),
                }
            }
            WorkspacesEvent::Moved { workspace, .. } => self.known(workspace),
            WorkspacesEvent::Activated { activation, .. } => {
                let (current, previous, remembered) = match activation {
                    Activation::Showing { current, previous, remembered } => {
                        (Some(current), previous, remembered)
                    }
                    Activation::Vacant { remembered } => (None, None, remembered),
                };
                [current, previous, remembered]
                    .into_iter()
                    .flatten()
                    .try_for_each(|workspace| self.known(workspace))
            }
            WorkspacesEvent::Cleared(_) => Ok(()),
            WorkspacesEvent::Owned { owned, .. } => match owned {
                Owned::Unowned
                | Owned::Owner(
                    Ownership::Claimed {
                        destination: Destination::Nowhere,
                        ..
                    }
                    | Ownership::Held,
                ) => Ok(()),
                Owned::Owner(Ownership::Assigned(workspace))
                | Owned::Owner(Ownership::Claimed {
                    destination: Destination::Returns(workspace),
                    ..
                }) => self.known(workspace),
            },
        }
    }

    fn apply(&mut self, event: WorkspacesEvent<W, K, S, O>) {
        match event {
            WorkspacesEvent::Created { workspace, space } => self.catalog.push((workspace, space)),
            WorkspacesEvent::Removed { workspace, successor } => {
                self.catalog.retain(|(id, _)| *id != workspace);
                let heir = match successor {
                    Successor::Into(heir) => Some(heir),
                    Successor::Unassign => None,
                };
                let windows: Vec<W> = self.owners.keys().copied().collect();
                for window in windows {
                    let handed = match self.owners[&window] {
                        Ownership::Assigned(id) if id == workspace => {
                            Some(heir.map(Ownership::Assigned))
                        }
                        Ownership::Claimed {
                            owner,
                            destination: Destination::Returns(id),
                        } if id == workspace => Some(Some(Ownership::Claimed {
                            owner,
                            destination: heir.map_or(Destination::Nowhere, Destination::Returns),
                        })),
                        Ownership::Assigned(_) | Ownership::Claimed { .. } | Ownership::Held => {
                            None
                        }
                    };
                    if let Some(ownership) = handed {
                        self.own(window, ownership);
                    }
                }
                for (_, activation) in &mut self.activations {
                    let forget = |id: Option<K>| id.filter(|id| *id != workspace);
                    *activation = match *activation {
                        Activation::Showing { current, previous, remembered } => {
                            Activation::Showing {
                                current,
                                previous: forget(previous),
                                remembered: forget(remembered),
                            }
                        }
                        Activation::Vacant { remembered } => {
                            Activation::Vacant { remembered: forget(remembered) }
                        }
                    };
                }
            }
            WorkspacesEvent::Moved { workspace, space } => {
                if let Some(entry) = self.catalog.iter_mut().find(|(id, _)| *id == workspace) {
                    entry.1 = space;
                }
            }
            WorkspacesEvent::Activated { space, activation } => {
                match self.activations.iter_mut().find(|(on, _)| *on == space) {
                    Some(entry) => entry.1 = activation,
                    None => self.activations.push((space, activation)),
                }
            }
            WorkspacesEvent::Cleared(space) => self.activations.retain(|(on, _)| *on != space),
            WorkspacesEvent::Owned { window, owned } => self.own(window, match owned {
                Owned::Unowned => None,
                Owned::Owner(ownership) => Some(ownership),
            }),
        }
    }

    /// Gives a window its ownership (`None`: nobody's), keeping the derived index.
    fn own(&mut self, window: W, ownership: Option<Ownership<K, O>>) {
        if let Some(Ownership::Assigned(old)) = self.owners.get(&window).copied()
            && let Some(windows) = self.assigned.get_mut(&old)
        {
            windows.remove(&window);
            if windows.is_empty() {
                self.assigned.remove(&old);
            }
        }
        match ownership {
            None => {
                self.owners.remove(&window);
            }
            Some(ownership) => {
                self.owners.insert(window, ownership);
                if let Ownership::Assigned(workspace) = ownership {
                    self.assigned.entry(workspace).or_default().insert(window);
                }
            }
        }
    }

    /// Each workspace with its Space, in catalog order.
    pub fn catalog(&self) -> &[(K, S)] { &self.catalog }

    pub fn activation(&self, space: S) -> Option<Activation<K>> {
        self.activations
            .iter()
            .find(|(on, _)| *on == space)
            .map(|(_, activation)| *activation)
    }

    /// Every Space with an activation, in the order they first got one.
    pub fn activations(&self) -> &[(S, Activation<K>)] { &self.activations }

    pub fn owned(&self, window: W) -> Owned<K, O> {
        match self.owners.get(&window) {
            Some(ownership) => Owned::Owner(*ownership),
            None => Owned::Unowned,
        }
    }

    /// Every owned window and its ownership, in window order.
    pub fn owners(&self) -> impl Iterator<Item = (W, Ownership<K, O>)> + '_ {
        self.owners.iter().map(|(window, ownership)| (*window, *ownership))
    }

    /// The windows assigned to a workspace (not claimed ones), in window order.
    pub fn windows_on(&self, workspace: K) -> impl Iterator<Item = W> + '_ {
        self.assigned.get(&workspace).into_iter().flatten().copied()
    }

    /// Workspaces holding exactly `catalog`, `activations` and `owners` (another core's view, in
    /// its orders), built by stepping, so the step's refusals hold them: the first event refused
    /// is the answer.
    pub fn from_view(
        catalog: impl IntoIterator<Item = (K, S)>,
        activations: impl IntoIterator<Item = (S, Activation<K>)>,
        owners: impl IntoIterator<Item = (W, Ownership<K, O>)>,
    ) -> Result<Self, Refused<K, S>> {
        let mut workspaces = Workspaces::default();
        let created = catalog
            .into_iter()
            .map(|(workspace, space)| WorkspacesEvent::Created { workspace, space });
        let activated = activations
            .into_iter()
            .map(|(space, activation)| WorkspacesEvent::Activated { space, activation });
        let owned = owners.into_iter().map(|(window, ownership)| WorkspacesEvent::Owned {
            window,
            owned: Owned::Owner(ownership),
        });
        for event in created.chain(activated).chain(owned) {
            workspaces.step(event)?;
        }
        Ok(workspaces)
    }

    /// The Space `workspace` is on.
    pub fn space_of(&self, workspace: K) -> Option<S> {
        self.catalog
            .iter()
            .find(|(listed, _)| *listed == workspace)
            .map(|(_, space)| *space)
    }

    /// Whether `workspace` is on `space`.
    pub fn is_on(&self, workspace: K, space: S) -> bool { self.space_of(workspace) == Some(space) }

    /// The workspace `window` is assigned to, when that workspace is on `space`.
    pub fn assigned_on(&self, window: W, space: S) -> Option<K> {
        match self.owners.get(&window)? {
            Ownership::Assigned(workspace) if self.is_on(*workspace, space) => Some(*workspace),
            Ownership::Assigned(_) | Ownership::Claimed { .. } | Ownership::Held => None,
        }
    }

    /// The assigned window `named` picks out: one on the command Space before one on another
    /// visible Space before one anywhere else; two in the best such scope make it ambiguous.
    pub fn resolve_named(
        &self,
        named: impl Fn(W) -> bool,
        command_space: Option<S>,
        visible: impl Fn(S) -> bool,
    ) -> Resolved<W> {
        let mut best = None::<(Scope, Resolved<W>)>;
        for (&window, ownership) in &self.owners {
            let Ownership::Assigned(workspace) = ownership else {
                continue;
            };
            if !named(window) {
                continue;
            }
            let Some(space) = self.space_of(*workspace) else {
                continue;
            };
            let scope = if Some(space) == command_space {
                Scope::CommandSpace
            } else if visible(space) {
                Scope::Visible
            } else {
                Scope::Retained
            };
            best = match best {
                Some((held, _)) if held > scope => best,
                Some((held, _)) if held == scope => Some((scope, Resolved::Ambiguous)),
                Some(_) | None => Some((scope, Resolved::Window(window))),
            };
        }
        best.map_or(Resolved::NotFound, |(_, resolved)| resolved)
    }
}

/// Where a named window was found, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    Retained,
    Visible,
    CommandSpace,
}

/// What a name picks out among the assigned windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolved<W> {
    Window(W),
    /// Two windows in the best scope.
    Ambiguous,
    NotFound,
}

/// Each decision as a question on plain data. Workspaces, Spaces and names are one word each.
pub mod plain {
    use super::{
        Context, Refused, Selector, SkipEmpty, Step, Workspaces, WorkspacesEvent, Wrapping,
    };
    use crate::lifecycle::WorkspaceMode;
    use crate::plain::{Answers, Fact, Reading, Unasked};

    /// [`super::eligible`]: it asks for no fact.
    #[derive(Debug, Clone, PartialEq)]
    pub struct EligibleQuestion {
        pub mode: WorkspaceMode,
        pub space: u64,
        pub visible: Vec<u64>,
        pub on: u64,
    }

    impl EligibleQuestion {
        pub const FACTS: &[&str] = &[];

        pub fn answer(&self) -> bool {
            super::eligible(
                self.mode,
                Context {
                    space: self.space,
                    visible: &self.visible,
                },
                self.on,
            )
        }
    }

    /// [`super::emits_window`]: the Space's active workspace (asked only for an assigned
    /// window).
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct EmitsQuestion {
        pub assigned: Option<u64>,
        pub active: Fact<Option<u64>>,
    }

    impl EmitsQuestion {
        pub const FACTS: &[&str] = &["active"];

        pub fn answer(&self) -> Result<bool, Unasked> {
            let reading = Reading::new();
            let answer = super::emits_window(self.assigned, || reading.fact(&self.active, 0, None));
            reading.answer(answer)
        }
    }

    /// [`super::step`]: whether a workspace has windows (asked only when skipping empty ones).
    #[derive(Debug, Clone, PartialEq)]
    pub struct StepQuestion {
        pub mode: WorkspaceMode,
        pub catalog: Vec<(u64, u64)>,
        pub space: u64,
        pub visible: Vec<u64>,
        pub current: u64,
        pub way: Step,
        pub skip_empty: SkipEmpty,
        pub wrapping: Wrapping,
        pub has_windows: Answers<u64, bool>,
    }

    impl StepQuestion {
        pub const FACTS: &[&str] = &["has_windows"];

        pub fn answer(&self) -> Result<Option<u64>, Unasked> {
            let reading = Reading::new();
            let answer = super::step(
                self.mode,
                &self.catalog,
                Context {
                    space: self.space,
                    visible: &self.visible,
                },
                self.current,
                self.way,
                self.skip_empty,
                self.wrapping,
                |id| reading.about(&self.has_windows, &id, 0, false),
            );
            reading.answer(answer)
        }
    }

    /// [`super::resolve`]: it asks for no fact. Names are one word each.
    #[derive(Debug, Clone, PartialEq)]
    pub struct ResolveQuestion {
        pub mode: WorkspaceMode,
        pub scope: Vec<(u64, u64, u64)>,
        pub space: u64,
        pub visible: Vec<u64>,
        pub selector: Selector<u64>,
    }

    impl ResolveQuestion {
        pub const FACTS: &[&str] = &[];

        pub fn answer(&self) -> Option<(u64, u64)> {
            super::resolve(
                self.mode,
                &self.scope,
                Context {
                    space: self.space,
                    visible: &self.visible,
                },
                &self.selector,
            )
        }
    }

    /// [`super::previous`]: the Space the history's workspace is on, if it still exists
    /// (asked only with a history).
    #[derive(Debug, Clone, PartialEq)]
    pub struct PreviousQuestion {
        pub mode: WorkspaceMode,
        pub space: u64,
        pub visible: Vec<u64>,
        pub last: Option<u64>,
        pub on: Fact<Option<u64>>,
    }

    impl PreviousQuestion {
        pub const FACTS: &[&str] = &["on"];

        pub fn answer(&self) -> Result<Option<(u64, u64)>, Unasked> {
            let reading = Reading::new();
            let answer = super::previous(
                self.mode,
                Context {
                    space: self.space,
                    visible: &self.visible,
                },
                self.last,
                |_| reading.fact(&self.on, 0, None),
            );
            reading.answer(answer)
        }
    }

    /// Who holds a claim, whole: the owner (the one part a decision reads), how it claimed, and
    /// the id it claimed (which its release names across identity changes).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Claimant {
        pub owner: u64,
        pub flags: ClaimFlags,
        pub original: u64,
    }

    /// What a claim asks of rift besides holding the window.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ClaimFlags {
        pub focus_follows_mouse: FocusFollowsMouse,
    }

    /// Whether focus follows the mouse while the claimed window is focused.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FocusFollowsMouse {
        Followed,
        Suppressed,
    }

    /// [`super::Workspaces::step`]: what each event of a run met (accepted, or refused) from
    /// empty workspaces, and the workspaces they leave. Windows, workspaces and Spaces are one
    /// word each; a claim's holder is a [`Claimant`].
    #[derive(Debug, Clone, PartialEq)]
    pub struct WorkspacesQuestion {
        pub events: Vec<WorkspacesEvent<u64, u64, u64, Claimant>>,
    }

    /// Each event's outcome, and the workspaces after the run.
    pub type WorkspacesAnswer = (
        Vec<Result<(), Refused<u64, u64>>>,
        Workspaces<u64, u64, u64, Claimant>,
    );

    impl WorkspacesQuestion {
        pub fn answer(&self) -> WorkspacesAnswer {
            let mut workspaces = Workspaces::default();
            let outcomes = self.events.iter().map(|event| workspaces.step(*event)).collect();
            (outcomes, workspaces)
        }
    }
}

/// Whether a Space may be set to show a workspace: only one listed on that Space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activate {
    Show,
    Refused(ActivateRefusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivateRefusal {
    /// The workspace is not listed.
    Missing,
    /// It is listed on another Space.
    Foreign,
}

/// `home`: the workspace's Space, if it is listed.
pub fn activate<S: PartialEq>(home: Option<S>, space: S) -> Activate {
    match home {
        None => Listing::Unlisted,
        Some(home) if home == space => Listing::Here,
        Some(_) => Listing::Elsewhere,
    }
    .activate()
}

/// A workspace's listing, as a Space's activation reads it (a word: the comparison made).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listing {
    Unlisted,
    Here,
    Elsewhere,
}

impl Listing {
    pub fn activate(self) -> Activate {
        match self {
            Listing::Unlisted => Activate::Refused(ActivateRefusal::Missing),
            Listing::Here => Activate::Show,
            Listing::Elsewhere => Activate::Refused(ActivateRefusal::Foreign),
        }
    }
}

/// A Space's first showing, as its workspaces read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialFacts<K> {
    /// It shows a workspace already.
    Shown,
    /// `first`: its first listed workspace, if any.
    Unshown {
        first: Option<K>,
        repair: GlobalRepair,
    },
}

/// Whether the Global mode can repair a Space's activation: its scope holds workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalRepair {
    Available,
    Unavailable,
}

/// The default workspace set's settings: how many, which one shows, and the cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Defaults {
    pub count: usize,
    pub default: usize,
    pub max: usize,
}

/// Which workspace a Space first shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Initial<K> {
    AlreadyShown,
    ShowFirst(K),
    RepairGlobal,
    /// The default set is created, `selected` of its `count` shown.
    CreateDefaults {
        count: usize,
        selected: usize,
    },
}

pub fn initial<K>(facts: InitialFacts<K>, defaults: Defaults) -> Initial<K> {
    match facts {
        InitialFacts::Shown => Initial::AlreadyShown,
        InitialFacts::Unshown { first: Some(first), .. } => Initial::ShowFirst(first),
        InitialFacts::Unshown {
            first: None,
            repair: GlobalRepair::Available,
        } => Initial::RepairGlobal,
        InitialFacts::Unshown {
            first: None,
            repair: GlobalRepair::Unavailable,
        } => {
            let count = defaults.count.clamp(1, defaults.max);
            Initial::CreateDefaults {
                count,
                selected: defaults.default.min(count - 1),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// Every kind reads only a choice of its own kind: any other is none (a twin's bug).
    #[test]
    fn a_switching_choice_of_another_kind_reads_as_nothing() {
        type C = SwitchChoice<u32>;
        let all = [
            C::Switch(Switch::Back),
            C::Arrival(Arrival::Focus(1)),
            C::Source(SourceAfter::Relaid),
            C::Moved(Moved::Across),
        ];
        fn reads<A: WorkspaceAsk<u32, u32>>(choices: &[C]) -> Vec<bool> {
            choices.iter().map(|&c| A::of(c).is_some()).collect()
        }
        let only = |i: usize| (0..4).map(|j| j == i).collect::<Vec<_>>();
        assert_eq!(reads::<SwitchAsk<u32>>(&all), only(0));
        assert_eq!(reads::<ArrivalAsk<u32, u32>>(&all), only(1));
        assert_eq!(reads::<TransferReason>(&all), only(2));
        assert_eq!(reads::<MovedAsk<u32>>(&all), only(3));
    }

    #[test]
    fn switching_to_the_shown_workspace_goes_back_only_with_back_and_forth() {
        assert_eq!(switch(Some(1), 1, true), Switch::Back);
        assert_eq!(switch(Some(1), 1, false), Switch::Stay);
        assert_eq!(switch(Some(2), 1, false), Switch::Navigate);
        assert_eq!(switch(Some(2), 1, true), Switch::Navigate);
        assert_eq!(switch(None, 1, true), Switch::Navigate);
    }

    #[test]
    fn a_workspace_shown_elsewhere_arrives_as_focus_on_its_space() {
        assert_eq!(arrival(Some(1), 1, 10, 20), Arrival::Focus(20));
        assert_eq!(arrival(Some(1), 1, 20, 20), Arrival::Activate);
        assert_eq!(arrival(Some(2), 1, 10, 20), Arrival::Activate);
        assert_eq!(arrival(None, 1, 10, 20), Arrival::Activate);
    }

    #[test]
    fn only_an_explicit_transfer_relays_its_source() {
        assert_eq!(source_after(TransferReason::Explicit), SourceAfter::Relaid);
        for reason in [
            TransferReason::DisplayArrival,
            TransferReason::DisplayDeparture,
            TransferReason::Restoration,
        ] {
            assert_eq!(source_after(reason), SourceAfter::Untouched);
        }
        assert_eq!(moved(1, 2), Moved::Across);
        assert_eq!(moved(1, 1), Moved::InPlace);
    }

    use WorkspaceMode::{Global, PerDisplay};

    use super::*;

    #[test]
    fn discovery_emits_a_window_unless_it_is_assigned_to_another_workspace_than_the_active() {
        assert!(emits_window(None::<u32>, || panic!("not asked")));
        assert!(emits_window(Some(1), || Some(1)));
        assert!(!emits_window(Some(1), || Some(2)));
        assert!(emits_window(Some(1), || None));
    }

    #[test]
    fn workspaces_from_a_view_hold_that_view_and_refuse_one_naming_what_it_lacks() {
        use WorkspacesEvent::{Activated, Created, Owned as Own};
        let mut workspaces = Workspaces::<u32, u32, u32, u32>::default();
        for event in [
            Created { workspace: 2, space: 20 },
            Created { workspace: 1, space: 10 },
            Activated {
                space: 20,
                activation: Activation::Showing {
                    current: 2,
                    previous: None,
                    remembered: Some(1),
                },
            },
            Activated {
                space: 10,
                activation: Activation::Vacant { remembered: None },
            },
            Own {
                window: 5,
                owned: Owned::Owner(Ownership::Assigned(1)),
            },
            Own {
                window: 3,
                owned: Owned::Owner(Ownership::Claimed {
                    owner: 7,
                    destination: Destination::Returns(2),
                }),
            },
            Own {
                window: 4,
                owned: Owned::Owner(Ownership::Held),
            },
        ] {
            assert_eq!(workspaces.step(event), Ok(()), "{event:?}");
        }
        let rebuilt = Workspaces::from_view(
            workspaces.catalog().to_vec(),
            workspaces.activations().to_vec(),
            workspaces.owners(),
        );
        assert_eq!(rebuilt.as_ref(), Ok(&workspaces));
        assert_eq!(
            Workspaces::<u32, u32, u32, u32>::from_view([(1, 10)], [], [(
                5,
                Ownership::Assigned(9)
            )]),
            Err(Refused::Unknown(9))
        );
    }

    #[test]
    fn per_space_answers_come_from_the_catalog_and_the_owners() {
        use WorkspacesEvent::{Created, Owned as Own};
        let mut workspaces = Workspaces::<u32, u32, u32, u32>::default();
        let assigned = |workspace| Owned::Owner(Ownership::Assigned(workspace));
        for event in [
            Created { workspace: 1, space: 10 },
            Created { workspace: 2, space: 20 },
            Created { workspace: 3, space: 30 },
            Own {
                window: 100,
                owned: assigned(1),
            },
            Own {
                window: 200,
                owned: assigned(2),
            },
            Own {
                window: 201,
                owned: Owned::Owner(Ownership::Claimed {
                    owner: 7,
                    destination: Destination::Returns(2),
                }),
            },
            Own {
                window: 300,
                owned: assigned(3),
            },
            Own {
                window: 301,
                owned: assigned(3),
            },
        ] {
            assert_eq!(workspaces.step(event), Ok(()), "{event:?}");
        }
        assert_eq!(workspaces.space_of(2), Some(20));
        assert_eq!(workspaces.space_of(9), None);
        assert!(workspaces.is_on(2, 20) && !workspaces.is_on(2, 10));
        assert_eq!(workspaces.assigned_on(200, 20), Some(2));
        assert_eq!(workspaces.assigned_on(200, 10), None, "on another Space");
        assert_eq!(workspaces.assigned_on(201, 20), None, "claimed, not assigned");

        // One window in each scope: the command Space's, then a visible one, then any.
        let all = |_| true;
        let visible = |space| space == 20;
        assert_eq!(
            workspaces.resolve_named(all, Some(10), visible),
            Resolved::Window(100)
        );
        let not_100 = |window| window != 100;
        assert_eq!(
            workspaces.resolve_named(not_100, Some(10), visible),
            Resolved::Window(200)
        );
        let only_3 = |window| window >= 300;
        assert_eq!(
            workspaces.resolve_named(only_3, Some(10), visible),
            Resolved::Ambiguous
        );
        let only_300 = |window| window == 300;
        assert_eq!(
            workspaces.resolve_named(only_300, Some(10), visible),
            Resolved::Window(300)
        );
        let low = |window| window < 300;
        assert_eq!(
            workspaces.resolve_named(low, Some(10), visible),
            Resolved::Window(100)
        );
        assert_eq!(
            workspaces.resolve_named(low, None, visible),
            Resolved::Window(200)
        );
        assert_eq!(
            workspaces.resolve_named(low, None, |_| false),
            Resolved::Ambiguous
        );
        assert_eq!(
            workspaces.resolve_named(|_| false, None, visible),
            Resolved::NotFound
        );
        // A claimed window is never named.
        assert_eq!(
            workspaces.resolve_named(|window| window == 201, None, visible),
            Resolved::NotFound
        );
    }

    #[test]
    fn the_joined_workspaces_refuse_what_would_name_a_missing_workspace() {
        use WorkspacesEvent::{Activated, Cleared, Created, Moved, Owned as Own, Removed};
        let mut workspaces = Workspaces::<u32, u32, u32, u32>::default();
        let assigned = |workspace| Owned::Owner(Ownership::Assigned(workspace));
        let claimed = |workspace| {
            Owned::Owner(Ownership::Claimed {
                owner: 7,
                destination: Destination::Returns(workspace),
            })
        };
        for event in [
            Created { workspace: 1, space: 10 },
            Created { workspace: 2, space: 10 },
            Created { workspace: 3, space: 20 },
            Own {
                window: 100,
                owned: assigned(2),
            },
            Own { window: 101, owned: claimed(2) },
            Own {
                window: 102,
                owned: assigned(1),
            },
            Activated {
                space: 10,
                activation: Activation::Showing {
                    current: 1,
                    previous: Some(2),
                    remembered: Some(2),
                },
            },
        ] {
            assert_eq!(workspaces.step(event), Ok(()), "{event:?}");
        }
        assert_eq!(workspaces.windows_on(2).collect::<Vec<_>>(), vec![100]);
        assert_eq!(workspaces.windows_on(1).collect::<Vec<_>>(), vec![102]);

        // Each refusal leaves everything as it was.
        let before = workspaces.clone();
        for (event, refused) in [
            (Created { workspace: 1, space: 20 }, Refused::Exists(1)),
            (
                Own {
                    window: 103,
                    owned: assigned(9),
                },
                Refused::Unknown(9),
            ),
            (Own { window: 103, owned: claimed(9) }, Refused::Unknown(9)),
            (Moved { workspace: 9, space: 10 }, Refused::Unknown(9)),
            (
                Removed {
                    workspace: 9,
                    successor: Successor::Unassign,
                },
                Refused::Unknown(9),
            ),
            (
                Removed {
                    workspace: 2,
                    successor: Successor::Into(9),
                },
                Refused::Unknown(9),
            ),
            (
                Removed {
                    workspace: 2,
                    successor: Successor::Into(2),
                },
                Refused::OwnSuccessor(2),
            ),
            (
                Removed {
                    workspace: 1,
                    successor: Successor::Unassign,
                },
                Refused::Shown { workspace: 1, space: 10 },
            ),
            (
                Activated {
                    space: 20,
                    activation: Activation::Vacant { remembered: Some(9) },
                },
                Refused::Unknown(9),
            ),
            (
                Activated {
                    space: 20,
                    activation: Activation::Showing {
                        current: 3,
                        previous: Some(9),
                        remembered: None,
                    },
                },
                Refused::Unknown(9),
            ),
        ] {
            assert_eq!(workspaces.step(event), Err(refused), "{event:?}");
            assert_eq!(workspaces, before, "{event:?} changed something");
        }

        // A removal hands its windows and claims to the successor and leaves no history
        // naming it, in the same step.
        assert_eq!(
            workspaces.step(Removed {
                workspace: 2,
                successor: Successor::Into(3)
            }),
            Ok(())
        );
        assert_eq!(workspaces.catalog(), &[(1, 10), (3, 20)]);
        assert_eq!(workspaces.owned(100), assigned(3));
        assert_eq!(workspaces.owned(101), claimed(3));
        assert_eq!(workspaces.windows_on(3).collect::<Vec<_>>(), vec![100]);
        assert_eq!(workspaces.windows_on(2).count(), 0);
        assert_eq!(
            workspaces.activation(10),
            Some(Activation::Showing {
                current: 1,
                previous: None,
                remembered: None
            })
        );
        // Unassigned: windows are unowned, claims return nowhere.
        assert_eq!(workspaces.step(Cleared(10)), Ok(()));
        assert_eq!(
            workspaces.step(Removed {
                workspace: 3,
                successor: Successor::Unassign
            }),
            Ok(())
        );
        assert_eq!(workspaces.owned(100), Owned::Unowned);
        assert_eq!(
            workspaces.owned(101),
            Owned::Owner(Ownership::Claimed {
                owner: 7,
                destination: Destination::Nowhere
            })
        );
        assert_eq!(workspaces.owned(102), assigned(1));
        // A held window names no workspace: admitted, and no removal touches it.
        assert_eq!(
            workspaces.step(Own {
                window: 104,
                owned: Owned::Owner(Ownership::Held)
            }),
            Ok(())
        );
        assert_eq!(
            workspaces.step(Removed {
                workspace: 1,
                successor: Successor::Unassign
            }),
            Ok(())
        );
        assert_eq!(workspaces.owned(104), Owned::Owner(Ownership::Held));
        assert_eq!(workspaces.owned(102), Owned::Unowned);
        assert_eq!(workspaces.step(Created { workspace: 1, space: 10 }), Ok(()));
        assert_eq!(
            workspaces.step(Own {
                window: 102,
                owned: assigned(1)
            }),
            Ok(())
        );
        // Disowning moves a window out of the index.
        assert_eq!(
            workspaces.step(Own {
                window: 102,
                owned: Owned::Unowned
            }),
            Ok(())
        );
        assert_eq!(workspaces.windows_on(1).count(), 0);
    }

    #[test]
    fn a_workspace_is_reachable_on_the_acting_space_or_globally_on_a_visible_one() {
        let context = Context { space: 1_u32, visible: &[1, 2] };
        assert!(eligible(PerDisplay, context, 1));
        assert!(!eligible(PerDisplay, context, 2));
        assert!(eligible(Global, context, 2));
        assert!(!eligible(Global, context, 3));
        let unknown = Context { space: 1_u32, visible: &[] };
        assert!(eligible(Global, unknown, 1));
        assert!(!eligible(Global, unknown, 2));
    }

    #[test]
    fn stepping_goes_to_the_next_eligible_workspace_and_wraps_if_allowed() {
        // Workspaces 1..=5; 4 is on an invisible Space; 3 has no windows.
        let catalog = [(1_u32, 10_u32), (2, 10), (3, 20), (4, 30), (5, 20)];
        let context = Context {
            space: 10_u32,
            visible: &[10, 20],
        };
        let has_windows = |id| id != 3;
        let go = |current, way, skip, wrap| {
            step(Global, &catalog, context, current, way, skip, wrap, has_windows)
        };
        use SkipEmpty::{Keep, Skip};
        use Step::{Next, Previous};
        use Wrapping::{Stop, Wrap};
        assert_eq!(go(2, Next, Keep, Wrap), Some(3));
        assert_eq!(go(2, Next, Skip, Wrap), Some(5));
        assert_eq!(go(3, Next, Keep, Wrap), Some(5), "4 is not visible");
        assert_eq!(go(5, Next, Keep, Wrap), Some(1));
        assert_eq!(go(5, Next, Keep, Stop), None);
        assert_eq!(go(1, Previous, Keep, Wrap), Some(5));
        assert_eq!(go(5, Previous, Skip, Wrap), Some(2));
        // Not eligible, or not in the catalog: no step.
        assert_eq!(go(4, Next, Keep, Wrap), None);
        assert_eq!(go(9, Next, Keep, Wrap), None);
        // Per display, only the acting Space's workspaces.
        assert_eq!(
            step(PerDisplay, &catalog, context, 2, Next, Keep, Wrap, has_windows),
            Some(1)
        );
        // The only candidate wraps to itself; skipping, an empty current counts for nothing.
        let alone = [(7_u32, 10_u32)];
        assert_eq!(
            step(Global, &alone, context, 7, Next, Keep, Wrap, |_| true),
            Some(7)
        );
        assert_eq!(
            step(Global, &alone, context, 7, Next, Skip, Wrap, |_| false),
            None
        );
    }

    #[test]
    fn a_selector_names_a_workspace_in_scope_if_it_is_reachable() {
        let scope = [(1_u32, 10_u32, "a"), (2, 20, "b"), (3, 30, "c")];
        let context = Context {
            space: 10_u32,
            visible: &[10, 20],
        };
        assert_eq!(
            resolve(Global, &scope, context, &Selector::Index(1)),
            Some((2, 20))
        );
        assert_eq!(
            resolve(Global, &scope, context, &Selector::Name("a")),
            Some((1, 10))
        );
        assert_eq!(resolve(Global, &scope, context, &Selector::Name("c")), None);
        assert_eq!(resolve(Global, &scope, context, &Selector::Index(9)), None);
        assert_eq!(resolve(PerDisplay, &scope, context, &Selector::Index(1)), None);
        assert_eq!(
            previous(Global, context, Some(2_u32), |_| Some(20)),
            Some((2, 20))
        );
        assert_eq!(previous(Global, context, Some(3_u32), |_| Some(30)), None);
        assert_eq!(
            previous::<u32, u32>(Global, context, None, |_| panic!("not asked")),
            None
        );
        assert_eq!(previous(Global, context, Some(2_u32), |_| None), None);
    }
}

#[cfg(test)]
mod first_showing_tests {
    use super::*;

    #[test]
    fn a_space_shows_its_first_workspace_a_global_repair_or_the_defaults() {
        assert_eq!(activate(Some(1u8), 1), Activate::Show);
        assert_eq!(
            activate(Some(2u8), 1),
            Activate::Refused(ActivateRefusal::Foreign)
        );
        assert_eq!(
            activate(None::<u8>, 1),
            Activate::Refused(ActivateRefusal::Missing)
        );
        let defaults = Defaults { count: 4, default: 2, max: 10 };
        assert_eq!(
            initial(InitialFacts::<u8>::Shown, defaults),
            Initial::AlreadyShown
        );
        assert_eq!(
            initial(
                InitialFacts::Unshown {
                    first: Some(7u8),
                    repair: GlobalRepair::Available
                },
                defaults
            ),
            Initial::ShowFirst(7)
        );
        assert_eq!(
            initial(
                InitialFacts::<u8>::Unshown {
                    first: None,
                    repair: GlobalRepair::Available
                },
                defaults
            ),
            Initial::RepairGlobal
        );
        assert_eq!(
            initial(
                InitialFacts::<u8>::Unshown {
                    first: None,
                    repair: GlobalRepair::Unavailable
                },
                defaults
            ),
            Initial::CreateDefaults { count: 4, selected: 2 }
        );
        assert_eq!(
            initial(
                InitialFacts::<u8>::Unshown {
                    first: None,
                    repair: GlobalRepair::Unavailable
                },
                Defaults { count: 0, default: 5, max: 10 }
            ),
            Initial::CreateDefaults { count: 1, selected: 0 }
        );
        assert_eq!(
            initial(
                InitialFacts::<u8>::Unshown {
                    first: None,
                    repair: GlobalRepair::Unavailable
                },
                Defaults { count: 50, default: 3, max: 10 }
            ),
            Initial::CreateDefaults { count: 10, selected: 3 }
        );
    }
}
