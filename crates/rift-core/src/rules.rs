//! An app rule's action, parsed once from the configuration (config slice C1): what a rule does
//! to the windows it matches, with every effect a named choice instead of an optional field or a
//! flag. Generic over the configuration's workspace selector `S`, position `P` and size `Z`.

/// What a matching app rule does.
#[derive(Debug, Clone, PartialEq)]
pub enum Action<S, P, Z> {
    /// `manage = false`: the window is invisible to rift. Of its effects only the workspace is read,
    /// by the new-window placement question (a rule naming a workspace keeps a new window off the
    /// pointer's display); the rest are ignored, as the configuration's validation warns.
    Unmanaged {
        workspace: WorkspaceTarget<S>,
    },
    Managed(Managed<S, P, Z>),
}

/// A managed rule's effects.
#[derive(Debug, Clone, PartialEq)]
pub struct Managed<S, P, Z> {
    pub management: Management,
    pub workspace: WorkspaceTarget<S>,
    pub placement: Placement<P, Z>,
    pub focus: Focus,
    pub min_size: MinSize,
}

/// How a managed rule's window is admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Management {
    /// `manage` omitted: rift's normal manageability heuristics decide.
    Heuristic,
    /// `manage = true`: admitted over the heuristics.
    Forced,
}

/// The workspace a rule sends its window to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceTarget<S> {
    /// None named: the window keeps its assignment, or takes the default workspace.
    Stay,
    To(S),
}

