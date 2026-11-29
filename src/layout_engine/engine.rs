use std::sync::Arc;

use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use rift_core::display_memory::{DisplayEvent, LastSpace};
use rift_core::evictions::EvictionEvent;
use rift_core::focus::{
    Committed, CycleAsk, EdgeAsk, Eligible, EntryAsk, FallbackAsk, FocusAsk, FocusRecord,
    PastTheEdge, RecordAsk, SpaceAsk, WorkspaceFocus,
};
use rift_core::native_memory::{Candidate, Current, Held as _, MemoryAnswer, MemoryEvent};
use rift_core::placement::{
    Across, Addition, AdditionFacts, Afterwards, Arrangement, Assign, Claim, DropAsk, DropEdit,
    DropFacts, DropPlan, DropTarget, Edited, Family, Insert, Kept, Laid, Landing, Manage,
    MovedFocus, NativeLayout, Observed, Override, PlaceAsk, Placed, Projection, Relocation,
    RelocationFacts, RuleFloat, RuleWorkspace, Tree, Width, WindowMove, WorkspaceMove,
};
use rift_core::workspaces::{
    Arrival, ArrivalAsk, Moved, MovedAsk, SourceAfter, Switch, SwitchAsk, WorkspaceAsk,
};
use rift_protocol::{FloatingWindowSize, FloatingWindowSizePreset, ToggleWindowFloatingOptions};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use super::{Direction, FloatingManager, LayoutId, LayoutSystemKind, ResizeOrientation};
#[cfg(test)]
use crate::actor::app::AppInfo;
use crate::actor::app::{WindowId, pid_t};
use crate::common::collections::HashMap;
use crate::common::config::{LayoutMode, LayoutSettings, WorkspaceSelector};
use crate::layout_engine::floating::FloatingFullscreenKind;
use crate::layout_engine::systems::{
    Focus, GroupEdit, LayoutEdit, WindowChange, WindowLayoutConstraints, WindowQuery,
};
use crate::layout_engine::{LayoutSystem, cg_rect, core_rect};
use crate::model::app_rules::{AppRuleOutcome, AppRuleResize, AppRuleWorkspaceFocus};
use crate::model::virtual_workspace::{VirtualWorkspaceId, WorkspaceContext, WorkspaceStore};
use crate::model::window_store::{Windows, WindowsMut};
use crate::model::{
    AppRuleEffects, AppRuleEngine, AppRuleResult, WindowRuleContext, WindowVisibility,
};
use crate::sys::screen::SpaceId;

mod persistence;

pub(crate) use persistence::AwaitedDiscovery;
use persistence::PersistenceState;
pub use persistence::{RestoreReport, RestoreRequest, RestoreScope, RestoreSource};
pub use rift_protocol::LayoutCommand;

#[derive(Clone, Copy)]
pub(crate) struct DropPreview {
    pub frame: CGRect,
    pub same_slot: bool,
}

impl DropPreview {
    pub(crate) fn action(
        self,
        action: crate::layout_engine::WindowDropAction,
        center: crate::common::config::MouseDropAction,
    ) -> crate::layout_engine::WindowDropAction {
        LayoutEngine::dropping(&rift_core::placement::ActionAsk {
            same_slot: self.same_slot,
            action,
            center: center.into(),
        })
    }
}

/// A rule decision as the assignment plan leaves it: a restore drops the rule's workspace.
fn apply_rule_workspace(
    rule_workspace: RuleWorkspace,
    decision: &mut Option<crate::model::app_rules::AppRuleDecision>,
) {
    match (rule_workspace, decision) {
        (RuleWorkspace::DroppedByRestore, Some(decision)) => {
            *decision = decision.clone().without_workspace();
        }
        (RuleWorkspace::DroppedByRestore, None) | (RuleWorkspace::Kept, _) => {}
    }
}

/// The frame a floating toggle asks for: the floats core's, from the options as the config says.
fn requested_floating_frame(
    frame: CGRect,
    screen: CGRect,
    center: bool,
    size: Option<FloatingWindowSize>,
) -> CGRect {
    use rift_core::floats::{Centering, Sizing};
    let sizing = match size {
        None => Sizing::Keep,
        Some(FloatingWindowSize::Dimensions { w, h }) => {
            Sizing::Dimensions { w: w.get(), h: h.get() }
        }
        Some(FloatingWindowSize::Preset(FloatingWindowSizePreset::Smart)) => Sizing::Smart,
    };
    let centering = if center {
        Centering::Center
    } else {
        Centering::Keep
    };
    cg_rect(LayoutEngine::placing(&rift_core::placement::FrameAsk {
        frame: core_rect(frame),
        screen: core_rect(screen),
        centering,
        sizing,
    }))
}

#[derive(Debug, Clone)]
pub struct GroupContainerInfo {
    pub node_id: crate::model::tree::NodeId,
    pub container_kind: super::LayoutKind,
    pub frame: CGRect,
    pub total_count: usize,
    pub selected_index: usize,
    pub window_ids: Vec<crate::actor::app::WindowId>,
}

#[derive(Debug, Clone)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct WindowLayoutInfo {
    pub(crate) window_id: WindowId,
    pub(crate) title: Option<String>,
    pub(crate) ax_role: Option<String>,
    pub(crate) ax_subrole: Option<String>,
    pub(crate) is_resizable: bool,
    pub(crate) current_size: CGSize,
    pub(crate) min_size: Option<CGSize>,
    pub(crate) max_size: Option<CGSize>,
}

#[derive(Debug, Clone)]
pub struct ResolvedWindow {
    pub(crate) info: WindowLayoutInfo,
    pub(crate) effects: AppRuleEffects,
}

#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum LayoutEvent {
    /// Admit or update one window without making claims about any sibling window.
    WindowObserved(SpaceId, ResolvedWindow),
    #[cfg(test)]
    #[allow(private_interfaces)]
    TestWindowsObserved(SpaceId, Vec<WindowLayoutInfo>, Option<AppInfo>),
    AppClosed(pid_t),
    WindowAdded(SpaceId, WindowId),
    WindowRemoved(WindowId),
    WindowRemovedPreserveFloating(WindowId),
    /// Suspend projection only; lifecycle state is owned by the window store.
    WindowSuspended(WindowId),
    WindowFocused(SpaceId, WindowId),
    WindowResized {
        wid: WindowId,
        old_frame: CGRect,
        new_frame: CGRect,
        screens: Arc<[(SpaceId, CGRect, Option<String>)]>,
    },
    SpaceExposed(SpaceId, CGSize),
}

#[cfg(test)]
impl LayoutEvent {
    fn windows_observed(
        space: SpaceId,
        _pid: pid_t,
        windows: Vec<WindowLayoutInfo>,
        app: Option<AppInfo>,
    ) -> Self {
        Self::TestWindowsObserved(space, windows, app)
    }
}

#[must_use]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EventResponse {
    /// Whether handling the request changed layout-engine state.
    #[serde(default)]
    pub changed: bool,
    pub raise_windows: Vec<WindowId>,
    pub focus_window: Option<WindowId>,
    pub boundary_hit: Option<Direction>,
    /// Destination presentation context, resolved once by the command.
    #[serde(default)]
    pub workspace_space: Option<SpaceId>,
    /// Logical relocations needing native placement before arrangement.
    #[serde(default)]
    pub transferred_windows: Vec<WindowId>,
    /// Space edited by a command whose target may differ from the command display.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_space: Option<SpaceId>,
}

#[must_use]
pub struct LayoutEventOutcome {
    pub response: EventResponse,
    pub(crate) app_rules: AppRuleOutcome,
}

impl std::ops::Deref for LayoutEventOutcome {
    type Target = EventResponse;

    fn deref(&self) -> &Self::Target { &self.response }
}

/// A scrolling layout's pass given every window's constraints (the core's records, in the
/// engine's shape) and the core's revision of them.
fn prepare_scrolling(
    constraints: &HashMap<WindowId, WindowLayoutConstraints>,
    revision: u64,
    system: &mut LayoutSystemKind,
    layout: LayoutId,
    screen: CGRect,
    gaps: &crate::common::config::GapSettings,
    shadow: crate::layout_engine::Shadow,
) {
    if let LayoutSystemKind::Scrolling(scrolling) = system {
        scrolling.prepare(layout, screen, constraints, Some(revision), gaps, shadow);
    }
}

/// Why a window is relocated: the core's policy, over the layout's directions and trees.
type WindowRelocation = rift_core::placement::Policy<Direction, LayoutSystemKind>;

pub struct LayoutEngine {
    /// The floating windows, their frames and the focused window (engine slice E2).
    floats: super::floating::EngineFloats,
    app_rules: AppRuleEngine,
    /// Every window's size constraints and each app's last reported minimum (engine slice E4).
    constraints: crate::roc_twin::TwinnedConstraints,
    workspaces: WorkspaceStore,
    layout_settings: LayoutSettings,
    /// Each Space's display and each display's last Space (engine slice E3).
    displays: crate::roc_twin::TwinnedDisplays,
    persistence: PersistenceState,
    /// Legacy strip commands report boundary excess; workspace arbitration lives here.
    scroll_boundary: Option<((VirtualWorkspaceId, LayoutId, Direction), f64)>,
    // Display-relocation recovery only; temporary absence never snapshots topology.
    /// Workspace arrangements kept for a departed display's return, and the reconcile batch
    /// (engine slice E3c).
    native: crate::roc_twin::TwinnedNative<NativeSnapshot>,
    // Windows a display departure moved to another display, by where they came from.
    /// Where a display departure moved windows from (engine slice E3b).
    evicted: crate::roc_twin::TwinnedEvictions,
    /// Each Space's layout passes, deciding which run the layout systems' shadows.
    shadow_passes: super::core_geometry::ShadowPasses,
}

/// A layout engine and the topology its workspaces start with, joined into the stores by
/// [`crate::model::Stores::joining`]: an engine loaded from a file brings the file's topology, a
/// new one none.
pub struct StartingLayout {
    pub(crate) engine: LayoutEngine,
    pub(crate) topology: crate::model::virtual_workspace::SavedTopology,
}

impl StartingLayout {
    /// A new engine, with no workspaces yet.
    pub fn new(
        virtual_workspace_config: &crate::common::config::VirtualWorkspaceSettings,
        layout_settings: &LayoutSettings,
    ) -> StartingLayout {
        StartingLayout {
            engine: LayoutEngine::new(virtual_workspace_config, layout_settings),
            topology: Default::default(),
        }
    }
}

/// A workspace's arrangement kept for a departed display's return (engine slice E3c): its layout
/// system's state as the cores hold it (never a live system), its active layout and the size it
/// was laid out for. Its windows are computed from the value.
#[derive(Clone, Debug)]
struct NativeSnapshot {
    system: super::systems::SystemSnapshot,
    layout: LayoutId,
    size: super::workspaces::Size,
}

impl rift_core::native_memory::Held<WindowId> for NativeSnapshot {
    fn windows(&self) -> Vec<WindowId> { self.system.windows(self.layout) }
}

impl NativeSnapshot {
    /// `workspace`'s arrangement, if it is laid out in a system that keeps one.
    fn of(workspace: &crate::model::VirtualWorkspace) -> Option<Self> {
        let super::workspaces::WorkspaceLayoutState::Laid { layout, size } = workspace.layout_state
        else {
            return None;
        };
        Some(NativeSnapshot {
            system: workspace.layout_system.snapshot()?,
            layout,
            size,
        })
    }

    /// The snapshot after `change`, as its system makes it (a scrolling camera's answer kept).
    fn updated(&self, change: WindowChange<'_>) -> Self {
        let mut live = self.system.clone().restored();
        live.update(change);
        let system = live.snapshot().expect("a snapshot's system keeps one");
        NativeSnapshot { system, ..self.clone() }
    }

    /// The live system and layout state it holds.
    fn restored(&self) -> (LayoutSystemKind, super::workspaces::WorkspaceLayoutState) {
        let state = super::workspaces::WorkspaceLayoutState::Laid {
            layout: self.layout,
            size: self.size,
        };
        (self.system.clone().restored(), state)
    }
}

pub(crate) struct WorkspaceLayoutQuerySnapshot {
    pub workspace_id: VirtualWorkspaceId,
    pub workspace_index: usize,
    pub is_active: bool,
    pub mode: LayoutMode,
    pub selected_window: Option<WindowId>,
    pub container_tree: rift_protocol::ContainerTreeNode,
}

impl LayoutEngine {
    pub fn focused_window(&self) -> Option<WindowId> { self.floats.focused() }

    pub(crate) fn apply_window_drop(
        &mut self,
        windows: Windows<'_>,
        request: crate::layout_engine::WindowDropRequest,
    ) -> bool {
        // A Space with no shown layout has no tile to drop onto.
        let Some((workspace, layout)) =
            self.workspaces.reading(windows).active_layout_for_space(request.space)
        else {
            return false;
        };
        match Self::dropping(&self.drop_arrangement(workspace)) {
            DropEdit::Refused => return false,
            DropEdit::Edit => {}
        }
        self.forget_native_layout_for_window_id(request.source);
        self.native.step(MemoryEvent::Forgotten(workspace));
        self.workspaces[workspace]
            .layout_system
            .edit(layout, LayoutEdit::Drop {
                source: request.source,
                target: request.target,
                action: request.action,
            })
            .changed()
    }

    /// Validate a prospective drop on a workspace-local tree before touching membership.
    /// The regular relocation and target-drop primitives perform the committed operation.
    /// One of the engine's display and departure choices, answered in its own kind: the Rust
    /// core's answer, and under `roc-core` the Roc core's, which decides (a difference, or an
    /// answer of another kind, reported; the Rust answer stands).
    fn displaying<A: rift_core::display_memory::DisplayAsk<VirtualWorkspaceId, SpaceId>>(
        ask: &A,
    ) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            use crate::roc_path::Word;
            let words = ask.question().map(Word::word, Word::word);
            let roc = rift_core_roc::displays::engine_display(words.clone());
            let rust_words = A::choice(&rust).map(|k| Some(k.word())).expect("words for every id");
            crate::roc_path::decided(
                &crate::roc_path::DISPLAYS,
                "engine_display",
                &[],
                &words,
                rust,
                &rust_words,
                Ok(roc),
                |roc| ask.of(roc.map(crate::roc_path::FromWord::from_word)?),
            )
        };
        rust
    }

    /// One of the engine's event routing questions, answered in its own kind: the Rust core's
    /// answer, and under `roc-core` the Roc core's word, which decides, the facts' payloads (a
    /// window, the layout found, a Space) moved into the variant it names. A different word is
    /// reported; one of another kind, or one the facts cannot fill, leaves the Rust answer.
    fn eventing<
        A: rift_core::routing::RouteAsk<
                Question = rift_core::event_routing::EventRouteQuestion,
                Choice = rift_core::event_routing::EventRouteChoice,
            >,
    >(
        ask: A,
    ) -> A::Answer {
        #[cfg(feature = "roc-core")]
        {
            let roc = rift_core_roc::event_routing::engine_event(ask.question());
            crate::roc_path::filled(&crate::roc_path::EVENTS, "engine_event", ask, roc)
        }
        #[cfg(not(feature = "roc-core"))]
        ask.answer()
    }

    /// One of the engine's routing questions, answered in its own kind: the Rust core's answer,
    /// and under `roc-core` the Roc core's word, which decides: the facts' payloads (a window, the
    /// layout found, a borrowed system) are moved into the variant it names. A different word is
    /// reported; one of another kind, or one the facts cannot fill, leaves the Rust answer.
    /// Payloads never cross.
    /// Whether a focus record holding `focused` is cleared as `leaving` windows go (a quitting
    /// app's, a removed one): the event routing's one decision for both.
    fn clears(focused: Option<WindowId>, leaving: impl Fn(WindowId) -> bool) -> bool {
        use rift_core::event_routing::{FocusAfterLeaving, FocusOwner, LeavingAsk};
        let owner = match focused {
            Some(window) if leaving(window) => FocusOwner::Leaving,
            Some(_) => FocusOwner::Remaining,
            None => FocusOwner::NoFocus,
        };
        Self::eventing(LeavingAsk(owner)) == FocusAfterLeaving::Clear
    }

    /// One of the configuration's choices, answered in its own kind: the Rust core's answer, and
    /// under `roc-core` the Roc core's, which decides (a difference, or an answer the facts cannot
    /// hold, reported; the Rust answer stands then).
    pub(crate) fn configuring<A: rift_core::rules::RulesAsk>(ask: &A) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            let question = ask.question();
            let roc = rift_core_roc::rules::engine_rules(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::RULES,
                "engine_rules",
                &[],
                &question,
                rust,
                &A::choice(rust),
                Ok(roc),
                |roc| ask.of(roc),
            )
        };
        rust
    }

    pub(crate) fn routing<
        A: rift_core::routing::RouteAsk<
                Question = rift_core::routing::RouteQuestion,
                Choice = rift_core::routing::RouteChoice,
            >,
    >(
        ask: A,
    ) -> A::Answer {
        #[cfg(feature = "roc-core")]
        {
            let roc = rift_core_roc::routing::engine_route(ask.question());
            crate::roc_path::filled(&crate::roc_path::ROUTES, "engine_route", ask, roc)
        }
        #[cfg(not(feature = "roc-core"))]
        ask.answer()
    }

    /// One of the engine's mode and restructuring choices, answered in its own kind: the Rust
    /// core's answer, and under `roc-core` the Roc core's, which decides (a difference, or an
    /// answer of another kind, reported; the Rust answer stands). A stack toggle's raised windows
    /// never cross back: Roc says whether to raise, and the engine puts the windows back.
    fn moding<A: rift_core::mode_switch::ModeAsk<WindowId>>(ask: &A) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            use crate::roc_path::{FromWord, Word};
            let words = ask.question().map(Word::word);
            let roc = rift_core_roc::mode_switch::engine_mode(words.clone());
            let rust_words =
                A::choice(&rust).try_map(|w| Some(w.word())).expect("a word per window");
            crate::roc_path::decided(
                &crate::roc_path::MODES,
                "engine_mode",
                &[],
                &words,
                rust,
                &rust_words,
                Ok(roc),
                |roc| ask.of(roc.try_map(WindowId::from_word)?),
            )
        };
        rust
    }

    /// One of the layout pass's floating geometry questions, answered in its own kind: the Rust
    /// core's answer, and under `roc-core` the Roc core's, which decides (a difference, or an
    /// answer of another kind, reported; the Rust answer stands).
    fn floating_geometry<A: rift_core::floats::GeometryAsk>(ask: &A) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            let question = ask.question();
            let roc = rift_core_roc::geometry::engine_geometry(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::GEOMETRY,
                "engine_geometry",
                &[],
                &question,
                rust,
                &A::choice(&rust),
                Ok(roc),
                |roc| ask.of(roc),
            )
        };
        rust
    }

    /// One of the engine's remaining placement choices (placement, the moves, assignment, the
    /// rule outcome, a floating frame), answered in its own kind: the Rust core's answer, and
    /// under `roc-core` the Roc core's, which decides. The layout and a rule's placement and
    /// resize never cross: Roc names the variant and the engine puts its payload back. A Roc
    /// answer of another kind, or naming a payload the engine does not hold, is a difference like
    /// any other (reported; the Rust answer stands).
    pub(crate) fn placing<A: PlaceAsk<WindowId, VirtualWorkspaceId>>(ask: &A) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            use crate::roc_path::Word;
            let words = ask.question().map(Word::word, Word::word);
            let roc = rift_core_roc::placement::engine_place(words.clone());
            let rust_words = A::choice(&rust)
                .map(|w| Some(w.word()), |k| Some(k.word()))
                .expect("words for every id");
            crate::roc_path::decided(
                &crate::roc_path::PLACEMENT,
                "engine_place",
                &[],
                &words,
                rust,
                &rust_words,
                Ok(roc),
                |roc| {
                    let roc = roc.map(
                        crate::roc_path::window_of_word,
                        crate::roc_path::FromWord::from_word,
                    )?;
                    ask.of(roc)
                },
            )
        };
        rust
    }

    /// One of the engine's drop choices, answered in its own kind: the Rust core's answer, and
    /// under `roc-core` the Roc core's, which decides. The payloads the engine holds (the place,
    /// the trees) never cross: Roc names the variant, and the engine puts its payload back. A Roc
    /// answer of another kind, or naming a payload the engine does not hold, is a difference like
    /// any other (reported; the Rust answer stands).
    pub(crate) fn dropping<A: DropAsk<WindowId, VirtualWorkspaceId, Direction>>(
        ask: &A,
    ) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            use super::systems::{core_direction, engine_direction};
            use crate::roc_path::Word;
            let words = ask.question().map(Word::word, Word::word, core_direction);
            let roc = rift_core_roc::placement::engine_drop(words.clone());
            let rust_words = A::choice(&rust)
                .map(|w| Some(w.word()), |k| Some(k.word()), core_direction)
                .expect("words for every id");
            crate::roc_path::decided(
                &crate::roc_path::PLACEMENT,
                "engine_drop",
                &[],
                &words,
                rust,
                &rust_words,
                Ok(roc),
                |roc| {
                    let roc = roc.map(
                        crate::roc_path::window_of_word,
                        crate::roc_path::FromWord::from_word,
                        engine_direction,
                    )?;
                    ask.of(roc)
                },
            )
        };
        rust
    }

    /// The layout family a tile drop onto `workspace` (the one its Space shows) reads.
    fn drop_arrangement(&self, workspace: VirtualWorkspaceId) -> Arrangement {
        match self.workspaces[workspace].layout_mode() {
            LayoutMode::Floating => Arrangement::Floating,
            _ => Arrangement::Tiled,
        }
    }

    /// What a drop request is checked against.
    fn drop_facts(
        &self,
        windows: Windows<'_>,
        drop: &crate::layout_engine::WorkspaceDropRequest,
    ) -> DropFacts<WindowId, VirtualWorkspaceId, Direction, (SpaceId, LayoutId)> {
        let destination = drop.workspace;
        let reading = self.workspaces.reading(windows);
        let source = (windows.workspace_for_window(drop.window))
            .filter(|&source| self.workspaces.workspaces.contains_key(source));
        let laid = match reading.workspace_space(destination) {
            None => Laid::NoSpace,
            Some(space) => match reading.active_layout(space, destination) {
                None => Laid::NoLayout,
                Some(layout) => Laid::Laid((space, layout)),
            },
        };
        let target = drop.target.map(|(target, action)| DropTarget {
            window: target,
            action,
            in_destination: windows.workspace_for_window(target) == Some(destination),
            floating: self.is_window_floating(target),
        });
        DropFacts {
            window: drop.window,
            source,
            destination,
            laid,
            floating: self.is_window_floating(drop.window),
            at: self.get_floating_position(destination, drop.window).map(core_rect),
            frame: drop.frame.map(core_rect),
            target,
        }
    }

    pub(crate) fn relocate_window_with_drop(
        &mut self,
        windows: &mut WindowsMut<'_>,
        drop: &crate::layout_engine::WorkspaceDropRequest,
    ) -> bool {
        let destination = drop.workspace;
        let plan = Self::dropping(&self.drop_facts(windows.read(), drop));
        let space = match plan {
            DropPlan::Refused(reason) => {
                debug!(?reason, window = ?drop.window, "drop refused");
                return false;
            }
            DropPlan::Float {
                frame,
                across,
                place: (space, _),
            } => {
                if !self.drop_across(
                    windows,
                    across,
                    (space, destination),
                    drop.window,
                    Edited::NoTree,
                ) {
                    return false;
                }
                windows.clear_floating_display_geometry(drop.window);
                self.store_floating_position(destination, drop.window, cg_rect(frame));
                space
            }
            DropPlan::Relocate { from, place: (space, _) } => {
                let across = Across::Into { from };
                if !self.drop_across(
                    windows,
                    across,
                    (space, destination),
                    drop.window,
                    Edited::NoTree,
                ) {
                    return false;
                }
                space
            }
            DropPlan::Target {
                target,
                action,
                across,
                place: (space, layout),
            } => {
                // The same prospective layout the preview showed (upstream #709).
                let Some((mut tree, before)) =
                    self.prospective_drop_tree(destination, layout, drop.window, target, action)
                else {
                    return false;
                };
                let kept = rift_core::placement::KeptAsk {
                    before,
                    after: tree.window_slot(layout, drop.window),
                };
                match Self::dropping(&kept) {
                    Kept::Unchanged => return false,
                    Kept::Moved => {}
                }
                tree.focus(layout, Focus::Select(drop.window)).handled;
                if !self.drop_across(
                    windows,
                    across,
                    (space, destination),
                    drop.window,
                    Edited::Tree(tree),
                ) {
                    return false;
                }
                space
            }
        };
        // The dropped window leaves its place: a floating focus on it goes, as on any leaving.
        if Self::clears(self.floats.focused(), |focused| focused == drop.window) {
            self.floats.set_focused(None);
        }
        self.workspaces.set_last_focused_window(
            &windows.core,
            space,
            destination,
            Some(drop.window),
        );
        true
    }

    /// A drop's move: into the destination by relocation (with the edited tree, if any), or
    /// within its own workspace by putting the edited tree in place.
    fn drop_across(
        &mut self,
        windows: &mut WindowsMut<'_>,
        across: Across<VirtualWorkspaceId>,
        (space, destination): (SpaceId, VirtualWorkspaceId),
        window: WindowId,
        edited: Edited<LayoutSystemKind>,
    ) -> bool {
        match (across, edited) {
            (Across::Into { from }, edited) => self.relocate_window_to_workspace(
                windows,
                from,
                (space, destination),
                window,
                WindowRelocation::Drop(edited),
            ),
            (Across::Same, Edited::Tree(tree)) => {
                self.native.step(MemoryEvent::Forgotten(destination));
                self.workspaces[destination].layout_system = tree;
                true
            }
            (Across::Same, Edited::NoTree) => true,
        }
    }

    /// Return the visible logical tiles eligible for drag targeting.
    /// Hidden members of stacked/grouped containers are excluded.
    pub(crate) fn drop_scene_windows(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        source: WindowId,
    ) -> Vec<WindowId> {
        if self.active_layout_mode_at(windows, space)
            == crate::layout_engine::SpaceLayout::Shows(LayoutMode::Floating)
        {
            return Vec::new();
        }
        let Some((workspace, layout)) =
            self.workspaces.reading(windows).active_layout_for_space(space)
        else {
            return Vec::new();
        };
        let system = &self.workspaces[workspace].layout_system;
        let mut windows = system.windows(layout, WindowQuery::Visible);
        for window in system.windows(layout, WindowQuery::Stack(source)) {
            if !windows.contains(&window) {
                windows.push(window);
            }
        }
        windows
    }

    pub(crate) fn drop_action_override(&self, windows: Windows<'_>, space: SpaceId) -> Override {
        let shown = self.workspaces.reading(windows).active_workspace(space).map(|workspace| {
            match self.workspaces[workspace].layout_system {
                LayoutSystemKind::Stack(_) => Arrangement::Stack,
                LayoutSystemKind::Floating(_) => Arrangement::Floating,
                _ => Arrangement::Tiled,
            }
        });
        Self::dropping(&rift_core::placement::OverrideAsk(shown))
    }

    pub(crate) fn drop_preview_frame(
        &self,
        core: &crate::model::virtual_workspace::CoreWorkspaces,
        space: SpaceId,
        source: WindowId,
        target: WindowId,
        action: crate::layout_engine::WindowDropAction,
        screen: CGRect,
        display_uuid: Option<&str>,
        stack_line: &crate::common::config::StackLineSettings,
    ) -> Option<DropPreview> {
        let (workspace, layout) = self.workspaces.active_layout_in(core, space)?;
        let system = &self.workspaces[workspace].layout_system;
        if !system.window_participates(source)
            || !system.window_participates(target)
            || !system.contains_window(layout, target)
        {
            return None;
        }
        let gaps = self.layout_settings.gaps.effective_for_display(display_uuid);
        let (mut system, before) =
            self.prospective_drop_tree(workspace, layout, source, target, action)?;
        // A drag preview is not a Space's layout pass.
        let shadow = crate::layout_engine::Shadow::outside_a_pass();
        prepare_scrolling(
            &self.constraint_records(),
            self.constraints.revision(),
            &mut system,
            layout,
            screen,
            &gaps,
            shadow,
        );
        let frame = self
            .project_arrangement(&system, layout, screen, &gaps, stack_line.reserve(), shadow)
            .into_iter()
            .find_map(|(window, frame)| (window == source).then_some(frame))?;
        Some(DropPreview {
            frame,
            same_slot: before.is_some() && system.window_slot(layout, source) == before,
        })
    }

    /// The layout a drop of `source` on `target` would leave, and `source`'s slot before it.
    /// A window from elsewhere (no slot) joins the layout first, as the drop adds it. The
    /// preview and the drop both build it here, so a drop lands where it was previewed.
    fn prospective_drop_tree(
        &self,
        workspace: VirtualWorkspaceId,
        layout: LayoutId,
        source: WindowId,
        target: WindowId,
        action: crate::layout_engine::WindowDropAction,
    ) -> Option<(LayoutSystemKind, Option<Vec<usize>>)> {
        let mut tree = self.workspaces[workspace].layout_system.preview_clone()?;
        let before = tree.window_slot(layout, source);
        if before.is_none() {
            tree.update(WindowChange::Add(layout, source, None));
        }
        let changed = tree.edit(layout, LayoutEdit::Drop { source, target, action }).changed();
        changed.then_some((tree, before))
    }

    pub(crate) fn source_move_neighbors(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        source: WindowId,
    ) -> [bool; 4] {
        let Some((workspace, layout)) =
            self.workspaces.reading(windows).active_layout_for_space(space)
        else {
            return [false; 4];
        };
        let baseline = &self.workspaces[workspace].layout_system;
        let directions = [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ];
        directions.map(|direction| match baseline {
            LayoutSystemKind::Traditional(system) => {
                system.can_move_window(layout, source, direction)
            }
            LayoutSystemKind::Bsp(system) => system.can_move_window(layout, source, direction),
            LayoutSystemKind::MasterStack(system) => {
                system.can_move_window(layout, source, direction)
            }
            LayoutSystemKind::Scrolling(system) => {
                system.can_move_window(layout, source, direction)
            }
            LayoutSystemKind::Stack(_) | LayoutSystemKind::Floating(_) => false,
        })
    }

    /// Resolve an optional workspace index and snapshot its layout for read-only consumers.
    pub(crate) fn query_workspace_layout(
        &self,
        windows: Windows<'_>,
        target: crate::model::virtual_workspace::WorkspaceTarget,
    ) -> Option<WorkspaceLayoutQuerySnapshot> {
        let workspace_id = target.id;
        let workspace = self.workspaces.workspaces.get(workspace_id)?;
        if self.workspaces.reading(windows).workspace_space(workspace_id) != Some(target.space) {
            return None;
        }
        let active = self.workspaces.reading(windows).active_workspace(target.space)?;
        let workspace_index =
            self.workspaces.reading(windows).workspace_index(target.space, workspace_id)?;
        let layout = workspace.active_layout()?;
        let selected_window = workspace.layout_system.selected_window(layout);
        let container_tree = workspace.layout_system.container_tree(layout);

        Some(WorkspaceLayoutQuerySnapshot {
            workspace_id,
            workspace_index,
            is_active: workspace_id == active,
            mode: workspace.layout_mode,
            selected_window,
            container_tree,
        })
    }

    pub(crate) fn calculate_workspace_layout(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        workspace_id: VirtualWorkspaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
    ) -> Vec<(WindowId, CGRect)> {
        let Some(layout) = self.workspaces.reading(windows).active_layout(space, workspace_id)
        else {
            return Vec::new();
        };
        // A query is not a Space's layout pass.
        self.calculate_arrangement(
            workspace_id,
            layout,
            screen,
            gaps,
            stack_line,
            crate::layout_engine::Shadow::outside_a_pass(),
        )
    }

    fn calculate_arrangement(
        &self,
        workspace_id: VirtualWorkspaceId,
        layout: LayoutId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
        shadow: crate::layout_engine::Shadow,
    ) -> Vec<(WindowId, CGRect)> {
        self.project_arrangement(
            &self.workspaces[workspace_id].layout_system,
            layout,
            screen,
            gaps,
            stack_line,
            shadow,
        )
    }

    fn project_arrangement(
        &self,
        system: &LayoutSystemKind,
        layout: LayoutId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
        shadow: crate::layout_engine::Shadow,
    ) -> Vec<(WindowId, CGRect)> {
        if let LayoutSystemKind::Scrolling(scrolling) = system {
            return scrolling.calculate_frames(
                layout,
                screen,
                &self.constraint_records(),
                Some(self.constraints.revision()),
                gaps,
                true,
                shadow,
            );
        }
        system.calculate_layout(
            layout,
            screen,
            self.layout_settings.stack.stack_offset,
            &self.constraint_records(),
            gaps,
            stack_line,
            shadow,
        )
    }

    fn switch_workspace_layout_mode(
        &mut self,
        window_store: Windows<'_>,
        space: SpaceId,
        workspace_id: VirtualWorkspaceId,
        mode: LayoutMode,
    ) -> bool {
        use rift_core::mode_switch::{
            Arrival, ModeSwitch, Selection, SwitchFacts, Unfloat, Widths,
        };
        let (listed, facts) = {
            let Some(workspace) =
                self.workspaces.reading(window_store).workspace_info(space, workspace_id)
            else {
                return false;
            };
            let old_layout = workspace.active_layout();
            let selected =
                old_layout.and_then(|layout| workspace.layout_system.selected_window(layout));
            let laid_out = old_layout
                .map(|layout| workspace.layout_system.windows(layout, WindowQuery::All))
                .unwrap_or_default();
            // Windows hidden by stack/group selection rejoin the new mode too.
            let mut unlaid: Vec<_> = window_store
                .workspace_windows(workspace_id)
                .into_iter()
                .filter(|wid| !laid_out.contains(wid))
                .collect();
            unlaid.sort();
            // No layout holds a floating window: every path that floats one takes it out of its
            // tree (docs/roc-fork.md, the floating toggle's fix).
            debug_assert!(
                !laid_out.iter().any(|w| self.floats.is_floating(*w)),
                "a layout holds no floating window"
            );
            let floating =
                unlaid.iter().copied().filter(|wid| self.floats.is_floating(*wid)).collect();
            let facts = SwitchFacts {
                current: core_mode(workspace.layout_mode),
                desired: core_mode(mode),
                laid_out: laid(laid_out, selected),
                unlaid,
                floating,
                widths: if self.layout_settings.scrolling.preserve_window_sizes {
                    Widths::Preserve
                } else {
                    Widths::Free
                },
            };
            (workspace_id, facts)
        };
        let plan = match Self::moding(&facts) {
            ModeSwitch::Unchanged => return false,
            ModeSwitch::Switch(plan) => plan,
        };
        self.forget_native_layout_for_workspace(workspace_id);

        if let Unfloat::Cleared(windows) = &plan.unfloat {
            for &wid in windows {
                self.floats.remove_floating(wid);
                self.floats.remove_window(wid);
            }
        }
        if plan.arrival == Arrival::Scrolling(Widths::Preserve) {
            for &wid in &plan.rejoin {
                self.preserve_scrolling_window_width(window_store, wid);
            }
        }

        // `listed` was found by the one lookup above (`workspace_info`). The reference it handed
        // back borrows the workspaces while the steps since needed the whole engine (native
        // memory, floats, widths), so the workspace is found again by that key: nothing in
        // between removes a workspace.
        let workspace = &mut self.workspaces[listed];
        let new_layout = workspace.replace_layout_mode(mode, &self.layout_settings);

        for wid in plan.rejoin {
            use rift_core::mode_switch::Rejoining;
            workspace.layout_system.update(WindowChange::Add(new_layout, wid, None));
            match Self::moding(&rift_core::mode_switch::RejoiningAsk {
                unavailable: window_store.is_temporarily_unavailable(wid),
            }) {
                Rejoining::SitsOut => {
                    workspace.layout_system.set_window_participation(wid, false);
                }
                Rejoining::Participates => {}
            }
        }

        if plan.arrival == Arrival::Spread
            && let LayoutSystemKind::Floating(system) = &mut workspace.layout_system
        {
            system.spread_initial_windows();
        }

        if let Selection::Restore(selected) = plan.selection {
            let _ = workspace.layout_system.focus(new_layout, Focus::Select(selected)).handled;
        }

        if let Arrival::Scrolling(_) = plan.arrival {
            self.sync_scrolling_widths_for_space(window_store, space);
        }

        true
    }

    fn response_for_raised_windows(raise_windows: Vec<WindowId>) -> EventResponse {
        if raise_windows.is_empty() {
            EventResponse::default()
        } else {
            EventResponse {
                changed: true,
                raise_windows,

                ..EventResponse::default()
            }
        }
    }

    fn toggle_orientation_for_system<S: LayoutSystem>(
        system: &mut S,
        layout: LayoutId,
        default_orientation: crate::common::config::StackDefaultOrientation,
    ) -> EventResponse {
        use rift_core::mode_switch::{OrientationEdit, Parent};
        let parent = if system.parent_of_selection_is_stacked(layout) {
            Parent::Stacked
        } else {
            Parent::Split
        };
        match Self::moding(&rift_core::mode_switch::OrientationAsk(parent)) {
            OrientationEdit::Restack => Self::response_for_raised_windows(
                system
                    .edit(layout, LayoutEdit::Group(GroupEdit::Stack(default_orientation)))
                    .into_windows(),
            ),
            OrientationEdit::Toggle => {
                system.edit(layout, LayoutEdit::ToggleOrientation).discard();
                EventResponse::default()
            }
        }
    }

    fn toggle_stack_for_workspace(
        &mut self,
        workspace_id: VirtualWorkspaceId,
        layout: LayoutId,
        default_orientation: crate::common::config::StackDefaultOrientation,
    ) -> EventResponse {
        use rift_core::mode_switch::{Selection, Toggled};
        let system = &mut self.workspaces[workspace_id].layout_system;
        let selected_window = system.selected_window(layout);
        let unstacked = system
            .edit(
                layout,
                LayoutEdit::Group(GroupEdit::Unstack(default_orientation)),
            )
            .into_windows();
        let raised_windows = match Self::moding(&rift_core::mode_switch::ToggledAsk(unstacked)) {
            Toggled::Raise(windows) => windows,
            Toggled::Next => {
                let stacked = system
                    .edit(layout, LayoutEdit::Group(GroupEdit::Stack(default_orientation)))
                    .into_windows();
                match Self::moding(&rift_core::mode_switch::ToggledAsk(stacked)) {
                    Toggled::Raise(windows) => windows,
                    Toggled::Next => system.windows(layout, WindowQuery::Visible),
                }
            }
        };

        let refocus = Self::moding(&rift_core::mode_switch::RefocusAsk {
            raised: raised_windows.clone(),
            selected: selected_window,
        });
        let mut response = Self::response_for_raised_windows(raised_windows);
        if let Selection::Restore(selected_window) = refocus
            && system.focus(layout, Focus::Select(selected_window)).handled
        {
            response.focus_window = Some(selected_window);
        }
        response
    }

    fn collect_group_containers_for_space(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
        selection_path_only: bool,
    ) -> Vec<GroupContainerInfo> {
        let Some((ws_id, layout_id)) =
            self.workspaces.reading(windows).active_layout_for_space(space)
        else {
            return Vec::new();
        };
        let stack_offset = self.layout_settings.stack.stack_offset;
        self.workspaces[ws_id].layout_system.collect_group_containers(
            layout_id,
            screen,
            stack_offset,
            &self.constraint_records(),
            gaps,
            stack_line,
            selection_path_only,
        )
    }
}

