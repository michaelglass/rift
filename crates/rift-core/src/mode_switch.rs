//! Which layout mode a command or a settings change leaves a workspace with, and what the
//! layout commands that restructure a selection (orientation, stacking) do: decisions over facts,
//! answered as plans the layout engine carries out.

/// A workspace's layout mode, as the core reads it (the config's `LayoutMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Traditional,
    Bsp,
    Stack,
    MasterStack,
    Scrolling,
    Floating,
}

/// Whether scrolling layouts keep a window's width across a rebuild (the setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Widths {
    Preserve,
    Free,
}

/// The windows a workspace's layout shows, in its order, with its selection among them: a layout
/// selects only one of its own windows, so a selection outside them cannot be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Laid<W> {
    /// No window selected.
    Unselected(Vec<W>),
    /// The windows before the selection, the selection, the windows after it.
    Selected {
        before: Vec<W>,
        selected: W,
        after: Vec<W>,
    },
}

impl<W: Copy> Laid<W> {
    /// The windows in order, and the selection.
    pub fn into_parts(self) -> (Vec<W>, Option<W>) {
        match self {
            Laid::Unselected(windows) => (windows, None),
            Laid::Selected { before, selected, after } => {
                let windows = before.into_iter().chain([selected]).chain(after).collect();
                (windows, Some(selected))
            }
        }
    }
}

/// A mode switch's facts: the workspace's mode and the one asked for, its windows (those its
/// layout shows, in the layout's order, with its selection; then those it does not, in id order),
/// which of those it does not show are floating (a layout holds no floating window), and the width
/// setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchFacts<W> {
    pub current: Mode,
    pub desired: Mode,
    pub laid_out: Laid<W>,
    pub unlaid: Vec<W>,
    pub floating: Vec<W>,
    pub widths: Widths,
}

/// What a switch does to the floating marks of the workspace's windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unfloat<W> {
    /// Switching into or out of the floating mode: these windows' marks and frames go.
    Cleared(Vec<W>),
    /// The floating windows stay floating, outside the new layout.
    Kept,
}

/// What the new mode does once its windows are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// The floating mode spreads its windows over the screen.
    Spread,
    /// The scrolling mode keeps each window's width first if the setting says so, then resyncs
    /// the Space's widths.
    Scrolling(Widths),
    /// A tiling mode lays them out as they come.
    Tiled,
}

/// The window the new layout selects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection<W> {
    /// The old layout's selection, still tiled.
    Restore(W),
    /// None: the new layout keeps its own.
    Fresh,
}

/// A switch, planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchPlan<W> {
    pub unfloat: Unfloat<W>,
    /// The windows the new layout takes, in order.
    pub rejoin: Vec<W>,
    pub arrival: Arrival,
    pub selection: Selection<W>,
}

/// Whether and how a workspace switches mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeSwitch<W> {
    /// The workspace is already in the mode asked for.
    Unchanged,
    Switch(SwitchPlan<W>),
}

/// A workspace switching from `current` to `desired`: unchanged if they are the same. Into or out
/// of the floating mode, every window's floating mark goes and all of them rejoin; otherwise the
/// floating windows stay out. The old selection, one of the layout's own windows and so never
/// floating, is restored.
pub fn mode_switch<W: Copy + PartialEq>(facts: SwitchFacts<W>) -> ModeSwitch<W> {
    if facts.current == facts.desired {
        return ModeSwitch::Unchanged;
    }
    let (laid_out, selected) = facts.laid_out.into_parts();
    let floating_mode = facts.current == Mode::Floating || facts.desired == Mode::Floating;
    let (unfloat, rejoin) = if floating_mode {
        let order: Vec<W> = laid_out.into_iter().chain(facts.unlaid).collect();
        (Unfloat::Cleared(order.clone()), order)
    } else {
        let floating = facts.floating;
        let tiled = facts.unlaid.into_iter().filter(|w| !floating.contains(w));
        (Unfloat::Kept, laid_out.into_iter().chain(tiled).collect())
    };
    let arrival = match facts.desired {
        Mode::Floating => Arrival::Spread,
        Mode::Scrolling => Arrival::Scrolling(facts.widths),
        Mode::Traditional | Mode::Bsp | Mode::Stack | Mode::MasterStack => Arrival::Tiled,
    };
    let selection = selected.map_or(Selection::Fresh, Selection::Restore);
    ModeSwitch::Switch(SwitchPlan {
        unfloat,
        rejoin,
        arrival,
        selection,
    })
}