/// Whether the window floats, and the frame a rule asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Placement<P, Z> {
    /// Tiled: only a size applies (a one-time resize in its tree); a position is ignored, as the
    /// configuration's validation warns.
    Tiled { size: Size<Z> },
    Floating {
        position: Position<P>,
        size: Size<Z>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Position<P> {
    Keep,
    At(P),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Size<Z> {
    Keep,
    To(Z),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// Focus the window, switching virtual workspaces if needed.
    Take,
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinSize {
    /// Never tile the window below the minimum size it reports.
    Respect,
    Ignore,
}

impl<S, P, Z> Managed<S, P, Z> {
    /// A window no rule matches: managed by the heuristics, its workspace and frame left alone,
    /// not focused, tiled below its minimum if need be.
    pub fn no_rule() -> Self {
        Managed {
            management: Management::Heuristic,
            workspace: WorkspaceTarget::Stay,
            placement: Placement::Tiled { size: Size::Keep },
            focus: Focus::Leave,
            min_size: MinSize::Ignore,
        }
    }
}

impl<S, P, Z> Action<S, P, Z> {
    /// The management override the rule makes: `false` unmanaged, `true` forced, none for the
    /// heuristics (the claim and admission facts read it so).
    pub fn management_override(&self) -> Option<bool> {
        match self {
            Action::Unmanaged { .. } => Some(false),
            Action::Managed(Managed {
                management: Management::Forced, ..
            }) => Some(true),
            Action::Managed(Managed {
                management: Management::Heuristic,
                ..
            }) => None,
        }
    }

    /// Whether the rule names a workspace (either kind of rule: see [`Action::Unmanaged`]).
    pub fn names_workspace(&self) -> bool {
        match self {
            Action::Unmanaged { workspace } | Action::Managed(Managed { workspace, .. }) => {
                matches!(workspace, WorkspaceTarget::To(_))
            }
        }
    }

    /// The rule with no workspace named (a restore's, or a title change's fallback).
    pub fn without_workspace(self) -> Self {
        match self {
            Action::Unmanaged { .. } => Action::Unmanaged {
                workspace: WorkspaceTarget::Stay,
            },
            Action::Managed(managed) => Action::Managed(Managed {
                workspace: WorkspaceTarget::Stay,
                ..managed
            }),
        }
    }

    /// A title change's fallback to a rule that does not match on title: it does not reassert
    /// the initial placement (no workspace, no focus).
    pub fn title_independent_fallback(self) -> Self {
        match self.without_workspace() {
            Action::Managed(managed) => Action::Managed(Managed { focus: Focus::Leave, ..managed }),
            unmanaged @ Action::Unmanaged { .. } => unmanaged,
        }
    }
}

/// A workspace layout rule, parsed once from the configuration: the layout and the display a
/// workspace (selector `S`) takes, each a named choice. Generic over the layout mode `L`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRule<S, L> {
    pub workspace: S,
    pub layout: Layout<L>,
    pub display: Display,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout<L> {
    Unset,
    Set(L),
}

impl<L: Copy> Layout<L> {
    /// The layout a rule sets, for finding the last matching rule that sets one.
    pub fn set(&self) -> Option<L> {
        match self {
            Layout::Set(layout) => Some(*layout),
            Layout::Unset => None,
        }
    }
}

/// A rule's display preference (Global mode only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Display {
    /// None named (an empty list names none: it is ordered preferences, and holds some or none).
    Unset,
    Prefer(Preferences),
}

impl Display {
    /// A configured list: empty is no preference.
    pub fn parse(list: Option<Vec<String>>) -> Self {
        match list.and_then(Preferences::new) {
            Some(preferences) => Display::Prefer(preferences),
            None => Display::Unset,
        }
    }

    /// The preferences a rule names, for finding the last matching rule that names some.
    pub fn preferences(&self) -> Option<&[String]> {
        match self {
            Display::Prefer(preferences) => Some(preferences.as_slice()),
            Display::Unset => None,
        }
    }
}

/// Display preferences, in order, never empty (UUIDs, names, or builtin/left/right/top/bottom).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preferences(Vec<String>);

impl Preferences {
    pub fn new(list: Vec<String>) -> Option<Self> {
        (!list.is_empty()).then_some(Preferences(list))
    }

    pub fn as_slice(&self) -> &[String] { &self.0 }
}

/// One configured app rule against a window, as the matching at the boundary found it (regexes,
/// substrings and case folding are matched there): the rules cross in configuration order, so
/// the order is the tie-break.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    Unmatched,
    /// `specificity`, how many matcher fields it has; `on`, whether it matches on the title.
    Matched {
        specificity: usize,
        on: MatchedOn,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchedOn {
    Title,
    Other,
}

/// Why the rules are asked: a window found, or a window's title changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    Discovery,
    TitleChange,
}

/// The rule that applies to a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selection {
    NoRule,
    /// The rule at `position` in configuration order, as is or as a title change's fallback.
    Rule {
        position: usize,
        fallback: Fallback,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fallback {
    AsIs,
    /// A title change's winner does not match on the title: it does not reassert the initial
    /// placement (see [`Action::title_independent_fallback`]).
    TitleIndependent,
}

/// The rule that applies: the most specific matching one, the earlier in configuration order on a
/// tie; on a title change, one that does not match on the title is its fallback.
pub fn select(candidates: &[Match], observation: Observation) -> Selection {
    let best = candidates.iter().enumerate().fold(None, |best, (position, candidate)| {
        match (candidate, best) {
            (Match::Unmatched, best) => best,
            (Match::Matched { specificity, on }, None) => Some((position, *specificity, *on)),
            (Match::Matched { specificity, on }, Some((_, best_specificity, _)))
                if *specificity > best_specificity =>
            {
                Some((position, *specificity, *on))
            }
            (Match::Matched { .. }, best) => best,
        }
    });
    match best {
        None => Selection::NoRule,
        Some((position, _, on)) => Selection::Rule {
            position,
            fallback: match (observation, on) {
                (Observation::TitleChange, MatchedOn::Other) => Fallback::TitleIndependent,
                (Observation::TitleChange, MatchedOn::Title) | (Observation::Discovery, _) => {
                    Fallback::AsIs
                }
            },
        },
    }
}

/// One workspace layout rule against a workspace (selector matched at the boundary), carrying
/// what it sets; the rules cross in configuration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleMatch<T> {
    Unmatched,
    Matched(T),
}

/// A workspace's layout mode: the last matching rule that sets one wins (later rules override
/// earlier ones), else the configured default.
pub fn workspace_layout<L: Copy>(rules: &[RuleMatch<Layout<L>>], default: L) -> L {
    rules
        .iter()
        .rev()
        .find_map(|rule| match rule {
            RuleMatch::Matched(Layout::Set(layout)) => Some(*layout),
            RuleMatch::Matched(Layout::Unset) | RuleMatch::Unmatched => None,
        })
        .unwrap_or(default)
}

/// No display preference.
pub static NO_DISPLAY: Display = Display::Unset;

/// Whether a matching rule names displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Names {
    Displays,
    Nothing,
}

/// A workspace's display preference, as the rule that gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayRule {
    NoPreference,
    /// The rule at `position` in configuration order.
    Rule(usize),
}