impl LayoutEngine {
    pub(crate) fn set_layout_settings(&mut self, windows: Windows<'_>, settings: &LayoutSettings) {
        if &self.layout_settings != settings {
            self.apply_layout_settings(windows, settings);
        }
    }

    // Hydrated systems carry saved settings even though the runtime settings
    // field starts at its default. Loading must apply the current configuration.
    fn apply_layout_settings(&mut self, windows: Windows<'_>, settings: &LayoutSettings) {
        self.native.step(MemoryEvent::Cleared);
        self.layout_settings = settings.clone();

        let spaces: HashMap<_, _> = windows.core.catalog().iter().copied().collect();
        for (id, ws) in self.workspaces.workspaces.iter_mut() {
            let display = spaces
                .get(&id)
                .and_then(|space| self.displays.display_of(*space))
                .map(String::as_str);
            ws.apply_layout_settings(settings, display);
        }
    }

    pub(crate) fn update_virtual_workspace_settings(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        settings: &crate::common::config::VirtualWorkspaceSettings,
        plan: crate::model::virtual_workspace::WorkspaceSettingsPlan,
    ) {
        let mode_changed = self.workspaces.settings.mode != settings.mode;
        let previous_modes: HashMap<_, _> = self
            .workspaces
            .reading(window_store.read())
            .catalog()
            .filter_map(|id| {
                let workspace = &self.workspaces[id];
                let view = self.workspaces.reading(window_store.read());
                let index = view.workspace_index(view.workspace_space(id)?, id)?;
                Some((
                    id,
                    self.workspaces.resolve_layout_mode_for_workspace(index, &workspace.name),
                ))
            })
            .collect();
        self.app_rules = AppRuleEngine::new(&settings.app_rules);
        self.workspaces
            .apply_settings(window_store, settings, &self.layout_settings, plan);

        // Changing namespace policy must preserve every existing layout tree.
        let ids: Vec<_> = self.workspaces.reading(window_store.read()).catalog().collect();
        for id in ids {
            let workspace = &self.workspaces[id];
            let view = self.workspaces.reading(window_store.read());
            let Some(space) = view.workspace_space(id) else {
                continue;
            };
            let Some(index) = view.workspace_index(space, id) else {
                continue;
            };
            let desired = self.workspaces.resolve_layout_mode_for_workspace(index, &workspace.name);
            let resettle = Self::moding(&rift_core::mode_switch::ResettleAsk {
                default: if mode_changed {
                    rift_core::mode_switch::DefaultMode::Changed
                } else {
                    rift_core::mode_switch::DefaultMode::Same
                },
                current: core_mode(workspace.layout_mode()),
                desired: core_mode(desired),
                previous: previous_modes.get(&id).copied().map(core_mode),
            });
            if resettle == rift_core::mode_switch::Resettle::Switch {
                self.switch_workspace_layout_mode(window_store.read(), space, id, desired);
            }
        }
        for space in self.workspaces.reading(window_store.read()).initialized_spaces() {
            self.sync_scrolling_widths_for_space(window_store.read(), space);
        }
    }

    /// What `space` shows: its active workspace's layout mode, or no workspace (never read as a
    /// default mode).
    pub(crate) fn active_layout_mode_at(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
    ) -> SpaceLayout {
        match self.workspaces.reading(windows).active_workspace(space) {
            Some(id) => SpaceLayout::Shows(self.workspaces[id].layout_mode()),
            None => SpaceLayout::NoWorkspace,
        }
    }

    pub(crate) fn focus_changes_geometry(&self, windows: Windows<'_>, space: SpaceId) -> bool {
        self.workspaces.reading(windows).active_layout_for_space(space).is_some_and(
            |(workspace, layout)| {
                let system = &self.workspaces[workspace].layout_system;
                matches!(
                    system,
                    LayoutSystemKind::Scrolling(_) | LayoutSystemKind::Floating(_)
                ) || system.parent_of_selection_is_stacked(layout)
            },
        )
    }

    pub(crate) fn layout_specific_animate_settings(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
    ) -> rift_core::rules::Animate {
        use rift_core::rules::Animated;
        let animated = match self.workspaces.reading(windows).active_workspace(space) {
            None => Animated::NoWorkspace,
            Some(ws_id) => match &self.workspaces[ws_id].layout_system {
                LayoutSystemKind::Scrolling(_) => {
                    Animated::Scrolling(self.layout_settings.scrolling.animate)
                }
                _ => Animated::OtherLayout,
            },
        };
        Self::configuring(&rift_core::rules::AnimateAsk(animated))
    }

    fn active_floating_windows_in_workspace(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
    ) -> Vec<WindowId> {
        self.workspaces
            .reading(window_store)
            .windows_in_active_workspace(window_store, space)
            .into_iter()
            .filter(|&window| self.is_floating_active(window_store, space, window))
            .collect()
    }

    /// Whether `window` is an active floating window on `space`: floating, in the Space's active
    /// workspace and available. Computed from the core's floating set and topology, never kept.
    fn is_floating_active(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        window: WindowId,
    ) -> bool {
        self.floats.is_floating(window)
            && self.is_active_workspace_window(window_store, space, window)
    }