/// Whether the settings' default mode changed in this settings change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultMode {
    Changed,
    Same,
}

/// Whether a workspace re-settles into the mode its settings now resolve to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resettle {
    Switch,
    Keep,
}

/// A settings change and one workspace: it switches to `desired` only when the default mode stayed
/// the same, it is not in `desired` already, and its rules resolved it to another mode before
/// (`previous`; none for a workspace new in this change). A changed default leaves every
/// workspace's mode to the user.
pub fn resettle(
    default: DefaultMode,
    current: Mode,
    desired: Mode,
    previous: Option<Mode>,
) -> Resettle {
    match (default, previous) {
        (DefaultMode::Same, Some(previous)) if current != desired && previous != desired => {
            Resettle::Switch
        }
        _ => Resettle::Keep,
    }
}

/// Whether the selection's parent is a stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Parent {
    Stacked,
    Split,
}

/// What an orientation toggle does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrientationEdit {
    /// The stack is stacked again in the default orientation, raising its windows.
    Restack,
    /// The split's orientation flips.
    Toggle,
}

/// An orientation toggle on a selection whose parent is `parent`.
pub fn orientation_edit(parent: Parent) -> OrientationEdit {
    match parent {
        Parent::Stacked => OrientationEdit::Restack,
        Parent::Split => OrientationEdit::Toggle,
    }
}

/// A stack toggle after one of its edits (unstacking, then stacking): raise the windows the edit
/// touched, or go on to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Toggled<W> {
    Raise(Vec<W>),
    Next,
}

/// The windows one stack toggle edit touched: raised if there are any.
pub fn toggled<W>(touched: Vec<W>) -> Toggled<W> {
    if touched.is_empty() {
        Toggled::Next
    } else {
        Toggled::Raise(touched)
    }
}

/// Whether a stack toggle's raise moves the layout's selection back onto the window selected
/// before: only when it raised something and there was one.
pub fn refocus<W: Copy>(raised: &[W], selected: Option<W>) -> Selection<W> {
    match selected {
        Some(w) if !raised.is_empty() => Selection::Restore(w),
        _ => Selection::Fresh,
    }
}

/// A resettle's facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResettleAsk {
    pub default: DefaultMode,
    pub current: Mode,
    pub desired: Mode,
    pub previous: Option<Mode>,
}

/// An orientation toggle's facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrientationAsk(pub Parent);

/// A stack toggle edit's facts: the windows it touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToggledAsk<W>(pub Vec<W>);

/// A stack toggle's refocus facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefocusAsk<W> {
    pub raised: Vec<W>,
    pub selected: Option<W>,
}

/// The layout engine's mode and restructuring choices, as a question (the wire form a Roc core
/// answers): windows `W`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeQuestion<W> {
    Switch(SwitchFacts<W>),
    Resettle(ResettleAsk),
    Orientation(OrientationAsk),
    Toggled(ToggledAsk<W>),
    Refocus(RefocusAsk<W>),
    Relaid(RelaidAsk),
    Rejoining(RejoiningAsk),
}

/// A stack toggle edit's answer in its wire form: the windows raised are the ask's, put back by
/// the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggledWord {
    Raise,
    Next,
}