/// A workspace's display preference: the last matching rule that names displays wins, else none.
pub fn workspace_display(rules: &[RuleMatch<Names>]) -> DisplayRule {
    rules
        .iter()
        .enumerate()
        .rev()
        .find_map(|(position, rule)| match rule {
            RuleMatch::Matched(Names::Displays) => Some(DisplayRule::Rule(position)),
            RuleMatch::Matched(Names::Nothing) | RuleMatch::Unmatched => None,
        })
        .unwrap_or(DisplayRule::NoPreference)
}

/// Whether a Space's layout animates by its own setting or by the global one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Animate {
    /// A scrolling layout animates by its own setting (on unless set off).
    Layout(bool),
    Global,
}

/// What the animation reads of a Space: a scrolling layout with its `animate` setting (unset,
/// on), another layout, or no workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Animated {
    Scrolling(Option<bool>),
    OtherLayout,
    NoWorkspace,
}

pub fn animate(animated: Animated) -> Animate {
    match animated {
        Animated::Scrolling(setting) => Animate::Layout(setting.unwrap_or(true)),
        Animated::OtherLayout | Animated::NoWorkspace => Animate::Global,
    }
}

/// Whether a camera move animates, as far as it is decided without the low-power fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Animates {
    On,
    Off,
    /// The global setting is on: it holds unless the machine is in low-power mode.
    UnlessLowPower,
}

/// A layout's own setting stands; the global one holds unless the machine is in low-power mode.
pub fn animates_word(animate: Animate, global: bool) -> Animates {
    match (animate, global) {
        (Animate::Layout(true), _) => Animates::On,
        (Animate::Layout(false), _) | (Animate::Global, false) => Animates::Off,
        (Animate::Global, true) => Animates::UnlessLowPower,
    }
}

/// The word, finished with the low-power fact, asked only for [`Animates::UnlessLowPower`].
pub fn finish_animates(word: Animates, low_power: impl FnOnce() -> bool) -> bool {
    match word {
        Animates::On => true,
        Animates::Off => false,
        Animates::UnlessLowPower => !low_power(),
    }
}

/// Whether a camera move animates ([`animates_word`], finished with the low-power fact).
pub fn animates(animate: Animate, global: bool, low_power: impl FnOnce() -> bool) -> bool {
    finish_animates(animates_word(animate, global), low_power)
}

/// How much a grow or shrink command resizes by (a share of the layout); `ResizeWindowBy` names
/// its own amount. A setting would be a feature (an upstream suggestion), so it is a constant.
pub const RESIZE_STEP: f64 = 0.05;

/// Whether an earlier rule (the last rule applied to the window) floated it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlierRule {
    Floated,
    DidNotFloat,
}

/// Whether a rule floats its window or tiles it (its [`Placement`]'s kind, a word).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulePlacement {
    Floating,
    Tiled,
}

impl<P, Z> Placement<P, Z> {
    pub fn kind(&self) -> RulePlacement {
        match self {
            Placement::Floating { .. } => RulePlacement::Floating,
            Placement::Tiled { .. } => RulePlacement::Tiled,
        }
    }
}

/// Whether a rule's window floats: the rule floats it, or it floated by itself (not because an
/// earlier rule floated it).
pub fn should_float(placement: RulePlacement, earlier: EarlierRule, was_floating: bool) -> bool {
    match (placement, earlier) {
        (RulePlacement::Floating, _) => true,
        (RulePlacement::Tiled, EarlierRule::DidNotFloat) => was_floating,
        (RulePlacement::Tiled, EarlierRule::Floated) => false,
    }
}