    /// One of the engine's focus choices, answered in its own kind: the Rust core's answer, and
    /// under `roc-core` the Roc core's, which decides. A Roc answer of another kind is a
    /// difference like any other (reported; the Rust answer stands).
    fn focus<A: FocusAsk<WindowId, SpaceId>>(ask: A) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            use crate::roc_path::Word;
            let words = ask.question().map(Word::word, Word::word);
            let roc = rift_core_roc::focus::engine_focus(words.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "engine_focus",
                &[],
                &words,
                rust,
                &A::choice(rust)
                    .map(|w| Some(w.word()), |s| Some(s.word()))
                    .expect("words for every id"),
                Ok(roc),
                |roc| {
                    (roc.map(crate::roc_path::window_of_word, |s| Some(SpaceId::new(s))))
                        .and_then(A::of)
                },
            )
        };
        rust
    }

    /// One of the engine's switching choices, answered in its own kind: the Rust core's answer,
    /// and under `roc-core` the Roc core's, which decides. A Roc answer of another kind is a
    /// difference like any other (reported; the Rust answer stands).
    fn switching<A: WorkspaceAsk<VirtualWorkspaceId, SpaceId>>(ask: A) -> A::Answer {
        let rust = ask.answer();
        #[cfg(feature = "roc-core")]
        let rust = {
            use crate::roc_path::Word;
            let words = ask.question().map(Word::word, Word::word);
            let roc = rift_core_roc::workspaces::engine_switching(words);
            crate::roc_path::decided(
                &crate::roc_path::WORKSPACES,
                "engine_switching",
                &[],
                &words,
                rust,
                &A::choice(rust).map(|s| Some(s.word())).expect("a word for every Space"),
                Ok(roc),
                |roc| roc.map(|s| Some(SpaceId::new(s))).and_then(A::of),
            )
        };
        rust
    }

    fn preferred_focus_for_workspace(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        workspace_id: VirtualWorkspaceId,
        preferred_focus_window: Option<WindowId>,
    ) -> Option<WindowId> {
        let eligible = |window: WindowId| Eligible {
            window,
            belongs: window_store.workspace_for_window(window) == Some(workspace_id)
                && !window_store.is_temporarily_unavailable(window),
        };
        let workspace = &self.workspaces[workspace_id];
        let layout = workspace.active_layout();
        let facts = WorkspaceFocus {
            preferred: preferred_focus_window.map(eligible),
            last_focused: workspace.last_focused().map(eligible),
            selected: layout
                .and_then(|layout| workspace.layout_system.selected_window(layout))
                .map(eligible),
            visible: layout
                .map(|layout| workspace.layout_system.windows(layout, WindowQuery::Visible))
                .unwrap_or_default()
                .into_iter()
                .map(eligible)
                .collect(),
            floating: self.active_floating_windows_in_workspace(window_store, space),
            floating_last_focus: self.floats.last_focus(),
        };
        Self::focus(facts)
    }

    pub(crate) fn commit_workspace_focus(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        space: SpaceId,
        focus_window: Option<WindowId>,
    ) {
        let workspace = self.workspaces.reading(window_store.read()).active_workspace(space);
        let focus = focus_window.map(|window| Committed {
            window,
            belongs: workspace.is_some()
                && window_store.read().workspace_for_window(window) == workspace
                && !window_store.is_temporarily_unavailable(window),
            floating: self.floats.is_floating(window),
        });
        let record = Self::focus(RecordAsk {
            workspace: workspace.is_some(),
            focus,
        });
        match (record, workspace) {
            (FocusRecord::NoWorkspace, _) | (_, None) => self.floats.set_focused(None),
            (FocusRecord::Cleared, Some(workspace_id)) => {
                self.floats.set_focused(None);
                self.workspaces.set_last_focused_window(
                    window_store.core,
                    space,
                    workspace_id,
                    None,
                );
            }
            (FocusRecord::Floating(wid), Some(workspace_id)) => {
                self.floats.set_focused(Some(wid));
                self.workspaces.set_last_focused_window(
                    window_store.core,
                    space,
                    workspace_id,
                    Some(wid),
                );
                self.floats.set_last_focus(Some(wid));
            }
            (FocusRecord::Tiled(wid), Some(workspace_id)) => {
                self.floats.set_focused(Some(wid));
                self.workspaces.set_last_focused_window(
                    window_store.core,
                    space,
                    workspace_id,
                    Some(wid),
                );
                if let Some(layout) =
                    self.workspaces.reading(window_store.read()).active_layout(space, workspace_id)
                {
                    let _ = self.workspaces[workspace_id]
                        .layout_system
                        .focus(layout, Focus::Select(wid))
                        .handled;
                }
            }
        }
    }

    pub(crate) fn activate_workspace(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        space: SpaceId,
        workspace_id: VirtualWorkspaceId,
        preferred_focus_window: Option<WindowId>,
    ) -> EventResponse {
        if let rift_core::workspaces::Activate::Refused(why) =
            self.workspaces.set_active_workspace(window_store, space, workspace_id)
        {
            debug!(?why, ?workspace_id, ?space, "activation refused");
            return EventResponse::default();
        }

        EventResponse {
            changed: true,
            workspace_space: Some(space),
            focus_window: self.preferred_focus_for_workspace(
                window_store.read(),
                space,
                workspace_id,
                preferred_focus_window,
            ),
            raise_windows: vec![],

            ..EventResponse::default()
        }
    }

    fn switch_to_workspace_id(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        context: WorkspaceContext<'_>,
        id: VirtualWorkspaceId,
        preferred_focus_window: Option<WindowId>,
    ) -> EventResponse {
        let command_space = context.space;
        let shown_here =
            self.workspaces.reading(window_store.read()).active_workspace(command_space);
        let back_and_forth = self.workspaces.settings.workspace_auto_back_and_forth;
        match Self::switching(SwitchAsk {
            shown_here,
            target: id,
            back_and_forth,
        }) {
            Switch::Stay => EventResponse::default(),
            Switch::Back => self.switch_to_previous_workspace(window_store, context),
            Switch::Navigate => {
                self.navigate_to_workspace(window_store, command_space, id, preferred_focus_window)
            }
        }
    }

    fn switch_to_previous_workspace(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        context: WorkspaceContext<'_>,
    ) -> EventResponse {
        self.workspaces
            .reading(window_store.read())
            .previous_target(context)
            .map(|target| self.navigate_to_workspace(window_store, context.space, target.id, None))
            .unwrap_or_default()
    }

    fn navigate_to_workspace(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        command_space: SpaceId,
        id: VirtualWorkspaceId,
        preferred_focus_window: Option<WindowId>,
    ) -> EventResponse {
        let space = self
            .workspaces
            .reading(window_store.read())
            .workspace_space(id)
            .expect("a listed workspace has a Space");
        let shown_there = self.workspaces.reading(window_store.read()).active_workspace(space);
        if let rift_core::workspaces::Activate::Refused(why) =
            self.workspaces.set_active_workspace_from(window_store, command_space, id)
        {
            debug!(?why, ?id, "activation refused");
            return EventResponse::default();
        }
        let arrival = ArrivalAsk {
            shown_there,
            target: id,
            asked_from: command_space,
            its_space: space,
        };
        match Self::switching(arrival) {
            Arrival::Focus(space) => EventResponse {
                workspace_space: Some(space),
                focus_window: self.preferred_focus_for_workspace(
                    window_store.read(),
                    space,
                    id,
                    preferred_focus_window,
                ),
                ..EventResponse::default()
            },
            Arrival::Activate => {
                self.activate_workspace(window_store, space, id, preferred_focus_window)
            }
        }
    }

    fn filter_active_workspace_windows(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        mut windows: Vec<WindowId>,
    ) -> Vec<WindowId> {
        windows.retain(|&window| self.is_active_workspace_window(window_store, space, window));
        windows
    }

    fn filter_active_workspace_window(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        window: Option<WindowId>,
    ) -> Option<WindowId> {
        window.filter(|&window| self.is_active_workspace_window(window_store, space, window))
    }

    fn is_active_workspace_window(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        window: WindowId,
    ) -> bool {
        !window_store.is_temporarily_unavailable(window)
            && self
                .workspaces
                .reading(window_store)
                .is_window_in_active_workspace(space, window)
    }

    pub fn resize_selection(
        &mut self,
        ws_id: VirtualWorkspaceId,
        layout: LayoutId,
        resize_amount: f64,
    ) {
        self.forget_native_layout_for_workspace(ws_id);
        self.workspaces[ws_id]
            .layout_system
            .edit(layout, LayoutEdit::Resize {
                amount: resize_amount,
                orientation: ResizeOrientation::Horizontal,
            })
            .discard();
    }

    fn apply_focus_response(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        space: SpaceId,
        ws_id: VirtualWorkspaceId,
        layout: LayoutId,
        response: &EventResponse,
    ) {
        let Some(window) = response.focus_window else {
            return;
        };
        self.floats.set_focused(Some(window));
        // The window belongs to the Space's workspace: its focus is recorded floating or tiled.
        match Self::routing(rift_core::routing::BelongingAsk {
            window,
            floating: self.floats.is_floating(window),
        }) {
            rift_core::focus::Recorded::Floating(wid) => self.floats.set_last_focus(Some(wid)),
            rift_core::focus::Recorded::Tiled(wid) => {
                let _ =
                    self.workspaces[ws_id].layout_system.focus(layout, Focus::Select(wid)).handled;
                self.workspaces.set_last_focused_window(
                    &window_store.core,
                    space,
                    ws_id,
                    Some(wid),
                );
            }
        }
    }

    /// A directional focus from the command's located layout (`At`: the routing found it).
    fn move_focus_internal(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        At {
            space,
            workspace: ws_id,
            layout,
        }: At,
        visible_spaces: &[SpaceId],
        visible_space_frames: &HashMap<SpaceId, CGRect>,
        direction: Direction,
        is_floating: bool,
    ) -> EventResponse {
        let commit = |engine: &mut Self,
                      window_store: &mut WindowsMut<'_>,
                      (space, ws, layout),
                      window,
                      raise_windows| {
            let response = EventResponse {
                changed: true,
                focus_window: Some(window),
                raise_windows,
                ..Default::default()
            };
            engine.apply_focus_response(window_store, space, ws, layout, &response);
            response
        };
        let current = (space, ws_id, layout);
        let visible =
            |engine: &Self,
             windows: Windows<'_>,
             (space, ws, layout): (SpaceId, VirtualWorkspaceId, LayoutId)| {
                engine.filter_active_workspace_windows(
                    windows,
                    space,
                    engine.workspaces[ws].layout_system.windows(layout, WindowQuery::Visible),
                )
            };

        if is_floating {
            let windows = self.active_floating_windows_in_workspace(window_store.read(), space);
            use rift_core::focus::FloatingFocus;
            let cycled = Self::focus(CycleAsk {
                floating: windows,
                focused: self.floats.focused(),
                direction: super::systems::core_direction(direction),
            });
            let tiled = visible(self, window_store.read(), current);
            return match Self::routing(rift_core::routing::FloatingFocusAsk { cycled, tiled }) {
                FloatingFocus::Cycled(window) => {
                    commit(self, window_store, current, window, Vec::new())
                }
                FloatingFocus::Tiled { window, raise } => {
                    commit(self, window_store, current, window, raise)
                }
                FloatingFocus::Nowhere => EventResponse::default(),
            };
        }

        let system = &mut self.workspaces[ws_id].layout_system;
        let previous = system.selected_window(layout);
        let focus = system.focus(layout, Focus::Direction(direction));
        let landed = self.filter_active_workspace_window(window_store.read(), space, focus.window);
        match Self::routing(rift_core::routing::DirectionalAsk { landed, previous }) {
            rift_core::focus::Directional::Landed(window) => {
                let raise =
                    self.filter_active_workspace_windows(window_store.read(), space, focus.raise);
                return commit(self, window_store, current, window, raise);
            }
            rift_core::focus::Directional::Missed(rift_core::focus::Undo::Reselect(window)) => {
                self.workspaces[ws_id].layout_system.focus(layout, Focus::Select(window));
            }
            rift_core::focus::Directional::Missed(rift_core::focus::Undo::NothingSelected) => {}
        }
        let scrolling = matches!(
            self.workspaces[ws_id].layout_system,
            LayoutSystemKind::Scrolling(_)
        );
        let edge = EdgeAsk {
            direction: super::systems::core_direction(direction),
            scrolling,
        };
        if Self::focus(edge) == PastTheEdge::Stop {
            return EventResponse::default();
        }

        use rift_core::focus::{Neighbour, NeighbourRoute};
        let neighbour = match self.next_space_for_direction(
            space,
            direction,
            visible_spaces,
            visible_space_frames,
        ) {
            None => Neighbour::NoDisplay,
            Some(destination) => match self
                .workspaces
                .reading(window_store.read())
                .active_layout_for_space(destination)
            {
                None => Neighbour::NoLayout,
                Some((ws, layout)) => Neighbour::Layout((destination, ws, layout)),
            },
        };
        let entered = match Self::routing(rift_core::routing::NeighbourAsk(neighbour)) {
            NeighbourRoute::GiveUp => return EventResponse::default(),
            NeighbourRoute::Fallback => None,
            NeighbourRoute::Enter(target) => Some(target),
        };
        if let Some(target) = entered {
            let (destination, ws, layout) = target;
            let raise = visible(self, window_store.read(), target);
            let directional =
                self.workspaces[ws].layout_system.window_in_direction(layout, direction);
            let directional =
                self.filter_active_workspace_window(window_store.read(), destination, directional);
            let entry = EntryAsk {
                directional,
                visible: raise.clone(),
            };
            if let Some(window) = Self::focus(entry) {
                self.workspaces[ws].layout_system.focus(layout, Focus::Select(window));
                return commit(self, window_store, target, window, raise);
            }
        }

        let fallback = Self::focus(FallbackAsk {
            first_floating: self
                .active_floating_windows_in_workspace(window_store.read(), space)
                .first()
                .copied(),
            previous: self.filter_active_workspace_window(window_store.read(), space, previous),
            first_visible: visible(self, window_store.read(), current).first().copied(),
        });
        match fallback {
            Some(window) => commit(self, window_store, current, window, Vec::new()),
            None => EventResponse::default(),
        }
    }

    fn next_space_for_direction(
        &self,
        current_space: SpaceId,
        direction: Direction,
        visible_spaces: &[SpaceId],
        space_frames: &HashMap<SpaceId, CGRect>,
    ) -> Option<SpaceId> {
        use crate::layout_engine::core_rect;
        let current = core_rect(*space_frames.get(&current_space)?);
        let candidates: Vec<_> = (visible_spaces.iter())
            .filter(|&&space| space != current_space)
            .filter_map(|&space| Some((space, core_rect(*space_frames.get(&space)?))))
            .collect();
        Self::focus(SpaceAsk {
            current,
            direction: super::systems::core_direction(direction),
            candidates,
        })
    }

    // Explicit placement edits revoke recovery even when logical membership is unchanged.
    // Native reconciliation deliberately does not use this boundary.
    fn forget_native_layout_for_window_id(&mut self, wid: WindowId) {
        self.evicted.step(EvictionEvent::Forgotten(wid));
        self.edit_native_snapshots(wid, WindowChange::Remove(wid));
    }

    /// Every snapshot holding `window` edited by `change` through its system.
    fn edit_native_snapshots(&mut self, window: WindowId, change: WindowChange<'_>) {
        for workspace in self.native.holding(window) {
            let snapshot = self.native.get(workspace).expect("a snapshot it named").updated(change);
            self.native.step(MemoryEvent::Edited { workspace, snapshot });
        }
    }

    fn forget_native_layout_for_workspace(&mut self, workspace: VirtualWorkspaceId) {
        self.native.step(MemoryEvent::Forgotten(workspace));
        for window in self.evicted.landed_in(workspace) {
            self.forget_native_layout_for_window_id(window);
        }
    }

    pub(crate) fn forget_native_layout_for_window(&mut self, windows: Windows<'_>, wid: WindowId) {
        self.forget_native_layout_for_window_id(wid);
        if let Some(assignment) = windows.workspace_for_window(wid) {
            self.native.step(MemoryEvent::Forgotten(assignment));
        }
    }

    pub(crate) fn remember_native_departure(&mut self, windows: Windows<'_>, wid: WindowId) {
        let Some(assignment) = windows.workspace_for_window(wid) else {
            return;
        };
        let workspace = assignment;
        if !self.native.keeps(workspace, self.floats.is_floating(wid)) {
            return;
        }
        if let Some(snapshot) = NativeSnapshot::of(&self.workspaces[workspace]) {
            self.native.step(MemoryEvent::Kept { workspace, snapshot });
        }
    }

    pub(crate) fn begin_native_reconcile(
        &mut self,
        windows: Windows<'_>,
        moves: &[(WindowId, SpaceId)],
    ) {
        // Capture every source before the first arrival can modify another source tree.
        use rift_core::native_memory::{Move, Origin};
        for &(window, target) in moves {
            let origin = match windows.workspace_for_window(window) {
                None => Origin::Unassigned,
                Some(source) => Origin::On(
                    (self.workspaces.reading(windows).workspace_space(source))
                        .expect("a listed workspace has a Space"),
                ),
            };
            match Self::displaying(&rift_core::display_memory::MoveAsk { origin, target }) {
                Move::Departure => self.remember_native_departure(windows, window),
                Move::Within | Move::Unassigned => {}
            }
        }
        self.native.step(MemoryEvent::ReconcileBegan);
    }

    pub(crate) fn finish_native_reconcile(&mut self, windows: Windows<'_>) {
        for workspace in self.native.step(MemoryEvent::ReconcileEnded).waited() {
            self.restore_native_layout(windows, workspace, None);
        }
        // Forget windows that were closed, rekeyed or placed somewhere else since.
        for wid in self.evicted.stale(|wid| windows.workspace_for_window(wid)) {
            self.forget_native_layout_for_window_id(wid);
        }
    }

    /// Tells the evictions machine where a display departure moved `wid` from. Call after the
    /// window has been reassigned; `from` is its previous assignment.
    pub(crate) fn note_eviction(
        &mut self,
        windows: Windows<'_>,
        wid: WindowId,
        from: VirtualWorkspaceId,
    ) {
        use rift_core::evictions::{Landed, Recording, Source};
        let view = self.workspaces.reading(windows);
        let landed = windows.workspace_for_window(wid).map(|workspace| {
            let space = view.workspace_space(workspace).expect("a listed workspace has a Space");
            Landed {
                workspace,
                display: self.display_uuid_for_space(space).map(str::to_owned),
            }
        });
        // Where `from` is listed: its Space and its position there, found together.
        let source = match view
            .workspace_space(from)
            .and_then(|space| Some((space, view.workspaces_on(space).position(|id| id == from)?)))
        {
            None => Source::Unlisted,
            Some((space, ordinal)) => Source::Listed {
                ordinal: ordinal as u64,
                display: self.display_uuid_for_space(space).map(str::to_owned),
            },
        };
        match Self::eventing(rift_core::event_routing::RecordingAsk { landed, source }) {
            Recording::Refused(why) => debug!(?wid, ?why, "eviction not recorded"),
            Recording::Record { from, ordinal, landed } => {
                self.evicted.step(EvictionEvent::Evicted {
                    window: wid,
                    from,
                    ordinal,
                    landed: landed.workspace,
                    landed_on: landed.display,
                });
            }
        }
    }

    /// The workspace position `wid` was evicted from, if the display now showing `space` is the
    /// one it was evicted from and nothing has placed the window elsewhere since.
    pub(crate) fn eviction_ordinal(
        &self,
        windows: Windows<'_>,
        wid: WindowId,
        space: SpaceId,
    ) -> Option<usize> {
        let showing = self.displays.display_of(space);
        let ordinal = self.evicted.ordinal(wid, windows.workspace_for_window(wid), showing)?;
        Some(ordinal as usize)
    }

    /// Consume recovery only after native reassignment has succeeded, including a fallback.
    pub(crate) fn take_eviction(&mut self, wid: WindowId) -> Option<usize> {
        let ordinal = self.evicted.get(wid).map(|record| record.ordinal as usize);
        self.evicted.step(EvictionEvent::Forgotten(wid));
        ordinal
    }

    fn restore_native_layout(
        &mut self,
        windows: Windows<'_>,
        workspace: VirtualWorkspaceId,
        returning: Option<WindowId>,
    ) {
        let current = &self.workspaces[workspace];
        // The size travels with the facts: only a laid-out workspace is restored into, and its
        // plan hands back the size it is laid out at.
        let facts = match current.layout_state.laid() {
            None => Current::Unlaid,
            Some((layout, size)) => Current::Laid {
                candidates: (current.layout_system.windows(layout, WindowQuery::All).into_iter())
                    .map(|window| Candidate {
                        window,
                        in_workspace: windows
                            .workspace_for_window(window)
                            .or_else(|| windows.claim(window).and_then(|claim| claim.workspace()))
                            == Some(workspace),
                        present: windows.is_admitted(window)
                            || windows.is_temporarily_unavailable(window),
                        floating: self.floats.is_floating(window),
                    })
                    .collect(),
                at: size,
            },
        };
        let asked = MemoryEvent::RestoreAsked {
            workspace,
            returning,
            current: facts,
        };
        let MemoryAnswer::Restore(plan) = self.native.step(asked) else {
            return;
        };
        let size = plan.at;
        let (mut system, mut state) = plan.snapshot.restored();
        // Only a working copy is pruned: partial returns share one original arrangement.
        for &window in &plan.remove {
            system.update(WindowChange::Remove(window));
        }
        if let Some(layout) = state.active() {
            for &window in &plan.add {
                system.update(WindowChange::Add(layout, window, None));
            }
        }
        // Display recovery restores topology, never historical eligibility.
        for &window in &plan.ordered {
            system.set_window_participation(window, !windows.is_temporarily_unavailable(window));
        }
        state.ensure_active(size, &mut system);
        if let Some(focused) = self.floats.focused().filter(|window| plan.ordered.contains(window))
            && let Some(layout) = state.active()
        {
            system.focus(layout, Focus::Select(focused)).handled;
        }
        let current = &mut self.workspaces[workspace];
        current.layout_system = system;
        current.layout_state = state;
    }

    fn suspend_window(&mut self, window_store: Windows<'_>, wid: WindowId) -> bool {
        if let Some(assignment) = window_store.workspace_for_window(wid)
            && let Some(space) = self.workspaces.reading(window_store).workspace_space(assignment)
            && let Some(workspace) = self.workspaces.workspaces.get_mut(assignment)
        {
            let projected = workspace
                .active_layout()
                .is_some_and(|layout| workspace.layout_system.contains_window(layout, wid));
            let changed = (workspace.layout_system.set_window_participation(wid, false)
                && projected)
                || self.is_floating_active(window_store, space, wid);
            self.floats.focus_left(wid);
            return changed;
        }
        false
    }

    fn remove_window_internal(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        wid: WindowId,
        removal: rift_core::event_routing::Removal,
    ) -> bool {
        let projected = self.remove_window_layout_membership(window_store.read(), wid);
        match removal {
            rift_core::event_routing::Removal::KeepFloating => {}
            rift_core::event_routing::Removal::Full => {
                self.floats.remove_floating(wid);
                self.workspaces.remove_window(window_store, wid);
                self.floats.remove_window(wid);
                self.forget_persisted_window(wid);
            }
        }
        self.floats.focus_left(wid);
        projected.is_some()
    }

    fn remove_window_layout_membership(
        &mut self,
        window_store: Windows<'_>,
        wid: WindowId,
    ) -> Option<SpaceId> {
        use rift_core::event_routing::{Assignment, MembershipRemoval};
        let assignment = match window_store.workspace_for_window(wid).and_then(|workspace| {
            Some((
                workspace,
                self.workspaces.reading(window_store).workspace_space(workspace)?,
            ))
        }) {
            Some((workspace, space)) => Assignment::Known { workspace, space },
            None => Assignment::Unknown,
        };
        match Self::eventing(rift_core::event_routing::MembershipAsk(assignment)) {
            MembershipRemoval::FromItsTree { workspace, space } => {
                let entry = &mut self.workspaces[workspace];
                let projected = entry
                    .active_layout()
                    .is_some_and(|layout| entry.layout_system.contains_window(layout, wid));
                entry.layout_system.update(WindowChange::Remove(wid));
                if Self::clears(entry.last_focused(), |last| last == wid) {
                    entry.set_last_focused(None);
                }
                (projected || self.is_floating_active(window_store, space, wid)).then_some(space)
            }
            // The store may already have dropped the record (for example after WindowDestroyed).
            // Layout membership is only a projection, so every tree is scrubbed.
            MembershipRemoval::ScrubAll => {
                let active_space = self.space_with_window(window_store, wid);
                for workspace in self.workspaces.workspaces.values_mut() {
                    workspace.layout_system.update(WindowChange::RemoveAndRebalance(wid));
                    if Self::clears(workspace.last_focused(), |last| last == wid) {
                        workspace.set_last_focused(None);
                    }
                }
                active_space
            }
        }
    }

    /// What adding `wid`, observed on `space`, is decided from.
    fn addition_facts(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        wid: WindowId,
    ) -> AdditionFacts<VirtualWorkspaceId, LayoutId> {
        let reading = self.workspaces.reading(window_store);
        let workspace = reading.assigned_on(space, wid);
        AdditionFacts {
            admitted: window_store.is_admitted(wid),
            fullscreen_suspended: window_store.is_window_native_fullscreen_suspended(wid),
            workspace: workspace.and_then(|id| Some((id, self.family(id)?))),
            in_floats: self.floats.is_floating(wid),
            tree: workspace.and_then(|id| {
                let layout = reading.active_layout(space, id)?;
                let holds_window = self.workspaces[id].layout_system.contains_window(layout, wid);
                Some(Tree { layout, holds_window })
            }),
            preserve_widths: self.layout_settings.scrolling.preserve_window_sizes,
        }
    }

    fn add_window_to_layout(
        &mut self,
        window_store: Windows<'_>,
        space: SpaceId,
        wid: WindowId,
    ) -> bool {
        let addition = Self::placing(&self.addition_facts(window_store, space, wid));
        match addition {
            Addition::Skip(_) => false,
            Addition::Float { workspace } => {
                self.join_workspace(window_store, workspace, wid, |_| {})
            }
            Addition::Tile { workspace, insert } => {
                self.join_workspace(window_store, workspace, wid, |engine| {
                    engine.insert_added(window_store, space, workspace, wid, insert);
                })
            }
            Addition::IntoFloatingLayout { workspace, insert } => {
                self.join_workspace(window_store, workspace, wid, |engine| {
                    engine.floats.remove_floating(wid);
                    let insert = insert.with_width(|()| Width::AsIs);
                    engine.insert_added(window_store, space, workspace, wid, insert);
                })
            }
        }
    }

    /// An added window takes part in its workspace's layout (`insert` puts it in the tree):
    /// whether that changed it (it resumed, or its projected Space moved).
    fn join_workspace(
        &mut self,
        window_store: Windows<'_>,
        workspace: VirtualWorkspaceId,
        wid: WindowId,
        insert: impl FnOnce(&mut Self),
    ) -> bool {
        let active_space_before = self.projected_space_in(window_store, workspace, wid);
        let resumed = self.workspaces[workspace].layout_system.set_window_participation(wid, true);
        insert(self);
        resumed || self.projected_space_in(window_store, workspace, wid) != active_space_before
    }

    fn insert_added(
        &mut self,
        window_store: Windows<'_>,
        space: SpaceId,
        workspace: VirtualWorkspaceId,
        wid: WindowId,
        insert: Insert<LayoutId, Width>,
    ) {
        match insert {
            Insert::Present => {}
            Insert::Add { layout, width } => {
                self.keep_width(window_store, wid, width);
                self.workspaces[workspace]
                    .layout_system
                    .update(WindowChange::Add(layout, wid, None));
                self.restore_native_layout(window_store, workspace, Some(wid));
            }
            Insert::NoLayout => warn!(
                "No active layout for workspace {:?} on space {:?}; window {:?} not added to tree",
                workspace, space, wid
            ),
        }
    }

    fn preserve_scrolling_window_width(&mut self, window_store: Windows<'_>, wid: WindowId) {
        if let Some(window) = window_store.window(wid) {
            let frame = window.frame_monotonic().size;
            let observed = Self::observed_size(
                window.info.is_resizable,
                frame,
                window.info.min_size,
                window.info.max_size,
            );
            self.constraints.step(rift_core::constraints::ConstraintsEvent::WidthPreserved {
                window: wid,
                observed,
                width: frame.width,
            });
        }
    }

    fn remove_window_from_all_tiling_trees(&mut self, wid: WindowId) {
        for workspace in self.workspaces.workspaces.values_mut() {
            workspace.layout_system.update(WindowChange::Remove(wid));
        }
    }

    fn workspace_contains_window(&self, workspace_id: VirtualWorkspaceId, wid: WindowId) -> bool {
        let workspace = &self.workspaces[workspace_id];
        workspace
            .layout_state
            .active()
            .into_iter()
            .any(|layout| workspace.layout_system.contains_window(layout, wid))
    }

    fn active_workspace_contains_window(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        workspace_id: VirtualWorkspaceId,
        wid: WindowId,
    ) -> bool {
        self.workspaces
            .reading(windows)
            .active_layout(space, workspace_id)
            .is_some_and(|layout| {
                self.workspaces[workspace_id].layout_system.contains_window(layout, wid)
            })
    }

    fn projected_space_in(
        &self,
        windows: Windows<'_>,
        workspace: VirtualWorkspaceId,
        window: WindowId,
    ) -> Option<SpaceId> {
        let current = self.workspaces.workspaces.get(workspace)?;
        let view = self.workspaces.reading(windows);
        let space = view.workspace_space(workspace)?;
        let visible = view.active_workspace(space) == Some(workspace)
            && current
                .active_layout()
                .is_some_and(|layout| current.layout_system.contains_window(layout, window));
        (visible || self.is_floating_active(windows, space, window)).then_some(space)
    }

    pub(crate) fn space_with_window(&self, windows: Windows<'_>, wid: WindowId) -> Option<SpaceId> {
        self.workspaces
            .reading(windows)
            .catalog()
            .find_map(|id| self.projected_space_in(windows, id, wid))
    }

    fn active_workspace_id_and_name(
        &self,
        windows: Windows<'_>,
        space_id: SpaceId,
    ) -> Option<(crate::model::VirtualWorkspaceId, String)> {
        let workspace_id = self.workspaces.reading(windows).active_workspace(space_id)?;
        Some((workspace_id, self.workspaces[workspace_id].name.clone()))
    }

    pub(crate) fn update_space_display(
        &mut self,
        windows: Windows<'_>,
        space: SpaceId,
        display_uuid: Option<&str>,
    ) {
        use rift_core::display_memory::{Homed, Resync, ResyncAsk};
        let Some(uuid) = display_uuid else {
            // Hidden: no workspace takes the display as its home.
            let changed = self.displays.step(DisplayEvent::Hidden(space));
            match Self::displaying(&ResyncAsk { changed, rehomed: 0 }) {
                Resync::Resync => self.sync_scrolling_widths_for_space(windows, space),
                Resync::Unchanged => {}
            }
            return;
        };
        let on_space: Vec<_> = (self.workspaces.reading(windows).workspaces_on(space))
            .map(|id| {
                let homed = match self.workspaces[id].home.display() {
                    Some(_) => Homed::Homed,
                    None => Homed::Homeless,
                };
                (id, homed)
            })
            .collect();
        let rehomed = Self::displaying(&rift_core::display_memory::RehomedAsk(on_space));
        for &id in &rehomed {
            let workspace = &mut self.workspaces[id];
            workspace.home = workspace.home.rehomed(space, uuid.to_owned());
        }
        // An unresolved saved Space still needs this display's evidence.
        let last = if self.saved_space_is_unresolved(self.last_space_for_display_uuid(uuid)) {
            LastSpace::Hold
        } else {
            LastSpace::Follow
        };
        let changed = self.displays.step(DisplayEvent::Shown {
            space,
            display: uuid.to_owned(),
            last,
        });
        let resync = ResyncAsk {
            changed,
            rehomed: rehomed.len(),
        };
        match Self::displaying(&resync) {
            Resync::Resync => self.sync_scrolling_widths_for_space(windows, space),
            Resync::Unchanged => {}
        }
    }

    fn sync_scrolling_widths_for_space(&mut self, windows: Windows<'_>, space: SpaceId) {
        let display = self.display_uuid_for_space(space);
        let widths = self.layout_settings.scrolling.widths_for_display(display);
        for id in self.workspaces.reading(windows).workspaces_on(space).collect::<Vec<_>>() {
            if let LayoutSystemKind::Scrolling(system) = &mut self.workspaces[id].layout_system {
                system.update_width_settings(widths);
            }
        }
    }

    pub fn last_space_for_display_uuid(&self, display_uuid: &str) -> Option<SpaceId> {
        self.displays.last_space(display_uuid)
    }

    pub(crate) fn display_uuid_for_space(&self, space: SpaceId) -> Option<&str> {
        self.displays.display_of(space).map(String::as_str)
    }

    /// Move all per-space layout state from `old_space` to `new_space`.
    pub(crate) fn remap_space(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        old_space: SpaceId,
        new_space: SpaceId,
    ) {
        if old_space == new_space {
            return;
        }

        // Saved native arrangements are keyed by workspace; one for a deleted workspace
        // would no longer resolve.
        for deleted in self.workspaces.remap_space(window_store, old_space, new_space) {
            self.forget_workspace(deleted);
        }

        self.displays.step(DisplayEvent::Remapped { from: old_space, to: new_space });
    }

    /// Drop everything keyed by a workspace that no longer exists; one left behind would no
    /// longer resolve.
    fn forget_workspace(&mut self, workspace: VirtualWorkspaceId) {
        self.native.step(MemoryEvent::Forgotten(workspace));
        self.floats.remove_workspace(workspace);
        self.forget_persisted_workspace(workspace);
    }

    pub fn new(
        virtual_workspace_config: &crate::common::config::VirtualWorkspaceSettings,
        layout_settings: &LayoutSettings,
    ) -> Self {
        let workspaces = WorkspaceStore::new_with_config(virtual_workspace_config, layout_settings);

        LayoutEngine {
            floats: super::floating::EngineFloats::new(),
            app_rules: AppRuleEngine::new(&virtual_workspace_config.app_rules),
            constraints: Default::default(),
            workspaces,
            layout_settings: layout_settings.clone(),
            displays: Default::default(),
            persistence: PersistenceState::default(),
            scroll_boundary: None,
            native: Default::default(),
            evicted: Default::default(),
            shadow_passes: Default::default(),
        }
    }

    fn apply_app_rule_outcome(
        &mut self,
        window: WindowId,
        space: SpaceId,
        was_floating: bool,
        effects: AppRuleEffects,
        app_rule_outcome: &mut AppRuleOutcome,
    ) -> Option<(WindowId, VirtualWorkspaceId)> {
        use rift_core::placement::{FrameFacts, Named, RuleFrameAsk};
        let float = rift_core::placement::RuleFloatAsk {
            placement: effects.placement.kind(),
            earlier: effects.earlier,
            was_floating,
        };
        let floated = Self::placing(&float);
        match floated {
            RuleFloat::Float => self.floats.add_floating(window),
            RuleFloat::Unfloat => self.floats.remove_floating(window),
            RuleFloat::Keep => {}
        }
        fn named<T>(request: Option<T>) -> Named<T> {
            match request {
                Some(request) => Named::Named(request),
                None => Named::Nothing,
            }
        }
        let facts = match effects.placement.kind() {
            rift_core::rules::RulePlacement::Floating => {
                FrameFacts::Floating(named(effects.floating_placement(window, space)))
            }
            rift_core::rules::RulePlacement::Tiled => FrameFacts::Tiled {
                resize: named(effects.tiled_resize(window, space)),
                // The float decision's own answer: the window floats exactly when it floats it.
                floats: floated == RuleFloat::Float,
            },
        };
        app_rule_outcome.frame = Self::placing(&RuleFrameAsk(facts));

        match effects.focus {
            rift_core::rules::Focus::Take => Some((window, effects.workspace_id)),
            rift_core::rules::Focus::Leave => None,
        }
    }

    pub(crate) fn apply_app_rule_resize(
        &mut self,
        windows: Windows<'_>,
        resize: AppRuleResize,
        old_frame: CGRect,
        new_frame: CGRect,
        screen_frame: CGRect,
        display_uuid: Option<&str>,
    ) {
        self.constraints.step(rift_core::constraints::ConstraintsEvent::WidthSet {
            window: resize.window,
            width: new_frame.size.width,
        });
        let Some(layout) = self
            .workspaces
            .reading(windows)
            .active_layout(resize.space, resize.workspace_id)
        else {
            return;
        };
        let gaps = self.layout_settings.gaps.effective_for_display(display_uuid);
        let previous_selection =
            self.workspaces[resize.workspace_id].layout_system.selected_window(layout);
        let tree = &mut self.workspaces[resize.workspace_id].layout_system;
        let _ = tree.focus(layout, Focus::Select(resize.window)).handled;
        tree.update(WindowChange::Resize {
            layout,
            window: resize.window,
            old: old_frame,
            new: new_frame,
            screen: screen_frame,
            gaps: &gaps,
        });
        if let Some(previous) = previous_selection.filter(|window| *window != resize.window) {
            let _ = tree.focus(layout, Focus::Select(previous)).handled;
        }
    }

    pub(crate) fn debug_tree(&self, windows: Windows<'_>, space: SpaceId) {
        self.debug_tree_desc(windows, space, "", false);
    }

    pub(crate) fn debug_tree_desc(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        desc: &'static str,
        print: bool,
    ) {
        if let Some(workspace_id) = self.workspaces.reading(windows).active_workspace(space) {
            if let Some(layout) =
                self.workspaces.reading(windows).active_layout(space, workspace_id)
            {
                if print {
                    println!(
                        "Tree {desc}\n{}",
                        self.workspaces[workspace_id].layout_system.draw_tree(layout).trim()
                    );
                } else {
                    debug!(
                        "Tree {desc}\n{}",
                        self.workspaces[workspace_id].layout_system.draw_tree(layout).trim()
                    );
                }
            } else {
                debug!("No layout for workspace {workspace_id:?} on space {space:?}");
            }
        } else {
            debug!("No active workspace for space {space:?}");
        }
    }

    /// Lifecycle additions restore participation, never logical ownership.
    fn normalize_event(&self, windows: Windows<'_>, event: LayoutEvent) -> LayoutEvent {
        match event {
            LayoutEvent::WindowAdded(space, window) => {
                use rift_core::event_routing::Home;
                let home = windows
                    .workspace_for_window(window)
                    .and_then(|workspace| {
                        self.workspaces.reading(windows).workspace_space(workspace)
                    })
                    .map_or(Home::Unknown, Home::Known);
                LayoutEvent::WindowAdded(
                    Self::eventing(rift_core::event_routing::AddedAsk { reported: space, home }),
                    window,
                )
            }
            event => event,
        }
    }

    pub(crate) fn handle_event(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        event: LayoutEvent,
    ) -> LayoutEventOutcome {
        let event = self.normalize_event(window_store.read(), event);
        let mut app_rules = AppRuleOutcome::default();
        let response = self.handle_event_inner(window_store, event, &mut app_rules);
        LayoutEventOutcome { response, app_rules }
    }

    fn handle_event_inner(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        event: LayoutEvent,
        app_rule_outcome: &mut AppRuleOutcome,
    ) -> EventResponse {
        debug!(?event);
        // Claims keep a nonparticipating canonical slot until release. Ordinary
        // observations cannot reactivate it; destruction ends the claim first.
        {
            use rift_core::event_routing::{ClaimState, Gate, Subject};
            let subject = match &event {
                LayoutEvent::WindowAdded(_, wid)
                | LayoutEvent::WindowSuspended(wid)
                | LayoutEvent::WindowRemoved(wid)
                | LayoutEvent::WindowObserved(
                    _,
                    ResolvedWindow {
                        info: WindowLayoutInfo { window_id: wid, .. },
                        ..
                    },
                ) => Subject::Window(if window_store.read().is_claimed(*wid) {
                    ClaimState::Held
                } else {
                    ClaimState::Free
                }),
                _ => Subject::Other,
            };
            if Self::eventing(rift_core::event_routing::GateAsk(subject)) == Gate::ClaimHeld {
                return EventResponse::default();
            }
        }
        match event {
            LayoutEvent::SpaceExposed(space, size) => {
                self.debug_tree(window_store.read(), space);

                self.ensure_workspace_layouts(window_store, space, size);
            }
            #[cfg(test)]
            LayoutEvent::TestWindowsObserved(space, windows, app_info) => {
                let (app_bundle_id, app_name) = app_info.as_ref().map_or((None, None), |app| {
                    (app.bundle_id.as_deref(), app.localized_name.as_deref())
                });
                let mut response = EventResponse::default();
                for info in windows {
                    if window_store.window(info.window_id).is_none() {
                        let _ = self.observe_window_for_persistence(
                            window_store,
                            space,
                            info.window_id,
                            info.title.as_deref(),
                            info.current_size,
                            app_bundle_id,
                        );
                    }
                    let Ok(Some(AppRuleResult::Managed(effects))) = self
                        .assign_window_with_app_info(
                            window_store,
                            info.window_id,
                            space,
                            WindowRuleContext {
                                app_bundle_id,
                                app_name,
                                window_title: info.title.as_deref(),
                                ax_role: info.ax_role.as_deref(),
                                ax_subrole: info.ax_subrole.as_deref(),
                                window_tags: None,
                            },
                            false,
                        )
                    else {
                        continue;
                    };
                    let next = self.handle_event_inner(
                        window_store,
                        LayoutEvent::WindowObserved(space, ResolvedWindow { info, effects }),
                        &mut AppRuleOutcome::default(),
                    );
                    response.changed |= next.changed;
                    response.raise_windows.extend(next.raise_windows);
                    response.focus_window = next.focus_window.or(response.focus_window);
                    response.boundary_hit = next.boundary_hit.or(response.boundary_hit);
                }
                return response;
            }
            LayoutEvent::WindowObserved(_, ResolvedWindow { info, effects }) => {
                let space = self
                    .workspaces
                    .reading(window_store.read())
                    .workspace_space(effects.workspace_id)
                    .expect("a listed workspace has a Space");
                self.debug_tree(window_store.read(), space);
                let wid = info.window_id;
                // A rule window that reports no minimum yet takes its app's last one (the
                // constraints machine decides).
                self.constraints.step(rift_core::constraints::ConstraintsEvent::Observed {
                    window: wid,
                    app: wid.pid,
                    respect_min_size: effects.min_size == rift_core::rules::MinSize::Respect,
                    observed: Self::observed_size(
                        info.is_resizable,
                        info.current_size,
                        info.min_size,
                        info.max_size,
                    ),
                });

                use rift_core::event_routing::{
                    Floats, LayoutChange, Mark, Outcome, Preserve, RuleFocus, RuleFocusRoute,
                    Scrub, Settle, Showing, Source,
                };
                let target_workspace = effects.workspace_id;
                let source_workspace = effects.source_workspace;
                let projected_space_before = source_workspace.map_or_else(
                    || self.space_with_window(window_store.read(), wid),
                    |id| self.projected_space_in(window_store.read(), id, wid),
                );
                let was_floating = self.floats.is_floating(wid);
                // The rule's focus request, read once.
                let focus = self
                    .apply_app_rule_outcome(wid, space, was_floating, effects, app_rule_outcome)
                    .map_or(RuleFocus::NoRequest, RuleFocus::Requested);

                // Workspace policy owns floating behavior without a global flag.
                // Rule reapplication must not remove these windows from their groups.
                let target_mode = system_mode(&self.workspaces[target_workspace].layout_system);
                if Self::eventing(rift_core::event_routing::MarkAsk(target_mode))
                    == Mark::ClearFloating
                {
                    self.floats.remove_floating(wid);
                }
                let floats = if self.floats.is_floating(wid) {
                    Floats::Floats
                } else {
                    Floats::Tiles
                };
                use rift_core::event_routing::ObservedSource;
                let observed = Self::eventing(rift_core::event_routing::ObservedSourceAsk {
                    source: source_workspace,
                    target: target_workspace,
                });
                let relocated = match observed {
                    ObservedSource::Elsewhere(source) => self.relocate_window_to_workspace(
                        window_store,
                        source,
                        (space, target_workspace),
                        wid,
                        WindowRelocation::Observed,
                    ),
                    ObservedSource::Here | ObservedSource::Discovered => false,
                };
                let outcome = if relocated {
                    Outcome::Relocated
                } else {
                    Outcome::Stayed {
                        source: match observed {
                            ObservedSource::Elsewhere(_) | ObservedSource::Here => Source::Known,
                            ObservedSource::Discovered => Source::Discovered,
                        },
                        floats,
                        focus: focus.word(),
                    }
                };
                let mut membership_changed = relocated;
                if let Settle::Stayed { scrub, preserve } =
                    Self::eventing(rift_core::event_routing::SettleAsk(outcome))
                {
                    match scrub {
                        Scrub::Untouched => {}
                        Scrub::FromTarget => {
                            membership_changed |=
                                self.workspace_contains_window(target_workspace, wid);
                            self.workspaces[target_workspace]
                                .layout_system
                                .update(WindowChange::Remove(wid));
                        }
                        // Initial discovery and snapshot recovery have no authoritative source
                        // projection: the scrub runs at that boundary only.
                        Scrub::AllButTarget | Scrub::All => {
                            let ids: Vec<_> =
                                self.workspaces.reading(window_store.read()).catalog().collect();
                            for id in ids {
                                if scrub == Scrub::AllButTarget && id == target_workspace {
                                    continue;
                                }
                                membership_changed |= self.workspace_contains_window(id, wid);
                                self.workspaces[id].layout_system.update(WindowChange::Remove(wid));
                            }
                        }
                    }
                    let previous_selection = match preserve {
                        Preserve::LetGo => None,
                        Preserve::KeepSelection => self
                            .workspaces
                            .reading(window_store.read())
                            .active_layout(space, target_workspace)
                            .and_then(|layout| {
                                self.workspaces[target_workspace]
                                    .layout_system
                                    .selected_window(layout)
                            }),
                    };
                    let contained = self.active_workspace_contains_window(
                        window_store.read(),
                        space,
                        target_workspace,
                        wid,
                    );
                    membership_changed |=
                        self.add_window_to_layout(window_store.read(), space, wid);
                    membership_changed |= !contained
                        && self.active_workspace_contains_window(
                            window_store.read(),
                            space,
                            target_workspace,
                            wid,
                        );
                    use rift_core::event_routing::{Kept, Reselect};
                    let kept = match (
                        previous_selection,
                        self.workspaces
                            .reading(window_store.read())
                            .active_layout(space, target_workspace),
                    ) {
                        (Some(window), Some(layout))
                            if self.workspaces[target_workspace]
                                .layout_system
                                .contains_window(layout, window) =>
                        {
                            Kept::Held { window, layout }
                        }
                        (Some(_), Some(_)) => Kept::Gone,
                        _ => Kept::Nothing,
                    };
                    match Self::eventing(rift_core::event_routing::ReselectAsk(kept)) {
                        Reselect::Select { window, layout } => {
                            self.workspaces[target_workspace]
                                .layout_system
                                .focus(layout, Focus::Select(window))
                                .handled;
                        }
                        Reselect::Nothing => {}
                    }
                }
                membership_changed |=
                    self.projected_space_in(window_store.read(), target_workspace, wid)
                        != projected_space_before;

                let shown = self.workspaces.reading(window_store.read()).active_workspace(space);
                let focus = focus.map(|(window, workspace)| {
                    let showing = if shown == Some(workspace) {
                        Showing::RequestedWorkspace
                    } else {
                        Showing::Another
                    };
                    (window, workspace, showing)
                });
                let change = if membership_changed {
                    LayoutChange::Changed
                } else {
                    LayoutChange::Unchanged
                };
                match Self::eventing(rift_core::event_routing::RuleFocusAsk { focus, change }) {
                    RuleFocusRoute::Defer(window, workspace) => {
                        app_rule_outcome.workspace_focus =
                            Some(AppRuleWorkspaceFocus { window, space, workspace });
                        return EventResponse {
                            changed: membership_changed,
                            ..EventResponse::default()
                        };
                    }
                    RuleFocusRoute::Commit(window) => {
                        self.commit_workspace_focus(window_store, space, Some(window));
                        return EventResponse {
                            changed: membership_changed,
                            raise_windows: vec![window],
                            focus_window: Some(window),
                            ..EventResponse::default()
                        };
                    }
                    RuleFocusRoute::Changed => {
                        return EventResponse {
                            changed: true,
                            ..EventResponse::default()
                        };
                    }
                    RuleFocusRoute::Quiet => {}
                }
            }
            LayoutEvent::AppClosed(pid) => {
                // Each snapshot holding the app's windows, updated in the pass that finds it.
                let edited: Vec<_> = (self.native.snapshots())
                    .filter(|(_, snapshot)| snapshot.windows().iter().any(|w| w.pid == pid))
                    .map(|(workspace, snapshot)| {
                        (workspace, snapshot.updated(WindowChange::CloseApp(pid)))
                    })
                    .collect();
                for (workspace, snapshot) in edited {
                    self.native.step(MemoryEvent::Edited { workspace, snapshot });
                }
                let changed =
                    self.workspaces.reading(window_store.read()).layout_spaces().into_iter().any(
                        |space| {
                            self.workspaces
                                .reading(window_store.read())
                                .active_layout_for_space(space)
                                .is_some_and(|(workspace, layout)| {
                                    self.workspaces[workspace]
                                        .layout_system
                                        .has_windows_for_app(layout, pid)
                                })
                        },
                    );
                {
                    if Self::clears(self.floats.focused(), |wid| wid.pid == pid) {
                        self.floats.set_focused(None);
                    }
                }
                for (_, ws) in self.workspaces.workspaces.iter_mut() {
                    ws.layout_system.update(WindowChange::CloseApp(pid));
                    // Each workspace's last focus, as the quit reads it.
                    if Self::clears(ws.last_focused(), |wid| wid.pid == pid) {
                        ws.set_last_focused(None);
                    }
                }
                self.evicted.step(EvictionEvent::AppQuit(pid));
                self.floats.app_quit(pid);
                self.constraints.step(rift_core::constraints::ConstraintsEvent::AppQuit(pid));
                self.forget_persisted_app(pid);

                return EventResponse {
                    changed,
                    ..EventResponse::default()
                };
            }
            LayoutEvent::WindowAdded(space, wid) => {
                self.debug_tree(window_store.read(), space);
                return EventResponse {
                    changed: self.add_window_to_layout(window_store.read(), space, wid),
                    ..EventResponse::default()
                };
            }
            LayoutEvent::WindowRemoved(wid) => {
                self.forget_native_layout_for_window_id(wid);
                return EventResponse {
                    changed: self.remove_window_internal(
                        window_store,
                        wid,
                        rift_core::event_routing::Removal::Full,
                    ),
                    ..EventResponse::default()
                };
            }
            LayoutEvent::WindowSuspended(wid) => {
                return EventResponse {
                    changed: self.suspend_window(window_store.read(), wid),
                    ..EventResponse::default()
                };
            }
            LayoutEvent::WindowRemovedPreserveFloating(wid) => {
                return EventResponse {
                    changed: self.remove_window_internal(
                        window_store,
                        wid,
                        rift_core::event_routing::Removal::KeepFloating,
                    ),
                    ..EventResponse::default()
                };
            }
            LayoutEvent::WindowFocused(space, wid) => {
                use rift_core::event_routing::{
                    FocusNow, FocusedRoute, Placement, Report, SelectMove, SelectionAt,
                };
                let placement = if window_store.is_temporarily_unavailable(wid) {
                    Placement::Unavailable
                } else if self.floats.is_floating(wid) {
                    Placement::Floating(wid)
                } else {
                    match self
                        .workspaces
                        .reading(window_store.read())
                        .active_layout_for_space(space)
                    {
                        None => Placement::NoLayout,
                        Some((workspace, layout)) => {
                            let system = &self.workspaces[workspace].layout_system;
                            if !system.contains_window(layout, wid) {
                                Placement::NotInLayout
                            } else {
                                Placement::InLayout {
                                    window: wid,
                                    at: At { space, workspace, layout },
                                    focused: if self.floats.focused() == Some(wid) {
                                        FocusNow::AlreadyFocused
                                    } else {
                                        FocusNow::NotFocused
                                    },
                                    selection: if system.selected_window(layout) == Some(wid) {
                                        SelectionAt::IsThisWindow
                                    } else if system.selection_contains_window(layout, wid) {
                                        SelectionAt::Contains
                                    } else {
                                        SelectionAt::Elsewhere
                                    },
                                    mode: system_mode(system),
                                }
                            }
                        }
                    }
                };
                match Self::eventing(rift_core::event_routing::FocusedAsk(placement)) {
                    FocusedRoute::Unavailable => return EventResponse::default(),
                    FocusedRoute::Floating(wid) => {
                        self.floats.set_focused(Some(wid));
                        self.floats.set_last_focus(Some(wid));
                    }
                    FocusedRoute::NotInLayout => {
                        warn!(
                            "WindowFocused ignored: wid={:?} not in active layout for space {:?}",
                            wid, space
                        );
                        return EventResponse::default();
                    }
                    FocusedRoute::NoLayout => warn!(
                        "No active workspace/layout for focused window {:?} on space {:?}",
                        wid, space
                    ),
                    FocusedRoute::Tiled {
                        window,
                        at: At { space, workspace, layout },
                        select,
                        report,
                    } => {
                        self.floats.set_focused(Some(window));
                        if select == SelectMove::Move {
                            let _ = self.workspaces[workspace]
                                .layout_system
                                .focus(layout, Focus::Select(window))
                                .handled;
                        }
                        self.workspaces.set_last_focused_window(
                            &window_store.core,
                            space,
                            workspace,
                            Some(window),
                        );
                        return EventResponse {
                            changed: report == Report::Changed,
                            ..EventResponse::default()
                        };
                    }
                }
            }
            LayoutEvent::WindowResized {
                wid,
                old_frame,
                new_frame,
                screens,
            } => {
                // Native departure no longer suspends logical availability. Its
                // ordered-out transition frames still cannot edit the saved split.
                use rift_core::event_routing::{Ordered, Resized};
                let ordered = if window_store
                    .read()
                    .record(wid)
                    .is_some_and(|r| r.visibility() == WindowVisibility::Hidden)
                {
                    Ordered::OrderedOut
                } else {
                    Ordered::Visible
                };
                if Self::eventing(rift_core::event_routing::ResizedAsk(ordered))
                    == Resized::IgnoredWhileHidden
                {
                    return EventResponse::default();
                }
                self.constraints.step(rift_core::constraints::ConstraintsEvent::WidthSet {
                    window: wid,
                    width: new_frame.size.width,
                });
                for (space, screen_frame, display_uuid) in screens.iter() {
                    let rift_core::routing::Placed::Act(At { workspace: ws_id, layout, .. }) =
                        rift_core::routing::placed(self.located_place(window_store.read(), *space))
                    else {
                        debug!(
                            "No active workspace/layout for resized window {:?} on space {:?}; skipping",
                            wid, space
                        );
                        continue;
                    };
                    let gaps =
                        self.layout_settings.gaps.effective_for_display(display_uuid.as_deref());
                    self.workspaces[ws_id].layout_system.update(WindowChange::Resize {
                        layout,
                        window: wid,
                        old: old_frame,
                        new: new_frame,
                        screen: *screen_frame,
                        gaps: &gaps,
                    });
                }
            }
        }
        EventResponse::default()
    }

    /// The focused window, as routing reads it.
    fn focus_fact(&self) -> rift_core::routing::Focus<WindowId> {
        use rift_core::routing::Focus;
        match self.floats.focused() {
            None => Focus::Unfocused,
            Some(wid) if self.floats.is_floating(wid) => Focus::Floating(wid),
            Some(wid) => Focus::Tiled(wid),
        }
    }

    /// Where `space`'s workspace's layout is, or what is missing (no log: the caller says why).
    fn located_place(&self, windows: Windows<'_>, space: SpaceId) -> rift_core::routing::Place<At> {
        use rift_core::routing::Place;
        let Some(workspace) = self.workspaces.reading(windows).active_workspace(space) else {
            return Place::SpaceShowsNoWorkspace;
        };
        let Some(layout) = self.workspaces.reading(windows).active_layout(space, workspace) else {
            return Place::WorkspaceHasNoLayout;
        };
        Place::Layout(At { space, workspace, layout })
    }

    /// Where a command on `space` acts: its workspace's layout, or what is missing.
    fn command_place(
        &self,
        windows: Windows<'_>,
        space: Option<SpaceId>,
    ) -> rift_core::routing::Place<At> {
        use rift_core::routing::Place;
        let Some(space) = space else {
            return Place::NoCommandSpace;
        };
        let Some(workspace) = self.workspaces.reading(windows).active_workspace(space) else {
            warn!("No active virtual workspace for space {:?}", space);
            return Place::SpaceShowsNoWorkspace;
        };
        let Some(layout) = self.workspaces.reading(windows).active_layout(space, workspace) else {
            warn!(
                "No active layout for workspace {:?} on space {:?}; command ignored",
                workspace, space
            );
            return Place::WorkspaceHasNoLayout;
        };
        Place::Layout(At { space, workspace, layout })
    }

    pub(crate) fn handle_command(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        space: Option<SpaceId>,
        visible_spaces: &[SpaceId],
        visible_space_frames: &HashMap<SpaceId, CGRect>,
        command: LayoutCommand,
    ) -> EventResponse {
        use rift_core::routing::{Forget, Scroll};
        let kind = command_kind(&command);
        if Self::routing(rift_core::routing::ForgetsAsk(kind)) == Forget::Workspace
            && let Some(workspace) = space.and_then(|space| {
                self.workspaces.reading(window_store.read()).active_workspace(space)
            })
        {
            self.forget_native_layout_for_workspace(workspace);
        }
        if Self::routing(rift_core::routing::ScrollAsk(kind)) == Scroll::Reset {
            self.scroll_boundary = None;
        }
        if let Some(space) = space {
            if let Some(ws_id) =
                self.workspaces.reading(window_store.read()).active_workspace(space)
            {
                if let Some(layout) =
                    self.workspaces.reading(window_store.read()).active_layout(space, ws_id)
                {
                    debug!(
                        "Tree:\n{}",
                        self.workspaces[ws_id].layout_system.draw_tree(layout).trim()
                    );
                    debug!(selection_window = ?self.workspaces[ws_id].layout_system.selected_window(layout));
                } else {
                    debug!("No active layout for workspace {:?} on space {:?}", ws_id, space);
                }
            } else {
                debug!("No active workspace for space {:?}", space);
            }
        }
        let focus = self.focus_fact();
        let is_floating = matches!(focus, rift_core::routing::Focus::Floating(_));
        debug!(focused = ?self.floats.focused(), last_floating_focus = ?self.floats.last_focus(), ?is_floating);

        use rift_core::routing::{
            Cycle, FocusFloating, ModeCommand, Placed, Select, SelectCommand,
        };
        let place = self.command_place(window_store.read(), space);

        match command {
            LayoutCommand::MoveStackTab { window, target } => {
                let window = WindowId::new(window.pid, window.idx);
                let target = WindowId::new(target.pid, target.idx);
                self.move_stack_tab(window_store, visible_spaces, window, target)
            }
            LayoutCommand::ToggleWindowFloating => self.toggle_float(
                window_store,
                visible_space_frames,
                focus,
                ToggleWindowFloatingOptions::default(),
            ),
            LayoutCommand::ToggleWindowFloatingWithOptions(options) => {
                self.toggle_float(window_store, visible_space_frames, focus, options)
            }
            LayoutCommand::ToggleFullscreen => {
                self.toggle_fullscreen(window_store, focus, place, FloatingFullscreenKind::Full)
            }
            LayoutCommand::ToggleFullscreenWithinGaps => self.toggle_fullscreen(
                window_store,
                focus,
                place,
                FloatingFullscreenKind::WithinGaps,
            ),

            LayoutCommand::ToggleFocusFloating => {
                let (
                    At {
                        space,
                        workspace: workspace_id,
                        layout,
                    },
                    raised,
                    selection,
                ) = match Self::routing(rift_core::routing::FocusFloatingAsk { focus, place }) {
                    FocusFloating::Refused(_) => return EventResponse::default(),
                    FocusFloating::ToTiled(at) => {
                        let system = &self.workspaces[at.workspace].layout_system;
                        let visible = system.windows(at.layout, WindowQuery::Visible);
                        (at, visible, system.selected_window(at.layout))
                    }
                    FocusFloating::ToFloating(at) => {
                        let selection = self.floats.last_focus();
                        let windows = Self::routing(rift_core::routing::BeneathAsk {
                            floating: self.active_floating_windows_in_workspace(
                                window_store.read(),
                                at.space,
                            ),
                            focus: selection,
                        });
                        (at, windows, selection)
                    }
                };
                use rift_core::routing::Target;
                let (raise_windows, target) =
                    Self::routing(rift_core::routing::TargetAsk { raised, selection });
                let focus_window = match target {
                    Target::Selection(w) | Target::LastRaised(w) => Some(w),
                    Target::Nothing => None,
                };
                let response = EventResponse {
                    changed: true,
                    raise_windows,
                    focus_window,
                    ..Default::default()
                };
                self.apply_focus_response(window_store, space, workspace_id, layout, &response);
                response
            }

            LayoutCommand::SwapWindows(a, b) => {
                let Placed::Act(At { workspace, layout, .. }) =
                    Self::routing(rift_core::routing::PlacedAsk(place))
                else {
                    return EventResponse::default();
                };
                let a = crate::actor::app::WindowId::new(a.pid, a.idx);
                let b = crate::actor::app::WindowId::new(b.pid, b.idx);
                self.forget_native_layout_for_window_id(a);
                self.forget_native_layout_for_window_id(b);
                let _ = self.workspaces[workspace]
                    .layout_system
                    .edit(layout, LayoutEdit::Swap(a, b))
                    .changed();
                EventResponse::default()
            }
            LayoutCommand::NextWindow | LayoutCommand::PrevWindow => {
                use rift_core::routing::CyclePlace;
                let cycle_place = match place.located() {
                    Err(why) => CyclePlace::Placeless(why),
                    Ok(at) => match &mut self.workspaces[at.workspace].layout_system {
                        LayoutSystemKind::Floating(system) => {
                            CyclePlace::FloatingLayout((system, at))
                        }
                        _ => CyclePlace::Layout(at),
                    },
                };
                let forward = matches!(command, LayoutCommand::NextWindow);
                let (
                    windows,
                    At {
                        space,
                        workspace: workspace_id,
                        layout,
                    },
                ) = match Self::routing(rift_core::routing::CycleAsk { focus, place: cycle_place })
                {
                    Cycle::Refused(_) => return EventResponse::default(),
                    Cycle::FloatingLayout((system, at)) => (system.cycle_windows(at.layout), at),
                    Cycle::FloatingWindows(at) => (
                        self.active_floating_windows_in_workspace(window_store.read(), at.space),
                        at,
                    ),
                    Cycle::Visible(at) => {
                        let visible = self.workspaces[at.workspace]
                            .layout_system
                            .windows(at.layout, WindowQuery::Visible);
                        let windows = self.filter_active_workspace_windows(
                            window_store.read(),
                            at.space,
                            visible,
                        );
                        (windows, at)
                    }
                };
                let focused = self.floats.focused();
                let selected = self.workspaces[workspace_id].layout_system.selected_window(layout);
                let focus_window = Self::routing(rift_core::routing::NextInCycleAsk {
                    len: windows.len(),
                    focused: windows.iter().position(|&w| Some(w) == focused),
                    selected: windows.iter().position(|&w| Some(w) == selected),
                    forward,
                })
                .map(|at| windows[at]);
                let response = EventResponse {
                    changed: true,
                    focus_window,
                    raise_windows: focus_window.into_iter().collect(),
                    ..Default::default()
                };
                self.apply_focus_response(window_store, space, workspace_id, layout, &response);
                response
            }

            LayoutCommand::MoveFocus(direction) => {
                let Placed::Act(at) = Self::routing(rift_core::routing::PlacedAsk(place)) else {
                    return EventResponse::default();
                };
                debug!(
                    "MoveFocus command received, direction: {:?}, is_floating: {}",
                    direction, is_floating
                );
                self.move_focus_internal(
                    window_store,
                    at,
                    visible_spaces,
                    visible_space_frames,
                    direction,
                    is_floating,
                )
            }
            LayoutCommand::Ascend | LayoutCommand::Descend => {
                let command = if matches!(command, LayoutCommand::Descend) {
                    SelectCommand::Descend
                } else {
                    SelectCommand::Ascend
                };
                let (At { workspace, layout, .. }, focus_move) =
                    match Self::routing(rift_core::routing::SelectAsk { command, focus, place }) {
                        Select::Refused(_) => return EventResponse::default(),
                        Select::Ascend(at) => (at, Focus::Ascend),
                        Select::Descend(at) => (at, Focus::Descend),
                    };
                let changed =
                    self.workspaces[workspace].layout_system.focus(layout, focus_move).handled;
                EventResponse { changed, ..Default::default() }
            }
            LayoutCommand::MoveNode(direction) => {
                use rift_core::routing::{Order, Spill, Toward};
                let Placed::Act(At {
                    space,
                    workspace: workspace_id,
                    layout,
                }) = Self::routing(rift_core::routing::PlacedAsk(place))
                else {
                    return EventResponse::default();
                };
                let adjacent = self
                    .next_space_for_direction(
                        space,
                        direction,
                        visible_spaces,
                        visible_space_frames,
                    )
                    .and_then(|space| {
                        let (workspace, _) = self
                            .workspaces
                            .reading(window_store.read())
                            .active_layout_for_space(space)?;
                        Some((space, workspace))
                    });
                let changed = self.workspaces[workspace_id]
                    .layout_system
                    .edit(layout, LayoutEdit::Move {
                        direction,
                        has_display_neighbor: adjacent.is_some(),
                    })
                    .changed();
                let mut response = EventResponse {
                    changed,
                    ..EventResponse::default()
                };
                let next_mode = adjacent
                    .map(|(_, workspace)| system_mode(&self.workspaces[workspace].layout_system));
                let toward = match direction {
                    Direction::Right | Direction::Down => Toward::End,
                    Direction::Left | Direction::Up => Toward::Start,
                };
                if let (Spill::Spill(order), Some((space, target_workspace))) = (
                    Self::routing(rift_core::routing::SpillAsk {
                        moved: changed,
                        next: next_mode,
                        toward,
                    }),
                    adjacent,
                ) {
                    let mut windows = self.workspaces[workspace_id]
                        .layout_system
                        .windows(layout, WindowQuery::Selection);
                    if order == Order::Reversed {
                        windows.reverse();
                    }
                    for wid in windows {
                        if self.relocate_window_to_workspace(
                            window_store,
                            workspace_id,
                            (space, target_workspace),
                            wid,
                            WindowRelocation::Directional(direction),
                        ) {
                            response.transferred_windows.push(wid);
                        }
                    }
                }
                response
            }
            // handled by upper reactor
            LayoutCommand::NextWorkspace(_)
            | LayoutCommand::PrevWorkspace(_)
            | LayoutCommand::SwitchToWorkspace(_)
            | LayoutCommand::MoveWindowToWorkspace { .. }
            | LayoutCommand::SetWorkspaceLayout { .. }
            | LayoutCommand::CreateWorkspace
            | LayoutCommand::SwitchToLastWorkspace => EventResponse::default(),
            LayoutCommand::JoinWindow(_)
            | LayoutCommand::ConsumeOrExpelWindow(_)
            | LayoutCommand::UnjoinWindows
            | LayoutCommand::Balance => {
                let Placed::Act(At { workspace, layout, .. }) =
                    Self::routing(rift_core::routing::PlacedAsk(place))
                else {
                    return EventResponse::default();
                };
                let edit = match command {
                    LayoutCommand::JoinWindow(direction) => {
                        LayoutEdit::Group(GroupEdit::Join(direction))
                    }
                    LayoutCommand::ConsumeOrExpelWindow(direction) => {
                        LayoutEdit::Group(GroupEdit::ConsumeOrExpel(direction))
                    }
                    LayoutCommand::UnjoinWindows => LayoutEdit::Group(GroupEdit::Unjoin),
                    _ => LayoutEdit::Rebalance,
                };
                self.workspaces[workspace].layout_system.edit(layout, edit).discard();
                EventResponse::default()
            }
            LayoutCommand::ToggleStack => {
                let Placed::Act(At { workspace, layout, .. }) =
                    Self::routing(rift_core::routing::PlacedAsk(place))
                else {
                    return EventResponse::default();
                };
                self.toggle_stack_for_workspace(
                    workspace,
                    layout,
                    self.layout_settings.stack.default_orientation,
                )
            }
            LayoutCommand::ToggleOrientation => {
                let Placed::Act(At { workspace, layout, .. }) =
                    Self::routing(rift_core::routing::PlacedAsk(place))
                else {
                    return EventResponse::default();
                };
                let default_orientation = self.layout_settings.stack.default_orientation;
                Self::toggle_orientation_for_system(
                    &mut self.workspaces[workspace].layout_system,
                    layout,
                    default_orientation,
                )
            }
            LayoutCommand::ResizeWindowGrow(orientation) => {
                self.resize(focus, place, rift_core::rules::RESIZE_STEP, orientation)
            }
            LayoutCommand::ResizeWindowShrink(orientation) => {
                self.resize(focus, place, -rift_core::rules::RESIZE_STEP, orientation)
            }
            LayoutCommand::ResizeWindowBy { amount } => {
                self.resize(focus, place, amount.get(), ResizeOrientation::Horizontal)
            }
            LayoutCommand::AdjustMasterRatio(delta) => self.master(place, |system, layout| {
                system.adjust_master_ratio(layout, delta.get())
            }),
            LayoutCommand::AdjustMasterCount { delta } => {
                self.master(place, |system, layout| system.adjust_master_count(layout, delta))
            }
            LayoutCommand::PromoteToMaster => {
                self.master(place, |system, layout| system.promote_to_master(layout))
            }
            LayoutCommand::SwapMasterStack => {
                self.master(place, |system, layout| system.swap_master_stack(layout))
            }
            LayoutCommand::RotateMasterStackNext | LayoutCommand::RotateMasterStackPrev => {
                let ModeCommand::Act((system, At { workspace, layout, .. })) = Self::routing(
                    rift_core::routing::ModeCommandAsk(master_place(&mut self.workspaces, place)),
                ) else {
                    return EventResponse::default();
                };
                let backwards = matches!(command, LayoutCommand::RotateMasterStackPrev);
                let changed = system.rotate_master_stack(layout, backwards);
                match Self::routing(rift_core::routing::RotatedAsk { workspace, changed }) {
                    rift_core::routing::Rotated::Forget(workspace) => {
                        self.forget_native_layout_for_workspace(workspace);
                    }
                    rift_core::routing::Rotated::Kept => {}
                }
                EventResponse {
                    changed,
                    ..EventResponse::default()
                }
            }
            LayoutCommand::ScrollStrip { delta } => self.scroll_strip(place, delta.get()),
            LayoutCommand::SnapStrip => self.strip(place, |system, layout| {
                let focus_window = system.snap_to_nearest_column(layout);
                EventResponse {
                    changed: focus_window.is_some(),
                    focus_window,
                    ..EventResponse::default()
                }
            }),
            LayoutCommand::SwitchPresetColumnWidth { backwards } => {
                self.strip(place, |system, layout| EventResponse {
                    changed: system.switch_preset_column_width(layout, backwards),
                    ..EventResponse::default()
                })
            }
            LayoutCommand::CenterSelection => self.strip(place, |system, layout| {
                system.center_selected_column(layout);
                EventResponse::default()
            }),
        }
    }

    /// A stack tab dragged onto another: the stack line belongs to whichever display it was dragged
    /// on, not the command space, so the layout holding the window is found.
    fn move_stack_tab(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        visible_spaces: &[SpaceId],
        window: WindowId,
        target: WindowId,
    ) -> EventResponse {
        self.forget_native_layout_for_window(window_store.read(), window);
        let changed = visible_spaces.iter().any(|&space| {
            self.workspaces
                .reading(window_store.read())
                .active_layout_for_space(space)
                .is_some_and(|(ws_id, layout)| {
                    let system = &mut self.workspaces[ws_id].layout_system;
                    system.contains_window(layout, window)
                        && system.edit(layout, LayoutEdit::ReorderTab { window, target }).changed()
                })
        });
        EventResponse {
            changed,
            ..EventResponse::default()
        }
    }

    fn toggle_float(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        visible_space_frames: &HashMap<SpaceId, CGRect>,
        focus: rift_core::routing::Focus<WindowId>,
        options: ToggleWindowFloatingOptions,
    ) -> EventResponse {
        use rift_core::routing::{
            FloatFacts, FloatOptions, Floated, GeometryClear, HomeMode, Rejoin, Requested,
            ToggleFloat, UnfloatFacts,
        };
        match Self::routing(rift_core::routing::GeometryClearAsk(focus)) {
            GeometryClear::Clear(window) => window_store.clear_floating_display_geometry(window),
            GeometryClear::Nothing => {}
        }
        // The focused window's own workspace's mode, whichever display the command came from.
        let focus = focus.map(|window| {
            let floating =
                window_store.read().workspace_for_window(window).is_some_and(|workspace| {
                    self.workspaces[workspace].layout_mode() == LayoutMode::Floating
                });
            (
                window,
                if floating {
                    HomeMode::Floating
                } else {
                    HomeMode::NotFloating
                },
            )
        });
        match Self::routing(rift_core::routing::ToggleFloatAsk(focus)) {
            ToggleFloat::Refused(_) => {}
            ToggleFloat::Unfloat(wid) => {
                // The window rejoins its own workspace's tree, whichever display the command came
                // from: macOS's active display can move (to another display's desktop, say) while
                // the window keeps rift's focus.
                let facts = match window_store.read().workspace_for_window(wid) {
                    None => UnfloatFacts::Unassigned,
                    Some(workspace) => match self.workspaces[workspace].active_layout() {
                        None => UnfloatFacts::Unlaid,
                        Some(layout) => UnfloatFacts::Laid { workspace, layout },
                    },
                };
                match Self::routing(rift_core::routing::RejoinAsk(facts)) {
                    Rejoin::Refused(reason) => {
                        debug!(?reason, ?wid, "unfloat refused");
                        return EventResponse::default();
                    }
                    Rejoin::Tree { workspace, layout } => {
                        self.workspaces[workspace]
                            .layout_system
                            .update(WindowChange::Add(layout, wid, None));
                        debug!(
                            "Re-added floating window {:?} to tiling tree in workspace {:?}",
                            wid, workspace
                        );
                    }
                }
                self.floats.remove_floating(wid);
                self.floats.set_last_focus(None);
            }
            ToggleFloat::Float(wid) => {
                // The window leaves its own workspace's tree, whichever display the command came
                // from: macOS's active display can move (to another display's desktop, say) while
                // the window keeps rift's focus.
                let facts = match window_store.read().workspace_for_window(wid) {
                    None => FloatFacts::Unassigned,
                    Some(workspace) => {
                        let home =
                            self.workspaces.reading(window_store.read()).workspace_space(workspace);
                        let frame = match (
                            home.and_then(|home| visible_space_frames.get(&home))
                                .map(|frame| frame.mid()),
                            self.workspaces[workspace].layout_state.active_size(),
                            window_store.window(wid).map(|window| window.frame_monotonic()),
                        ) {
                            (Some(center), Some(size), Some(current)) => {
                                Some((center, size, current))
                            }
                            _ => None,
                        };
                        FloatFacts::Assigned {
                            workspace,
                            options: if options == ToggleWindowFloatingOptions::default() {
                                FloatOptions::Default
                            } else {
                                FloatOptions::Custom
                            },
                            frame,
                        }
                    }
                };
                match Self::routing(rift_core::routing::FloatedAsk(facts)) {
                    Floated::MarkOnly => {
                        debug!("Window {:?} is in no workspace; no tiling tree to leave", wid);
                    }
                    Floated::LeaveTree { workspace, frame } => {
                        self.workspaces[workspace].layout_system.update(WindowChange::Remove(wid));
                        match frame {
                            Requested::AsIs => {}
                            Requested::Store((center, size, current)) => {
                                let screen = CGRect::new(
                                    CGPoint::new(
                                        center.x - size.width / 2.0,
                                        center.y - size.height / 2.0,
                                    ),
                                    size,
                                );
                                let frame = requested_floating_frame(
                                    current,
                                    screen,
                                    options.center,
                                    options.size,
                                );
                                self.floats.store(workspace, wid, frame);
                            }
                        }
                    }
                }
                self.floats.add_floating(wid);
                self.floats.set_last_focus(Some(wid));
                debug!("Removed window {:?} from tiling tree, now floating", wid);
            }
        }
        EventResponse::default()
    }

    fn toggle_fullscreen(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        focus: rift_core::routing::Focus<WindowId>,
        place: rift_core::routing::Place<At>,
        target: FloatingFullscreenKind,
    ) -> EventResponse {
        use rift_core::routing::{FloatingFullscreen, Fullscreen, FullscreenFocus, SavedFrame};
        let fullscreen_focus = match focus {
            rift_core::routing::Focus::Floating(wid) => FullscreenFocus::Floating(
                wid,
                self.floats.fullscreen_kind(wid).map(crate::layout_engine::floating::core_kind),
            ),
            _ => FullscreenFocus::NotFloating,
        };
        let asked = crate::layout_engine::floating::core_kind(target);
        match Self::routing(rift_core::routing::FullscreenAsk {
            focus: fullscreen_focus,
            asked,
            place,
        }) {
            Fullscreen::Refused(_) => EventResponse::default(),
            Fullscreen::Tiled(At { workspace, layout, .. }) => {
                let within_gaps = target == FloatingFullscreenKind::WithinGaps;
                let windows = self.workspaces[workspace]
                    .layout_system
                    .edit(layout, LayoutEdit::Fullscreen { within_gaps })
                    .into_windows();
                Self::response_for_raised_windows(windows)
            }
            Fullscreen::Floating(wid, how) => {
                match how {
                    FloatingFullscreen::Leave => self.floats.set_fullscreen(wid, None),
                    FloatingFullscreen::Switch => self.floats.set_fullscreen(wid, Some(target)),
                    FloatingFullscreen::Enter => {
                        // The frame before fullscreen is saved only on entering, never on
                        // switching between kinds.
                        // Under the window's own workspace, whichever display the command came
                        // from.
                        let home = match window_store.read().workspace_for_window(wid) {
                            Some(workspace) => rift_core::routing::FrameHome::Workspace(workspace),
                            None => rift_core::routing::FrameHome::Unassigned,
                        };
                        let frame = window_store.window(wid).map(|w| w.frame_monotonic());
                        match Self::routing(rift_core::routing::SavedFrameAsk { home, frame }) {
                            SavedFrame::Save { workspace, frame } => {
                                self.floats.store(workspace, wid, frame);
                            }
                            SavedFrame::Unsaved => {}
                        }
                        self.floats.set_fullscreen(wid, Some(target));
                    }
                }
                EventResponse {
                    changed: true,
                    raise_windows: vec![wid],
                    focus_window: Some(wid),
                    ..EventResponse::default()
                }
            }
        }
    }

    fn resize(
        &mut self,
        focus: rift_core::routing::Focus<WindowId>,
        place: rift_core::routing::Place<At>,
        amount: f64,
        orientation: ResizeOrientation,
    ) -> EventResponse {
        let rift_core::routing::Resize::Resize(At { workspace, layout, .. }) =
            Self::routing(rift_core::routing::ResizeAsk { focus, place })
        else {
            return EventResponse::default();
        };
        self.workspaces[workspace]
            .layout_system
            .edit(layout, LayoutEdit::Resize { amount, orientation })
            .discard();
        EventResponse::default()
    }

    /// A master-stack command, on the layout its place finds if that is a master-stack layout.
    fn master(
        &mut self,
        place: rift_core::routing::Place<At>,
        edit: impl FnOnce(&mut crate::layout_engine::systems::MasterStackLayoutSystem, LayoutId),
    ) -> EventResponse {
        if let rift_core::routing::ModeCommand::Act((system, At { layout, .. })) = Self::routing(
            rift_core::routing::ModeCommandAsk(master_place(&mut self.workspaces, place)),
        ) {
            edit(system, layout);
        }
        EventResponse::default()
    }

    /// A strip command, on the layout its place finds if that is a scrolling layout.
    fn strip(
        &mut self,
        place: rift_core::routing::Place<At>,
        command: impl FnOnce(
            &mut crate::layout_engine::systems::ScrollingLayoutSystem,
            LayoutId,
        ) -> EventResponse,
    ) -> EventResponse {
        match Self::routing(rift_core::routing::ModeCommandAsk(strip_place(
            &mut self.workspaces,
            place,
        ))) {
            rift_core::routing::ModeCommand::Act((system, At { layout, .. })) => {
                command(system, layout)
            }
            _ => EventResponse::default(),
        }
    }

    fn scroll_strip(&mut self, place: rift_core::routing::Place<At>, delta: f64) -> EventResponse {
        use rift_core::routing::{Boundary, StripScroll};
        let rift_core::routing::ModeCommand::Act((system, At { workspace, layout, .. })) =
            Self::routing(rift_core::routing::ModeCommandAsk(strip_place(
                &mut self.workspaces,
                place,
            )))
        else {
            return EventResponse::default();
        };
        let mut response = EventResponse::default();
        match Self::routing(rift_core::routing::StripScrollAsk(
            system.scroll_by_delta(layout, delta),
        )) {
            StripScroll::Reset => self.scroll_boundary = None,
            StripScroll::AtEdge((direction, excess)) => {
                let key = (workspace, layout, direction);
                let run = self
                    .scroll_boundary
                    .filter(|(previous, _)| *previous == key)
                    .map(|(_, amount)| amount);
                let threshold = self.layout_settings.scrolling.gestures.workspace_switch_threshold;
                match Self::routing(rift_core::routing::BoundaryAsk { run, excess, threshold }) {
                    Boundary::Hit => {
                        self.scroll_boundary = None;
                        response.boundary_hit = Some(direction);
                    }
                    Boundary::Running(accumulated) => {
                        self.scroll_boundary = Some((key, accumulated));
                    }
                }
            }
        }
        response
    }

    #[cfg(test)]
    pub(crate) fn calculate_layout(
        &mut self,
        windows: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
    ) -> Vec<(WindowId, CGRect)> {
        let Some((workspace_id, layout)) =
            self.workspaces.reading(windows).active_layout_for_space(space)
        else {
            return Vec::new();
        };
        let shadow = self.shadow_passes.pass(space);
        prepare_scrolling(
            &self.constraint_records(),
            self.constraints.revision(),
            &mut self.workspaces[workspace_id].layout_system,
            layout,
            screen,
            gaps,
            shadow,
        );
        self.calculate_arrangement(workspace_id, layout, screen, gaps, stack_line, shadow)
    }

    pub(crate) fn calculate_layout_with_virtual_workspaces<F>(
        &mut self,
        window_store: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
        get_window_frame: F,
        all_screens: &[CGRect],
    ) -> Vec<(WindowId, CGRect)>
    where
        F: Fn(WindowId) -> Option<CGRect>,
    {
        self.calculate_layout_with_groups(
            window_store,
            space,
            screen,
            gaps,
            stack_line,
            get_window_frame,
            all_screens,
            None,
            false,
        )
    }

    pub(crate) fn calculate_layout_with_groups<F>(
        &mut self,
        window_store: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
        get_window_frame: F,
        all_screens: &[CGRect],
        groups: Option<&mut Vec<GroupContainerInfo>>,
        finish_scrolling: bool,
    ) -> Vec<(WindowId, CGRect)>
    where
        F: Fn(WindowId) -> Option<CGRect>,
    {
        let mut positions = HashMap::default();
        let core_screen = core_rect(screen);
        let core_screens: Vec<_> = all_screens.iter().copied().map(core_rect).collect();
        let size_now = |window| {
            get_window_frame(window).map(|frame| rift_core::parking::Extent::of(core_rect(frame)))
        };
        let floating_frame = |window, was: Option<CGRect>| {
            cg_rect(Self::floating_geometry(&rift_core::floats::FloatingAsk {
                screen: core_screen,
                was: was.map(core_rect),
                size_now: size_now(window),
                screens: core_screens.clone(),
            }))
        };

        if let Some(active_workspace_id) =
            self.workspaces.reading(window_store).active_workspace(space)
        {
            if let Some(layout) =
                self.workspaces.reading(window_store).active_layout(space, active_workspace_id)
            {
                let constraints = &self.constraint_records();
                if let LayoutSystemKind::Floating(system) =
                    &mut self.workspaces[active_workspace_id].layout_system
                {
                    system.initialize_frames(layout, screen, constraints, &|wid| {
                        get_window_frame(wid).filter(|frame| {
                            Self::floating_geometry(&rift_core::floats::ShownAsk {
                                screen: core_screen,
                                frame: core_rect(*frame),
                                screens: core_screens.clone(),
                            }) == rift_core::parking::Visibility::Shown
                        })
                    });
                }
                let system = &self.workspaces[active_workspace_id].layout_system;
                let frames = groups.and_then(|groups| {
                    let offset = self.layout_settings.stack.stack_offset;
                    if let Some(frames) = system.project_groups(
                        layout,
                        screen,
                        offset,
                        constraints,
                        gaps,
                        stack_line,
                        true,
                        groups,
                        false,
                    ) {
                        return Some(frames);
                    }
                    *groups = system.collect_group_containers(
                        layout,
                        screen,
                        offset,
                        constraints,
                        gaps,
                        stack_line,
                        false,
                    );
                    None
                });
                let records = self.constraint_records();
                positions.extend(frames.unwrap_or_else(|| {
                    let shadow = self.shadow_passes.pass(space);
                    let system = &mut self.workspaces[active_workspace_id].layout_system;
                    prepare_scrolling(
                        &records,
                        self.constraints.revision(),
                        system,
                        layout,
                        screen,
                        gaps,
                        shadow,
                    );
                    if finish_scrolling && let LayoutSystemKind::Scrolling(scrolling) = system {
                        scrolling.finish_viewport(layout);
                    }
                    self.calculate_arrangement(
                        active_workspace_id,
                        layout,
                        screen,
                        gaps,
                        stack_line,
                        shadow,
                    )
                }));
            }

            // Look up this workspace's frames directly. Scanning the entire
            // floating-position store makes every switch depend on windows in
            // unrelated workspaces (and displays).
            for window_id in window_store.workspace_windows(active_workspace_id) {
                if self.floats.is_floating(window_id)
                    && let Some(stored_position) = self.floats.get(active_workspace_id, window_id)
                {
                    let frame = floating_frame(window_id, Some(stored_position));
                    positions.insert(window_id, frame);
                    self.floats.store(active_workspace_id, window_id, frame);
                }
            }

            let floating_windows = self.active_floating_windows_in_workspace(window_store, space);
            for wid in floating_windows {
                let frame = floating_frame(wid, positions.get(&wid).copied());
                positions.insert(wid, frame);
                self.floats.store(active_workspace_id, wid, frame);
            }

            for (wid, frame) in &mut positions {
                if let Some(kind) = self.floats.fullscreen_kind(*wid) {
                    *frame = cg_rect(Self::floating_geometry(&rift_core::floats::FullscreenAsk {
                        kind: crate::layout_engine::floating::core_kind(kind),
                        screen: core_screen,
                        gaps: crate::layout_engine::core_gaps(gaps),
                    }));
                }
            }
        }

        let hidden_windows = self
            .workspaces
            .reading(window_store)
            .windows_in_inactive_workspaces(window_store, space);
        for wid in hidden_windows {
            let original_frame = get_window_frame(wid);

            if self.floats.is_floating(wid)
                && let Some(workspace_id) =
                    self.workspaces().reading(window_store).assigned_on(space, wid)
                && self.floats.get(workspace_id, wid).is_none()
            {
                let candidate = original_frame.or_else(|| positions.get(&wid).copied());
                self.floats.store_if_absent(workspace_id, wid, floating_frame(wid, candidate));
            }

            let parked = Self::floating_geometry(&rift_core::floats::InactiveAsk {
                screen: core_screen,
                size_now: original_frame
                    .map(|frame| rift_core::parking::Extent::of(core_rect(frame))),
                screens: core_screens.clone(),
            });
            positions.insert(wid, cg_rect(parked));
        }

        // Membership survives native fullscreen; geometry never targets it.
        positions
            .into_iter()
            .filter(|(wid, _)| !window_store.is_temporarily_unavailable(*wid))
            .collect()
    }

    pub(crate) fn active_workspace_for_space_has_fullscreen(
        &mut self,
        windows: Windows<'_>,
        space: SpaceId,
    ) -> bool {
        let Some((ws_id, layout_id)) =
            self.workspaces.reading(windows).active_layout_for_space(space)
        else {
            return false;
        };
        self.workspaces[ws_id].layout_system.has_any_fullscreen_node(layout_id)
    }

    pub(crate) fn workspace_has_fullscreen(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        workspace: VirtualWorkspaceId,
        windows: &[WindowId],
    ) -> bool {
        if windows.is_empty() {
            return false;
        }
        self.workspaces
            .reading(window_store)
            .active_layout(space, workspace)
            .is_some_and(|layout_id| {
                self.workspaces[workspace].layout_system.has_any_fullscreen_node(layout_id)
            })
            || windows.iter().any(|wid| self.floats.fullscreen_kind(*wid).is_some())
    }

    pub(crate) fn collect_group_containers(
        &mut self,
        windows: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
    ) -> Vec<GroupContainerInfo> {
        self.collect_group_containers_for_space(windows, space, screen, gaps, stack_line, false)
    }

    /// Scrolling strips expose their calculated coordinates before native offscreen parking.
    pub(crate) fn logical_window_frames(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        workspace: VirtualWorkspaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
    ) -> HashMap<WindowId, CGRect> {
        match (
            &self.workspaces[workspace].layout_system,
            self.workspaces.reading(windows).active_layout(space, workspace),
        ) {
            (LayoutSystemKind::Scrolling(system), Some(layout)) => system
                .calculate_frames(
                    layout,
                    screen,
                    &self.constraint_records(),
                    Some(self.constraints.revision()),
                    gaps,
                    false,
                    // A query is not a Space's layout pass.
                    crate::layout_engine::Shadow::outside_a_pass(),
                )
                .into_iter()
                .collect(),
            _ => HashMap::default(),
        }
    }

    pub(crate) fn calculate_layout_for_workspace(
        &self,
        window_store: Windows<'_>,
        space: SpaceId,
        workspace_id: crate::model::VirtualWorkspaceId,
        screen: CGRect,
        gaps: &crate::common::config::GapSettings,
        stack_line: crate::common::config::StackLineReserve,
    ) -> Vec<(WindowId, CGRect)> {
        let mut positions: HashMap<_, _> = self
            .calculate_workspace_layout(window_store, space, workspace_id, screen, gaps, stack_line)
            .into_iter()
            .collect();

        let floating_positions = self.floats.workspace_positions(workspace_id);
        for (window_id, stored_position) in floating_positions {
            if self.floats.is_floating(window_id)
                && window_store.workspace_for_window(window_id) == Some(workspace_id)
            {
                positions.insert(window_id, stored_position);
            }
        }

        positions.into_iter().collect()
    }

    pub(crate) fn selected_window(
        &mut self,
        windows: Windows<'_>,
        space: SpaceId,
    ) -> Option<WindowId> {
        let (ws_id, layout) = self.workspaces.reading(windows).active_layout_for_space(space)?;
        self.workspaces[ws_id].layout_system.selected_window(layout)
    }

    pub(crate) fn handle_virtual_workspace_command<'a>(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        context: impl Into<crate::model::virtual_workspace::WorkspaceContext<'a>>,
        command: &LayoutCommand,
    ) -> EventResponse {
        let context = context.into();
        let space = context.space;
        match command {
            LayoutCommand::NextWorkspace(skip_empty) | LayoutCommand::PrevWorkspace(skip_empty) => {
                use rift_core::routing::{Step, StepFacts};
                let direction = if matches!(command, LayoutCommand::NextWorkspace(_)) {
                    Direction::Right
                } else {
                    Direction::Left
                };
                let facts =
                    match self.workspaces.reading(window_store.read()).active_workspace(space) {
                        None => StepFacts::SpaceShowsNoWorkspace,
                        Some(current) => {
                            StepFacts::From {
                                current,
                                target: self
                                    .workspaces
                                    .reading(window_store.read())
                                    .step_workspace(context, current, *skip_empty, direction),
                            }
                        }
                    };
                match Self::routing(rift_core::routing::StepAsk(facts)) {
                    // Global targets on another display are shown there and focus follows.
                    Step::Switch(target) => {
                        self.switch_to_workspace_id(window_store, context, target, None)
                    }
                    Step::Stay | Step::Refused(_) => EventResponse::default(),
                }
            }
            LayoutCommand::SwitchToWorkspace(workspace_index) => {
                use rift_core::routing::{Named, Naming};
                let said = self
                    .workspaces
                    .reading(window_store.read())
                    .resolve_workspace(context, &WorkspaceSelector::Index(*workspace_index))
                    .map(|target| target.id);
                match Self::routing(rift_core::routing::NamedAsk(Naming::Said(said))) {
                    Named::Workspace(target) => {
                        self.switch_to_workspace_id(window_store, context, target, None)
                    }
                    Named::Refused(_) => EventResponse::default(),
                }
            }
            LayoutCommand::MoveWindowToWorkspace {
                workspace,
                follow,
                window_id: maybe_id,
            } => {
                use rift_core::routing::{
                    Across, Asked, Follow, Move, MoveFacts, Moved, Moving, Placeable, Remaining,
                    Shown,
                };
                let asked = match maybe_id {
                    Some(index) => Asked::Index(
                        self.workspaces.reading(window_store.read()).resolve_window_index(
                            Some(space),
                            |space| context.visible.contains(&space),
                            *index,
                        ),
                    ),
                    None => Asked::Focus(self.floats.focused()),
                };
                let window = match Self::routing(rift_core::routing::MovingAsk(asked)) {
                    Moving::Window(window) => Some(window),
                    Moving::IndexUnresolved | Moving::NothingFocused => None,
                };
                // The selector parsed once: "next" and "prev" step from the window's workspace.
                let target = MoveTarget::parse(workspace);
                let facts = match window.and_then(|window| {
                    Some((window, window_store.read().movable_assignment(window)?))
                }) {
                    None => MoveFacts::NoMovableWindow,
                    Some((window, from)) => {
                        match self.workspaces.reading(window_store.read()).workspace_space(from) {
                            None => MoveFacts::WorkspaceOnNoSpace,
                            Some(on) => {
                                let to = match target {
                                    MoveTarget::Step(direction) => {
                                        self.workspaces.reading(window_store.read()).step_workspace(
                                            WorkspaceContext {
                                                space: on,
                                                visible: context.visible,
                                            },
                                            from,
                                            None,
                                            direction,
                                        )
                                    }
                                    MoveTarget::Selected(selector) => self
                                        .workspaces
                                        .reading(window_store.read())
                                        .resolve_workspace(context, selector)
                                        .map(|target| target.id),
                                };
                                MoveFacts::Resolved { window, from, on, to }
                            }
                        }
                    }
                };
                let Move::Relocate {
                    window: focused_window,
                    from: current_workspace_id,
                    on: op_space,
                    to: target_workspace_id,
                } = Self::routing(rift_core::routing::MoveAsk(facts))
                else {
                    return EventResponse::default();
                };
                let target_space = self
                    .workspaces
                    .reading(window_store.read())
                    .workspace_space(target_workspace_id)
                    .expect("a listed workspace has a Space");
                if !self.relocate_window_to_workspace(
                    window_store,
                    current_workspace_id,
                    (target_space, target_workspace_id),
                    focused_window,
                    WindowRelocation::Workspace,
                ) {
                    return EventResponse::default();
                }
                let placeable = if window_store.read().can_place_window(focused_window) {
                    Placeable::Placeable
                } else {
                    Placeable::Unplaceable
                };
                let across = if target_space != op_space {
                    Across::OtherSpace
                } else {
                    Across::SameSpace
                };
                let follow = if *follow {
                    Follow::Follow
                } else {
                    Follow::Stay
                };
                let active_workspace =
                    self.workspaces.reading(window_store.read()).active_workspace(op_space);
                let shown = if Some(target_workspace_id) == active_workspace {
                    Shown::Target
                } else if Some(current_workspace_id) == active_workspace {
                    let remaining = self
                        .workspaces
                        .reading(window_store.read())
                        .windows_in_active_workspace(window_store.read(), op_space);
                    Shown::Source(match remaining.first() {
                        Some(&first) => Remaining::First(first),
                        None => Remaining::Empty,
                    })
                } else {
                    Shown::Neither
                };
                let moved = EventResponse {
                    changed: true,
                    layout_space: Some(op_space),
                    ..EventResponse::default()
                };
                match Self::routing(rift_core::routing::MovedAsk {
                    follow,
                    across,
                    placeable,
                    shown,
                }) {
                    Moved::Followed { across, placeable } => {
                        let mut response = self.activate_workspace(
                            window_store,
                            target_space,
                            target_workspace_id,
                            (placeable == Placeable::Placeable).then_some(focused_window),
                        );
                        response.changed = true;
                        response.layout_space = Some(op_space);
                        if across == Across::OtherSpace {
                            response.transferred_windows.push(focused_window);
                        }
                        response
                    }
                    Moved::Sent => EventResponse {
                        transferred_windows: vec![focused_window],
                        ..moved
                    },
                    Moved::Unplaceable => moved,
                    Moved::IntoShown => EventResponse {
                        focus_window: Some(focused_window),
                        ..moved
                    },
                    Moved::OutOfShown(remaining) => {
                        self.floats.set_focused(None);
                        self.workspaces.set_last_focused_window(
                            window_store.core,
                            op_space,
                            current_workspace_id,
                            None,
                        );
                        match remaining {
                            Remaining::First(new_focus) => EventResponse {
                                focus_window: Some(new_focus),
                                ..moved
                            },
                            Remaining::Empty => {
                                self.workspaces.set_last_focused_window(
                                    window_store.core,
                                    op_space,
                                    target_workspace_id,
                                    Some(focused_window),
                                );
                                moved
                            }
                        }
                    }
                    Moved::BetweenHidden => {
                        self.workspaces.set_last_focused_window(
                            window_store.core,
                            op_space,
                            target_workspace_id,
                            Some(focused_window),
                        );
                        moved
                    }
                }
            }
            LayoutCommand::CreateWorkspace => {
                match self.workspaces.create_workspace(window_store, space, None) {
                    Ok(_workspace_id) => {
                        self.sync_scrolling_widths_for_space(window_store.read(), space);
                        EventResponse {
                            changed: true,
                            ..EventResponse::default()
                        }
                    }
                    Err(e) => {
                        warn!("Failed to create new workspace: {:?}", e);
                        EventResponse::default()
                    }
                }
            }
            LayoutCommand::SwitchToLastWorkspace => {
                self.switch_to_previous_workspace(window_store, context)
            }
            LayoutCommand::SetWorkspaceLayout { workspace, mode } => {
                use rift_core::routing::{Named, Naming};
                let naming = match workspace {
                    Some(index) => Naming::Said(
                        self.workspaces
                            .reading(window_store.read())
                            .resolve_workspace(context, &WorkspaceSelector::Index(*index))
                            .map(|target| target.id),
                    ),
                    None => Naming::Shown(
                        self.workspaces.reading(window_store.read()).active_workspace(space),
                    ),
                };
                let Named::Workspace(workspace_id) =
                    Self::routing(rift_core::routing::NamedAsk(naming))
                else {
                    return EventResponse::default();
                };
                let space = self
                    .workspaces
                    .reading(window_store.read())
                    .workspace_space(workspace_id)
                    .expect("a listed workspace has a Space");

                if !self.switch_workspace_layout_mode(
                    window_store.read(),
                    space,
                    workspace_id,
                    *mode,
                ) {
                    return EventResponse::default();
                }

                let relaid = EventResponse {
                    changed: true,
                    layout_space: Some(space),
                    ..EventResponse::default()
                };
                let shown = self.workspaces.reading(window_store.read()).active_workspace(space)
                    == Some(workspace_id);
                match Self::moding(&rift_core::mode_switch::RelaidAsk { shown }) {
                    rift_core::mode_switch::Relaid::Shown => EventResponse {
                        raise_windows: self
                            .workspaces
                            .reading(window_store.read())
                            .windows_in_active_workspace(window_store.read(), space),
                        focus_window: self.floats.focused(),
                        ..relaid
                    },
                    rift_core::mode_switch::Relaid::Hidden => relaid,
                }
            }
            _ => EventResponse::default(),
        }
    }

    pub fn workspaces(&self) -> &WorkspaceStore { &self.workspaces }

    pub fn workspaces_mut(&mut self) -> &mut WorkspaceStore { &mut self.workspaces }

    pub(crate) fn assign_window_with_app_info<'a>(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        window_id: WindowId,
        workspace_context: impl Into<crate::model::virtual_workspace::WorkspaceContext<'a>>,
        context: WindowRuleContext<'_>,
        reapply_workspace_rule: bool,
    ) -> Result<Option<AppRuleResult>, crate::model::virtual_workspace::WorkspaceError> {
        let mut decision = {
            let window = window_store.window(window_id).map(|window| &window.info);
            let context = WindowRuleContext {
                window_title: context
                    .window_title
                    .or_else(|| window.map(|info| info.title.as_str())),
                ax_role: context
                    .ax_role
                    .or_else(|| window.and_then(|info| info.ax_role.as_deref())),
                ax_subrole: context
                    .ax_subrole
                    .or_else(|| window.and_then(|info| info.ax_subrole.as_deref())),
                ..context
            };
            self.app_rules.evaluate_observation(context, reapply_workspace_rule, || {
                window
                    .and_then(|info| info.sys_id)
                    .and_then(crate::sys::window_server::window_tags)
            })
        };
        let management = decision.as_ref().and_then(|rule| rule.management_override());
        let claim = rift_core::placement::ClaimAsk {
            claimed: window_store.read().is_claimed(window_id),
            management_override: management,
        };
        match Self::placing(&claim) {
            Claim::Claimed { manage } => {
                let manage_override = match manage {
                    Manage::ByRule => None,
                    Manage::Override(manage) => Some(manage),
                };
                window_store.set_manage_override(window_id, manage_override);
                return Ok(None);
            }
            Claim::Free => {}
        }
        let workspace_context = workspace_context.into();
        let space = workspace_context.space;
        let observation =
            window_store.window(window_id).filter(|_| self.is_restoring()).map(|window| {
                (
                    context.window_title.unwrap_or(&window.info.title).to_owned(),
                    window.frame_monotonic().size,
                )
            });
        let restored = observation.is_some_and(|(title, size)| {
            self.observe_window_for_persistence(
                window_store,
                space,
                window_id,
                Some(&title),
                size,
                context.app_bundle_id,
            )
        });
        // A persistence match is an explicit restoration of the user's previous
        // workspace. App rules still control admission and other effects, but
        // their default placement must not relocate the window during restore.
        let names_workspace = decision.as_ref().is_some_and(|decision| decision.names_workspace());
        let plan = Self::placing(&rift_core::placement::AssignmentAsk {
            restored,
            reapply: reapply_workspace_rule,
            rule_names_workspace: names_workspace,
        });
        apply_rule_workspace(plan.rule_workspace, &mut decision);
        match plan.native {
            NativeLayout::Forgotten => {
                self.forget_native_layout_for_window(window_store.read(), window_id);
            }
            NativeLayout::Kept => {}
        }
        self.workspaces
            .apply_app_rule_decision(
                window_store,
                window_id,
                workspace_context,
                decision,
                !reapply_workspace_rule,
            )
            .map(Some)
    }

    pub(crate) fn ensure_active_workspace_info(
        &mut self,
        windows: &mut WindowsMut<'_>,
        space: SpaceId,
    ) -> Option<(crate::model::VirtualWorkspaceId, String)> {
        // Initialising shows what it chooses (the default workspace, or the first one a Space
        // owns); a Space it leaves vacant owns no workspace, so there is none to show.
        self.workspaces.ensure_space_initialized(windows, space);
        self.active_workspace_id_and_name(windows.read(), space)
    }

    pub(crate) fn move_window_to_space(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        source_space: SpaceId,
        target_space: SpaceId,
        target_screen_size: CGSize,
        window_id: WindowId,
    ) -> EventResponse {
        let reading = self.workspaces.reading(window_store.read());
        let ask = rift_core::placement::WindowMoveAsk {
            from: reading.assigned_on(source_space, window_id),
            to: reading.active_workspace(target_space),
        };
        let (source_workspace_id, target_workspace_id) = match Self::placing(&ask) {
            WindowMove::Refused(reason) => {
                debug!(?window_id, ?target_space, ?reason, "Window move refused");
                return EventResponse::default();
            }
            WindowMove::Move { from, to } => (from, to),
        };

        self.ensure_workspace_layouts(window_store, target_space, target_screen_size);
        if !self.relocate_window_to_workspace(
            window_store,
            source_workspace_id,
            (target_space, target_workspace_id),
            window_id,
            WindowRelocation::Workspace,
        ) {
            return EventResponse::default();
        }

        let placeable = window_store.read().can_place_window(window_id);
        match Self::placing(&rift_core::placement::LandingAsk { placeable }) {
            Landing::Hidden => {
                return EventResponse {
                    changed: true,
                    ..EventResponse::default()
                };
            }
            Landing::Focused => {}
        }
        self.workspaces.set_last_focused_window(
            &window_store.core,
            target_space,
            target_workspace_id,
            Some(window_id),
        );
        self.floats.set_focused(Some(window_id));

        EventResponse {
            changed: true,
            raise_windows: vec![window_id],
            focus_window: Some(window_id),

            ..EventResponse::default()
        }
    }

    /// Transfer the workspace object; no window changes logical workspace identity.
    pub(crate) fn move_active_workspace_to_space(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        source_space: SpaceId,
        target_space: SpaceId,
        target_screen_size: CGSize,
    ) -> EventResponse {
        let reading = self.workspaces.reading(window_store.read());
        let plan = Self::placing(&rift_core::placement::WorkspaceMoveAsk {
            shown: reading.active_workspace(source_space),
            per_display: self.workspaces.effective_mode()
                == crate::common::config::WorkspaceMode::PerDisplay,
            same_space: source_space == target_space,
            index: reading.active_workspace_idx(source_space).map(|index| index as usize),
        });
        let id = match plan {
            WorkspaceMove::Refused(reason) => {
                debug!(?source_space, ?target_space, ?reason, "Workspace move refused");
                return EventResponse::default();
            }
            WorkspaceMove::Members { from, index } => {
                return self.move_workspace_members(
                    window_store,
                    (source_space, from),
                    (target_space, target_screen_size),
                    index,
                );
            }
            WorkspaceMove::Transfer(id) => id,
        };
        let display = self.display_uuid_for_space(target_space).map(str::to_owned);
        self.transfer_workspace(
            window_store,
            id,
            target_space,
            target_screen_size,
            display.as_deref(),
            crate::model::virtual_workspace::WorkspaceTransferReason::Explicit,
        )
    }

    /// Per display: the members of `id` move to the workspace at `index` on the target Space,
    /// which is initialised first (as placing a window there does).
    fn move_workspace_members(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        (source_space, id): (SpaceId, VirtualWorkspaceId),
        (target_space, target_screen_size): (SpaceId, CGSize),
        index: usize,
    ) -> EventResponse {
        self.workspaces.ensure_space_initialized(window_store, target_space);
        let found = self
            .workspaces
            .reading(window_store.read())
            .workspace_id_at(target_space, Some(index));
        let destination = match Self::placing(&rift_core::placement::MembersAsk { found }) {
            Ok(destination) => destination,
            Err(reason) => {
                debug!(?target_space, index, ?reason, "Workspace move refused");
                return EventResponse::default();
            }
        };
        let focus = self.preferred_focus_for_workspace(window_store.read(), source_space, id, None);
        let members = window_store.read().workspace_windows(id);
        self.ensure_workspace_layouts(window_store, target_space, target_screen_size);
        let moved: Vec<_> = members
            .into_iter()
            .filter(|&window| {
                self.relocate_window_to_workspace(
                    window_store,
                    id,
                    (target_space, destination),
                    window,
                    WindowRelocation::Workspace,
                )
            })
            .collect();
        let changed = self.workspaces.reading(window_store.read()).active_workspace(target_space)
            != Some(destination);
        self.workspaces.set_active_workspace(window_store, target_space, destination);
        let moved_focus = rift_core::placement::MovedFocusAsk {
            preferred: focus,
            moved: moved.clone(),
        };
        let focus_window = match Self::placing(&moved_focus) {
            MovedFocus::Preferred(window) | MovedFocus::First(window) => Some(window),
            MovedFocus::Nothing => None,
        };
        EventResponse {
            changed: changed || !moved.is_empty(),
            workspace_space: Some(target_space),
            focus_window,
            transferred_windows: moved.clone(),
            raise_windows: moved,
            ..EventResponse::default()
        }
    }

    /// Whether an app rule names the workspace for a window with this context (read by the
    /// reactor's new-window placement question; upstream removed it in #700).
    pub fn app_rule_names_workspace(&self, context: crate::model::WindowRuleContext<'_>) -> bool {
        self.app_rules
            .evaluate(context)
            .is_some_and(|decision| decision.names_workspace())
    }

    pub(crate) fn transfer_workspace(
        &mut self,
        windows: &mut WindowsMut<'_>,
        id: VirtualWorkspaceId,
        target: SpaceId,
        size: CGSize,
        display: Option<&str>,
        reason: crate::model::virtual_workspace::WorkspaceTransferReason,
    ) -> EventResponse {
        let source = self
            .workspaces
            .reading(windows.read())
            .workspace_space(id)
            .expect("a listed workspace has a Space");
        let source_size = self.workspaces[id].layout_state.active_size();
        let members = windows.read().workspace_windows(id);
        let focus = self.preferred_focus_for_workspace(windows.read(), source, id, None);
        if !self.workspaces.transfer_workspace(windows, id, target, display, reason) {
            return EventResponse::default();
        }
        self.native.step(MemoryEvent::Forgotten(id));
        match Self::switching(reason) {
            SourceAfter::Relaid => {
                if let Some(source_size) = source_size {
                    self.ensure_workspace_layouts(windows, source, source_size);
                }
                let display = self.display_uuid_for_space(source).map(str::to_owned);
                self.update_space_display(windows.read(), source, display.as_deref());
            }
            SourceAfter::Untouched => {}
        }
        self.sync_scrolling_widths_for_space(windows.read(), target);
        self.workspaces[id].ensure_layout_for_size(size);
        for &window in &members {
            self.evicted.step(EvictionEvent::Forgotten(window));
        }

        EventResponse {
            changed: true,
            workspace_space: Some(target),
            raise_windows: members.clone(),
            transferred_windows: match Self::switching(MovedAsk { source, target }) {
                Moved::InPlace => Vec::new(),
                Moved::Across => members,
            },
            focus_window: focus,
            ..EventResponse::default()
        }
    }

    fn ensure_workspace_layouts(
        &mut self,
        windows: &mut WindowsMut<'_>,
        space: SpaceId,
        screen_size: CGSize,
    ) {
        self.workspaces.ensure_layouts_for_size(windows, space, screen_size);
        self.sync_scrolling_widths_for_space(windows.read(), space);
    }

    /// The layout family of workspace `id`, if rift holds it.
    fn family(&self, id: VirtualWorkspaceId) -> Option<Family> {
        self.workspaces
            .workspaces
            .get(id)
            .map(|workspace| match workspace.layout_system {
                LayoutSystemKind::Floating(_) => Family::Floating,
                LayoutSystemKind::Scrolling(_) => Family::Scrolling,
                _ => Family::Tiled,
            })
    }

    /// A relocation's plan: both cores decide on the facts' token form, Roc's plan taken under
    /// `roc-core` (a difference reported, as is a plan naming a tree or layout the facts do not
    /// hold); then the engine's tree and layout are put back (`relocation_as`, under which a plan
    /// naming a payload the facts lack leaves the Rust plan standing).
    fn relocating(
        facts: RelocationFacts<VirtualWorkspaceId, SpaceId, Direction, LayoutSystemKind, LayoutId>,
    ) -> Relocation<Direction, LayoutSystemKind, LayoutId> {
        let tokens = facts.tokens();
        let chosen = rift_core::placement::relocation(tokens);
        #[cfg(feature = "roc-core")]
        let chosen = {
            use super::systems::{core_direction, engine_direction};
            use crate::roc_path::Word;
            let words = tokens.map(Word::word, Word::word, core_direction);
            let roc = rift_core_roc::placement::engine_relocation(words);
            crate::roc_path::decided(
                &crate::roc_path::PLACEMENT,
                "engine_relocation",
                &[],
                &words,
                chosen,
                &chosen.map(core_direction),
                Ok(roc),
                |roc| {
                    let roc = roc.map(engine_direction);
                    rift_core::placement::holds(&tokens, &roc).then_some(roc)
                },
            )
        };
        rift_core::placement::relocation_as(facts, chosen)
    }

    /// What a relocation is decided from.
    fn relocation_facts(
        &self,
        windows: Windows<'_>,
        source: VirtualWorkspaceId,
        (space, destination): (SpaceId, VirtualWorkspaceId),
        window: WindowId,
        policy: WindowRelocation,
    ) -> RelocationFacts<VirtualWorkspaceId, SpaceId, Direction, LayoutSystemKind, LayoutId> {
        let reading = self.workspaces.reading(windows);
        RelocationFacts {
            policy,
            source,
            destination,
            families: self.family(source).zip(self.family(destination)),
            space,
            destination_space: reading.workspace_space(destination),
            owner: windows.workspace_for_window(window),
            projected_floating: self.is_window_floating(window),
            in_floats: self.floats.is_floating(window),
            layout: reading.active_layout(space, destination),
            preserve_widths: self.layout_settings.scrolling.preserve_window_sizes,
            unavailable: windows.is_temporarily_unavailable(window),
            placeable: windows.can_place_window(window),
        }
    }

    fn relocate_window_to_workspace(
        &mut self,
        windows: &mut WindowsMut<'_>,
        source: VirtualWorkspaceId,
        (space, destination): (SpaceId, VirtualWorkspaceId),
        window: WindowId,
        policy: WindowRelocation,
    ) -> bool {
        let facts =
            self.relocation_facts(windows.read(), source, (space, destination), window, policy);
        let (assign, projection, afterwards) = match Self::relocating(facts) {
            Relocation::Refused(reason) => {
                debug!(?reason, ?window, "relocation refused");
                return false;
            }
            Relocation::Move { assign, projection, afterwards } => (assign, projection, afterwards),
        };
        match assign {
            Assign::Already => {}
            Assign::Assign => {
                if !self.workspaces.assign_window_to_workspace(windows, space, window, destination)
                {
                    return false;
                }
            }
        }
        self.forget_native_layout_for_window_id(window);
        self.native.step(MemoryEvent::Forgotten(source));
        self.native.step(MemoryEvent::Forgotten(destination));
        self.workspaces[source].layout_system.update(WindowChange::Remove(window));
        let float_focus = projection.float_focus();
        match projection {
            Projection::Float { observed } => {
                self.floats.add_floating(window);
                match observed {
                    Observed::WasMember => {
                        self.workspaces[destination]
                            .layout_system
                            .update(WindowChange::Remove(window));
                    }
                    Observed::Moved => {}
                }
                self.leave_floats(window);
            }
            Projection::Unfloat { placed } => {
                self.floats.remove_floating(window);
                self.leave_floats(window);
                let placed = placed.with_width(|()| Width::AsIs);
                self.place_relocated(windows.read(), destination, window, placed);
            }
            Projection::Tile { placed } => {
                self.floats.remove_floating(window);
                self.place_relocated(windows.read(), destination, window, placed);
            }
            Projection::Toward { direction, width, layout } => {
                self.keep_width(windows.read(), window, width);
                self.workspaces[destination].layout_system.update(WindowChange::Add(
                    layout,
                    window,
                    Some(direction),
                ));
            }
        }
        match afterwards {
            Afterwards::Suspended => {
                self.suspend_window(windows.read(), window);
            }
            Afterwards::Resumed => {
                self.workspaces[destination]
                    .layout_system
                    .set_window_participation(window, true);
            }
            Afterwards::AsIs => {}
        }
        match float_focus {
            rift_core::placement::FloatFocusAfter::Clear => {
                if Self::clears(self.floats.focused(), |focused| focused == window) {
                    self.floats.set_focused(None);
                }
            }
            rift_core::placement::FloatFocusAfter::Keep => {}
        }
        true
    }

    /// A window leaving the floating set: its frame is forgotten, its focus remembered.
    fn leave_floats(&mut self, window: WindowId) {
        self.floats.remove_window(window);
        self.floats.set_last_focus(Some(window));
    }

    fn keep_width(&mut self, windows: Windows<'_>, window: WindowId, width: Width) {
        match width {
            Width::Preserve => self.preserve_scrolling_window_width(windows, window),
            Width::AsIs => {}
        }
    }

    /// A relocated window into the destination's tree, as the plan places it.
    fn place_relocated(
        &mut self,
        windows: Windows<'_>,
        destination: VirtualWorkspaceId,
        window: WindowId,
        placed: Placed<Width, LayoutSystemKind, LayoutId>,
    ) {
        match placed {
            Placed::Edited { tree, width } => {
                self.keep_width(windows, window, width);
                self.workspaces[destination].layout_system = tree;
            }
            Placed::Add { layout, width } => {
                self.keep_width(windows, window, width);
                self.workspaces[destination]
                    .layout_system
                    .update(WindowChange::Add(layout, window, None));
            }
            Placed::NoLayout => {}
        }
    }

    pub(crate) fn workspace_name(
        &self,
        windows: Windows<'_>,
        space: SpaceId,
        workspace_id: crate::model::VirtualWorkspaceId,
    ) -> Option<String> {
        self.workspaces
            .reading(windows)
            .workspace_info(space, workspace_id)
            .map(|ws| ws.name.clone())
    }

    pub fn is_window_floating(&self, window_id: WindowId) -> bool {
        self.floats.is_floating(window_id)
            || self.workspaces.workspaces.values().any(|ws| {
                matches!(&ws.layout_system, LayoutSystemKind::Floating(system) if system.contains_floating_window(window_id))
            })
    }

    /// Requested geometry is presentation intent, never native membership evidence. The
    /// model's frame for the window is the core's (the caller tells it first).
    pub(crate) fn prepare_window_placement(
        &mut self,
        windows: &mut WindowsMut<'_>,
        window: WindowId,
        frame: CGRect,
    ) {
        if self.is_window_floating(window)
            && let Some(assignment) = windows.read().workspace_for_window(window)
        {
            self.store_floating_position(assignment, window, frame);
        }
    }

    pub fn store_floating_position(
        &mut self,
        workspace: VirtualWorkspaceId,
        window: WindowId,
        frame: CGRect,
    ) {
        if let LayoutSystemKind::Floating(system) = &mut self.workspaces[workspace].layout_system {
            system.store_frame(window, frame);
            return;
        }
        self.floats.store(workspace, window, frame);
    }

    pub fn get_floating_position(
        &self,
        workspace: VirtualWorkspaceId,
        window: WindowId,
    ) -> Option<CGRect> {
        if let LayoutSystemKind::Floating(system) = &self.workspaces[workspace].layout_system {
            return system.frame(window);
        }
        self.floats.get(workspace, window)
    }

    pub fn workspace_floating_positions(
        &self,
        workspace: VirtualWorkspaceId,
    ) -> Vec<(WindowId, CGRect)> {
        self.floats.workspace_positions(workspace)
    }

    pub fn remove_floating_position(&mut self, window: WindowId) {
        self.floats.remove_window(window);
    }

    /// A window's size constraints live as long as the window, so only its retirement drops
    /// them. Leaving a layout doesn't: a move between Spaces arrives as a layout removal.
    pub(crate) fn retire_window(&mut self, wid: WindowId) {
        self.constraints.step(rift_core::constraints::ConstraintsEvent::Retired(wid));
    }

    /// Every window's constraints in the engine's shape, from the core's records: computed for
    /// each pass that reads them, never kept.
    fn constraint_records(&self) -> HashMap<WindowId, WindowLayoutConstraints> {
        self.constraints
            .windows()
            .map(|(window, c)| (window, super::core_geometry::engine_constraints(c)))
            .collect()
    }

    /// What an observation reports of `window`'s size, as the constraints machine reads it.
    fn observed_size(
        resizable: bool,
        size: CGSize,
        min: Option<CGSize>,
        max: Option<CGSize>,
    ) -> rift_core::constraints::Observed {
        rift_core::constraints::Observed {
            resizable,
            width: size.width,
            height: size.height,
            min: min.and_then(|min| rift_core::layout::Size::reported(min.width, min.height)),
            max_width: max.map_or(0.0, |s| s.width),
            max_height: max.map_or(0.0, |s| s.height),
        }
    }

    #[cfg(test)]
    pub(crate) fn has_window_constraints(&self, wid: WindowId) -> bool {
        self.constraints.get(wid).is_some()
    }

    pub(crate) fn transfer_persistent_window_identity(&mut self, from: WindowId, to: WindowId) {
        if from == to {
            return;
        }

        self.evicted.step(EvictionEvent::Replaced { from, to });
        self.edit_native_snapshots(to, WindowChange::Remove(to));
        self.edit_native_snapshots(from, WindowChange::Replace(from, to));
        // A live `to` identity can already be provisionally present when a saved `from` identity
        // is matched. Remove that projection before replacement; LayoutSystem::replace_window is
        // not required to deduplicate and otherwise the same window can survive in two workspaces.
        self.remove_window_from_all_tiling_trees(to);
        for (_, workspace) in self.workspaces.workspaces.iter_mut() {
            workspace.layout_system.update(WindowChange::Replace(from, to));
        }
        self.workspaces.transfer_window_identity(from, to);
        self.floats.replace_identity(from, to);
        self.constraints
            .step(rift_core::constraints::ConstraintsEvent::Replaced { from, to });
        if self.floats.focused() == Some(from) {
            self.floats.set_focused(Some(to));
        }
    }

    pub(crate) fn store_floating_window_positions(
        &mut self,
        windows: Windows<'_>,
        space: SpaceId,
        floating_positions: &[(WindowId, CGRect)],
    ) {
        if let Some(workspace) = self.workspaces.reading(windows).active_workspace(space) {
            for &(window, frame) in floating_positions {
                self.store_floating_position(workspace, window, frame);
            }
        }
    }
}