/// A mode or restructuring answer, in its wire form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModeChoice<W> {
    Switch(ModeSwitch<W>),
    Resettle(Resettle),
    Orientation(OrientationEdit),
    Toggled(ToggledWord),
    Refocus(Selection<W>),
    Relaid(Relaid),
    Rejoining(Rejoining),
}

/// The answer to `question` (the wire form's), from the functions above.
pub fn choose_mode<W: Copy + PartialEq>(question: ModeQuestion<W>) -> ModeChoice<W> {
    match question {
        ModeQuestion::Switch(facts) => ModeChoice::Switch(mode_switch(facts)),
        ModeQuestion::Resettle(a) => ModeChoice::Resettle(a.answer()),
        ModeQuestion::Orientation(a) => ModeChoice::Orientation(orientation_edit(a.0)),
        ModeQuestion::Toggled(a) => ModeChoice::Toggled(match toggled(a.0) {
            Toggled::Raise(_) => ToggledWord::Raise,
            Toggled::Next => ToggledWord::Next,
        }),
        ModeQuestion::Refocus(a) => ModeChoice::Refocus(refocus(&a.raised, a.selected)),
        ModeQuestion::Relaid(a) => ModeChoice::Relaid(relaid(a.shown)),
        ModeQuestion::Rejoining(a) => ModeChoice::Rejoining(rejoining(a.unavailable)),
    }
}

impl<W> Laid<W> {
    pub fn map<V>(self, f: impl Fn(W) -> V) -> Laid<V> {
        match self {
            Laid::Unselected(windows) => Laid::Unselected(windows.into_iter().map(f).collect()),
            Laid::Selected { before, selected, after } => Laid::Selected {
                before: before.into_iter().map(&f).collect(),
                selected: f(selected),
                after: after.into_iter().map(&f).collect(),
            },
        }
    }
}

impl<W> ModeQuestion<W> {
    /// The question with its windows mapped (to the words a Roc core reads).
    pub fn map<V>(self, f: impl Fn(W) -> V) -> ModeQuestion<V> {
        let all = |windows: Vec<W>| windows.into_iter().map(&f).collect::<Vec<V>>();
        match self {
            ModeQuestion::Switch(facts) => ModeQuestion::Switch(SwitchFacts {
                current: facts.current,
                desired: facts.desired,
                laid_out: facts.laid_out.map(&f),
                unlaid: all(facts.unlaid),
                floating: all(facts.floating),
                widths: facts.widths,
            }),
            ModeQuestion::Resettle(a) => ModeQuestion::Resettle(a),
            ModeQuestion::Orientation(a) => ModeQuestion::Orientation(a),
            ModeQuestion::Toggled(a) => ModeQuestion::Toggled(ToggledAsk(all(a.0))),
            ModeQuestion::Refocus(a) => ModeQuestion::Refocus(RefocusAsk {
                selected: a.selected.map(&f),
                raised: all(a.raised),
            }),
            ModeQuestion::Relaid(a) => ModeQuestion::Relaid(a),
            ModeQuestion::Rejoining(a) => ModeQuestion::Rejoining(a),
        }
    }
}

impl<W> Selection<W> {
    pub fn try_map<V>(self, f: impl Fn(W) -> Option<V>) -> Option<Selection<V>> {
        Some(match self {
            Selection::Restore(w) => Selection::Restore(f(w)?),
            Selection::Fresh => Selection::Fresh,
        })
    }
}

