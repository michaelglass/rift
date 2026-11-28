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
/// which of them are floating, and the width setting.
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
/// of the floating mode, every window's floating mark goes and all of them rejoin, the selection
/// with them; otherwise the floating windows stay out, and the selection is restored only if it is
/// not one of them.
pub fn mode_switch<W: Copy + PartialEq>(facts: SwitchFacts<W>) -> ModeSwitch<W> {
    if facts.current == facts.desired {
        return ModeSwitch::Unchanged;
    }
    let (laid_out, selected) = facts.laid_out.into_parts();
    let order: Vec<W> = laid_out.into_iter().chain(facts.unlaid).collect();
    let floating_mode = facts.current == Mode::Floating || facts.desired == Mode::Floating;
    let restore = |w| Selection::Restore(w);
    let (unfloat, rejoin, selection) = if floating_mode {
        let selection = selected.map_or(Selection::Fresh, restore);
        (Unfloat::Cleared(order.clone()), order, selection)
    } else {
        let floating = facts.floating;
        let rejoin = order.into_iter().filter(|w| !floating.contains(w)).collect();
        let selection = match selected {
            Some(w) if !floating.contains(&w) => Selection::Restore(w),
            _ => Selection::Fresh,
        };
        (Unfloat::Kept, rejoin, selection)
    };
    let arrival = match facts.desired {
        Mode::Floating => Arrival::Spread,
        Mode::Scrolling => Arrival::Scrolling(facts.widths),
        Mode::Traditional | Mode::Bsp | Mode::Stack | Mode::MasterStack => Arrival::Tiled,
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
            laid_out: Laid::Selected {
                before: vec![3],
                selected: 1,
                after: vec![],
            },
            unlaid: vec![2, 5],
            floating: vec![1, 5],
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
            laid_out: Laid::Selected {
                before: vec![],
                selected: 3,
                after: vec![1],
            },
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