/// Where a command acts, found: the command's Space, the workspace it shows, that workspace's
/// layout (the engine's handle in `rift_core::routing::Place`, which never crosses to Roc).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct At {
    space: SpaceId,
    workspace: VirtualWorkspaceId,
    layout: LayoutId,
}

/// What a Space shows, as a layout mode reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceLayout {
    Shows(LayoutMode),
    NoWorkspace,
}

/// A layout system's mode, as the core reads it: read off the system itself, so a route that
/// names a mode names the system the engine then matches on.
fn system_mode(system: &LayoutSystemKind) -> rift_core::mode_switch::Mode {
    use rift_core::mode_switch::Mode;
    match system {
        LayoutSystemKind::Traditional(_) => Mode::Traditional,
        LayoutSystemKind::Bsp(_) => Mode::Bsp,
        LayoutSystemKind::Stack(_) => Mode::Stack,
        LayoutSystemKind::MasterStack(_) => Mode::MasterStack,
        LayoutSystemKind::Scrolling(_) => Mode::Scrolling,
        LayoutSystemKind::Floating(_) => Mode::Floating,
    }
}

/// Where a master-stack command acts: the master-stack system itself when the layout is one.
/// A move's workspace selector, parsed once at the command's entry: "next" and "prev" step from
/// the window's own workspace; anything else is resolved as a selector. Only this command reads
/// them as steps (the protocol's selector stays a name for every other command).
enum MoveTarget<'a> {
    Step(Direction),
    Selected(&'a WorkspaceSelector),
}