impl<W> ModeChoice<W> {
    /// The choice with its windows mapped back; `None` if one does not map.
    pub fn try_map<V>(self, f: impl Fn(W) -> Option<V>) -> Option<ModeChoice<V>> {
        let all = |windows: Vec<W>| windows.into_iter().map(&f).collect::<Option<Vec<V>>>();
        Some(match self {
            ModeChoice::Switch(ModeSwitch::Unchanged) => ModeChoice::Switch(ModeSwitch::Unchanged),
            ModeChoice::Switch(ModeSwitch::Switch(plan)) => {
                ModeChoice::Switch(ModeSwitch::Switch(SwitchPlan {
                    unfloat: match plan.unfloat {
                        Unfloat::Cleared(windows) => Unfloat::Cleared(all(windows)?),
                        Unfloat::Kept => Unfloat::Kept,
                    },
                    rejoin: all(plan.rejoin)?,
                    arrival: plan.arrival,
                    selection: plan.selection.try_map(&f)?,
                }))
            }
            ModeChoice::Resettle(r) => ModeChoice::Resettle(r),
            ModeChoice::Orientation(o) => ModeChoice::Orientation(o),
            ModeChoice::Toggled(t) => ModeChoice::Toggled(t),
            ModeChoice::Refocus(selection) => ModeChoice::Refocus(selection.try_map(&f)?),
            ModeChoice::Relaid(r) => ModeChoice::Relaid(r),
            ModeChoice::Rejoining(r) => ModeChoice::Rejoining(r),
        })
    }
}

/// One mode or restructuring question with its own answer type: its wire form, its answer's,
/// and [`ModeChoice`]; `of` takes only a choice of its own kind (any other: a twin's bug).
pub trait ModeAsk<W> {
    type Answer: PartialEq + std::fmt::Debug;

    /// The Rust core's answer.
    fn answer(&self) -> Self::Answer;

    fn question(&self) -> ModeQuestion<W>;

    fn choice(answer: &Self::Answer) -> ModeChoice<W>;

    fn of(&self, choice: ModeChoice<W>) -> Option<Self::Answer>;
}

impl<W: Copy + PartialEq + std::fmt::Debug> ModeAsk<W> for SwitchFacts<W> {
    type Answer = ModeSwitch<W>;

    fn answer(&self) -> ModeSwitch<W> { mode_switch(self.clone()) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Switch(self.clone()) }

    fn choice(answer: &ModeSwitch<W>) -> ModeChoice<W> { ModeChoice::Switch(answer.clone()) }

    fn of(&self, choice: ModeChoice<W>) -> Option<ModeSwitch<W>> {
        match choice {
            ModeChoice::Switch(answer) => Some(answer),
            _ => None,
        }
    }
}

impl ResettleAsk {
    fn answer(&self) -> Resettle {
        resettle(self.default, self.current, self.desired, self.previous)
    }
}

impl<W> ModeAsk<W> for ResettleAsk {
    type Answer = Resettle;

    fn answer(&self) -> Resettle { ResettleAsk::answer(self) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Resettle(*self) }

    fn choice(answer: &Resettle) -> ModeChoice<W> { ModeChoice::Resettle(*answer) }

    fn of(&self, choice: ModeChoice<W>) -> Option<Resettle> {
        match choice {
            ModeChoice::Resettle(answer) => Some(answer),
            _ => None,
        }
    }
}

impl<W> ModeAsk<W> for OrientationAsk {
    type Answer = OrientationEdit;

    fn answer(&self) -> OrientationEdit { orientation_edit(self.0) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Orientation(*self) }

    fn choice(answer: &OrientationEdit) -> ModeChoice<W> { ModeChoice::Orientation(*answer) }

    fn of(&self, choice: ModeChoice<W>) -> Option<OrientationEdit> {
        match choice {
            ModeChoice::Orientation(answer) => Some(answer),
            _ => None,
        }
    }
}

impl<W: Clone + std::fmt::Debug + PartialEq> ModeAsk<W> for ToggledAsk<W> {
    type Answer = Toggled<W>;

    fn answer(&self) -> Toggled<W> { toggled(self.0.clone()) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Toggled(self.clone()) }

    fn choice(answer: &Toggled<W>) -> ModeChoice<W> {
        ModeChoice::Toggled(match answer {
            Toggled::Raise(_) => ToggledWord::Raise,
            Toggled::Next => ToggledWord::Next,
        })
    }