/// A floating rule's placement request: its position and size, if it names either.
pub fn floating_request<P: Copy, Z: Copy>(
    placement: &Placement<P, Z>,
) -> Option<(Position<P>, Size<Z>)> {
    match placement {
        Placement::Floating {
            position: Position::Keep,
            size: Size::Keep,
        }
        | Placement::Tiled { .. } => None,
        Placement::Floating { position, size } => Some((*position, *size)),
    }
}

/// A tiled rule's size request (whether it resizes is the frame decision's: the window may
/// float anyway).
pub fn tiled_size<P, Z: Copy>(placement: &Placement<P, Z>) -> Option<Z> {
    match placement {
        Placement::Tiled { size: Size::To(size) } => Some(*size),
        Placement::Tiled { size: Size::Keep } | Placement::Floating { .. } => None,
    }
}

/// A rule's focus, emitted only for a real transition (the window moved workspace, or its rule's
/// floating changed): rediscovery reapplies the same rule repeatedly.
pub fn focus_on_transition(focus: Focus, workspace_changed: bool, floating_changed: bool) -> Focus {
    match (focus, workspace_changed || floating_changed) {
        (Focus::Take, true) => Focus::Take,
        (Focus::Take, false) | (Focus::Leave, _) => Focus::Leave,
    }
}

/// The configuration's choices, as a question (the wire form a Roc core answers): layout modes
/// as the mode switch's [`crate::mode_switch::Mode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesQuestion {
    Select {
        candidates: Vec<Match>,
        observation: Observation,
    },
    Layout {
        candidates: Vec<RuleMatch<Layout<crate::mode_switch::Mode>>>,
        default: crate::mode_switch::Mode,
    },
    Display {
        candidates: Vec<RuleMatch<Names>>,
    },
    Animate(Animated),
    Animates {
        animate: Animate,
        global: bool,
    },
    Focus {
        focus: Focus,
        workspace_changed: bool,
        floating_changed: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulesChoice {
    Select(Selection),
    Layout(crate::mode_switch::Mode),
    Display(DisplayRule),
    Animate(Animate),
    Animates(Animates),
    Focus(Focus),
}

pub fn choose_rules(question: RulesQuestion) -> RulesChoice {
    match question {
        RulesQuestion::Select { candidates, observation } => {
            RulesChoice::Select(select(&candidates, observation))
        }
        RulesQuestion::Layout { candidates, default } => {
            RulesChoice::Layout(workspace_layout(&candidates, default))
        }
        RulesQuestion::Display { candidates } => {
            RulesChoice::Display(workspace_display(&candidates))
        }
        RulesQuestion::Animate(animated) => RulesChoice::Animate(animate(animated)),
        RulesQuestion::Animates { animate, global } => {
            RulesChoice::Animates(animates_word(animate, global))
        }
        RulesQuestion::Focus {
            focus,
            workspace_changed,
            floating_changed,
        } => RulesChoice::Focus(focus_on_transition(focus, workspace_changed, floating_changed)),
    }
}

/// One configuration question with its own answer type; `of` takes only a choice of its own kind
/// that its facts can hold (any other: a twin's bug, or a Roc answer the facts cannot hold).
pub trait RulesAsk {
    type Answer: Copy + PartialEq + std::fmt::Debug;
    fn answer(&self) -> Self::Answer;
    fn question(&self) -> RulesQuestion;
    fn choice(answer: Self::Answer) -> RulesChoice;
    fn of(&self, choice: RulesChoice) -> Option<Self::Answer>;
}

/// [`select`]'s facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectAsk {
    pub candidates: Vec<Match>,
    pub observation: Observation,
}

impl RulesAsk for SelectAsk {
    type Answer = Selection;

    fn answer(&self) -> Selection { select(&self.candidates, self.observation) }

    fn question(&self) -> RulesQuestion {
        RulesQuestion::Select {
            candidates: self.candidates.clone(),
            observation: self.observation,
        }
    }

    fn choice(answer: Selection) -> RulesChoice { RulesChoice::Select(answer) }