impl<'a> MoveTarget<'a> {
    fn parse(selector: &'a WorkspaceSelector) -> Self {
        match selector {
            WorkspaceSelector::Name(name) if name == "next" => MoveTarget::Step(Direction::Right),
            WorkspaceSelector::Name(name) if name == "prev" => MoveTarget::Step(Direction::Left),
            selector => MoveTarget::Selected(selector),
        }
    }
}

fn master_place(
    workspaces: &mut WorkspaceStore,
    place: rift_core::routing::Place<At>,
) -> rift_core::routing::ModePlace<(&mut crate::layout_engine::systems::MasterStackLayoutSystem, At)>
{
    use rift_core::routing::ModePlace;
    match place.located() {
        Err(why) => ModePlace::Placeless(why),
        Ok(at) => match &mut workspaces[at.workspace].layout_system {
            LayoutSystemKind::MasterStack(system) => ModePlace::OfMode((system, at)),
            _ => ModePlace::AnotherMode,
        },
    }
}

/// Where a strip command acts: the scrolling system itself when the layout is one.
fn strip_place(
    workspaces: &mut WorkspaceStore,
    place: rift_core::routing::Place<At>,
) -> rift_core::routing::ModePlace<(&mut crate::layout_engine::systems::ScrollingLayoutSystem, At)>
{
    use rift_core::routing::ModePlace;
    match place.located() {
        Err(why) => ModePlace::Placeless(why),
        Ok(at) => match &mut workspaces[at.workspace].layout_system {
            LayoutSystemKind::Scrolling(system) => ModePlace::OfMode((system, at)),
            _ => ModePlace::AnotherMode,
        },
    }
}

/// A layout command's kind, its payload left behind.
fn command_kind(command: &LayoutCommand) -> rift_core::routing::CommandKind {
    use rift_core::routing::CommandKind as K;
    match command {
        LayoutCommand::NextWindow => K::NextWindow,
        LayoutCommand::PrevWindow => K::PrevWindow,
        LayoutCommand::MoveFocus(_) => K::MoveFocus,
        LayoutCommand::Ascend => K::Ascend,
        LayoutCommand::Descend => K::Descend,
        LayoutCommand::MoveNode(_) => K::MoveNode,
        LayoutCommand::JoinWindow(_) => K::JoinWindow,
        LayoutCommand::ConsumeOrExpelWindow(_) => K::ConsumeOrExpelWindow,
        LayoutCommand::ToggleStack => K::ToggleStack,
        LayoutCommand::ToggleOrientation => K::ToggleOrientation,
        LayoutCommand::Balance => K::Balance,
        LayoutCommand::UnjoinWindows => K::UnjoinWindows,
        LayoutCommand::ToggleFocusFloating => K::ToggleFocusFloating,
        LayoutCommand::ToggleWindowFloating => K::ToggleWindowFloating,
        LayoutCommand::ToggleWindowFloatingWithOptions(_) => K::ToggleWindowFloatingWithOptions,
        LayoutCommand::ToggleFullscreen => K::ToggleFullscreen,
        LayoutCommand::ToggleFullscreenWithinGaps => K::ToggleFullscreenWithinGaps,
        LayoutCommand::ResizeWindowGrow(_) => K::ResizeWindowGrow,
        LayoutCommand::ResizeWindowShrink(_) => K::ResizeWindowShrink,
        LayoutCommand::ResizeWindowBy { .. } => K::ResizeWindowBy,
        LayoutCommand::ScrollStrip { .. } => K::ScrollStrip,
        LayoutCommand::SnapStrip => K::SnapStrip,
        LayoutCommand::SwitchPresetColumnWidth { .. } => K::SwitchPresetColumnWidth,
        LayoutCommand::CenterSelection => K::CenterSelection,
        LayoutCommand::NextWorkspace(_) => K::NextWorkspace,
        LayoutCommand::PrevWorkspace(_) => K::PrevWorkspace,
        LayoutCommand::SwitchToWorkspace(_) => K::SwitchToWorkspace,
        LayoutCommand::MoveWindowToWorkspace { .. } => K::MoveWindowToWorkspace,
        LayoutCommand::SetWorkspaceLayout { .. } => K::SetWorkspaceLayout,
        LayoutCommand::CreateWorkspace => K::CreateWorkspace,
        LayoutCommand::SwitchToLastWorkspace => K::SwitchToLastWorkspace,
        LayoutCommand::SwapWindows(..) => K::SwapWindows,
        LayoutCommand::MoveStackTab { .. } => K::MoveStackTab,
        LayoutCommand::AdjustMasterRatio(_) => K::AdjustMasterRatio,
        LayoutCommand::AdjustMasterCount { .. } => K::AdjustMasterCount,
        LayoutCommand::PromoteToMaster => K::PromoteToMaster,
        LayoutCommand::SwapMasterStack => K::SwapMasterStack,
        LayoutCommand::RotateMasterStackNext => K::RotateMasterStackNext,
        LayoutCommand::RotateMasterStackPrev => K::RotateMasterStackPrev,
    }
}