    /// The windows raised are the ask's own: the engine puts them back.
    fn of(&self, choice: ModeChoice<W>) -> Option<Toggled<W>> {
        match choice {
            ModeChoice::Toggled(ToggledWord::Raise) => Some(Toggled::Raise(self.0.clone())),
            ModeChoice::Toggled(ToggledWord::Next) => Some(Toggled::Next),
            _ => None,
        }
    }
}

impl<W: Copy + std::fmt::Debug + PartialEq> ModeAsk<W> for RefocusAsk<W> {
    type Answer = Selection<W>;

    fn answer(&self) -> Selection<W> { refocus(&self.raised, self.selected) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Refocus(self.clone()) }

    fn choice(answer: &Selection<W>) -> ModeChoice<W> { ModeChoice::Refocus(*answer) }

    fn of(&self, choice: ModeChoice<W>) -> Option<Selection<W>> {
        match choice {
            ModeChoice::Refocus(answer) => Some(answer),
            _ => None,
        }
    }
}

/// What a layout-mode switch answers: the workspace's windows raised and its focus kept if it is
/// shown, nothing more if it is hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relaid {
    Shown,
    Hidden,
}

pub fn relaid(shown: bool) -> Relaid { if shown { Relaid::Shown } else { Relaid::Hidden } }

/// How a window rejoins the new mode's layout: a temporarily unavailable one sits out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejoining {
    Participates,
    SitsOut,
}

pub fn rejoining(unavailable: bool) -> Rejoining {
    if unavailable {
        Rejoining::SitsOut
    } else {
        Rejoining::Participates
    }
}

/// [`relaid`]'s facts: whether the switched workspace is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelaidAsk {
    pub shown: bool,
}

impl<W> ModeAsk<W> for RelaidAsk {
    type Answer = Relaid;

    fn answer(&self) -> Relaid { relaid(self.shown) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Relaid(*self) }

    fn choice(answer: &Relaid) -> ModeChoice<W> { ModeChoice::Relaid(*answer) }

    fn of(&self, choice: ModeChoice<W>) -> Option<Relaid> {
        match choice {
            ModeChoice::Relaid(answer) => Some(answer),
            _ => None,
        }
    }
}

/// [`rejoining`]'s facts: whether the rejoining window is temporarily unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RejoiningAsk {
    pub unavailable: bool,
}

impl<W> ModeAsk<W> for RejoiningAsk {
    type Answer = Rejoining;

    fn answer(&self) -> Rejoining { rejoining(self.unavailable) }

    fn question(&self) -> ModeQuestion<W> { ModeQuestion::Rejoining(*self) }

    fn choice(answer: &Rejoining) -> ModeChoice<W> { ModeChoice::Rejoining(*answer) }

