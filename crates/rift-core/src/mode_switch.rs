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

/// A mode switch's facts: the workspace's mode and the one asked for, its windows (those its
/// layout shows, in the layout's order, then those it does not, in id order), which of them and
/// of the selection are floating, the layout's selection, and the width setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchFacts<W> {
    pub current: Mode,
    pub desired: Mode,
    pub laid_out: Vec<W>,
    pub unlaid: Vec<W>,
    pub floating: Vec<W>,
    pub selected: Option<W>,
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
/// floating windows stay out. The old selection is restored if it is not floating afterwards.
pub fn mode_switch<W: Copy + PartialEq>(facts: SwitchFacts<W>) -> ModeSwitch<W> {
    if facts.current == facts.desired {
        return ModeSwitch::Unchanged;
    }
    let order: Vec<W> = facts.laid_out.into_iter().chain(facts.unlaid).collect();
    let floating_mode = facts.current == Mode::Floating || facts.desired == Mode::Floating;
    let (unfloat, still_floating) = if floating_mode {
        let still = facts.floating.into_iter().filter(|w| !order.contains(w)).collect();
        (Unfloat::Cleared(order.clone()), still)
    } else {
        (Unfloat::Kept, facts.floating)
    };
    let rejoin = order.into_iter().filter(|w| !still_floating.contains(w)).collect();
    let arrival = match facts.desired {
        Mode::Floating => Arrival::Spread,
        Mode::Scrolling => Arrival::Scrolling(facts.widths),
        Mode::Traditional | Mode::Bsp | Mode::Stack | Mode::MasterStack => Arrival::Tiled,
    };
    let selection = match facts.selected {
        Some(w) if !still_floating.contains(&w) => Selection::Restore(w),
        _ => Selection::Fresh,
    };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(current: Mode, desired: Mode) -> SwitchFacts<u32> {
        SwitchFacts {
            current,
            desired,
            laid_out: vec![3, 1],
            unlaid: vec![2, 5],
            floating: vec![1, 5],
            selected: Some(1),
            widths: Widths::Preserve,
        }
    }

    #[test]
    fn a_workspace_already_in_the_mode_is_unchanged() {
        assert_eq!(mode_switch(facts(Mode::Bsp, Mode::Bsp)), ModeSwitch::Unchanged);
    }

    #[test]
    fn between_tiling_modes_the_floating_windows_stay_out_and_lose_the_selection() {
        assert_eq!(
            mode_switch(facts(Mode::Bsp, Mode::Traditional)),
            ModeSwitch::Switch(SwitchPlan {
                unfloat: Unfloat::Kept,
                rejoin: vec![3, 2],
                arrival: Arrival::Tiled,
                selection: Selection::Fresh,
            })
        );
        let tiled = SwitchFacts {
            selected: Some(3),
            ..facts(Mode::Bsp, Mode::Stack)
        };
        let ModeSwitch::Switch(plan) = mode_switch(tiled) else {
            panic!("a switch")
        };
        assert_eq!(plan.selection, Selection::Restore(3));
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