    /// A selection the facts can hold: no rule, or a matching one.
    fn of(&self, choice: RulesChoice) -> Option<Selection> {
        let RulesChoice::Select(selection) = choice else {
            return None;
        };
        match selection {
            Selection::NoRule => Some(selection),
            Selection::Rule { position, .. } => {
                matches!(self.candidates.get(position), Some(Match::Matched { .. }))
                    .then_some(selection)
            }
        }
    }
}

/// [`workspace_layout`]'s facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutAsk {
    pub candidates: Vec<RuleMatch<Layout<crate::mode_switch::Mode>>>,
    pub default: crate::mode_switch::Mode,
}

impl RulesAsk for LayoutAsk {
    type Answer = crate::mode_switch::Mode;

    fn answer(&self) -> Self::Answer { workspace_layout(&self.candidates, self.default) }

    fn question(&self) -> RulesQuestion {
        RulesQuestion::Layout {
            candidates: self.candidates.clone(),
            default: self.default,
        }
    }

    fn choice(answer: Self::Answer) -> RulesChoice { RulesChoice::Layout(answer) }

    fn of(&self, choice: RulesChoice) -> Option<Self::Answer> {
        match choice {
            RulesChoice::Layout(mode) => Some(mode),
            _ => None,
        }
    }
}

/// [`workspace_display`]'s facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayAsk {
    pub candidates: Vec<RuleMatch<Names>>,
}

impl RulesAsk for DisplayAsk {
    type Answer = DisplayRule;

    fn answer(&self) -> Self::Answer { workspace_display(&self.candidates) }

    fn question(&self) -> RulesQuestion {
        RulesQuestion::Display {
            candidates: self.candidates.clone(),
        }
    }

    fn choice(answer: Self::Answer) -> RulesChoice { RulesChoice::Display(answer) }

    /// No preference, or a matching rule that names displays.
    fn of(&self, choice: RulesChoice) -> Option<Self::Answer> {
        match choice {
            RulesChoice::Display(DisplayRule::NoPreference) => Some(DisplayRule::NoPreference),
            RulesChoice::Display(DisplayRule::Rule(position)) => matches!(
                self.candidates.get(position),
                Some(RuleMatch::Matched(Names::Displays))
            )
            .then_some(DisplayRule::Rule(position)),
            _ => None,
        }
    }
}

/// [`animate`]'s facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimateAsk(pub Animated);

impl RulesAsk for AnimateAsk {
    type Answer = Animate;

    fn answer(&self) -> Self::Answer { animate(self.0) }

    fn question(&self) -> RulesQuestion { RulesQuestion::Animate(self.0) }

    fn choice(answer: Self::Answer) -> RulesChoice { RulesChoice::Animate(answer) }

    fn of(&self, choice: RulesChoice) -> Option<Self::Answer> {
        match choice {
            RulesChoice::Animate(animate) => Some(animate),
            _ => None,
        }
    }
}

/// [`animates_word`]'s facts (the low-power fact is not one: it is asked after, if at all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnimatesAsk {
    pub animate: Animate,
    pub global: bool,
}

impl RulesAsk for AnimatesAsk {
    type Answer = Animates;

    fn answer(&self) -> Self::Answer { animates_word(self.animate, self.global) }

    fn question(&self) -> RulesQuestion {
        RulesQuestion::Animates {
            animate: self.animate,
            global: self.global,
        }
    }

    fn choice(answer: Self::Answer) -> RulesChoice { RulesChoice::Animates(answer) }

    fn of(&self, choice: RulesChoice) -> Option<Self::Answer> {
        match choice {
            RulesChoice::Animates(word) => Some(word),
            _ => None,
        }
    }
}

/// [`focus_on_transition`]'s facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusTransitionAsk {
    pub focus: Focus,
    pub workspace_changed: bool,
    pub floating_changed: bool,
}

impl RulesAsk for FocusTransitionAsk {
    type Answer = Focus;

    fn answer(&self) -> Self::Answer {
        focus_on_transition(self.focus, self.workspace_changed, self.floating_changed)
    }