    fn of(&self, choice: ModeChoice<W>) -> Option<Rejoining> {
        match choice {
            ModeChoice::Rejoining(answer) => Some(answer),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(current: Mode, desired: Mode) -> SwitchFacts<u32> {
        SwitchFacts {
            current,
            desired,
            laid_out: Laid::Selected {
                before: vec![3],
                selected: 1,
                after: vec![],
            },
            unlaid: vec![2, 5],
            floating: vec![5],
            widths: Widths::Preserve,
        }
    }

    #[test]
    fn the_selection_keeps_its_place_among_the_laid_out_windows() {
        let laid = Laid::Selected {
            before: vec![4u32, 2],
            selected: 9,
            after: vec![1, 7],
        };
        assert_eq!(laid.into_parts(), (vec![4, 2, 9, 1, 7], Some(9)));
        assert_eq!(Laid::Unselected(vec![3u32, 1]).into_parts(), (vec![3, 1], None));
    }

    #[test]
    fn a_workspace_already_in_the_mode_is_unchanged() {
        assert_eq!(mode_switch(facts(Mode::Bsp, Mode::Bsp)), ModeSwitch::Unchanged);
    }

    #[test]
    fn between_tiling_modes_the_floating_windows_stay_out_and_the_selection_is_restored() {
        assert_eq!(
            mode_switch(facts(Mode::Bsp, Mode::Traditional)),
            ModeSwitch::Switch(SwitchPlan {
                unfloat: Unfloat::Kept,
                rejoin: vec![3, 1, 2],
                arrival: Arrival::Tiled,
                selection: Selection::Restore(1),
            })
        );
        let unselected = SwitchFacts {
            laid_out: Laid::Unselected(vec![3, 1]),
            ..facts(Mode::Bsp, Mode::Stack)
        };
        let ModeSwitch::Switch(plan) = mode_switch(unselected) else {
            panic!("a switch")
        };
        assert_eq!(plan.selection, Selection::Fresh);
    }

    #[test]
    fn into_or_out_of_floating_every_mark_goes_and_every_window_rejoins() {
        for (current, desired, arrival) in [
            (Mode::Bsp, Mode::Floating, Arrival::Spread),
            (
                Mode::Floating,
                Mode::Scrolling,
                Arrival::Scrolling(Widths::Preserve),
            ),
        ] {
            assert_eq!(
                mode_switch(facts(current, desired)),
                ModeSwitch::Switch(SwitchPlan {
                    unfloat: Unfloat::Cleared(vec![3, 1, 2, 5]),
                    rejoin: vec![3, 1, 2, 5],
                    arrival,
                    selection: Selection::Restore(1),
                })
            );
        }
    }

    #[test]
    fn scrolling_carries_the_width_setting() {
        let free = SwitchFacts {
            widths: Widths::Free,
            ..facts(Mode::Bsp, Mode::Scrolling)
        };
        let ModeSwitch::Switch(plan) = mode_switch(free) else {
            panic!("a switch")
        };
        assert_eq!(plan.arrival, Arrival::Scrolling(Widths::Free));
    }

    #[test]
    fn a_workspace_resettles_only_when_its_rules_moved_it_and_the_default_stayed() {
        use DefaultMode::{Changed, Same};
        use Mode::{Bsp, Scrolling};
        assert_eq!(resettle(Same, Bsp, Scrolling, Some(Bsp)), Resettle::Switch);
        assert_eq!(resettle(Changed, Bsp, Scrolling, Some(Bsp)), Resettle::Keep);
        assert_eq!(resettle(Same, Scrolling, Scrolling, Some(Bsp)), Resettle::Keep);
        assert_eq!(resettle(Same, Bsp, Scrolling, Some(Scrolling)), Resettle::Keep);
        assert_eq!(resettle(Same, Bsp, Scrolling, None), Resettle::Keep);
    }

    #[test]
    fn the_layout_commands_restructure_as_their_facts_say() {
        assert_eq!(orientation_edit(Parent::Stacked), OrientationEdit::Restack);
        assert_eq!(orientation_edit(Parent::Split), OrientationEdit::Toggle);
        assert_eq!(toggled(vec![4u32]), Toggled::Raise(vec![4]));
        assert_eq!(toggled(Vec::<u32>::new()), Toggled::Next);
        assert_eq!(refocus(&[4u32], Some(2)), Selection::Restore(2));
        assert_eq!(refocus(&[], Some(2u32)), Selection::Fresh);
        assert_eq!(refocus(&[4u32], None), Selection::Fresh);
    }
}

#[cfg(test)]
mod relaid_tests {
    use super::*;

    #[test]
    fn a_shown_switch_refreshes_and_an_unavailable_window_sits_out() {
        assert_eq!(relaid(true), Relaid::Shown);
        assert_eq!(relaid(false), Relaid::Hidden);
        assert_eq!(rejoining(true), Rejoining::SitsOut);
        assert_eq!(rejoining(false), Rejoining::Participates);
    }
}