/// A layout's windows with its selection among them. Every layout system selects one of its own
/// windows (the BSP tree's node, the stack's list, the group forest's leaf, the columns' member),
/// all of which `windows(.., WindowQuery::All)` lists.
fn laid(
    mut windows: Vec<WindowId>,
    selected: Option<WindowId>,
) -> rift_core::mode_switch::Laid<WindowId> {
    use rift_core::mode_switch::Laid;
    match selected {
        None => Laid::Unselected(windows),
        Some(selected) => {
            let at = windows
                .iter()
                .position(|w| *w == selected)
                .expect("a layout selects one of its own windows");
            let after = windows.split_off(at + 1);
            windows.pop();
            Laid::Selected {
                before: windows,
                selected,
                after,
            }
        }
    }
}

/// The config's layout mode, as the core reads it.
/// A layout mode as the core's word (and back, [`layout_mode`]).
pub(crate) fn core_mode(mode: LayoutMode) -> rift_core::mode_switch::Mode {
    use rift_core::mode_switch::Mode;
    match mode {
        LayoutMode::Traditional => Mode::Traditional,
        LayoutMode::Bsp => Mode::Bsp,
        LayoutMode::Stack => Mode::Stack,
        LayoutMode::MasterStack => Mode::MasterStack,
        LayoutMode::Scrolling => Mode::Scrolling,
        LayoutMode::Floating => Mode::Floating,
    }
}

pub(crate) fn layout_mode(mode: rift_core::mode_switch::Mode) -> LayoutMode {
    use rift_core::mode_switch::Mode;
    match mode {
        Mode::Traditional => LayoutMode::Traditional,
        Mode::Bsp => LayoutMode::Bsp,
        Mode::Stack => LayoutMode::Stack,
        Mode::MasterStack => LayoutMode::MasterStack,
        Mode::Scrolling => LayoutMode::Scrolling,
        Mode::Floating => LayoutMode::Floating,
    }
}

#[cfg(test)]
mod tests {
    use objc2_core_foundation::{CGPoint, CGSize};

    use super::*;
    use crate::common::collections::HashMap;
    use crate::common::config::{
        LayoutMode, LayoutSettings, VirtualWorkspaceSettings, WorkspaceSelector,
    };
    use crate::layout_engine::systems::{Focus, WindowQuery};
    use crate::model::window_store::OwnedWindows;