    fn question(&self) -> RulesQuestion {
        RulesQuestion::Focus {
            focus: self.focus,
            workspace_changed: self.workspace_changed,
            floating_changed: self.floating_changed,
        }
    }

    fn choice(answer: Self::Answer) -> RulesChoice { RulesChoice::Focus(answer) }

    fn of(&self, choice: RulesChoice) -> Option<Self::Answer> {
        match choice {
            RulesChoice::Focus(focus) => Some(focus),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn managed(management: Management, workspace: WorkspaceTarget<u8>) -> Action<u8, (), ()> {
        Action::Managed(Managed {
            management,
            workspace,
            placement: Placement::Tiled { size: Size::Keep },
            focus: Focus::Take,
            min_size: MinSize::Ignore,
        })
    }

    #[test]
    fn an_action_reads_its_override_and_workspace_and_drops_them_by_name() {
        let unmanaged = Action::<u8, (), ()>::Unmanaged {
            workspace: WorkspaceTarget::To(2),
        };
        assert_eq!(unmanaged.management_override(), Some(false));
        assert!(unmanaged.names_workspace());
        assert!(!unmanaged.without_workspace().names_workspace());
        assert_eq!(
            managed(Management::Forced, WorkspaceTarget::Stay).management_override(),
            Some(true)
        );
        let heuristic = managed(Management::Heuristic, WorkspaceTarget::To(1));
        assert_eq!(heuristic.management_override(), None);
        assert!(heuristic.names_workspace());
        assert_eq!(
            heuristic.title_independent_fallback(),
            Action::Managed(Managed {
                management: Management::Heuristic,
                workspace: WorkspaceTarget::Stay,
                placement: Placement::Tiled { size: Size::Keep },
                focus: Focus::Leave,
                min_size: MinSize::Ignore,
            })
        );
    }

    #[test]
    fn an_empty_display_list_is_no_preference_and_a_set_layout_reads_back() {
        assert_eq!(Display::parse(None), Display::Unset);
        assert_eq!(Display::parse(Some(vec![])), Display::Unset);
        let named = Display::parse(Some(vec!["right".into()]));
        assert_eq!(named.preferences(), Some(&["right".to_string()][..]));
        assert_eq!(Layout::Set(3u8).set(), Some(3));
        assert_eq!(Layout::<u8>::Unset.set(), None);
    }

    #[test]
    fn the_most_specific_match_wins_the_earlier_on_a_tie_and_a_title_change_falls_back() {
        use Match::*;
        let title = |specificity| Matched {
            specificity,
            on: MatchedOn::Title,
        };
        let other = |specificity| Matched {
            specificity,
            on: MatchedOn::Other,
        };
        assert_eq!(select(&[], Observation::Discovery), Selection::NoRule);
        assert_eq!(
            select(&[Unmatched, Unmatched], Observation::Discovery),
            Selection::NoRule
        );
        assert_eq!(
            select(
                &[other(1), title(2), title(2), Unmatched],
                Observation::Discovery
            ),
            Selection::Rule {
                position: 1,
                fallback: Fallback::AsIs
            }
        );
        assert_eq!(
            select(&[other(2), title(2)], Observation::TitleChange),
            Selection::Rule {
                position: 0,
                fallback: Fallback::TitleIndependent
            }
        );
        assert_eq!(
            select(&[other(1), title(2)], Observation::TitleChange),
            Selection::Rule {
                position: 1,
                fallback: Fallback::AsIs
            }
        );
        let ask = SelectAsk {
            candidates: vec![Unmatched, other(1)],
            observation: Observation::Discovery,
        };
        let rule = |position| {
            RulesChoice::Select(Selection::Rule {
                position,
                fallback: Fallback::AsIs,
            })
        };
        assert_eq!(
            ask.of(rule(1)),
            Some(Selection::Rule {
                position: 1,
                fallback: Fallback::AsIs
            })
        );
        assert_eq!(ask.of(rule(0)), None, "an unmatched rule");
        assert_eq!(ask.of(rule(5)), None, "no such rule");
    }

    #[test]
    fn the_last_matching_rule_that_sets_one_wins() {
        use RuleMatch::*;
        assert_eq!(workspace_layout::<u8>(&[], 9), 9);
        assert_eq!(
            workspace_layout(
                &[Matched(Layout::Set(1u8)), Unmatched, Matched(Layout::Unset)],
                9
            ),
            1
        );
        assert_eq!(
            workspace_layout(
                &[
                    Matched(Layout::Set(1u8)),
                    Matched(Layout::Set(2)),
                    Unmatched
                ],
                9
            ),
            2
        );
        assert_eq!(workspace_layout(&[Unmatched::<Layout<u8>>], 9), 9);
        assert_eq!(
            workspace_display(&[
                Matched(Names::Displays),
                Matched(Names::Displays),
                Unmatched
            ]),
            DisplayRule::Rule(1)
        );
        assert_eq!(
            workspace_display(&[Matched(Names::Displays), Matched(Names::Nothing)]),
            DisplayRule::Rule(0)
        );
        assert_eq!(workspace_display(&[Unmatched]), DisplayRule::NoPreference);
        assert_eq!(animates_word(Animate::Layout(true), false), Animates::On);
        assert_eq!(animates_word(Animate::Layout(false), true), Animates::Off);
        assert_eq!(animates_word(Animate::Global, false), Animates::Off);
        assert_eq!(animates_word(Animate::Global, true), Animates::UnlessLowPower);
        assert_eq!(animate(Animated::Scrolling(None)), Animate::Layout(true));
        assert_eq!(animate(Animated::Scrolling(Some(false))), Animate::Layout(false));
        assert_eq!(animate(Animated::OtherLayout), Animate::Global);
        assert_eq!(animate(Animated::NoWorkspace), Animate::Global);
        let never = || -> bool { panic!("low power asked") };
        assert!(
            animates(Animate::Layout(true), false, never),
            "its own setting, low power unasked"
        );
        assert!(!animates(Animate::Layout(false), true, never));
        assert!(animates(Animate::Global, true, || false));
        assert!(
            !animates(Animate::Global, true, || true),
            "low power turns the global one off"
        );
        assert!(
            !animates(Animate::Global, false, never),
            "off: low power unasked"
        );
    }

    #[test]
    fn a_rule_floats_places_resizes_and_focuses_as_its_effects_say() {
        let floating = |position, size| Placement::<u8, u8>::Floating { position, size };
        let tiled = |size| Placement::<u8, u8>::Tiled { size };
        assert!(should_float(
            RulePlacement::Floating,
            EarlierRule::Floated,
            false
        ));
        assert!(
            should_float(RulePlacement::Tiled, EarlierRule::DidNotFloat, true),
            "floated by itself"
        );
        assert!(
            !should_float(RulePlacement::Tiled, EarlierRule::Floated, true),
            "an earlier rule's float"
        );
        assert!(!should_float(
            RulePlacement::Tiled,
            EarlierRule::DidNotFloat,
            false
        ));
        assert_eq!(
            floating(Position::Keep, Size::Keep).kind(),
            RulePlacement::Floating
        );
        assert_eq!(tiled(Size::Keep).kind(), RulePlacement::Tiled);
        assert_eq!(floating_request(&floating(Position::Keep, Size::Keep)), None);
        assert_eq!(
            floating_request(&floating(Position::At(1), Size::Keep)),
            Some((Position::At(1), Size::Keep))
        );
        assert_eq!(floating_request(&tiled(Size::To(2))), None);
        assert_eq!(tiled_size(&tiled(Size::To(2))), Some(2));
        assert_eq!(tiled_size(&tiled(Size::Keep)), None);
        assert_eq!(tiled_size(&floating(Position::Keep, Size::To(2))), None);
        assert_eq!(focus_on_transition(Focus::Take, true, false), Focus::Take);
        assert_eq!(focus_on_transition(Focus::Take, false, true), Focus::Take);
        assert_eq!(focus_on_transition(Focus::Take, false, false), Focus::Leave);
        assert_eq!(focus_on_transition(Focus::Leave, true, true), Focus::Leave);
    }
}