    #[test]
    fn simultaneous_suspensions_keep_workspace_owners_through_inactive_returns_and_mode_changes() {
        for mode in [
            LayoutMode::Traditional,
            LayoutMode::Bsp,
            LayoutMode::Stack,
            LayoutMode::MasterStack,
            LayoutMode::Scrolling,
        ] {
            let mut settings = LayoutSettings::default();
            settings.mode = mode;
            let mut engine = LayoutEngine::new(&VirtualWorkspaceSettings::default(), &settings);
            let mut store = OwnedWindows::default();
            let space = SpaceId::new(91);
            let _ = engine.handle_event(
                &mut store.view_mut(),
                LayoutEvent::SpaceExposed(space, CGSize::new(1200.0, 800.0)),
            );
            let owner = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
            let other = engine.workspaces.listed_after_init(&mut store.view_mut(), space)[1].0;
            let windows = [WindowId::new(1, 1), WindowId::new(2, 1)];
            for &window in &windows {
                store
                    .view_mut()
                    .insert_manageable_window(window, live_window(CGSize::new(500.0, 500.0)));
                assert!(engine.workspaces.assign_window_to_workspace(
                    &mut store.view_mut(),
                    space,
                    window,
                    owner
                ));
                let _ = engine
                    .handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, window));
            }
            assert!(engine.relocate_window_to_workspace(
                &mut store.view_mut(),
                owner,
                (space, other),
                windows[1],
                WindowRelocation::Observed
            ));
            for &window in &windows {
                store.invalidate_ax_identity(window);
                let _ = engine
                    .handle_event(&mut store.view_mut(), LayoutEvent::WindowSuspended(window));
            }
            let _ = engine.handle_event(
                &mut store.view_mut(),
                LayoutEvent::WindowFocused(space, windows[0]),
            );
            assert_eq!(
                engine.focused_window(),
                None,
                "stale focus must not reactivate a suspended member"
            );
            assert!(engine.native.is_empty(), "suspension never snapshots topology");
            engine.workspaces.set_active_workspace(&mut store.view_mut(), space, other);
            store.validate_ax_identity(windows[0]);
            let _ = engine.handle_event(
                &mut store.view_mut(),
                LayoutEvent::WindowAdded(space, windows[0]),
            );
            assert_eq!(
                engine.workspaces.reading(store.view()).active_workspace(space),
                Some(other)
            );
            assert_eq!(store.view().workspace_for_window(windows[0]), Some(owner));
            assert!(
                engine.workspaces[owner].layout_system.window_participates(windows[0]),
                "a confirmed AX return restores its slot without selecting its workspace"
            );
            assert!(!engine.workspaces[other].layout_system.window_participates(windows[1]));
            let next_mode = if mode == LayoutMode::Bsp {
                LayoutMode::Traditional
            } else {
                LayoutMode::Bsp
            };
            engine.switch_workspace_layout_mode(store.view(), space, other, next_mode);
            assert!(!engine.workspaces[other].layout_system.window_participates(windows[1]));
            store.validate_ax_identity(windows[1]);
            let _ = engine.handle_event(
                &mut store.view_mut(),
                LayoutEvent::WindowAdded(space, windows[1]),
            );
            assert_eq!(store.view().workspace_for_window(windows[1]), Some(other));
            store.view_mut().remove_window(windows[0]);
            let _ =
                engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowRemoved(windows[0]));
            assert!(
                engine.workspaces[owner]
                    .layout_system
                    .windows(
                        engine.workspaces[owner].active_layout().unwrap(),
                        WindowQuery::All
                    )
                    .is_empty()
            );
            let _ =
                engine.handle_event(&mut store.view_mut(), LayoutEvent::AppClosed(windows[1].pid));
            assert!(
                engine.workspaces[other]
                    .layout_system
                    .windows(
                        engine.workspaces[other].active_layout().unwrap(),
                        WindowQuery::All
                    )
                    .is_empty()
            );
        }
    }

    fn test_engine() -> LayoutEngine {
        LayoutEngine::new(&VirtualWorkspaceSettings::default(), &LayoutSettings::default())
    }

    fn live_window(size: CGSize) -> crate::model::reactor::WindowState {
        let frame = CGRect::new(CGPoint::ZERO, size);
        crate::actor::reactor::testing::make_window_info(frame, None, "Window", None).into()
    }

    fn window_layout_info(window_id: WindowId, current_size: CGSize) -> WindowLayoutInfo {
        WindowLayoutInfo {
            window_id,
            title: None,
            ax_role: None,
            ax_subrole: None,
            is_resizable: true,
            current_size,
            min_size: None,
            max_size: None,
        }
    }

    fn test_display_frame(center: CGPoint) -> CGRect {
        CGRect::new(
            CGPoint::new(center.x - 500.0, center.y - 500.0),
            CGSize::new(1000.0, 1000.0),
        )
    }

    #[test]
    fn move_node_crosses_display_edge_and_enters_at_near_edge() {
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            for stacked in [false, true] {
                let mut engine = test_engine();
                let mut store = OwnedWindows::default();
                let source = SpaceId::new(1);
                let target = SpaceId::new(2);
                let size = CGSize::new(1000.0, 1000.0);
                let moving = WindowId::new(1, 2);
                for (space, ids) in [(source, vec![1, 2]), (target, vec![3, 4, 5])] {
                    for &idx in &ids {
                        store
                            .view_mut()
                            .insert_manageable_window(WindowId::new(1, idx), live_window(size));
                    }
                    let _ = engine.handle_event(
                        &mut store.view_mut(),
                        LayoutEvent::SpaceExposed(space, size),
                    );
                    let _ = engine.handle_event(
                        &mut store.view_mut(),
                        LayoutEvent::windows_observed(
                            space,
                            1,
                            ids.into_iter()
                                .map(|idx| window_layout_info(WindowId::new(1, idx), size))
                                .collect(),
                            None,
                        ),
                    );
                    let (ws, layout) = engine
                        .workspaces
                        .reading(store.view())
                        .active_layout_for_space(space)
                        .unwrap();
                    let LayoutSystemKind::Traditional(system) =
                        &mut engine.workspaces[ws].layout_system
                    else {
                        panic!("expected traditional layout");
                    };
                    if stacked {
                        system
                            .edit(
                                layout,
                                LayoutEdit::Group(GroupEdit::Stack(
                                    crate::common::config::StackDefaultOrientation::Vertical,
                                )),
                            )
                            .discard();
                    } else if matches!(direction, Direction::Up | Direction::Down) {
                        assert!(system.edit(layout, LayoutEdit::ToggleOrientation).changed());
                    }
                    // Select the far side on the destination, so selection-based insertion is wrong.
                    let selected = if space == source {
                        moving
                    } else {
                        WindowId::new(1, 5)
                    };
                    system.focus(layout, Focus::Select(selected)).handled;
                    if space == source
                        && (direction == Direction::Up
                            || (direction == Direction::Left && !stacked))
                    {
                        system.focus(layout, Focus::Select(WindowId::new(1, 1))).handled;
                    }
                }
                let moving =
                    if direction == Direction::Up || (direction == Direction::Left && !stacked) {
                        WindowId::new(1, 1)
                    } else {
                        moving
                    };
                let _ = engine.handle_event(
                    &mut store.view_mut(),
                    LayoutEvent::WindowFocused(source, moving),
                );
                let offset = match direction {
                    Direction::Left => CGPoint::new(-1000.0, 0.0),
                    Direction::Right => CGPoint::new(1000.0, 0.0),
                    Direction::Up => CGPoint::new(0.0, -1000.0),
                    Direction::Down => CGPoint::new(0.0, 1000.0),
                };
                let centers = HashMap::from_iter([
                    (source, test_display_frame(CGPoint::new(0.0, 0.0))),
                    (target, test_display_frame(offset)),
                ]);
                let _ = engine.handle_command(
                    &mut store.view_mut(),
                    Some(source),
                    &[source, target],
                    &centers,
                    LayoutCommand::MoveNode(direction),
                );
                let (source_ws, source_layout) = engine
                    .workspaces
                    .reading(store.view())
                    .active_layout_for_space(source)
                    .unwrap();
                let (target_ws, target_layout) = engine
                    .workspaces
                    .reading(store.view())
                    .active_layout_for_space(target)
                    .unwrap();
                assert!(
                    !engine.workspaces[source_ws]
                        .layout_system
                        .contains_window(source_layout, moving),
                    "{direction:?}, stacked={stacked}"
                );
                assert!(
                    engine.workspaces[target_ws]
                        .layout_system
                        .contains_window(target_layout, moving)
                );
                let gaps = engine.layout_settings.gaps.clone();
                let frames: HashMap<_, _> = engine
                    .calculate_layout(
                        store.view(),
                        target,
                        CGRect::new(CGPoint::new(0.0, 0.0), size),
                        &gaps,
                        Default::default(),
                    )
                    .into_iter()
                    .collect();
                for other in [3, 4, 5].map(|idx| WindowId::new(1, idx)) {
                    let a = frames[&moving];
                    let b = frames[&other];
                    assert!(
                        match direction {
                            Direction::Right => a.max().x <= b.min().x,
                            Direction::Left => a.min().x >= b.max().x,
                            Direction::Down => a.max().y <= b.min().y,
                            Direction::Up => a.min().y >= b.max().y,
                        },
                        "{direction:?}, stacked={stacked}: {a:?} vs {b:?}"
                    );
                }
            }
        }
    }

    /// Each layout pass of a Space is counted for that Space (which passes run a layout
    /// system's shadow, floating's or the scrolling translation's, is decided by its count:
    /// every one in tests). The layouts here are traditional, which has no shadow of its own.
    #[test]
    fn each_spaces_layout_passes_are_counted_for_the_shadow() {
        let mut window_store = OwnedWindows::default();
        let mut engine = test_engine();
        let (a, b) = (SpaceId::new(95), SpaceId::new(96));
        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1000.0, 1000.0));
        let size = CGSize::new(500.0, 500.0);
        for (space, pid) in [(a, 61), (b, 62)] {
            let window = WindowId::new(pid, 1);
            window_store.view_mut().insert_manageable_window(window, live_window(size));
            let _ = engine.handle_event(
                &mut window_store.view_mut(),
                LayoutEvent::SpaceExposed(space, screen.size),
            );
            let _ = engine.handle_event(
                &mut window_store.view_mut(),
                LayoutEvent::windows_observed(
                    space,
                    pid,
                    vec![window_layout_info(window, size)],
                    None,
                ),
            );
        }
        let gaps = engine.layout_settings.gaps.clone();
        for space in [a, a, b] {
            let frames = engine.calculate_layout_with_virtual_workspaces(
                window_store.view(),
                space,
                screen,
                &gaps,
                Default::default(),
                |_| None,
                &[screen],
            );
            assert_eq!(frames.len(), 1);
        }
        let mut passes = super::super::core_geometry::ShadowPasses::default();
        passes.pass(a);
        passes.pass(a);
        passes.pass(b);
        assert_eq!(engine.shadow_passes, passes);
    }

    #[test]
    fn observing_one_window_cannot_rewrite_sibling_topology() {
        let mut window_store = OwnedWindows::default();
        let mut engine = test_engine();
        let space = SpaceId::new(94);
        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1000.0, 1000.0));
        let pid: pid_t = 5153;
        let w1 = WindowId::new(pid, 1);
        let w2 = WindowId::new(pid, 2);
        let size = CGSize::new(500.0, 500.0);
        for window in [w1, w2] {
            window_store.view_mut().insert_manageable_window(window, live_window(size));
        }
        let info = |wid| window_layout_info(wid, size);

        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::SpaceExposed(space, screen.size),
        );
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::windows_observed(space, pid, vec![info(w1), info(w2)], None),
        );
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::WindowFocused(space, w1),
        );
        let _ = engine.handle_command(
            &mut window_store.view_mut(),
            Some(space),
            &[space],
            &HashMap::default(),
            LayoutCommand::ResizeWindowBy {
                amount: rift_protocol::Amount::literal(0.2),
            },
        );

        let gaps = engine.layout_settings.gaps.clone();
        let before =
            engine.calculate_layout(window_store.view(), space, screen, &gaps, Default::default());

        // A partial AX inventory observes w1 but says nothing about w2.
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::windows_observed(space, pid, vec![info(w1)], None),
        );

        assert_eq!(
            engine.calculate_layout(window_store.view(), space, screen, &gaps, Default::default()),
            before,
            "partial discovery must not remove an assigned window or reset its split"
        );
    }

    #[test]
    fn drag_preview_matches_committed_geometry_with_asymmetric_constraints() {
        use crate::layout_engine::{WindowDropAction, WindowDropRequest};

        for mode in [
            LayoutMode::Traditional,
            LayoutMode::Bsp,
            LayoutMode::MasterStack,
            LayoutMode::Scrolling,
            LayoutMode::Stack,
        ] {
            for action in [
                crate::layout_engine::WindowDropAction::Swap,
                WindowDropAction::Insert(Direction::Down),
            ] {
                let settings = LayoutSettings {
                    mode,
                    ..LayoutSettings::default()
                };
                let mut engine = LayoutEngine::new(&VirtualWorkspaceSettings::default(), &settings);
                let mut store = OwnedWindows::default();
                let space = SpaceId::new(96);
                let screen = CGRect::new(CGPoint::ZERO, CGSize::new(1200.0, 800.0));
                let gaps = settings.gaps.effective_for_display(None);
                let line = crate::common::config::StackLineSettings::default();
                let source = WindowId::new(1, 1);
                let target = WindowId::new(1, 2);
                let _ = engine.handle_event(
                    &mut store.view_mut(),
                    LayoutEvent::SpaceExposed(space, screen.size),
                );
                let owner =
                    engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
                for window in [source, target, WindowId::new(1, 3)] {
                    store.view_mut().insert_manageable_window(window, live_window(screen.size));
                    assert!(engine.workspaces.assign_window_to_workspace(
                        &mut store.view_mut(),
                        space,
                        window,
                        owner
                    ));
                    let _ = engine.handle_event(
                        &mut store.view_mut(),
                        LayoutEvent::WindowAdded(space, window),
                    );
                }
                engine.constraints.step(rift_core::constraints::ConstraintsEvent::Observed {
                    window: source,
                    app: source.pid,
                    respect_min_size: false,
                    observed: LayoutEngine::observed_size(
                        true,
                        CGSize::new(0.0, 0.0),
                        None,
                        Some(CGSize::new(180.0, 0.0)),
                    ),
                });
                let before =
                    engine.calculate_layout(store.view(), space, screen, &gaps, line.reserve());
                let preview = engine
                    .drop_preview_frame(
                        store.view().core,
                        space,
                        source,
                        target,
                        action,
                        screen,
                        None,
                        &line,
                    )
                    .unwrap_or_else(|| panic!("missing {mode:?} {action:?} preview"));

                assert_eq!(
                    engine.calculate_layout(store.view(), space, screen, &gaps, line.reserve()),
                    before
                );
                assert!(engine.apply_window_drop(store.view(), WindowDropRequest {
                    source,
                    target,
                    space,
                    action
                }));
                let after =
                    engine.calculate_layout(store.view(), space, screen, &gaps, line.reserve());
                assert_eq!(
                    after.iter().find(|(window, _)| *window == source).unwrap().1,
                    preview.frame,
                    "{mode:?} {action:?}"
                );
            }
        }
    }

    #[test]
    fn a_drop_that_leaves_the_window_in_its_slot_previews_so_and_is_refused() {
        for (action, stays) in [
            (
                crate::layout_engine::WindowDropAction::Insert(Direction::Left),
                true,
            ),
            (
                crate::layout_engine::WindowDropAction::Insert(Direction::Right),
                false,
            ),
        ] {
            let settings = LayoutSettings {
                mode: LayoutMode::Traditional,
                ..LayoutSettings::default()
            };
            let mut engine = LayoutEngine::new(&VirtualWorkspaceSettings::default(), &settings);
            let mut store = OwnedWindows::default();
            let space = SpaceId::new(96);
            let screen = CGRect::new(CGPoint::ZERO, CGSize::new(1200.0, 800.0));
            let line = crate::common::config::StackLineSettings::default();
            // `source` is left of `target`: dropping it on target's left changes nothing.
            let (source, target) = (WindowId::new(1, 1), WindowId::new(1, 2));
            let _ = engine.handle_event(
                &mut store.view_mut(),
                LayoutEvent::SpaceExposed(space, screen.size),
            );
            let owner = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
            for window in [source, target] {
                store.view_mut().insert_manageable_window(window, live_window(screen.size));
                assert!(engine.workspaces.assign_window_to_workspace(
                    &mut store.view_mut(),
                    space,
                    window,
                    owner
                ));
                let _ = engine
                    .handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, window));
            }
            let preview = engine
                .drop_preview_frame(
                    store.view().core,
                    space,
                    source,
                    target,
                    action,
                    screen,
                    None,
                    &line,
                )
                .expect("a preview");
            assert_eq!(preview.same_slot, stays, "{action:?}");
            let drop = crate::layout_engine::WorkspaceDropRequest {
                window: source,
                workspace: owner,
                target: Some((target, action)),
                frame: None,
            };
            let layout =
                engine.workspaces.reading(store.view()).active_layout(space, owner).unwrap();
            let order = |engine: &LayoutEngine| {
                engine.workspaces[owner].layout_system.windows(layout, WindowQuery::Visible)
            };
            assert_eq!(order(&engine), vec![source, target]);
            assert_eq!(
                engine.relocate_window_with_drop(&mut store.view_mut(), &drop),
                !stays,
                "{action:?}"
            );
            let expected = if stays {
                vec![source, target]
            } else {
                vec![target, source]
            };
            assert_eq!(
                order(&engine),
                expected,
                "{action:?}: the edited tree is in place"
            );
        }
    }

    /// A floating window dropped elsewhere in its own workspace keeps the new frame.
    #[test]
    fn a_floating_drop_in_its_own_workspace_stores_the_new_frame() {
        let (mut engine, mut store, _, workspace, window) = floating_window();
        let frame = CGRect::new(CGPoint::new(100.0, 50.0), CGSize::new(400.0, 300.0));
        let drop = crate::layout_engine::WorkspaceDropRequest {
            window,
            workspace,
            target: None,
            frame: Some(frame),
        };
        assert!(engine.relocate_window_with_drop(&mut store.view_mut(), &drop));
        assert_eq!(engine.get_floating_position(workspace, window), Some(frame));
        assert!(
            !engine.relocate_window_with_drop(&mut store.view_mut(), &drop),
            "dropped where it is now"
        );
    }

    /// A drop's facts: the target's own membership and floating, not the dropped window's.
    #[test]
    fn a_drops_target_facts_are_the_targets_own() {
        let (mut engine, mut store, space, workspace, floating) = floating_window();
        let tiled = WindowId::new(9, 2);
        store
            .view_mut()
            .insert_manageable_window(tiled, live_window(CGSize::new(400.0, 300.0)));
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            tiled,
            workspace
        ));
        let action = crate::layout_engine::WindowDropAction::Swap;
        let drop = crate::layout_engine::WorkspaceDropRequest {
            window: tiled,
            workspace,
            target: Some((floating, action)),
            frame: None,
        };
        let facts = engine.drop_facts(store.view(), &drop);
        assert!(!facts.floating);
        assert_eq!(
            facts.target,
            Some(DropTarget {
                window: floating,
                action,
                in_destination: true,
                floating: true
            })
        );
        assert_eq!(
            rift_core::placement::drop_plan(facts),
            DropPlan::Refused(rift_core::placement::DropRefusal::FloatingTarget)
        );
    }

    /// Every kind of display and departure question through the engine's door; under
    /// `roc-core` the Roc core answers too (a difference, or an answer of another kind, fails
    /// here).
    #[test]
    fn each_display_question_answers_in_its_own_kind() {
        use rift_core::display_memory::{Homed, MoveAsk, RehomedAsk, Resync, ResyncAsk};
        use rift_core::native_memory::{Move, Origin};
        let mut workspaces: slotmap::SlotMap<VirtualWorkspaceId, ()> = slotmap::SlotMap::with_key();
        let (one, two) = (workspaces.insert(()), workspaces.insert(()));
        let (here, there) = (SpaceId::new(1), SpaceId::new(2));
        assert_eq!(
            LayoutEngine::displaying(&RehomedAsk(vec![
                (one, Homed::Homed),
                (two, Homed::Homeless)
            ])),
            vec![two]
        );
        assert_eq!(
            LayoutEngine::displaying(&ResyncAsk { changed: false, rehomed: 1 }),
            Resync::Resync
        );
        assert_eq!(
            LayoutEngine::displaying(&ResyncAsk { changed: false, rehomed: 0 }),
            Resync::Unchanged
        );
        let moving = |origin, target| MoveAsk { origin, target };
        assert_eq!(
            LayoutEngine::displaying(&moving(Origin::On(here), there)),
            Move::Departure
        );
        assert_eq!(
            LayoutEngine::displaying(&moving(Origin::On(here), here)),
            Move::Within
        );
        assert_eq!(
            LayoutEngine::displaying(&moving(Origin::Unassigned, here)),
            Move::Unassigned
        );
    }

    /// Every kind of event routing question through the engine's door, the payloads (a window, a
    /// layout's handle, a Space) put back; under `roc-core` the Roc core answers too.
    #[test]
    fn each_event_question_answers_in_its_own_kind() {
        use rift_core::event_routing::*;
        use rift_core::mode_switch::Mode;
        let w = WindowId::new(7, 1);
        assert_eq!(
            LayoutEngine::eventing(AddedAsk {
                reported: 1u8,
                home: Home::Known(2)
            }),
            2
        );
        assert_eq!(
            LayoutEngine::eventing(AddedAsk {
                reported: 1u8,
                home: Home::Unknown
            }),
            1
        );
        assert_eq!(
            LayoutEngine::eventing(GateAsk(Subject::Window(ClaimState::Held))),
            Gate::ClaimHeld
        );
        assert_eq!(
            LayoutEngine::eventing(FocusedAsk(Placement::InLayout {
                window: w,
                at: 'L',
                focused: FocusNow::NotFocused,
                selection: SelectionAt::Elsewhere,
                mode: Mode::Scrolling,
            })),
            FocusedRoute::Tiled {
                window: w,
                at: 'L',
                select: SelectMove::Move,
                report: Report::Changed
            }
        );
        assert_eq!(
            LayoutEngine::eventing(FocusedAsk(Placement::<WindowId, char>::Floating(w))),
            FocusedRoute::Floating(w)
        );
        assert_eq!(
            LayoutEngine::eventing(ResizedAsk(Ordered::OrderedOut)),
            Resized::IgnoredWhileHidden
        );
        assert_eq!(
            LayoutEngine::eventing(LeavingAsk(FocusOwner::Leaving)),
            FocusAfterLeaving::Clear
        );
        assert_eq!(
            LayoutEngine::eventing(MarkAsk(Mode::Floating)),
            Mark::ClearFloating
        );
        assert_eq!(
            LayoutEngine::eventing(SettleAsk(Outcome::Stayed {
                source: Source::Discovered,
                floats: Floats::Tiles,
                focus: RuleFocus::NoRequest,
            })),
            Settle::Stayed {
                scrub: Scrub::AllButTarget,
                preserve: Preserve::KeepSelection
            }
        );
        assert_eq!(
            LayoutEngine::eventing(RuleFocusAsk {
                focus: RuleFocus::Requested((w, 3u8, Showing::Another)),
                change: LayoutChange::Unchanged,
            }),
            RuleFocusRoute::Defer(w, 3)
        );
    }

    /// Every kind of routing question through the engine's door, the payloads (a window, a
    /// layout's handle) put back; under `roc-core` the Roc core answers too (a different word, or
    /// one of another kind, fails here).
    #[test]
    fn each_route_question_answers_in_its_own_kind() {
        use rift_core::floats::FullscreenKind::{Full, WithinGaps};
        use rift_core::mode_switch::Mode;
        use rift_core::routing::*;
        let w = WindowId::new(7, 1);
        let at = 'L';
        assert_eq!(
            LayoutEngine::routing(ForgetsAsk(CommandKind::Balance)),
            Forget::Workspace
        );
        assert_eq!(
            LayoutEngine::routing(ScrollAsk(CommandKind::ScrollStrip)),
            Scroll::Carry
        );
        assert_eq!(
            LayoutEngine::routing(ToggleFloatAsk(Focus::Tiled((w, HomeMode::NotFloating)))),
            ToggleFloat::Float(w)
        );
        assert_eq!(
            LayoutEngine::routing(FullscreenAsk {
                focus: FullscreenFocus::Floating(w, Some(WithinGaps)),
                asked: Full,
                place: Place::<char>::NoCommandSpace,
            }),
            Fullscreen::Floating(w, FloatingFullscreen::Switch)
        );
        assert_eq!(
            LayoutEngine::routing(FocusFloatingAsk {
                focus: Focus::Floating(w),
                place: Place::Layout(at)
            }),
            FocusFloating::ToTiled(at)
        );
        assert_eq!(
            LayoutEngine::routing(CycleAsk {
                focus: Focus::<WindowId>::Unfocused,
                place: CyclePlace::<u8, char>::Layout(at),
            }),
            Cycle::Visible(at)
        );
        assert_eq!(
            LayoutEngine::routing(SelectAsk {
                command: SelectCommand::Ascend,
                focus: Focus::Floating(w),
                place: Place::Layout(at),
            }),
            Select::Refused(TiledRefusal::FocusIsFloating)
        );
        assert_eq!(
            LayoutEngine::routing(ResizeAsk {
                focus: Focus::Tiled(w),
                place: Place::Layout(at)
            }),
            Resize::Resize(at)
        );
        assert_eq!(
            LayoutEngine::routing(ModeCommandAsk(ModePlace::<char>::AnotherMode)),
            ModeCommand::Refused(ModeRefusal::LayoutIsAnotherMode)
        );
        assert_eq!(
            LayoutEngine::routing(PlacedAsk(Place::<char>::WorkspaceHasNoLayout)),
            Placed::Refused(Placeless::WorkspaceHasNoLayout)
        );
        assert_eq!(
            LayoutEngine::routing(NextInCycleAsk {
                len: 3,
                focused: Some(2),
                selected: None,
                forward: true
            }),
            Some(0)
        );
        assert_eq!(
            LayoutEngine::routing(TargetAsk {
                raised: vec![w, WindowId::new(7, 2)],
                selection: None
            }),
            (vec![w], Target::LastRaised(WindowId::new(7, 2)))
        );
        assert_eq!(
            LayoutEngine::routing(SpillAsk {
                moved: false,
                next: Some(Mode::Traditional),
                toward: Toward::End
            }),
            Spill::Spill(Order::Reversed)
        );
        assert_eq!(
            LayoutEngine::routing(BoundaryAsk {
                run: Some(0.5),
                excess: 0.5,
                threshold: 1.0
            }),
            Boundary::Hit
        );
        // The workspace commands: the workspaces, the window and the Space put back.
        let (here, there) = (10u8, 20u8);
        assert_eq!(
            LayoutEngine::routing(StepAsk(StepFacts::From {
                current: here,
                target: Some(there)
            })),
            Step::Switch(there)
        );
        assert_eq!(
            LayoutEngine::routing(StepAsk(StepFacts::From {
                current: here,
                target: Some(here)
            })),
            Step::Stay
        );
        assert_eq!(
            LayoutEngine::routing(NamedAsk(Naming::Shown(Some(there)))),
            Named::Workspace(there)
        );
        assert_eq!(
            LayoutEngine::routing(NamedAsk(Naming::<u8>::Said(None))),
            Named::Refused(NamedRefusal::NoSuchWorkspace)
        );
        assert_eq!(
            LayoutEngine::routing(MoveAsk(MoveFacts::Resolved {
                window: w,
                from: here,
                on: 'S',
                to: Some(there),
            })),
            Move::Relocate {
                window: w,
                from: here,
                on: 'S',
                to: there
            }
        );
        assert_eq!(
            LayoutEngine::routing(MoveAsk(MoveFacts::Resolved {
                window: w,
                from: here,
                on: 'S',
                to: Some(here),
            })),
            Move::Refused(MoveRefusal::AlreadyThere)
        );
        assert_eq!(
            LayoutEngine::routing(MovedAsk {
                follow: Follow::Stay,
                across: Across::SameSpace,
                placeable: Placeable::Placeable,
                shown: Shown::Source(Remaining::First(w)),
            }),
            Moved::OutOfShown(Remaining::First(w))
        );
    }

    /// Every kind of mode and restructuring question through the engine's door, a stack toggle's
    /// raised windows put back; under `roc-core` the Roc core answers too (a difference, or an
    /// answer of another kind, fails here).
    #[test]
    fn each_mode_question_answers_in_its_own_kind() {
        use rift_core::mode_switch::{
            Arrival, DefaultMode, Laid, Mode, ModeSwitch, OrientationAsk, OrientationEdit, Parent,
            RefocusAsk, Resettle, ResettleAsk, Selection, SwitchFacts, SwitchPlan, Toggled,
            ToggledAsk, Unfloat, Widths,
        };
        let (a, b, c) = (WindowId::new(7, 1), WindowId::new(7, 2), WindowId::new(8, 1));
        let facts = |current, desired| SwitchFacts {
            current,
            desired,
            laid_out: Laid::Selected {
                before: vec![a],
                selected: b,
                after: vec![],
            },
            unlaid: vec![c],
            floating: vec![c],
            widths: Widths::Free,
        };
        assert_eq!(
            LayoutEngine::moding(&facts(Mode::Bsp, Mode::Bsp)),
            ModeSwitch::Unchanged
        );
        assert_eq!(
            LayoutEngine::moding(&facts(Mode::Bsp, Mode::Scrolling)),
            ModeSwitch::Switch(SwitchPlan {
                unfloat: Unfloat::Kept,
                rejoin: vec![a, b],
                arrival: Arrival::Scrolling(Widths::Free),
                selection: Selection::Restore(b),
            })
        );
        assert_eq!(
            LayoutEngine::moding(&facts(Mode::Floating, Mode::Stack)),
            ModeSwitch::Switch(SwitchPlan {
                unfloat: Unfloat::Cleared(vec![a, b, c]),
                rejoin: vec![a, b, c],
                arrival: Arrival::Tiled,
                selection: Selection::Restore(b),
            })
        );
        assert_eq!(
            LayoutEngine::moding(&ResettleAsk {
                default: DefaultMode::Same,
                current: Mode::Bsp,
                desired: Mode::Stack,
                previous: Some(Mode::Bsp),
            }),
            Resettle::Switch
        );
        assert_eq!(
            LayoutEngine::moding(&OrientationAsk(Parent::Stacked)),
            OrientationEdit::Restack
        );
        assert_eq!(
            LayoutEngine::moding(&ToggledAsk(vec![a, c])),
            Toggled::Raise(vec![a, c])
        );
        assert_eq!(LayoutEngine::moding(&ToggledAsk(Vec::new())), Toggled::Next);
        assert_eq!(
            LayoutEngine::moding(&RefocusAsk {
                raised: vec![a],
                selected: Some(c)
            }),
            Selection::Restore(c)
        );
    }

    /// Every kind of floating geometry question through the engine's door; under `roc-core` the
    /// Roc core answers too (a difference, or an answer of another kind, fails here).
    #[test]
    fn each_geometry_question_answers_in_its_own_kind() {
        use rift_core::floats::{
            FloatingAsk, FullscreenAsk, FullscreenKind, InactiveAsk, ShownAsk,
        };
        use rift_core::parking::{Extent, Visibility};
        use rift_core::plain::Rect;
        let screen = Rect {
            x: 0.0,
            y: 0.0,
            w: 1000.0,
            h: 800.0,
        };
        let right = Rect {
            x: 1000.0,
            y: 0.0,
            w: 1000.0,
            h: 800.0,
        };
        let screens = vec![screen, right];
        let was = Rect {
            x: 100.0,
            y: 50.0,
            w: 300.0,
            h: 200.0,
        };
        let size = Extent { w: 400.0, h: 100.0 };
        let floating = |was| FloatingAsk {
            screen,
            was,
            size_now: Some(size),
            screens: screens.clone(),
        };
        assert_eq!(LayoutEngine::floating_geometry(&floating(Some(was))), was);
        assert_eq!(LayoutEngine::floating_geometry(&floating(None)), Rect {
            x: 300.0,
            y: 350.0,
            w: 400.0,
            h: 100.0
        });
        let gaps = rift_core::layout::Gaps {
            top: 10.0,
            left: 20.0,
            bottom: 30.0,
            right: 40.0,
            ..Default::default()
        };
        assert_eq!(
            LayoutEngine::floating_geometry(&FullscreenAsk {
                kind: FullscreenKind::Full,
                screen,
                gaps
            }),
            screen
        );
        assert_eq!(
            LayoutEngine::floating_geometry(&FullscreenAsk {
                kind: FullscreenKind::WithinGaps,
                screen,
                gaps
            }),
            Rect {
                x: 20.0,
                y: 10.0,
                w: 940.0,
                h: 760.0
            }
        );
        // A display to the right: the window parks past the bottom-left corner instead.
        let parked = LayoutEngine::floating_geometry(&InactiveAsk {
            screen,
            size_now: Some(Extent { w: 300.0, h: 200.0 }),
            screens: screens.clone(),
        });
        assert_eq!(parked, Rect {
            x: -299.0,
            y: 799.0,
            w: 300.0,
            h: 200.0
        });
        let shown = |frame| ShownAsk {
            screen,
            frame,
            screens: screens.clone(),
        };
        assert_eq!(
            LayoutEngine::floating_geometry(&shown(parked)),
            Visibility::Parked
        );
        assert_eq!(LayoutEngine::floating_geometry(&shown(was)), Visibility::Shown);
    }

    /// Every kind of the remaining placement questions through the engine's one door, payloads
    /// put back; under `roc-core` the Roc core answers too (a difference, an answer of another
    /// kind, or one naming a payload the ask does not hold, fails here).
    #[test]
    fn each_place_question_answers_with_its_payloads() {
        use rift_core::floats::{Centering, Sizing};
        use rift_core::placement::{
            AssignmentAsk, ClaimAsk, FrameAsk, LandingAsk, MembersAsk, MovedFocusAsk, RuleFloatAsk,
            RuleFrameAsk, WindowMoveAsk, WorkspaceMoveAsk,
        };
        let (engine, store, space, a, _, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        let other = WindowId::new(7, 9);
        let layout = layout_of(&engine, &store, space, a);
        let facts = engine.addition_facts(store.view(), space, window);
        assert_eq!(
            LayoutEngine::placing(&AdditionFacts {
                tree: Some(Tree { layout, holds_window: false }),
                ..facts
            }),
            Addition::Tile {
                workspace: a,
                insert: Insert::Add { layout, width: Width::AsIs }
            }
        );
        assert_eq!(
            LayoutEngine::placing(&AdditionFacts { tree: None, ..facts }),
            Addition::Tile {
                workspace: a,
                insert: Insert::NoLayout
            }
        );
        assert_eq!(
            LayoutEngine::placing(&WindowMoveAsk { from: Some(a), to: None }),
            WindowMove::Refused(rift_core::placement::WindowMoveRefusal::NoWorkspace)
        );
        assert_eq!(
            LayoutEngine::placing(&LandingAsk { placeable: false }),
            Landing::Hidden
        );
        assert_eq!(
            LayoutEngine::placing(&WorkspaceMoveAsk {
                shown: Some(a),
                per_display: true,
                same_space: false,
                index: Some(2)
            }),
            WorkspaceMove::Members { from: a, index: 2 }
        );
        assert_eq!(LayoutEngine::placing(&MembersAsk { found: Some(a) }), Ok(a));
        assert_eq!(
            LayoutEngine::placing(&MovedFocusAsk {
                preferred: Some(other),
                moved: vec![window]
            }),
            MovedFocus::First(window)
        );
        assert_eq!(
            LayoutEngine::placing(&ClaimAsk {
                claimed: true,
                management_override: Some(false)
            }),
            Claim::Claimed {
                manage: Manage::Override(false)
            }
        );
        assert_eq!(
            LayoutEngine::placing(&AssignmentAsk {
                restored: true,
                reapply: true,
                rule_names_workspace: true
            }),
            rift_core::placement::Assignment {
                rule_workspace: RuleWorkspace::DroppedByRestore,
                native: NativeLayout::Kept
            }
        );
        assert_eq!(
            LayoutEngine::placing(&RuleFloatAsk {
                placement: rift_core::rules::RulePlacement::Tiled,
                earlier: rift_core::rules::EarlierRule::Floated,
                was_floating: true
            }),
            RuleFloat::Unfloat
        );
        assert_eq!(
            LayoutEngine::placing(&RuleFrameAsk(
                rift_core::placement::FrameFacts::<char, char>::Tiled {
                    resize: rift_core::placement::Named::Named('r'),
                    floats: false
                }
            )),
            rift_core::placement::RuleFrame::Resize('r')
        );
        let rect = |x, w| rift_core::plain::Rect { x, y: 0.0, w, h: 100.0 };
        assert_eq!(
            LayoutEngine::placing(&FrameAsk {
                frame: rect(0.0, 200.0),
                screen: rect(1000.0, 1000.0),
                centering: Centering::Center,
                sizing: Sizing::Keep
            }),
            rect(1400.0, 200.0)
        );
    }

    /// Every kind of drop question through the engine's one door, each answer in its own kind;
    /// under `roc-core` the Roc core answers too (a difference, an answer of another kind, or a
    /// plan naming a place the facts do not give, fails here).
    #[test]
    fn each_drop_question_answers_in_its_own_kind() {
        use rift_core::placement::{ActionAsk, DropRefusal, KeptAsk, OverrideAsk};

        use crate::layout_engine::WindowDropAction as A;
        let (window, other) = (WindowId::new(7, 1), WindowId::new(7, 2));
        let mut workspaces: slotmap::SlotMap<VirtualWorkspaceId, ()> = slotmap::SlotMap::with_key();
        let (here, there) = (workspaces.insert(()), workspaces.insert(()));
        let mut layouts: slotmap::SlotMap<LayoutId, ()> = slotmap::SlotMap::with_key();
        let place = (SpaceId::new(1), layouts.insert(()));
        let facts = DropFacts {
            window,
            source: Some(there),
            destination: here,
            laid: Laid::Laid(place),
            floating: false,
            at: None,
            frame: None,
            target: None,
        };
        assert_eq!(LayoutEngine::dropping(&facts), DropPlan::Relocate {
            from: there,
            place
        });
        for (laid, refusal) in [
            (Laid::NoLayout, DropRefusal::NoLayout),
            (Laid::NoSpace, DropRefusal::NoDestination),
        ] {
            assert_eq!(
                LayoutEngine::dropping(&DropFacts { laid, ..facts }),
                DropPlan::Refused(refusal)
            );
        }
        let target = DropTarget {
            window: other,
            action: A::Insert(Direction::Left),
            in_destination: true,
            floating: false,
        };
        assert_eq!(
            LayoutEngine::dropping(&DropFacts { target: Some(target), ..facts }),
            DropPlan::Target {
                target: other,
                action: A::Insert(Direction::Left),
                across: Across::Into { from: there },
                place
            }
        );
        let slot = || Some(vec![0, 1]);
        assert_eq!(
            LayoutEngine::dropping(&KeptAsk { before: slot(), after: slot() }),
            Kept::Unchanged
        );
        assert_eq!(
            LayoutEngine::dropping(&KeptAsk { before: slot(), after: None }),
            Kept::Moved
        );
        let action = ActionAsk {
            same_slot: true,
            action: A::Insert(Direction::Up),
            center: A::Stack,
        };
        assert_eq!(LayoutEngine::dropping(&action), A::Stack);
        assert_eq!(
            LayoutEngine::dropping(&OverrideAsk(Some(Arrangement::Stack))),
            Override::Swap
        );
        assert_eq!(LayoutEngine::dropping(&Arrangement::Floating), DropEdit::Refused);
    }

    /// A stack layout swaps on every zone; a floating layout takes no tile drops.
    #[test]
    fn a_stack_overrides_the_zones_and_a_floating_mode_refuses_tile_drops() {
        for (mode, override_, arrangement) in [
            (LayoutMode::Stack, Override::Swap, Arrangement::Tiled),
            (LayoutMode::Traditional, Override::ByZone, Arrangement::Tiled),
            (LayoutMode::Floating, Override::ByZone, Arrangement::Floating),
        ] {
            let settings = LayoutSettings {
                mode,
                ..LayoutSettings::default()
            };
            let mut engine = LayoutEngine::new(&VirtualWorkspaceSettings::default(), &settings);
            let mut store = OwnedWindows::default();
            let space = SpaceId::new(96);
            shown_space(&mut engine, &mut store, space);
            assert_eq!(
                engine.drop_action_override(store.view(), space),
                override_,
                "{mode:?}"
            );
            let shown = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
            assert_eq!(engine.drop_arrangement(shown), arrangement, "{mode:?}");
        }
    }

    /// A tiled window in the shown workspace `a` of a Space, and another workspace `b` there.
    fn relocation_fixture(
        mode: LayoutMode,
        preserve_widths: bool,
    ) -> (
        LayoutEngine,
        OwnedWindows,
        SpaceId,
        VirtualWorkspaceId,
        VirtualWorkspaceId,
        WindowId,
    ) {
        let mut settings = LayoutSettings {
            mode,
            ..LayoutSettings::default()
        };
        settings.scrolling.preserve_window_sizes = preserve_widths;
        let mut engine = LayoutEngine::new(&VirtualWorkspaceSettings::default(), &settings);
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(93);
        shown_space(&mut engine, &mut store, space);
        let a = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
        let b = (engine.workspaces.reading(store.view()).workspaces_on(space))
            .find(|&id| id != a)
            .unwrap();
        let window = WindowId::new(7, 1);
        store
            .view_mut()
            .insert_manageable_window(window, live_window(CGSize::new(400.0, 300.0)));
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            window,
            a
        ));
        let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, window));
        (engine, store, space, a, b, window)
    }

    fn layout_of(
        engine: &LayoutEngine,
        store: &OwnedWindows,
        space: SpaceId,
        id: VirtualWorkspaceId,
    ) -> LayoutId {
        engine.workspaces.reading(store.view()).active_layout(space, id).unwrap()
    }

    /// Relocation through the engine's door, each payload put back: the drop's tree, the
    /// destination's layout, a directional move's layout; with no layout, nothing to insert.
    /// Under `roc-core` the Roc core decides too (a difference, or a plan naming a payload the
    /// facts do not hold, fails here).
    #[test]
    fn each_relocation_gets_its_payloads_through_the_door() {
        let (engine, store, space, a, b, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        let facts = |policy| engine.relocation_facts(store.view(), a, (space, b), window, policy);
        let layout = layout_of(&engine, &store, space, b);
        let tree = engine.workspaces[a].layout_system.preview_clone().unwrap();
        let plan = LayoutEngine::relocating(facts(WindowRelocation::Drop(Edited::Tree(tree))));
        assert!(matches!(plan, Relocation::Move {
            projection: Projection::Tile { placed: Placed::Edited { .. } },
            ..
        }));
        let plan = LayoutEngine::relocating(facts(WindowRelocation::Workspace));
        assert!(matches!(
            plan,
            Relocation::Move {
                assign: Assign::Assign,
                projection: Projection::Tile { placed: Placed::Add { layout: l, width: Width::AsIs } },
                afterwards: Afterwards::AsIs,
            } if l == layout
        ));
        let plan = LayoutEngine::relocating(facts(WindowRelocation::Directional(Direction::Left)));
        assert!(matches!(
            plan,
            Relocation::Move {
                projection: Projection::Toward { direction: Direction::Left, layout: l, .. },
                ..
            } if l == layout
        ));
        let unlaid = RelocationFacts {
            layout: None,
            ..facts(WindowRelocation::Workspace)
        };
        assert!(matches!(LayoutEngine::relocating(unlaid), Relocation::Move {
            projection: Projection::Tile { placed: Placed::NoLayout },
            ..
        }));
        let unlaid = RelocationFacts {
            layout: None,
            ..facts(WindowRelocation::Directional(Direction::Up))
        };
        assert!(matches!(
            LayoutEngine::relocating(unlaid),
            Relocation::Refused(rift_core::placement::RelocationRefusal::DirectionalWithoutLayout)
        ));
    }

    /// A floating window a command moves stays floating, its focus dropped and remembered as
    /// the last floating focus.
    #[test]
    fn a_floating_window_moved_keeps_floating_and_trades_its_focus_for_the_last_focus() {
        let (mut engine, mut store, space, a, b, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        engine.remove_window_from_all_tiling_trees(window);
        engine.floats.add_floating(window);
        engine.floats.set_focused(Some(window));
        assert!(engine.relocate_window_to_workspace(
            &mut store.view_mut(),
            a,
            (space, b),
            window,
            WindowRelocation::Workspace
        ));
        assert!(engine.floats.is_floating(window));
        assert_eq!(engine.floats.focused(), None);
        assert_eq!(engine.floats.last_focus(), Some(window));
        let layout = layout_of(&engine, &store, space, b);
        assert!(!engine.workspaces[b].layout_system.contains_window(layout, window));
    }

    /// Observation reads floating from the projection: a window a floating layout holds floats,
    /// though it is not in the floating set, and leaves the floats into a floating destination.
    #[test]
    fn an_observed_window_a_floating_layout_holds_counts_as_floating() {
        let (mut engine, mut store, space, a, b, window) =
            relocation_fixture(LayoutMode::Floating, false);
        assert!(!engine.floats.is_floating(window));
        assert!(engine.is_window_floating(window));
        assert!(engine.relocate_window_to_workspace(
            &mut store.view_mut(),
            a,
            (space, b),
            window,
            WindowRelocation::Observed
        ));
        assert_eq!(engine.floats.last_focus(), Some(window), "it left the floats");
    }

    /// A floating window observed on a destination whose tree holds it leaves that tree.
    #[test]
    fn an_observed_floating_window_leaves_the_destinations_tree() {
        let (mut engine, mut store, space, a, b, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        engine.remove_window_from_all_tiling_trees(window);
        engine.floats.add_floating(window);
        let layout = layout_of(&engine, &store, space, b);
        engine.workspaces[b]
            .layout_system
            .update(WindowChange::Add(layout, window, None));
        assert!(engine.relocate_window_to_workspace(
            &mut store.view_mut(),
            a,
            (space, b),
            window,
            WindowRelocation::Observed
        ));
        assert!(!engine.workspaces[b].layout_system.contains_window(layout, window));
        assert!(engine.floats.is_floating(window));
    }

    /// A command that moves a window where it cannot be placed (hidden) suspends it there.
    #[test]
    fn a_window_moved_where_it_cannot_be_placed_is_suspended() {
        for mode in [LayoutMode::Traditional, LayoutMode::Floating] {
            let (mut engine, mut store, space, a, b, window) = relocation_fixture(mode, false);
            store
                .view_mut()
                .set_visibility(window, crate::model::window_store::WindowVisibility::Hidden);
            assert!(engine.relocate_window_to_workspace(
                &mut store.view_mut(),
                a,
                (space, b),
                window,
                WindowRelocation::Workspace
            ));
            assert!(
                !engine.workspaces[b].layout_system.window_participates(window),
                "{mode:?}"
            );
            // Observed again where it is, visible now, it takes part again.
            store
                .view_mut()
                .set_visibility(window, crate::model::window_store::WindowVisibility::Visible);
            assert!(engine.relocate_window_to_workspace(
                &mut store.view_mut(),
                b,
                (space, b),
                window,
                WindowRelocation::Observed
            ));
            assert!(
                engine.workspaces[b].layout_system.window_participates(window),
                "{mode:?}"
            );
        }
    }

    /// Observation finding a window an app rule already put, suspended, in the destination's
    /// tree makes it take part there.
    #[test]
    fn an_observed_window_suspended_in_the_destination_takes_part_again() {
        let (mut engine, mut store, space, a, b, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        let layout = layout_of(&engine, &store, space, b);
        engine.workspaces[b]
            .layout_system
            .update(WindowChange::Add(layout, window, None));
        engine.workspaces[b].layout_system.set_window_participation(window, false);
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            window,
            b
        ));
        assert!(!engine.workspaces[b].layout_system.window_participates(window));
        assert!(engine.relocate_window_to_workspace(
            &mut store.view_mut(),
            a,
            (space, b),
            window,
            WindowRelocation::Observed
        ));
        assert!(engine.workspaces[b].layout_system.window_participates(window));
    }

    /// A scrolling destination keeps a moved window's width when the setting asks.
    #[test]
    fn a_scrolling_destination_keeps_a_moved_windows_width() {
        for preserve in [true, false] {
            let (mut engine, mut store, space, a, b, window) =
                relocation_fixture(LayoutMode::Scrolling, preserve);
            // Resized since it was added: the move keeps the width it has now.
            let resized = CGRect::new(CGPoint::ZERO, CGSize::new(520.0, 300.0));
            store.view_mut().window_mut(window).unwrap().project_seen(resized);
            assert!(engine.relocate_window_to_workspace(
                &mut store.view_mut(),
                a,
                (space, b),
                window,
                WindowRelocation::Workspace
            ));
            let locked = engine.constraints.get(window).map(|c| c.locked_width);
            assert_eq!(
                locked.is_some_and(|w| w == 520.0),
                preserve,
                "preserve {preserve}"
            );
        }
    }

    /// An added window's facts: the floating set (not the projection), and whether the tree
    /// holds it.
    #[test]
    fn an_added_windows_facts_read_the_floating_set_and_the_tree() {
        let (engine, store, space, a, _, window) = relocation_fixture(LayoutMode::Floating, false);
        assert!(engine.is_window_floating(window) && !engine.floats.is_floating(window));
        let facts = engine.addition_facts(store.view(), space, window);
        assert!(!facts.in_floats);
        assert_eq!(facts.workspace, Some((a, Family::Floating)));
        assert!(facts.tree.is_some_and(|tree| tree.holds_window));
    }

    /// A floating window added to a floating layout leaves the floating set.
    #[test]
    fn a_floating_window_added_to_a_floating_layout_leaves_the_floating_set() {
        let (mut engine, store, space, _, _, window) =
            relocation_fixture(LayoutMode::Floating, false);
        engine.floats.add_floating(window);
        let _ = engine.add_window_to_layout(store.view(), space, window);
        assert!(!engine.floats.is_floating(window));
    }

    /// Per display, moving the shown workspace moves its members and focuses one of them.
    #[test]
    fn moving_the_shown_workspace_per_display_focuses_a_moved_member() {
        // Its focus moves with it; a minimized member is no focus of its own, but it moved, so
        // the first moved window is focused.
        for minimized in [false, true] {
            let settings = VirtualWorkspaceSettings {
                mode: crate::common::config::WorkspaceMode::PerDisplay,
                ..VirtualWorkspaceSettings::default()
            };
            let mut engine = LayoutEngine::new(&settings, &LayoutSettings::default());
            let mut store = OwnedWindows::default();
            let (a, b) = (SpaceId::new(97), SpaceId::new(98));
            for space in [a, b] {
                shown_space(&mut engine, &mut store, space);
            }
            let window = WindowId::new(7, 1);
            store
                .view_mut()
                .insert_manageable_window(window, live_window(CGSize::new(400.0, 300.0)));
            let shown = engine.workspaces.reading(store.view()).active_workspace(a).unwrap();
            assert!(engine.workspaces.assign_window_to_workspace(
                &mut store.view_mut(),
                a,
                window,
                shown
            ));
            let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(a, window));
            store.view_mut().window_mut(window).unwrap().info.is_minimized = minimized;
            assert_eq!(
                engine.preferred_focus_for_workspace(store.view(), a, shown, None).is_some(),
                !minimized
            );
            let moved = engine.move_active_workspace_to_space(
                &mut store.view_mut(),
                a,
                b,
                CGSize::new(1200.0, 800.0),
            );
            assert_eq!(moved.transferred_windows, vec![window], "minimized {minimized}");
            assert_eq!(moved.focus_window, Some(window), "minimized {minimized}");
        }
    }

    /// A claimed window records only its rule's management override; it is not assigned.
    #[test]
    fn a_claimed_window_records_its_rules_management_override() {
        let settings = VirtualWorkspaceSettings {
            app_rules: vec![crate::common::config::AppWorkspaceRule {
                app_id: Some("com.example.Claimed".into()),
                manage: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut engine = LayoutEngine::new(&settings, &LayoutSettings::default());
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(91);
        shown_space(&mut engine, &mut store, space);
        let window = WindowId::new(7, 1);
        store
            .view_mut()
            .insert_manageable_window(window, live_window(CGSize::new(400.0, 300.0)));
        store.view_mut().insert_claim(
            window,
            crate::model::window_store::ClaimOwner(1),
            rift_protocol::WindowClaimFlags::empty(),
        );
        let context = WindowRuleContext {
            app_bundle_id: Some("com.example.Claimed"),
            ..WindowRuleContext::default()
        };
        let result = engine.assign_window_with_app_info(
            &mut store.view_mut(),
            window,
            space,
            context,
            false,
        );
        assert!(matches!(result, Ok(None)));
        assert_eq!(store.view().manage_override(window), Some(false));
    }

    /// A restore drops the rule's workspace; a kept plan or no rule leaves the decision.
    #[test]
    fn a_restore_drops_the_rules_workspace_from_the_decision() {
        let named = || {
            Some(crate::model::app_rules::parse_action(
                None,
                Some(crate::common::config::WorkspaceSelector::Index(1)),
                false,
                None,
                None,
                false,
                false,
            ))
        };
        let mut decision = named();
        apply_rule_workspace(RuleWorkspace::DroppedByRestore, &mut decision);
        assert_eq!(decision.map(|decision| decision.names_workspace()), Some(false));
        let mut decision = named();
        apply_rule_workspace(RuleWorkspace::Kept, &mut decision);
        assert_eq!(decision, named());
    }

    /// A focus rule's outcome asks for its window's workspace to be focused; another does not.
    #[test]
    fn a_focus_rule_asks_for_its_workspace() {
        let (mut engine, _, space, a, _, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        let effects = |focus| crate::model::app_rules::AppRuleEffects {
            source_workspace: None,
            workspace_id: a,
            placement: rift_core::rules::Placement::Tiled {
                size: rift_core::rules::Size::Keep,
            },
            min_size: rift_core::rules::MinSize::Ignore,
            focus,
            earlier: rift_core::rules::EarlierRule::DidNotFloat,
        };
        let mut outcome = AppRuleOutcome::default();
        assert_eq!(
            engine.apply_app_rule_outcome(
                window,
                space,
                false,
                effects(rift_core::rules::Focus::Take),
                &mut outcome
            ),
            Some((window, a))
        );
        assert_eq!(
            engine.apply_app_rule_outcome(
                window,
                space,
                false,
                effects(rift_core::rules::Focus::Leave),
                &mut outcome
            ),
            None
        );
    }

    /// A rule that no longer floats a floating window unfloats it.
    #[test]
    fn a_rule_that_no_longer_floats_a_window_unfloats_it() {
        let (mut engine, _, space, a, _, window) =
            relocation_fixture(LayoutMode::Traditional, false);
        engine.floats.add_floating(window);
        let effects = crate::model::app_rules::AppRuleEffects {
            source_workspace: None,
            workspace_id: a,
            placement: rift_core::rules::Placement::Tiled {
                size: rift_core::rules::Size::Keep,
            },
            min_size: rift_core::rules::MinSize::Ignore,
            focus: rift_core::rules::Focus::Leave,
            earlier: rift_core::rules::EarlierRule::Floated,
        };
        let _ = engine.apply_app_rule_outcome(
            window,
            space,
            true,
            effects,
            &mut AppRuleOutcome::default(),
        );
        assert!(!engine.floats.is_floating(window));
    }

    /// A floating toggle's options: centred on the screen, smart-sized to a share of it.
    #[test]
    fn a_floating_toggle_centres_and_smart_sizes_as_asked() {
        let frame = CGRect::new(CGPoint::new(10.0, 20.0), CGSize::new(300.0, 200.0));
        let screen = CGRect::new(CGPoint::new(1000.0, 0.0), CGSize::new(1000.0, 800.0));
        assert_eq!(requested_floating_frame(frame, screen, false, None), frame);
        assert_eq!(
            requested_floating_frame(frame, screen, true, None),
            CGRect::new(CGPoint::new(1350.0, 300.0), frame.size)
        );
        let smart = Some(FloatingWindowSize::Preset(FloatingWindowSizePreset::Smart));
        assert_eq!(
            requested_floating_frame(frame, screen, false, smart),
            CGRect::new(frame.origin, CGSize::new(800.0, 744.0))
        );
    }

    fn overview_fixture() -> (LayoutEngine, OwnedWindows, crate::actor::reactor::OverviewDrop) {
        let mut engine = test_engine();
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(95);
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::SpaceExposed(space, CGSize::new(1000.0, 800.0)),
        );
        let window = WindowId::new(6001, 1);
        store
            .view_mut()
            .insert_manageable_window(window, live_window(CGSize::new(500.0, 500.0)));
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::windows_observed(
                space,
                window.pid,
                vec![window_layout_info(window, CGSize::new(500.0, 500.0))],
                None,
            ),
        );
        let workspaces = engine.workspaces.listed_after_init(&mut store.view_mut(), space);
        let drop = crate::actor::reactor::OverviewDrop {
            window,
            workspace: workspaces[1].0,
            target: None,
            frame: None,
        };
        (engine, store, drop)
    }

    #[test]
    fn overview_drop_moves_membership_once_without_switching_workspace() {
        let (mut engine, mut store, drop) = overview_fixture();
        let active = engine.workspaces().reading(store.view()).active_workspace(SpaceId::new(95));
        assert!(engine.relocate_window_with_drop(&mut store.view_mut(), &drop));
        assert_eq!(
            engine.workspaces().reading(store.view()).active_workspace(SpaceId::new(95)),
            active
        );
        let destination = engine
            .workspaces()
            .reading(store.view())
            .assigned_on(SpaceId::new(95), drop.window)
            .unwrap();
        assert_eq!(destination, drop.workspace);
        let layout = engine
            .workspaces
            .reading(store.view())
            .active_layout(SpaceId::new(95), destination)
            .unwrap();
        assert_eq!(
            engine.workspaces[destination].layout_system.selected_window(layout),
            Some(drop.window)
        );
        assert!(
            !engine.relocate_window_with_drop(&mut store.view_mut(), &drop),
            "stale source rejects duplicate mouse-up"
        );
    }

    #[test]
    fn window_added_projects_only_admitted_windows_with_canonical_ownership() {
        let mut engine = test_engine();
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(95);
        let screen = test_display_frame(CGPoint::new(500., 500.));
        let window = WindowId::new(1, 1);
        store.view_mut().insert_manageable_window(window, live_window(screen.size));
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::SpaceExposed(space, screen.size),
        );

        assert!(
            !engine
                .handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, window))
                .response
                .changed
        );
        assert!(store.view().workspace_for_window(window).is_none());

        let workspace = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            window,
            workspace
        ));
        let _ = store.set_manage_override(window, Some(false));
        assert!(
            !engine
                .handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, window))
                .response
                .changed
        );
        let _ = store.set_manage_override(window, None);
        assert!(
            engine
                .handle_event(&mut store.view_mut(), LayoutEvent::WindowAdded(space, window))
                .response
                .changed
        );
    }

    #[test]
    fn move_window_to_workspace_updates_authoritative_workspace_membership() {
        let mut window_store = OwnedWindows::default();
        let mut engine = test_engine();
        let space = SpaceId::new(95);
        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1000.0, 1000.0));
        let pid: pid_t = 6001;
        let wid = WindowId::new(pid, 1);

        let window = crate::model::reactor::WindowState::from(
            crate::actor::reactor::testing::make_window_info(screen, None, "Window", None),
        );
        window_store.view_mut().insert_manageable_window(wid, window);

        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::SpaceExposed(space, screen.size),
        );
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::windows_observed(
                space,
                pid,
                vec![window_layout_info(wid, CGSize::new(500.0, 500.0))],
                None,
            ),
        );

        let _ = engine.handle_virtual_workspace_command(
            &mut window_store.view_mut(),
            space,
            &LayoutCommand::CreateWorkspace,
        );
        let workspaces = engine
            .workspaces_mut()
            .listed_after_init(&mut window_store.view_mut(), space)
            .to_vec();
        let ws1 = workspaces[0].0;
        let ws2 = workspaces[1].0;

        let layout = engine
            .workspaces
            .reading(window_store.view())
            .active_layout(space, ws1)
            .unwrap();
        let before = engine.workspaces[ws1].layout_system.container_tree(layout);
        assert!(!engine.relocate_window_to_workspace(
            &mut window_store.view_mut(),
            ws1,
            (SpaceId::new(96), ws2),
            wid,
            WindowRelocation::Workspace,
        ));
        assert_eq!(window_store.view().workspace_for_window(wid), Some(ws1));
        assert_eq!(
            engine.workspaces[ws1].layout_system.container_tree(layout),
            before
        );

        let _ = engine.handle_virtual_workspace_command(
            &mut window_store.view_mut(),
            space,
            &LayoutCommand::MoveWindowToWorkspace {
                workspace: WorkspaceSelector::Index(1),
                follow: false,
                window_id: Some(wid.idx.get()),
            },
        );

        assert!(
            window_store.view().workspace_windows(ws1).is_empty(),
            "source workspace must be empty after a same-space workspace move"
        );
        assert_eq!(
            engine.workspaces().reading(window_store.view()).assigned_on(space, wid),
            Some(ws2)
        );
        assert_eq!(window_store.view().workspace_windows(ws2), vec![wid]);

        for (target, expected) in [("next", workspaces[2].0), ("prev", ws2)] {
            let _ = engine.handle_virtual_workspace_command(
                &mut window_store.view_mut(),
                space,
                &LayoutCommand::MoveWindowToWorkspace {
                    workspace: WorkspaceSelector::Name(target.into()),
                    follow: false,
                    window_id: Some(wid.idx.get()),
                },
            );
            assert_eq!(
                engine.workspaces().reading(window_store.view()).assigned_on(space, wid),
                Some(expected)
            );
        }
        window_store.invalidate_ax_identity(wid);
        let _ =
            engine.handle_event(&mut window_store.view_mut(), LayoutEvent::WindowSuspended(wid));
        assert!(engine.relocate_window_to_workspace(
            &mut window_store.view_mut(),
            ws2,
            (space, ws1),
            wid,
            WindowRelocation::Observed
        ));
        assert!(window_store.is_temporarily_unavailable(wid));
        assert!(!engine.workspaces[ws1].layout_system.window_participates(wid));
        window_store.validate_ax_identity(wid);
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::WindowAdded(space, wid),
        );
        assert_eq!(window_store.view().workspace_for_window(wid), Some(ws1));
        for (id, workspace) in engine.workspaces.workspaces.iter() {
            let layout = workspace.active_layout().unwrap();
            assert_eq!(workspace.layout_system.contains_window(layout, wid), id == ws1);
        }
    }

    /// A fixed-size window (`fixed`, 300 wide) tiled beside a resizable one on a 1200x800 screen.
    fn fixed_window_beside_another() -> (LayoutEngine, OwnedWindows, SpaceId, CGRect, WindowId) {
        let mut engine = test_engine();
        let mut window_store = OwnedWindows::default();
        let space = SpaceId::new(93);
        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1200.0, 800.0));
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::SpaceExposed(space, screen.size),
        );
        let fixed = WindowId::new(7, 1);
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(300.0, 800.0));
        let info = crate::actor::app::WindowInfo {
            has_native_tabs: false,
            is_standard: true,
            is_root: true,
            is_minimized: false,
            is_resizable: false,
            min_size: None,
            max_size: None,
            title: String::new(),
            frame,
            sys_id: None,
            bundle_id: None,
            path: None,
            ax_role: None,
            ax_subrole: None,
        };
        window_store.view_mut().insert_manageable_window(fixed, info.into());
        // The engine projects only windows the store admits (#702).
        window_store
            .view_mut()
            .insert_manageable_window(WindowId::new(8, 1), live_window(CGSize::new(500.0, 500.0)));
        for (window, info) in [
            (fixed, WindowLayoutInfo {
                is_resizable: false,
                ..window_layout_info(fixed, CGSize::new(300.0, 800.0))
            }),
            (
                WindowId::new(8, 1),
                window_layout_info(WindowId::new(8, 1), CGSize::new(500.0, 500.0)),
            ),
        ] {
            let _ = engine.handle_event(
                &mut window_store.view_mut(),
                LayoutEvent::windows_observed(space, window.pid, vec![info], None),
            );
        }
        (engine, window_store, space, screen, fixed)
    }

    /// The fixed window's tile width.
    fn fixed_width(
        engine: &mut LayoutEngine,
        windows: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        fixed: WindowId,
    ) -> f64 {
        engine
            .calculate_layout(windows, space, screen, &Default::default(), Default::default())
            .into_iter()
            .find(|(w, _)| *w == fixed)
            .expect("fixed window is tiled")
            .1
            .size
            .width
    }

    /// One observed window on a 1200x800 Space, made floating, with a frame in its workspace.
    fn floating_window() -> (LayoutEngine, OwnedWindows, SpaceId, VirtualWorkspaceId, WindowId) {
        let mut engine = test_engine();
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(97);
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::SpaceExposed(space, CGSize::new(1200.0, 800.0)),
        );
        let window = WindowId::new(9, 1);
        store
            .view_mut()
            .insert_manageable_window(window, live_window(CGSize::new(400.0, 300.0)));
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::windows_observed(
                space,
                window.pid,
                vec![window_layout_info(window, CGSize::new(400.0, 300.0))],
                None,
            ),
        );
        let workspace = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
        // A floating window leaves the tiling layout, as the toggle does.
        engine.remove_window_from_all_tiling_trees(window);
        engine.floats.add_floating(window);
        engine.floats.store(
            workspace,
            window,
            CGRect::new(CGPoint::ZERO, CGSize::new(400.0, 300.0)),
        );
        (engine, store, space, workspace, window)
    }

    /// A floating window is active on its Space while its workspace is the Space's active one,
    /// and only then (computed from the topology, never kept).
    #[test]
    fn a_floating_window_is_active_only_while_its_workspace_is() {
        let (mut engine, mut store, space, workspace, window) = floating_window();
        assert!(
            engine
                .active_floating_windows_in_workspace(store.view(), space)
                .contains(&window)
        );
        let other = engine
            .workspaces
            .reading(store.view())
            .workspaces_on(space)
            .into_iter()
            .find(|&id| id != workspace)
            .expect("a second workspace on the Space");
        let _ = engine.activate_workspace(&mut store.view_mut(), space, other, None);
        assert!(
            !engine
                .active_floating_windows_in_workspace(store.view(), space)
                .contains(&window)
        );
        let _ = engine.activate_workspace(&mut store.view_mut(), space, workspace, None);
        assert!(
            engine
                .active_floating_windows_in_workspace(store.view(), space)
                .contains(&window)
        );
        // A tiled window is no active floating window.
        engine.floats.remove_floating(window);
        assert!(
            !engine
                .active_floating_windows_in_workspace(store.view(), space)
                .contains(&window)
        );
    }

    fn shown_space(engine: &mut LayoutEngine, store: &mut OwnedWindows, space: SpaceId) {
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::SpaceExposed(space, CGSize::new(1200.0, 800.0)),
        );
    }

    /// A Space shown on no display loses its display; the display keeps it as its last Space.
    #[test]
    fn a_hidden_space_loses_its_display_and_stays_the_displays_last() {
        let (mut engine, mut store) = (test_engine(), OwnedWindows::default());
        let space = SpaceId::new(97);
        shown_space(&mut engine, &mut store, space);
        engine.update_space_display(store.view(), space, Some("a"));
        assert_eq!(engine.display_uuid_for_space(space), Some("a"));
        engine.update_space_display(store.view(), space, None);
        assert_eq!(engine.display_uuid_for_space(space), None);
        assert_eq!(engine.last_space_for_display_uuid("a"), Some(space));
    }

    /// A remapped Space takes its display, and the display's memory of it, to its successor.
    #[test]
    fn a_remapped_space_takes_its_display_along() {
        let (mut engine, mut store) = (test_engine(), OwnedWindows::default());
        let (old, new) = (SpaceId::new(97), SpaceId::new(98));
        shown_space(&mut engine, &mut store, old);
        engine.update_space_display(store.view(), old, Some("a"));
        engine.remap_space(&mut store.view_mut(), old, new);
        assert_eq!(engine.display_uuid_for_space(new), Some("a"));
        assert_eq!(engine.display_uuid_for_space(old), None);
        assert_eq!(engine.last_space_for_display_uuid("a"), Some(new));
    }

    /// A workspace homed with no display on a Space whose display is known (as a file can hold
    /// one) takes the display and its column widths when the display is next reported, though the
    /// Space's display did not change.
    #[test]
    fn a_workspace_without_a_display_takes_the_spaces_and_its_column_widths() {
        use crate::common::config::ScrollingWidthOverride;
        use crate::model::virtual_workspace::{Home, PlacedBy};
        let mut layout = LayoutSettings {
            mode: LayoutMode::Scrolling,
            ..LayoutSettings::default()
        };
        layout.scrolling.per_display.insert("a".into(), ScrollingWidthOverride {
            column_width_ratio: Some(0.45),
            min_column_width_ratio: None,
            max_column_width_ratio: None,
        });
        let mut engine = LayoutEngine::new(&VirtualWorkspaceSettings::default(), &layout);
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(97);
        shown_space(&mut engine, &mut store, space);
        engine.update_space_display(store.view(), space, Some("a"));
        let unplaced = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
        let workspace = &mut engine.workspaces[unplaced];
        workspace.home = Home::placed(space, None, PlacedBy::Automatic);
        workspace.apply_layout_settings(&layout, None);
        let widths = |engine: &LayoutEngine| match &engine.workspaces[unplaced].layout_system {
            LayoutSystemKind::Scrolling(system) => system.configured_widths(),
            _ => panic!("a scrolling workspace"),
        };
        assert_eq!(widths(&engine), layout.scrolling.widths_for_display(None));
        assert_ne!(widths(&engine), layout.scrolling.widths_for_display(Some("a")));
        engine.update_space_display(store.view(), space, Some("a"));
        assert_eq!(engine.workspaces[unplaced].home.display(), Some("a"));
        assert_eq!(widths(&engine), layout.scrolling.widths_for_display(Some("a")));
    }

    /// A workspace on Space 97 with three tiled windows, and its arrangement kept as for a
    /// display's departure.
    fn departed_workspace() -> (LayoutEngine, OwnedWindows, VirtualWorkspaceId, [WindowId; 3]) {
        let (mut engine, mut store) = (test_engine(), OwnedWindows::default());
        let space = SpaceId::new(97);
        shown_space(&mut engine, &mut store, space);
        let windows = [
            WindowId::new(9, 1),
            WindowId::new(9, 2),
            WindowId::new(9, 3),
        ];
        for window in windows {
            store
                .view_mut()
                .insert_manageable_window(window, live_window(CGSize::new(400.0, 300.0)));
        }
        let infos = windows
            .iter()
            .map(|&w| window_layout_info(w, CGSize::new(400.0, 300.0)))
            .collect();
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::windows_observed(space, windows[0].pid, infos, None),
        );
        let workspace = engine.workspaces.reading(store.view()).active_workspace(space).unwrap();
        engine.remember_native_departure(store.view(), windows[0]);
        (engine, store, workspace, windows)
    }

    /// A workspace's focus never goes to a window that is unavailable (minimized), even asked for.
    #[test]
    fn a_workspace_focus_skips_an_unavailable_window() {
        let (mut engine, mut store, workspace, [a, b, c]) = departed_workspace();
        let space = SpaceId::new(97);
        store.view_mut().set_minimized(a, true);
        let response = engine.activate_workspace(&mut store.view_mut(), space, workspace, Some(a));
        let focused = engine.preferred_focus_for_workspace(store.view(), space, workspace, Some(a));
        assert_ne!(focused, Some(a));
        assert!(focused == Some(b) || focused == Some(c), "{focused:?}");
        let _ = response;
    }

    /// Every kind of switching question through the engine's one door, each answer in its own
    /// kind; under `roc-core` the Roc core answers too (a difference, or an answer of another
    /// kind, fails here).
    #[test]
    fn each_switching_question_answers_in_its_own_kind() {
        use rift_core::workspaces::{ArrivalAsk, MovedAsk, SwitchAsk};

        use crate::model::virtual_workspace::WorkspaceTransferReason as Reason;
        let mut workspaces: slotmap::SlotMap<VirtualWorkspaceId, ()> = slotmap::SlotMap::with_key();
        let (one, two) = (workspaces.insert(()), workspaces.insert(()));
        let (here, there) = (SpaceId::new(1), SpaceId::new(2));
        for (shown_here, back_and_forth, expected) in [
            (Some(one), true, Switch::Back),
            (Some(one), false, Switch::Stay),
            (Some(two), true, Switch::Navigate),
            (None, false, Switch::Navigate),
        ] {
            let ask = SwitchAsk {
                shown_here,
                target: one,
                back_and_forth,
            };
            assert_eq!(LayoutEngine::switching(ask), expected);
        }
        let arrival = |shown_there, asked_from| ArrivalAsk {
            shown_there,
            target: one,
            asked_from,
            its_space: there,
        };
        assert_eq!(
            LayoutEngine::switching(arrival(Some(one), here)),
            Arrival::Focus(there)
        );
        assert_eq!(
            LayoutEngine::switching(arrival(Some(one), there)),
            Arrival::Activate
        );
        assert_eq!(
            LayoutEngine::switching(arrival(Some(two), here)),
            Arrival::Activate
        );
        assert_eq!(LayoutEngine::switching(Reason::Explicit), SourceAfter::Relaid);
        for reason in [
            Reason::DisplayArrival,
            Reason::DisplayDeparture,
            Reason::Restoration,
        ] {
            assert_eq!(LayoutEngine::switching(reason), SourceAfter::Untouched);
        }
        let moved = |source, target| MovedAsk { source, target };
        assert_eq!(LayoutEngine::switching(moved(here, there)), Moved::Across);
        assert_eq!(LayoutEngine::switching(moved(here, here)), Moved::InPlace);
    }

    /// Every kind of focus question through the engine's one door, each answer in its own
    /// kind; under `roc-core` the Roc core answers too (a difference, or an answer of another
    /// kind, fails here).
    #[test]
    fn each_focus_question_answers_in_its_own_kind() {
        use rift_core::focus::{CycleAsk, EdgeAsk, EntryAsk, FallbackAsk, RecordAsk, SpaceAsk};
        use rift_core::layout::bsp_tree::Direction;
        use rift_core::plain::Rect;
        let w = |n| WindowId::new(1, n);
        let rect = |x| Rect { x, y: 0.0, w: 100.0, h: 100.0 };
        for direction in [
            Direction::Left,
            Direction::Right,
            Direction::Up,
            Direction::Down,
        ] {
            for scrolling in [false, true] {
                let horizontal = matches!(direction, Direction::Left | Direction::Right);
                let expected = if scrolling && horizontal {
                    PastTheEdge::Stop
                } else {
                    PastTheEdge::NextSpace
                };
                assert_eq!(LayoutEngine::focus(EdgeAsk { direction, scrolling }), expected);
            }
        }
        let cycle = CycleAsk {
            floating: vec![w(1), w(2), w(3)],
            focused: Some(w(1)),
            direction: Direction::Left,
        };
        assert_eq!(LayoutEngine::focus(cycle), Some(w(3)));
        let entry = EntryAsk {
            directional: None,
            visible: vec![w(2), w(3)],
        };
        assert_eq!(LayoutEngine::focus(entry), Some(w(2)));
        let fallback = FallbackAsk {
            first_floating: None,
            previous: Some(w(4)),
            first_visible: Some(w(5)),
        };
        assert_eq!(LayoutEngine::focus(fallback), Some(w(4)));
        let committed = Committed {
            window: w(1),
            belongs: true,
            floating: true,
        };
        let record = RecordAsk {
            workspace: true,
            focus: Some(committed),
        };
        assert_eq!(LayoutEngine::focus(record), FocusRecord::Floating(w(1)));
        let space = SpaceId::new(7);
        let ask = SpaceAsk {
            current: rect(0.0),
            direction: Direction::Right,
            candidates: vec![(space, rect(100.0))],
        };
        assert_eq!(LayoutEngine::focus(ask), Some(space));
        let workspace = WorkspaceFocus {
            preferred: Some(Eligible { window: w(6), belongs: false }),
            last_focused: Some(Eligible { window: w(7), belongs: true }),
            selected: None,
            visible: vec![],
            floating: vec![],
            floating_last_focus: None,
        };
        assert_eq!(LayoutEngine::focus(workspace), Some(w(7)));
    }

    /// A focus committed to a window of another workspace is not kept: the focus is cleared.
    #[test]
    fn a_committed_focus_of_another_workspace_is_cleared() {
        let (mut engine, mut store, workspace, [a, _, c]) = departed_workspace();
        let space = SpaceId::new(97);
        engine.commit_workspace_focus(&mut store.view_mut(), space, Some(a));
        assert_eq!(engine.floats.focused(), Some(a));
        let other = engine
            .workspaces
            .reading(store.view())
            .workspaces_on(space)
            .find(|&id| id != workspace)
            .expect("a second workspace on the Space");
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            c,
            other
        ));
        engine.commit_workspace_focus(&mut store.view_mut(), space, Some(c));
        assert_eq!(engine.floats.focused(), None);
    }

    /// A native snapshot's windows, in window order.
    fn kept(engine: &LayoutEngine, workspace: VirtualWorkspaceId) -> Vec<WindowId> {
        let mut windows =
            rift_core::native_memory::Held::windows(engine.native.get(workspace).unwrap());
        windows.sort();
        windows
    }

    /// A native snapshot keeps the workspace's layout and its windows; a window that closes
    /// leaves it; once the rest are back, a restore spends it.
    #[test]
    fn a_native_snapshot_forgets_a_closed_window_and_is_spent_once_the_rest_return() {
        let (mut engine, mut store, workspace, [a, b, c]) = departed_workspace();
        let snapshot = engine.native.get(workspace).unwrap();
        assert_eq!(
            Some(snapshot.layout),
            engine.workspaces[workspace].layout_state.active()
        );
        assert_eq!(kept(&engine, workspace), [a, b, c]);
        let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowRemoved(c));
        assert_eq!(kept(&engine, workspace), [a, b]);
        let size = engine.workspaces[workspace].layout_state.active_size();
        engine.restore_native_layout(store.view(), workspace, None);
        assert!(engine.native.is_empty(), "every window it kept is back");
        assert_eq!(
            engine.workspaces[workspace].layout_state.active_size(),
            size,
            "restored at the size it is laid out at"
        );
    }

    /// A window still in the workspace's layout but assigned to another workspace is not taken
    /// back: the restore leaves it out, and the snapshot is not spent.
    #[test]
    fn a_restore_takes_back_only_the_workspaces_own_windows() {
        let (mut engine, mut store, workspace, [_, _, c]) = departed_workspace();
        let space = SpaceId::new(97);
        let other = engine
            .workspaces
            .reading(store.view())
            .workspaces_on(space)
            .find(|&id| id != workspace)
            .expect("a second workspace on the Space");
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            space,
            c,
            other
        ));
        // Still in the workspace's layout, as a window is between its reassignment and the
        // layout pass that moves it.
        let layout = engine.workspaces[workspace].layout_state.active().unwrap();
        engine.workspaces[workspace]
            .layout_system
            .update(WindowChange::Add(layout, c, None));
        engine.restore_native_layout(store.view(), workspace, None);
        assert!(engine.native.get(workspace).is_some(), "window c is not back");
    }

    /// A snapshot follows a window's new identity, and is dropped once its last window is gone.
    #[test]
    fn a_native_snapshot_follows_an_identity_and_goes_with_its_last_window() {
        let (mut engine, mut store, workspace, [a, b, c]) = departed_workspace();
        let rekeyed = WindowId::new(9, 7);
        engine.transfer_persistent_window_identity(a, rekeyed);
        assert_eq!(kept(&engine, workspace), [b, c, rekeyed]);
        for window in [rekeyed, b, c] {
            let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowRemoved(window));
        }
        assert!(engine.native.is_empty());
    }

    /// A window evicted from Space 97 (display `a`) into Space 98's active workspace (display
    /// `landed_on`), recorded; with the engine, store, both Spaces and the workspace it left.
    /// A fresh Space shows the configured default workspace, also when asking for its active
    /// workspace is what initialises it.
    #[test]
    fn a_fresh_space_shows_the_default_workspace() {
        let settings = VirtualWorkspaceSettings {
            default_workspace_count: 4,
            default_workspace: 2,
            ..VirtualWorkspaceSettings::default()
        };
        let mut engine = LayoutEngine::new(&settings, &LayoutSettings::default());
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(5);
        let shown = engine.ensure_active_workspace_info(&mut store.view_mut(), space);
        let third = engine.workspaces.reading(store.view()).workspace_id_at(space, Some(2));
        assert!(third.is_some());
        assert_eq!(shown.map(|(id, _)| id), third);
        assert_eq!(
            engine.workspaces.reading(store.view()).active_workspace(space),
            third
        );
    }

    /// In Global mode, a second display's Space owns no workspace: it stays vacant (it shows
    /// none of the first display's).
    #[test]
    fn a_global_space_that_owns_no_workspace_stays_vacant() {
        let settings = VirtualWorkspaceSettings {
            mode: crate::common::config::WorkspaceMode::Global,
            ..VirtualWorkspaceSettings::default()
        };
        let mut engine = LayoutEngine::new(&settings, &LayoutSettings::default());
        let mut store = OwnedWindows::default();
        let (a, b) = (SpaceId::new(97), SpaceId::new(98));
        shown_space(&mut engine, &mut store, a);
        let catalog = store.view().core.catalog().to_vec();
        engine.workspaces.update_display_count(&catalog, 2);
        let on_a: Vec<_> = engine.workspaces.reading(store.view()).workspaces_on(a).collect();
        assert!(!on_a.is_empty());
        assert_eq!(
            engine.ensure_active_workspace_info(&mut store.view_mut(), b),
            None
        );
        assert_eq!(engine.workspaces.reading(store.view()).active_workspace(b), None);
        let still_on_a: Vec<_> = engine.workspaces.reading(store.view()).workspaces_on(a).collect();
        assert_eq!(still_on_a, on_a);
    }

    /// Two Spaces on displays "a" and "b", with `count` workspaces each.
    fn two_displays(count: usize) -> (LayoutEngine, OwnedWindows, SpaceId, SpaceId) {
        let settings = VirtualWorkspaceSettings {
            default_workspace_count: count,
            ..VirtualWorkspaceSettings::default()
        };
        let mut engine = LayoutEngine::new(&settings, &LayoutSettings::default());
        let mut store = OwnedWindows::default();
        let (a, b) = (SpaceId::new(97), SpaceId::new(98));
        for (space, display) in [(a, "a"), (b, "b")] {
            shown_space(&mut engine, &mut store, space);
            engine.update_space_display(store.view(), space, Some(display));
        }
        (engine, store, a, b)
    }

    /// An explicit move of a Space's last workspace leaves the Space a new one, laid out at the
    /// Space's size and homed on its display; a display departure leaves the Space empty.
    #[test]
    fn only_an_explicit_transfer_lays_out_and_rehomes_the_space_it_leaves() {
        use crate::model::virtual_workspace::WorkspaceTransferReason as Reason;
        let size = CGSize::new(1200.0, 800.0);
        for (reason, left) in [
            (Reason::Explicit, vec![(Some("a".to_owned()), Some(size))]),
            (Reason::DisplayDeparture, vec![]),
        ] {
            let (mut engine, mut store, a, b) = two_displays(1);
            let moved = engine.workspaces.reading(store.view()).active_workspace(a).unwrap();
            let target_size = CGSize::new(1000.0, 700.0);
            let _ = engine.transfer_workspace(
                &mut store.view_mut(),
                moved,
                b,
                target_size,
                Some("b"),
                reason,
            );
            let on_a: Vec<_> = engine.workspaces.reading(store.view()).workspaces_on(a).collect();
            let homes: Vec<_> = (on_a.iter())
                .map(|&id| {
                    let workspace = &engine.workspaces[id];
                    (
                        workspace.home.display().map(str::to_owned),
                        workspace.layout_state.active_size(),
                    )
                })
                .collect();
            assert_eq!(homes, left, "{reason:?}");
        }
    }

    /// Going to a workspace of another Space shows it there (a change); going to one that Space
    /// shows already only moves focus there.
    #[test]
    fn a_workspace_shown_on_another_space_only_takes_focus_there() {
        let (mut engine, mut store, a, b) = two_displays(2);
        let on_b: Vec<_> = engine.workspaces.reading(store.view()).workspaces_on(b).collect();
        let shown = engine.workspaces.reading(store.view()).active_workspace(b).unwrap();
        let hidden = *on_b.iter().find(|&&id| id != shown).unwrap();
        let focus_only = engine.navigate_to_workspace(&mut store.view_mut(), a, shown, None);
        assert_eq!(focus_only.workspace_space, Some(b));
        assert!(!focus_only.changed, "a shown workspace only takes focus");
        let shows = engine.navigate_to_workspace(&mut store.view_mut(), a, hidden, None);
        assert_eq!(
            engine.workspaces.reading(store.view()).active_workspace(b),
            Some(hidden)
        );
        assert!(shows.changed, "a hidden workspace is shown");
    }

    fn evicted_window(
        landed_on: &str,
    ) -> (
        LayoutEngine,
        OwnedWindows,
        SpaceId,
        SpaceId,
        VirtualWorkspaceId,
        WindowId,
    ) {
        let (mut engine, mut store) = (test_engine(), OwnedWindows::default());
        let (from_space, to_space) = (SpaceId::new(97), SpaceId::new(98));
        for (space, display) in [(from_space, "a"), (to_space, landed_on)] {
            shown_space(&mut engine, &mut store, space);
            engine.update_space_display(store.view(), space, Some(display));
        }
        let window = WindowId::new(9, 1);
        store
            .view_mut()
            .insert_manageable_window(window, live_window(CGSize::new(400.0, 300.0)));
        let from = engine.workspaces.reading(store.view()).active_workspace(from_space).unwrap();
        let to = engine.workspaces.reading(store.view()).active_workspace(to_space).unwrap();
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            from_space,
            window,
            from
        ));
        assert!(engine.workspaces.assign_window_to_workspace(
            &mut store.view_mut(),
            to_space,
            window,
            to
        ));
        engine.note_eviction(store.view(), window, from);
        (engine, store, from_space, to_space, from, window)
    }

    /// A window a departure moved to another display is recorded; one that stayed on its display
    /// is not, and returning consumes the record.
    #[test]
    fn an_eviction_is_recorded_only_off_its_display_and_consumed_on_return() {
        let (mut engine, store, from_space, ..) = evicted_window("b");
        let window = WindowId::new(9, 1);
        assert_eq!(
            engine.eviction_ordinal(store.view(), window, from_space),
            Some(0)
        );
        assert_eq!(engine.take_eviction(window), Some(0));
        assert_eq!(engine.take_eviction(window), None);
        let (engine, store, from_space, ..) = evicted_window("a");
        assert_eq!(engine.eviction_ordinal(store.view(), window, from_space), None);
        assert!(engine.evicted.get(window).is_none());
    }

    /// An eviction record goes with its window, its app or its workspace's transfer, and follows
    /// its window's new identity.
    #[test]
    fn an_eviction_record_goes_with_its_window_app_or_transfer_and_follows_its_identity() {
        let window = WindowId::new(9, 1);
        let (mut engine, mut store, ..) = evicted_window("b");
        let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowRemoved(window));
        assert!(engine.evicted.get(window).is_none(), "a removed window");
        let (mut engine, mut store, ..) = evicted_window("b");
        let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::AppClosed(window.pid));
        assert!(engine.evicted.get(window).is_none(), "a quit app");
        let (mut engine, mut store, from_space, to_space, ..) = evicted_window("b");
        let landed = engine.workspaces.reading(store.view()).active_workspace(to_space).unwrap();
        let _ = engine.transfer_workspace(
            &mut store.view_mut(),
            landed,
            from_space,
            CGSize::new(1200.0, 800.0),
            Some("a"),
            crate::model::virtual_workspace::WorkspaceTransferReason::Explicit,
        );
        assert!(engine.evicted.get(window).is_none(), "a transferred workspace");
        let (mut engine, ..) = evicted_window("b");
        let rekeyed = WindowId::new(9, 2);
        engine.transfer_persistent_window_identity(window, rekeyed);
        assert!(engine.evicted.get(window).is_none());
        assert_eq!(engine.evicted.get(rekeyed).map(|record| record.ordinal), Some(0));
    }

    /// A floating window projects onto its Space only while its workspace is the active one and
    /// it is available (the active floating windows, computed).
    #[test]
    fn a_floating_window_projects_only_from_the_active_workspace_and_while_available() {
        let (mut engine, mut store, space, workspace, window) = floating_window();
        assert_eq!(
            engine.projected_space_in(store.view(), workspace, window),
            Some(space)
        );
        let other = engine
            .workspaces
            .reading(store.view())
            .workspaces_on(space)
            .into_iter()
            .find(|&id| id != workspace)
            .expect("a second workspace on the Space");
        let _ = engine.activate_workspace(&mut store.view_mut(), space, other, None);
        assert_eq!(engine.projected_space_in(store.view(), workspace, window), None);
        let _ = engine.activate_workspace(&mut store.view_mut(), space, workspace, None);
        assert_eq!(
            engine.projected_space_in(store.view(), workspace, window),
            Some(space)
        );
        store.view_mut().set_minimized(window, true);
        assert_eq!(engine.projected_space_in(store.view(), workspace, window), None);
    }

    /// A remapped Space keeps its active floating windows: they follow its workspaces.
    #[test]
    fn a_remapped_space_keeps_its_active_floating_windows() {
        let (mut engine, mut store, space, _, window) = floating_window();
        let new = SpaceId::new(98);
        engine.remap_space(&mut store.view_mut(), space, new);
        assert!(engine.active_floating_windows_in_workspace(store.view(), new).contains(&window));
        assert!(
            !engine
                .active_floating_windows_in_workspace(store.view(), space)
                .contains(&window)
        );
    }

    /// A workspace forgotten takes its floating frames.
    #[test]
    fn a_forgotten_workspace_takes_its_floating_frames() {
        let (mut engine, _store, _, workspace, window) = floating_window();
        assert!(engine.floats.get(workspace, window).is_some());
        engine.forget_workspace(workspace);
        assert_eq!(engine.floats.get(workspace, window), None);
    }

    /// An app closing takes its windows' floating state and frames.
    #[test]
    fn a_closing_app_takes_its_windows_floating_state_and_frames() {
        let (mut engine, mut store, _, workspace, window) = floating_window();
        let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::AppClosed(window.pid));
        assert!(!engine.floats.is_floating(window));
        assert_eq!(engine.floats.get(workspace, window), None);
    }

    /// A window's constraints follow it to a new identity.
    #[test]
    fn a_new_identity_keeps_the_windows_constraints() {
        let (mut engine, _window_store, _, _, fixed) = fixed_window_beside_another();
        let record = engine.constraints.get(fixed).expect("observed");
        let new = WindowId::new(7, 2);
        engine.transfer_persistent_window_identity(fixed, new);
        assert_eq!(engine.constraints.get(fixed), None);
        assert_eq!(engine.constraints.get(new), Some(record));
    }

    /// A native resize locks a window at its new width: a fixed window's tile is that wide.
    #[test]
    fn a_native_resize_locks_the_window_at_its_width() {
        let (mut engine, mut window_store, space, screen, fixed) = fixed_window_beside_another();
        assert_eq!(
            fixed_width(&mut engine, window_store.view(), space, screen, fixed),
            300.0
        );
        let old_frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(300.0, 800.0));
        let new_frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(350.0, 800.0));
        let _ = engine.handle_event(&mut window_store.view_mut(), LayoutEvent::WindowResized {
            wid: fixed,
            old_frame,
            new_frame,
            screens: vec![(space, screen, None)].into(),
        });
        assert_eq!(
            fixed_width(&mut engine, window_store.view(), space, screen, fixed),
            350.0
        );
    }

    /// Switched to a scrolling layout that preserves window sizes, each window keeps its width.
    #[test]
    fn a_switch_to_scrolling_preserving_sizes_keeps_each_windows_width() {
        let (mut engine, mut window_store, space, screen, fixed) = fixed_window_beside_another();
        // The resizable window is resized after its observation: the switch preserves 450.
        let other = WindowId::new(8, 1);
        window_store
            .view_mut()
            .window_mut(other)
            .unwrap()
            .project_seen(CGRect::new(CGPoint::ZERO, CGSize::new(450.0, 500.0)));
        let settings = LayoutSettings {
            scrolling: crate::common::config::ScrollingLayoutSettings {
                preserve_window_sizes: true,
                ..Default::default()
            },
            ..LayoutSettings::default()
        };
        engine.set_layout_settings(window_store.view(), &settings);
        let workspace =
            engine.workspaces.reading(window_store.view()).active_workspace(space).unwrap();
        engine.switch_workspace_layout_mode(
            window_store.view(),
            space,
            workspace,
            LayoutMode::Scrolling,
        );
        let widths: HashMap<WindowId, f64> = engine
            .calculate_layout(
                window_store.view(),
                space,
                screen,
                &Default::default(),
                Default::default(),
            )
            .into_iter()
            .map(|(w, frame)| (w, frame.size.width))
            .collect();
        assert_eq!(widths.get(&fixed), Some(&300.0), "{widths:?}");
        assert_eq!(widths.get(&other), Some(&450.0), "{widths:?}");
    }

    #[test]
    fn moving_a_window_between_spaces_keeps_its_size_constraints() {
        let mut engine = test_engine();
        let mut window_store = OwnedWindows::default();
        let space = SpaceId::new(93);
        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1200.0, 800.0));
        let _ = engine.handle_event(
            &mut window_store.view_mut(),
            LayoutEvent::SpaceExposed(space, screen.size),
        );
        let fixed = WindowId::new(7, 1);
        let frame = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(300.0, 800.0));
        let info = crate::actor::app::WindowInfo {
            has_native_tabs: false,
            is_standard: true,
            is_root: true,
            is_minimized: false,
            is_resizable: false,
            min_size: None,
            max_size: None,
            title: String::new(),
            frame,
            sys_id: None,
            bundle_id: None,
            path: None,
            ax_role: None,
            ax_subrole: None,
        };
        window_store.view_mut().insert_manageable_window(fixed, info.into());
        // The engine projects only windows the store admits (#702).
        window_store
            .view_mut()
            .insert_manageable_window(WindowId::new(8, 1), live_window(CGSize::new(500.0, 500.0)));
        for (window, info) in [
            (fixed, WindowLayoutInfo {
                is_resizable: false,
                ..window_layout_info(fixed, CGSize::new(300.0, 800.0))
            }),
            (
                WindowId::new(8, 1),
                window_layout_info(WindowId::new(8, 1), CGSize::new(500.0, 500.0)),
            ),
        ] {
            let _ = engine.handle_event(
                &mut window_store.view_mut(),
                LayoutEvent::windows_observed(space, window.pid, vec![info], None),
            );
        }
        let width = |engine: &mut LayoutEngine, windows: Windows<'_>| {
            let frames = engine.calculate_layout(
                windows,
                space,
                screen,
                &Default::default(),
                Default::default(),
            );
            frames
                .into_iter()
                .find(|(w, _)| *w == fixed)
                .expect("fixed window is tiled")
                .1
                .size
                .width
        };
        assert_eq!(width(&mut engine, window_store.view()), 300.0);

        for removal in [
            LayoutEvent::WindowRemovedPreserveFloating(fixed),
            LayoutEvent::WindowRemoved(fixed),
        ] {
            let _ = engine.handle_event(&mut window_store.view_mut(), removal);
            // A move assigns the window before it is added: the layout takes only windows the
            // store owns (#702).
            if window_store.view().workspace_for_window(fixed).is_none() {
                let owner =
                    engine.workspaces.reading(window_store.view()).active_workspace(space).unwrap();
                assert!(engine.workspaces.assign_window_to_workspace(
                    &mut window_store.view_mut(),
                    space,
                    fixed,
                    owner
                ));
            }
            let _ = engine.handle_event(
                &mut window_store.view_mut(),
                LayoutEvent::WindowAdded(space, fixed),
            );
            assert_eq!(width(&mut engine, window_store.view()), 300.0);
        }

        // Leaving the layout for good still isn't the window's end; its retirement is (#707).
        let _ =
            engine.handle_event(&mut window_store.view_mut(), LayoutEvent::WindowRemoved(fixed));
        assert!(engine.has_window_constraints(fixed));
        window_store.view_mut().remove_window(fixed);
        engine.retire_window(fixed);
        assert!(!engine.has_window_constraints(fixed));
    }

    /// A master_stack engine whose new windows join the stack, with a rule for
    /// `com.example.Constrained`, on an 1200x800 screen.
    fn master_stack_with_rule(
        respect_min_size: bool,
    ) -> (LayoutEngine, OwnedWindows, SpaceId, CGRect) {
        let settings = VirtualWorkspaceSettings {
            app_rules: vec![crate::common::config::AppWorkspaceRule {
                app_id: Some("com.example.Constrained".into()),
                respect_min_size,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut layout_settings = LayoutSettings {
            mode: LayoutMode::MasterStack,
            ..Default::default()
        };
        layout_settings.master_stack.new_window_placement =
            crate::common::config::MasterStackNewWindowPlacement::Stack;
        let mut engine = LayoutEngine::new(&settings, &layout_settings);
        let mut store = OwnedWindows::default();
        let space = SpaceId::new(92);
        let screen = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(1200.0, 800.0));
        let _ = engine.handle_event(
            &mut store.view_mut(),
            LayoutEvent::SpaceExposed(space, screen.size),
        );
        (engine, store, space, screen)
    }

    fn observe(
        engine: &mut LayoutEngine,
        store: &mut WindowsMut<'_>,
        space: SpaceId,
        window: WindowId,
        bundle_id: Option<&str>,
        min_size: CGSize,
    ) {
        let info = WindowLayoutInfo {
            min_size: Some(min_size),
            ..window_layout_info(window, CGSize::new(500.0, 500.0))
        };
        let app = AppInfo {
            bundle_id: bundle_id.map(Into::into),
            localized_name: None,
        };
        // The engine projects only windows the store admits (#702).
        if !store.contains_window(window) {
            store.insert_manageable_window(window, live_window(CGSize::new(500.0, 500.0)));
        }
        let _ = engine.handle_event(
            store,
            LayoutEvent::windows_observed(space, window.pid, vec![info], Some(app)),
        );
    }

    fn tiled_height(
        engine: &mut LayoutEngine,
        windows: Windows<'_>,
        space: SpaceId,
        screen: CGRect,
        window: WindowId,
    ) -> f64 {
        let frames = engine.calculate_layout(
            windows,
            space,
            screen,
            &Default::default(),
            Default::default(),
        );
        frames
            .into_iter()
            .find_map(|(w, f)| (w == window).then_some(f.size.height))
            .expect("window is tiled")
    }

    #[test]
    fn respect_min_size_keeps_a_stacked_window_at_its_apps_minimum_height() {
        const CONSTRAINED: Option<&str> = Some("com.example.Constrained");
        for (respect_min_size, expected) in [(false, 400.0), (true, 600.0)] {
            let (mut engine, mut store, space, screen) = master_stack_with_rule(respect_min_size);
            for pid in [7, 8] {
                observe(
                    &mut engine,
                    &mut store.view_mut(),
                    space,
                    WindowId::new(pid, 1),
                    None,
                    CGSize::ZERO,
                );
            }
            let first = WindowId::new(9, 1);
            observe(
                &mut engine,
                &mut store.view_mut(),
                space,
                first,
                CONSTRAINED,
                CGSize::new(400.0, 600.0),
            );
            assert_eq!(
                tiled_height(&mut engine, store.view(), space, screen, first),
                expected
            );

            // Its replacement reports no minimum yet: the app's last one stands in.
            let replacement = WindowId::new(9, 2);
            let _ = engine.handle_event(&mut store.view_mut(), LayoutEvent::WindowRemoved(first));
            observe(
                &mut engine,
                &mut store.view_mut(),
                space,
                replacement,
                CONSTRAINED,
                CGSize::ZERO,
            );
            assert_eq!(
                tiled_height(&mut engine, store.view(), space, screen, replacement),
                expected
            );
        }
    }
}
