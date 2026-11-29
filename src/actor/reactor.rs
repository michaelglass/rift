//! The Reactor's job is to maintain coherence between the system and model state.
//!
//! It takes events from the rest of the system and builds a coherent picture of
//! what is going on. It shares this with the layout actor, and reacts to layout
//! changes by sending requests out to the other actors in the system.

mod animation;
mod claims;
mod events;
mod gesture;
pub(crate) use crate::layout_engine::WorkspaceDropRequest as OverviewDrop;
mod main_window;
pub(crate) mod managers;
mod native;
use native::Native;

use crate::actor::reactor::events::HeldCameras;
mod native_tabs;
mod query;
pub(crate) mod reconciler;
mod replay;
pub mod transaction_manager;
mod transient_focus;
mod utils;
mod window_lifecycle;

#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
#[allow(non_snake_case)]
mod SpaceEventHandler {
    pub use super::events::space::WindowServerLifecyclePayload;

    pub fn handle_window_server_destroyed(
        reactor: &mut super::Reactor,
        payload: WindowServerLifecyclePayload,
    ) -> anyhow::Result<super::EventOutcome> {
        reactor.handle_event(super::Event::WindowServerDestroyed(
            payload.window_server_id,
            payload.space,
            payload.kind,
        ));
        Ok(super::EventOutcome::default())
    }

    pub fn handle_window_server_appeared(
        reactor: &mut super::Reactor,
        window_server_id: crate::sys::window_server::WindowServerId,
        space: crate::sys::screen::SpaceId,
        kind: super::SpaceEventKind,
    ) {
        reactor.handle_event(super::Event::WindowServerAppeared(window_server_id, space, kind));
    }
}

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use animation::AnimationSender;
use events::{
    CloseWindowRequest, EventOutcome, app as application_workflow, command as command_workflow,
    drag as interaction_workflow, focus as focus_service, space as topology_workflow,
    system as system_workflow, window as window_workflow,
};
use main_window::MainWindowTracker;
use managers::{LayoutManager, OwedWarp};
use objc2_core_foundation::{CGPoint, CGRect};
use reconciler::{Reply, Ungripped};
pub use replay::{Record, replay};
use rift_core::focus::{ActivationFacts, Follow, Removal, RemovalFocus, Stay, UntrackedFocus};
use rift_core::lifecycle::{
    Departure, NewWindow, OnTitleChange, RuleRun, TransientOrigin, Transition, WorkspaceMode,
};
use rift_core::topology::{
    DiscoveryStanding, Standing, app_rule_candidates, discovered_space, discovery_spaces,
};
use rift_core::{Initiative, InputClass, modes};
use rift_protocol::DirectionalDistance;
use serde::{Deserialize, Serialize};
use serde_with::serde_as;
use tokio::sync::oneshot;
use tracing::{debug, instrument, trace, warn};
use transaction_manager::TransactionId;

use super::input;
use crate::actor::app::{
    AppInfo, AppThreadHandle, Quiet, Request, WindowId, WindowInfo, WindowInventoryToken, pid_t,
};
use crate::actor::drag::{DragScene, DragSource, MouseButton, Session};
use crate::actor::raise_manager::{self, RaiseManager, RaiseRequest};
use crate::actor::reactor::events::window_discovery;
use crate::actor::reactor::reconciler::CoreEvent;
use crate::actor::spaces::ForwardedSpaceState;
use crate::actor::wm_controller::WmEvent;
use crate::actor::{self, menu_bar, stack_line};
use crate::common::collections::{HashMap, HashSet};
use crate::common::config::Config;
use crate::common::expecting::{Echo, Expecting};
use crate::layout_engine::{self as layout, Direction, LayoutEngine, LayoutEvent, ResolvedWindow};
use crate::model::broadcast::{
    BroadcastEvent, BroadcastSender, protocol_window_id, protocol_workspace_id,
};
use crate::model::space_activation::{SpaceActivationConfig, SpaceActivationPolicy};
use crate::model::tx_store::WindowTxStore;
use crate::model::virtual_workspace::{RuleStanding, SpaceActivation};
use crate::model::window_store::{NativeFullscreenTransition, Pointer, Windows};
#[cfg(feature = "roc-core")]
use crate::roc_path::Word;
use crate::roc_path::{Asked, AskedAbout};
use crate::sys::event::MouseState;
use crate::sys::executor::Executor;
use crate::sys::geometry::{CGRectDef, CGRectExt, SameAs};
pub use crate::sys::screen::ScreenInfo;
use crate::sys::screen::{SpaceId, order_visible_spaces_by_position};
use crate::sys::window_server::{
    self, WindowServerId, WindowServerInfo, window_level, window_sub_level,
};

pub type Sender = actor::Sender<Event>;
type Receiver = actor::Receiver<Event>;
pub use query::ReactorQueryHandle;

pub(crate) use crate::model::reactor::{AppState, WindowState};
pub use crate::model::reactor::{
    Command, DisplaySelector, MenuState, MissionControlState, ReactorCommand, RefocusState,
    Requested, WorkspaceSwitchOrigin, WorkspaceSwitchState,
};

#[doc(hidden)]
#[derive(Clone, Debug, Default)]
pub struct MouseFocusPublisher(Arc<MouseFocusState>);

#[derive(Debug, Default)]
struct MouseFocusState {
    latest: parking_lot::Mutex<Option<CGPoint>>,
}

impl MouseFocusPublisher {
    pub(crate) fn publish(
        &self,
        sender: &Sender,
        point: CGPoint,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<(tracing::Span, Event)>> {
        let mut latest = self.0.latest.lock();
        let needs_wake = latest.is_none();
        *latest = Some(point);
        if !needs_wake {
            return Ok(());
        }
        sender.try_send(Event::MouseFocusPending(self.clone())).inspect_err(|_| {
            *latest = None;
        })
    }

    fn take_latest(&self) -> Option<CGPoint> { self.0.latest.lock().take() }
}

#[cfg(test)]
mod mouse_focus_publisher_tests {
    use super::*;

    #[test]
    fn replaces_pending_focus_candidate_and_queues_one_wake() {
        let (sender, mut receiver) = actor::channel();
        let publisher = MouseFocusPublisher::default();
        for x in [123.0, 456.0, 789.0] {
            publisher.publish(&sender, CGPoint::new(x, 10.0)).unwrap();
        }

        let (_, Event::MouseFocusPending(wake)) = receiver.try_recv().unwrap() else {
            panic!("expected coalesced mouse-focus wake");
        };
        assert!(receiver.try_recv().is_err());
        assert_eq!(wake.take_latest(), Some(CGPoint::new(789.0, 10.0)));
        // The same position must be reconsidered after inventory/focus changes.
        publisher.publish(&sender, CGPoint::new(789.0, 10.0)).unwrap();
        let (_, Event::MouseFocusPending(wake)) = receiver.try_recv().unwrap() else {
            panic!("expected another wake for a stationary hover");
        };
        assert_eq!(wake.take_latest(), Some(CGPoint::new(789.0, 10.0)));
    }
}

#[derive(Clone)]
pub struct ReactorHandle {
    sender: Sender,
    queries: ReactorQueryHandle,
}

impl ReactorHandle {
    pub fn new(sender: Sender, queries: ReactorQueryHandle) -> Self { Self { sender, queries } }

    pub fn sender(&self) -> Sender { self.sender.clone() }

    pub fn send(&self, event: Event) { self.sender.send(event) }

    pub fn try_send(
        &self,
        event: Event,
    ) -> Result<(), tokio::sync::mpsc::error::SendError<(tracing::Span, Event)>> {
        self.sender.try_send(event)
    }
}

impl std::ops::Deref for ReactorHandle {
    type Target = ReactorQueryHandle;

    fn deref(&self) -> &Self::Target { &self.queries }
}

use crate::model::server::RuntimeWindowData;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceEventKind {
    User,
    Fullscreen,
}

/// Destination geometry is prepared by the reactor while the overview covers the desktop.
#[derive(Debug)]
pub struct OverviewTarget {
    pub(crate) workspace: crate::model::VirtualWorkspaceId,
    pub(crate) window: Option<WindowId>,
    pub(crate) stamp: Instant,
    pub(crate) frames: Vec<(WindowId, CGRect)>,
}

#[serde_as]
#[derive(Serialize, Deserialize, Debug)]
pub enum Event {
    #[serde(skip)]
    CameraFinished,
    #[serde(skip)]
    OverviewSelectWorkspace {
        display: String,
        workspace: crate::model::VirtualWorkspaceId,
        window: Option<WindowId>,
        transition: Option<Instant>,
    },
    #[serde(skip)]
    OverviewDrop {
        intent: OverviewDrop,
        reply: std::sync::mpsc::SyncSender<bool>,
    },
    #[serde(skip)]
    SpaceStateChanged(ForwardedSpaceState),
    #[serde(skip)]
    ActiveDisplayChanged {
        menu_bar_space: Option<SpaceId>,
        command_space: Option<SpaceId>,
    },
    /// An application was launched. This event is also sent for every running
    /// application on startup.
    ///
    /// Both WindowInfo (accessibility) and WindowServerInfo are collected for
    /// any already-open windows when the launch event is sent. Since this
    /// event isn't ordered with respect to the Space events, it is possible to
    /// receive this event for a space we just switched off of.. FIXME. The same
    /// is true of WindowCreated events.
    ApplicationLaunched {
        pid: pid_t,
        info: AppInfo,
        #[serde(skip, default = "replay::deserialize_app_thread_handle")]
        handle: AppThreadHandle,
        is_frontmost: bool,
        main_window: Option<WindowId>,
        visible_windows: Vec<(WindowId, WindowInfo)>,
        window_server_info: Vec<WindowServerInfo>,
    },
    ApplicationTerminated(pid_t),
    ApplicationThreadTerminated(pid_t),
    #[serde(skip)]
    AppActorExited(pid_t, AppThreadHandle),
    ApplicationActivated(pid_t, Quiet),
    ApplicationDeactivated(pid_t),
    ApplicationGloballyActivated(pid_t),
    ApplicationGloballyDeactivated(pid_t),
    ApplicationMainWindowChanged(pid_t, Option<WindowId>, Quiet),
    /// Authoritative focus resolved from WindowServer's key-focus process and
    /// the z-ordered windows on the active native space.
    #[serde(skip)]
    WindowServerFocusChanged(WindowId, SpaceId),

    WindowsDiscovered {
        pid: pid_t,
        token: WindowInventoryToken,
        successful: bool,
        new: Vec<(WindowId, WindowInfo)>,
        known_visible: Vec<WindowId>,
        /// For each window the app had applied a request to, the newest one: its read was
        /// made after it.
        #[serde(skip)]
        as_of: HashMap<WindowId, TransactionId>,
    },
    #[serde(skip)]
    WindowInventoryRefreshRequested(pid_t),
    #[serde(skip)]
    RaiseTargetsMissing {
        windows: Vec<WindowId>,
        sequence_id: u64,
    },
    WindowCreated(WindowId, WindowInfo, Option<WindowServerInfo>),
    WindowDestroyed(WindowId),
    /// this event is only for the sls windowclosed event that provides a wsid
    #[serde(skip)]
    WindowClosed(WindowServerId),
    #[serde(skip)]
    WindowServerHidden(WindowServerId),
    #[serde(skip)]
    WindowServerUnhidden(WindowServerId),
    /// The AXUIElement became invalid, but that is not proof that its native
    /// WindowServer window was destroyed. This commonly happens before macOS
    /// publishes sleep/session lifecycle notifications.
    WindowInvalidated(WindowId, WindowInvalidationSource),
    #[serde(skip)]
    WindowServerDestroyed(
        crate::sys::window_server::WindowServerId,
        SpaceId,
        SpaceEventKind,
    ),
    #[serde(skip)]
    WindowServerAppeared(
        crate::sys::window_server::WindowServerId,
        SpaceId,
        SpaceEventKind,
    ),
    WindowMinimized(WindowId),
    WindowDeminiaturized(WindowId),
    WindowFrameChanged(
        WindowId,
        #[serde(with = "CGRectDef")] CGRect,
        Option<TransactionId>,
        Requested,
    ),
    /// The app actor could not deliver the frame written to the window under the transaction
    /// (its AX call failed, or the write was dropped for a stale authority): it never reached
    /// the app.
    WindowFrameWriteFailed(WindowId, TransactionId),
    WindowTitleChanged(WindowId, String),
    MenuOpened(pid_t),
    MenuClosed(pid_t),

    /// A mouse button was released.
    ///
    /// Layout changes are suppressed while the button is down so that they
    /// don't interfere with drags. This event is used to update the layout in
    /// case updates were supressed while the button was down.
    ///
    PointerReleased(crate::actor::drag::MouseButton),
    /// Keyboard input not generated by Rift, observed by the input event tap.
    KeyboardInput,
    /// A hover resolved by the reactor from the latest input position.
    MouseMoved(WindowServerId),
    /// Coalesced wake for the latest pointer position from the input thread.
    #[serde(skip)]
    MouseFocusPending(MouseFocusPublisher),
    /// Coalesced wake for native/modifier drag pointer motion.
    #[serde(skip)]
    DragMotionPending(crate::actor::drag::DragMotionPublisher),
    #[serde(skip)]
    Gesture(crate::actor::gesture::Lifecycle),
    #[serde(skip)]
    DragMotion(crate::actor::drag::DragMotion),
    /// The animation whose frames went out under this request ended (from the animation
    /// thread).
    #[serde(skip)]
    AnimationEnded(TransactionId),
    /// The left button went down at `point` with no modifier drag taking it: the only thing a
    /// native drag can start from.
    #[serde(skip)]
    PointerPressed {
        point: CGPoint,
    },
    #[serde(skip)]
    ModifierMouseDown {
        button: crate::actor::drag::MouseButton,
        point: CGPoint,
        action: crate::common::config::MouseAction,
    },
    #[serde(skip)]
    DragCancel,
    /// Forwarded by the spaces actor after wake has been observed.
    ///
    /// The spaces actor is the authority for sleep/lock/display lifecycle.
    /// The reactor resubscribes notifications and suppresses synthetic activation;
    /// topology authority arrives separately in revisioned observations.
    SystemWoke,
    #[serde(skip)]
    SessionDidBecomeActive,

    #[serde(skip)]
    TopologyInvalidated(u64),

    #[serde(skip)]
    MissionControlNativeEntered,
    #[serde(skip)]
    MissionControlNativeExited,

    /// A raise request completed. Used by the raise manager to track when
    /// all raise requests in a sequence have finished.
    RaiseCompleted {
        window_id: WindowId,
        sequence_id: u64,
    },

    /// A raise sequence timed out. Used by the raise manager to clean up
    /// pending raises that took too long.
    RaiseTimeout {
        sequence_id: u64,
    },

    #[serde(skip)]
    Query(query::QueryRequest),

    #[serde(skip)]
    InstallIpc(crate::ipc::InstallRequest),
    #[serde(skip)]
    ReleaseClaims(crate::ipc::ReleaseClaims),

    BindingModeChanged {
        mode: String,
    },

    Command(Command),

    #[serde(skip)]
    RegisterSenders {
        wm: crate::actor::wm_controller::Sender,
        spaces: crate::actor::spaces::Sender,
        topology_guard: crate::actor::spaces::TopologyGuard,
    },

    #[serde(skip)]
    ConfigUpdated(Config),
}

/// The AX-side observation that caused an app actor to discard its handle.
/// None of these observations prove that the WindowServer window is gone.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum WindowInvalidationSource {
    AxDestroyedNotification,
    InvalidUiElement,
    StaleAxElement,
}

/// What user input (a command or a gesture) can disturb, parsed once where input enters
/// `handle_loop_event`: the one fact about it the pointer rule (`rift_core::may`) needs.
trait Classify: Sized {
    fn of_event(event: &Event) -> Option<Self>;
    fn of(command: &Command) -> Self;
}

impl Classify for InputClass {
    /// The class of `event` if it is user input, `None` if it is anything else (a report, a
    /// lifecycle event, a later phase of a gesture).
    fn of_event(event: &Event) -> Option<Self> {
        use crate::actor::gesture::Lifecycle as G;
        match event {
            Event::Command(command) => Some(Self::of(command)),
            // Only a gesture's start is gated: a refused one never creates a viewport session,
            // so its samples and its end find nothing to act on. A workspace swipe is a whole
            // gesture in one event. A reset only ends a session.
            Event::Gesture(G::Begin { .. } | G::Workspace { .. }) => Some(Self::Steering),
            Event::Gesture(G::End { .. } | G::Reset) => None,
            Event::MouseMoved(_) => Some(Self::Hover),
            _ => None,
        }
    }

    fn of(command: &Command) -> Self {
        use InputClass::*;
        use ReactorCommand as R;
        use layout::LayoutCommand as L;
        use rift_protocol::MetricsCommand as M;
        match command {
            Command::Layout(
                L::NextWindow
                | L::PrevWindow
                | L::MoveFocus(_)
                | L::Ascend
                | L::Descend
                | L::MoveNode(_)
                | L::JoinWindow(_)
                | L::ConsumeOrExpelWindow(_)
                | L::ToggleStack
                | L::ToggleOrientation
                | L::Balance
                | L::UnjoinWindows
                | L::ToggleFocusFloating
                | L::ToggleWindowFloating
                | L::ToggleWindowFloatingWithOptions(_)
                | L::ToggleFullscreen
                | L::ToggleFullscreenWithinGaps
                | L::ResizeWindowGrow(_)
                | L::ResizeWindowShrink(_)
                | L::ResizeWindowBy { .. }
                | L::ScrollStrip { .. }
                | L::SnapStrip
                | L::SwitchPresetColumnWidth { .. }
                | L::CenterSelection
                | L::NextWorkspace(_)
                | L::PrevWorkspace(_)
                | L::SwitchToWorkspace(_)
                | L::MoveWindowToWorkspace { .. }
                | L::SetWorkspaceLayout { .. }
                | L::CreateWorkspace
                | L::SwitchToLastWorkspace
                | L::SwapWindows(..)
                | L::MoveStackTab { .. }
                | L::AdjustMasterRatio(_)
                | L::AdjustMasterCount { .. }
                | L::PromoteToMaster
                | L::SwapMasterStack
                | L::RotateMasterStackNext
                | L::RotateMasterStackPrev,
            ) => Arranging,
            Command::Reactor(
                R::RestoreLayout { .. }
                | R::SwitchSpace(_)
                | R::ToggleSpaceActivated
                | R::FocusWindow { .. }
                | R::ShowMissionControlAll
                | R::ShowMissionControlCurrent
                | R::DismissMissionControl
                | R::MoveMouseToDisplay(_)
                | R::FocusDisplay(_)
                | R::CloseWindow { .. },
            ) => Steering,
            Command::Reactor(R::MoveWindowToDisplay { .. } | R::MoveWorkspaceToDisplay { .. }) => {
                Arranging
            }
            Command::Reactor(
                R::OpenSettings
                | R::BindingMode(_)
                | R::Debug
                | R::Serialize
                | R::SaveLayout { .. }
                | R::SaveAndExit,
            ) => Inert,
            Command::Metrics(M::ShowTiming) => Inert,
        }
    }
}

/// Where a window is against where it belongs (its workspace's Space), as the accepted
/// membership snapshot shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Placement {
    /// On its workspace's Space.
    Home,
    /// Seen on another Space: owed a move to this one.
    Away(SpaceId),
    /// Belongs on this Space, but no complete snapshot shows where it is.
    Unseen(SpaceId),
}

pub struct Reactor {
    pub config: Config,
    pub one_space: bool,
    pub(crate) binding_mode: String,
    app_manager: managers::AppManager,
    /// The one owner of the domain state: the layout engine and the window store, the
    /// reconciler and the pending store ([`crate::model::Stores`]).
    pub(crate) stores: crate::model::Stores,
    space_state: ForwardedSpaceState,
    // Presentation geometry survives empty/dormant topology samples; it is not ownership evidence.
    last_screen_frames: HashMap<SpaceId, CGRect>,
    space_activation_policy: SpaceActivationPolicy,
    spaces_tx: Option<crate::actor::spaces::Sender>,
    topology_guard: crate::actor::spaces::TopologyGuard,
    main_window_tracker: MainWindowTracker,
    /// A mouse raise Rift sent: repeat hovers over that window wait for its completion.
    pending_mouse_focus: Option<Expecting<WindowId>>,
    /// The overview's selected window, being focused: arranges on its Space stay instant.
    overview_focus: Option<Expecting<(SpaceId, WindowId)>>,
    mouse_inventory_hit: Option<WindowServerId>,
    /// A fresh read of the mouse button; cheap, so it is read where needed, never stored.
    read_button: fn() -> Option<MouseState>,
    drag_manager: managers::DragManager,
    workspace_switch_manager: managers::WorkspaceSwitchManager,
    recording_manager: managers::RecordingManager,
    communication_manager: managers::CommunicationManager,
    notification_manager: managers::NotificationManager,
    reread: reconciler::Reread,
    menu_manager: managers::MenuManager,
    mission_control_manager: managers::MissionControlManager,
    window_inventory_manager: managers::WindowInventoryManager,
    refocus_manager: managers::RefocusManager,
    /// Whether input has been seen since wake or session activation.
    wake: modes::Wake,
    pending_space_change_manager: managers::PendingSpaceChangeManager,
    transient_focus: transient_focus::TransientFocusGuard,
    mouse_raise_token: tokio_util::sync::CancellationToken,
    active_spaces: HashSet<SpaceId>,
    startup_ready: Option<oneshot::Sender<()>>,
    pub animation_tx: Option<AnimationSender>,
    viewport_gesture: Option<gesture::ViewportSession>,
    presentations: HashMap<SpaceId, animation::ViewportHandle>,
    #[cfg(test)]
    event_outcome_phase_trace: Vec<&'static str>,
    #[cfg(test)]
    layout_update_count: usize,
    /// What macOS says about windows and Spaces.
    native: native::Source,
}

impl Reactor {
    pub fn spawn(
        config: Config,
        stores: crate::model::Stores,
        record: Record,
        input_tx: input::Sender,
        broadcast_tx: BroadcastSender,
        menu_tx: menu_bar::Sender,
        stack_line_tx: stack_line::Sender,
        window_notify: Option<(crate::actor::window_notify::Sender, WindowTxStore)>,
        one_space: bool,
    ) -> (ReactorHandle, oneshot::Receiver<()>) {
        let (events_tx, events) = actor::channel();
        let (ready_tx, ready_rx) = oneshot::channel();
        let events_tx_clone = events_tx.clone();
        let mut reactor =
            Reactor::new(config, stores, record, broadcast_tx, window_notify, one_space);
        reactor.startup_ready = Some(ready_tx);
        reactor.communication_manager.input_tx = Some(input_tx);
        reactor.menu_manager.menu_tx = Some(menu_tx);
        reactor.communication_manager.stack_line_tx = Some(stack_line_tx);
        reactor.communication_manager.events_tx = Some(events_tx_clone.clone());
        let query_handle = ReactorQueryHandle::new(events_tx_clone.clone());
        thread::Builder::new()
            .name("reactor".to_string())
            .spawn(move || {
                Executor::run(Reactor::run(reactor, events, events_tx_clone));
            })
            .unwrap();
        (ReactorHandle::new(events_tx, query_handle), ready_rx)
    }

    pub fn new(
        config: Config,
        stores: crate::model::Stores,
        mut record: Record,
        broadcast_tx: BroadcastSender,
        window_notify: Option<(crate::actor::window_notify::Sender, WindowTxStore)>,
        one_space: bool,
    ) -> Reactor {
        let mut stores = stores;
        // FIXME: Remove apps that are no longer running from restored state.
        record.start(&config, &stores.layout.layout_engine);
        let (raise_manager_tx, _rx) = actor::channel();
        let (window_notify_tx, window_tx_store) = match window_notify {
            Some((tx, store)) => (Some(tx), store),
            None => (None, WindowTxStore::new()),
        };
        let reactor = Reactor {
            config: config.clone(),
            one_space,
            binding_mode: "default".into(),
            app_manager: managers::AppManager::new(),
            stores: {
                stores.state.tx = window_tx_store.clone();
                stores
            },
            space_state: ForwardedSpaceState::default(),
            last_screen_frames: HashMap::default(),
            space_activation_policy: SpaceActivationPolicy::new(),
            main_window_tracker: MainWindowTracker::default(),
            pending_mouse_focus: None,
            overview_focus: None,
            mouse_inventory_hit: None,
            // Tests feed the button explicitly; they never read the real one.
            read_button: if cfg!(test) {
                || None
            } else {
                crate::sys::event::get_mouse_state
            },
            drag_manager: managers::DragManager {
                preview: None,
                preview_enabled: config.settings.drag_drop.enabled
                    && config.settings.drag_drop.preview,
                haptics_enabled: config.settings.drag_drop.haptics_enabled,
            },
            workspace_switch_manager: managers::WorkspaceSwitchManager {
                workspace_switch_state: WorkspaceSwitchState::Inactive,
                workspace_switch_generation: 0,
                active_workspace_switch: None,
                owed_warp: None,
            },
            recording_manager: managers::RecordingManager { record },
            communication_manager: managers::CommunicationManager {
                input_tx: None,
                stack_line_tx: None,
                raise_manager_tx,
                event_broadcaster: broadcast_tx,
                wm_sender: None,
                events_tx: None,
            },
            notification_manager: managers::NotificationManager {
                last_sls_notification_ids: Vec::new(),
                last_layout_modes_by_space: HashMap::default(),
                _window_notify_tx: window_notify_tx,
            },
            reread: Default::default(),
            menu_manager: managers::MenuManager {
                menu_state: MenuState::Closed,
                menu_tx: None,
                last_projection_signature: None,
            },
            mission_control_manager: managers::MissionControlManager {
                mission_control_state: MissionControlState::Inactive,
            },
            window_inventory_manager: managers::WindowInventoryManager {
                next_request_id: 0,
                in_flight: HashMap::default(),
                pending: HashSet::default(),
                refocus_after_refresh: HashMap::default(),
            },
            refocus_manager: managers::RefocusManager {
                refocus_state: RefocusState::None,
            },
            wake: modes::Wake::UserPresent,
            pending_space_change_manager: managers::PendingSpaceChangeManager {
                pending_space_change: None,
            },
            spaces_tx: None,
            topology_guard: Default::default(),
            transient_focus: Default::default(),
            mouse_raise_token: Default::default(),
            active_spaces: HashSet::default(),
            startup_ready: None,
            animation_tx: None,
            viewport_gesture: None,
            presentations: HashMap::default(),
            #[cfg(test)]
            event_outcome_phase_trace: Vec::new(),
            #[cfg(test)]
            layout_update_count: 0,
            native: Default::default(),
        };
        reactor
    }

    fn set_active_spaces(&mut self, spaces: &[Option<SpaceId>]) {
        self.active_spaces.clear();
        for space in spaces.iter().flatten().copied() {
            self.active_spaces.insert(space);
        }
    }

    fn is_space_active(&self, space: SpaceId) -> bool { self.active_spaces.contains(&space) }

    fn iter_active_spaces(&self) -> impl Iterator<Item = SpaceId> + '_ {
        self.active_spaces.iter().copied()
    }

    fn invalidate_native_topology(&mut self, revision: u64) {
        if revision <= self.space_state.revision {
            return;
        }
        self.space_state.revision = revision;
        self.space_state.authoritative = false;
        self.defer_window_inventory_refresh();
    }

    fn abandon_window_inventories_from_instability(&mut self) {
        // AX requests issued before sleep or display teardown are not guaranteed to
        // reply. Keeping them in `in_flight` prevents the authoritative recovery
        // snapshot from requesting replacement AX elements, leaving every affected
        // window unusable until its application is activated manually.
        let abandoned = self
            .window_inventory_manager
            .in_flight
            .drain()
            .map(|(pid, _)| pid)
            .collect::<Vec<_>>();
        self.window_inventory_manager.pending.extend(abandoned);
    }

    fn window_needs_inventory(&self, wid: WindowId) -> bool {
        self.stores.state.windows.window(wid).is_none_or(|window| {
            // A rejected window is stale only if it now passes the normal
            // eligibility checks. Minimized, rule-excluded, and heuristic-
            // excluded windows must not trigger an AX scan just for focus.
            !self.stores.state.windows.is_admitted_state(wid)
                && self.stores.state.windows.manage_override(wid) != Some(false)
                && utils::compute_window_info_manageability(&window.info, |wsid| {
                    self.stores.state.windows.get_window_server_info(wsid)
                })
        })
    }

    fn app_needs_window_inventory(&self, pid: pid_t) -> bool {
        let mut windows = self.stores.state.windows.window_ids_for_pid(pid).peekable();
        if windows.peek().is_none() {
            return true;
        }
        let mut has_stale_window = false;
        for wid in windows {
            if self.stores.state.windows.is_admitted_state(wid) {
                return false;
            }
            has_stale_window |= self.window_needs_inventory(wid);
        }
        has_stale_window
    }

    fn request_window_inventory(&mut self, pid: pid_t) {
        if self.refreshes_blocked()
            || self.pending_space_change_manager.pending_space_change.is_some()
            || self.window_inventory_manager.in_flight.contains_key(&pid)
        {
            self.window_inventory_manager.pending.insert(pid);
            return;
        }

        let Some(app) = self.app_manager.apps.get(&pid) else {
            self.window_inventory_manager.pending.remove(&pid);
            return;
        };
        self.window_inventory_manager.next_request_id =
            self.window_inventory_manager.next_request_id.wrapping_add(1);
        let token = WindowInventoryToken {
            request_id: self.window_inventory_manager.next_request_id,
            topology_revision: self.space_state.revision,
        };
        if app.handle.send(Request::RefreshWindowInventory(token)).is_ok() {
            self.window_inventory_manager.in_flight.insert(pid, token);
            self.window_inventory_manager.pending.remove(&pid);
        }
    }

    fn forget_window_inventory(&mut self, pid: pid_t) {
        self.window_inventory_manager.in_flight.remove(&pid);
        self.window_inventory_manager.pending.remove(&pid);
        self.window_inventory_manager.refocus_after_refresh.remove(&pid);
    }

    fn finish_window_inventory(
        &mut self,
        pid: pid_t,
        token: WindowInventoryToken,
        successful: bool,
    ) -> bool {
        if self.window_inventory_manager.in_flight.get(&pid).copied() != Some(token) {
            return false;
        }
        self.window_inventory_manager.in_flight.remove(&pid);

        let accepted = successful
            && !self.refreshes_blocked()
            && self.pending_space_change_manager.pending_space_change.is_none()
            && token.topology_revision == self.space_state.revision;
        if !accepted && successful {
            self.window_inventory_manager.pending.insert(pid);
        }
        if self.window_inventory_manager.pending.remove(&pid) {
            self.request_window_inventory(pid);
        }
        accepted
    }

    fn active_space_ids(&self) -> Vec<u64> {
        self.active_spaces.iter().map(|space| space.get()).collect()
    }

    fn is_window_on_active_space(&self, wid: WindowId) -> bool {
        self.best_space_for_window_id(wid)
            .is_some_and(|space| self.is_space_active(space))
    }

    fn activation_cfg(&self) -> SpaceActivationConfig {
        SpaceActivationConfig {
            default_disable: self.config.settings.default_disable,
            one_space: self.one_space,
        }
    }

    fn display_uuids_for_current_screens(&self) -> Vec<Option<String>> {
        self.space_state
            .screens
            .iter()
            .map(|screen| screen.display_uuid_owned())
            .collect()
    }

    #[cfg(test)]
    fn raw_spaces_for_current_screens(&self) -> Vec<Option<SpaceId>> {
        self.space_state.screens.iter().map(|s| s.space).collect()
    }

    fn display_uuid_for_space(&self, space: SpaceId) -> Option<String> {
        self.space_state
            .screen_by_space(space)
            .and_then(|screen| screen.display_uuid_owned())
    }

    fn expose_space_if_known(&mut self, space: SpaceId) {
        let Some(screen) = self.space_state.screen_by_space(space) else {
            return;
        };
        let size = screen.frame.size;
        let display = screen.display_uuid_owned();
        self.send_layout_event(LayoutEvent::SpaceExposed(space, size));
        self.stores.layout.layout_engine.update_space_display(
            self.stores.state.windows(),
            space,
            display.as_deref(),
        );
    }

    fn recompute_and_set_active_spaces(&mut self, spaces: &[Option<SpaceId>]) {
        let previous = self.set_active_spaces_from_snapshot(spaces);
        if previous != self.active_spaces {
            self.handle_active_space_change(&previous);
            self.reconcile_authoritative_active_window_snapshot(
                self.authoritative_active_space_windows(),
                true,
                &[],
            );
            self.request_window_inventories();
        }
    }

    fn set_active_spaces_from_snapshot(&mut self, spaces: &[Option<SpaceId>]) -> HashSet<SpaceId> {
        let cfg = self.activation_cfg();
        let display_uuids = self.display_uuids_for_current_screens();
        let active_spaces =
            self.space_activation_policy.compute_active_spaces(cfg, spaces, &display_uuids);
        let previous = self.active_spaces.clone();
        self.set_active_spaces(&active_spaces);
        previous
    }

    fn recompute_and_set_active_spaces_from_current_screens(&mut self) {
        let raw_spaces = self.authoritative_spaces_for_current_screens();
        self.recompute_and_set_active_spaces(&raw_spaces);
    }

    fn authoritative_spaces_for_current_screens(&self) -> Vec<Option<SpaceId>> {
        self.space_state
            .screens
            .iter()
            .map(|screen| {
                screen.space.filter(|space| self.space_state.active_spaces.contains(space))
            })
            .collect()
    }

    fn handle_active_space_change(&mut self, previous: &HashSet<SpaceId>) {
        let activated: Vec<_> = self.active_spaces.difference(previous).copied().collect();
        for space in &activated {
            self.expose_space_if_known(*space);
        }
        self.apply_app_rules_for_activated_spaces(&activated);
    }

    fn apply_app_rules_for_activated_spaces(&mut self, activated: &[SpaceId]) {
        let (tracked, reconcilable) = (AskedAbout::new(), AskedAbout::new());
        let windows_by_pid = app_rule_candidates(
            self.space_state
                .active_window_spaces
                .iter()
                .map(|(&wsid, &space)| (wsid, space)),
            activated,
            |wsid| tracked.ask(wsid, |wsid| self.stores.state.windows.tracked_window_id(wsid)),
            |wid| {
                reconcilable.ask(wid, |wid| {
                    self.stores
                        .state
                        .windows
                        .window(wid)
                        .is_some_and(WindowState::can_reconcile_admission)
                })
            },
            |wid| wid.pid,
        );
        #[cfg(feature = "roc-core")]
        let windows_by_pid = {
            use rift_core::topology::plain::Candidates;

            use crate::roc_path::window;
            let question = Candidates {
                window_spaces: self
                    .space_state
                    .active_window_spaces
                    .iter()
                    .map(|(&wsid, &space)| (wsid.word(), space.word()))
                    .collect(),
                activated: activated.iter().map(|&space| space.word()).collect(),
                tracked: tracked.answers(Word::word, |wid| wid.map(window)),
                reconcilable: reconcilable.answers(window, |open| open),
            };
            let answer: Vec<(i32, Vec<rift_core::plain::WindowId>)> = windows_by_pid
                .iter()
                .map(|(pid, windows)| (*pid, windows.iter().map(|&wid| window(wid)).collect()))
                .collect();
            let roc = rift_core_roc::topology::app_rule_candidates(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::TOPOLOGY,
                "app_rule_candidates",
                Candidates::FACTS,
                &question,
                windows_by_pid,
                &answer,
                roc,
                |roc| {
                    roc.into_iter()
                        .map(|(pid, windows)| {
                            let windows = windows.into_iter().map(crate::roc_path::window_of_plain);
                            Some((pid, windows.collect::<Option<_>>()?))
                        })
                        .collect()
                },
            )
        };

        for (pid, window_ids) in windows_by_pid {
            let Some(app_state) = self.app_manager.apps.get(&pid) else {
                continue;
            };

            self.process_windows_for_app_rules(window_ids, app_state.info.clone(), false);
        }
    }

    fn request_space_snapshot(&self) {
        if let Some(tx) = &self.spaces_tx {
            tx.send(crate::actor::spaces::Event::ReconcileWindowSpaces);
        }
    }

    fn defer_native_space_move(&mut self, wsid: WindowServerId, space: SpaceId) -> bool {
        let Some(wid) = self.stores.state.windows.tracked_window_id(wsid) else {
            return false;
        };
        if self.is_known_fullscreen_window(wsid)
            || self.assigned_space_for_window_id(wid).is_none_or(|assigned| assigned == space)
        {
            return false;
        }
        self.stores
            .state
            .windows
            .observe_native_space(wsid, space, self.is_space_active(space));
        self.request_space_snapshot();
        true
    }

    fn authoritative_active_space_windows(&self) -> Vec<(WindowServerId, Option<SpaceId>)> {
        let mut membership: Vec<_> = self
            .space_state
            .active_window_spaces
            .iter()
            .filter(|(_, space)| self.is_space_active(**space))
            .map(|(&wsid, &space)| (wsid, Some(space)))
            .collect();
        membership.sort_by_key(|(wsid, _)| *wsid);
        membership
    }

    fn reconcile_authoritative_active_window_snapshot(
        &mut self,
        active_windows: Vec<(WindowServerId, Option<SpaceId>)>,
        preserve_missing_assignments: bool,
        invalidated_spaces: &[SpaceId],
    ) {
        if active_windows.is_empty() && !self.space_state.membership_complete {
            return;
        }
        let native: Vec<_> = active_windows
            .iter()
            .map(|&(wsid, observed)| {
                let pending = self.transfer_keeps_assignment(wsid, observed);
                let resolved = self.resolve_native_space(wsid, observed);
                (wsid, if pending { observed } else { resolved })
            })
            .collect();
        let missing = self
            .stores
            .state
            .windows_mut()
            .reconcile_native_snapshot(&native, &self.active_spaces);
        for wsid in missing {
            if self.transfer_keeps_assignment(wsid, None) {
                continue;
            }
            // What macOS says about the Space it resolves to, asked only for the kind of Space
            // that needs it.
            let resolved = match self.resolve_native_space(wsid, None) {
                None => Resolved::Unknown,
                Some(space) if self.is_fullscreen_space(space) => Resolved::Fullscreen(space),
                Some(space) if self.is_space_active(space) => Resolved::Active {
                    space,
                    live: self.native.window_spaces(wsid),
                },
                Some(space) => Resolved::Inactive {
                    space,
                    user: self.native.space_is_user(space),
                },
            };
            let fullscreen_topology = !self.space_state.fullscreen_spaces.is_empty();
            let inactive_target = match missing_window(resolved, fullscreen_topology) {
                Missing::Keep => continue,
                Missing::Fullscreen(fullscreen) => {
                    let user = self
                        .stores
                        .state
                        .windows
                        .tracked_window_id(wsid)
                        .and_then(|wid| self.assigned_space_for_window_id(wid));
                    if let Some(wid) = self
                        .stores
                        .state
                        .windows_mut()
                        .observe_native_fullscreen(wsid, fullscreen, user, None)
                    {
                        self.send_layout_event(LayoutEvent::WindowSuspended(wid));
                    }
                    continue;
                }
                Missing::Absent { inactive_target } => inactive_target,
            };
            if let Some((wid, target)) = self.stores.state.windows_mut().reconcile_native_absence(
                wsid,
                &self.active_spaces,
                inactive_target,
                preserve_missing_assignments,
            ) {
                if let Some(space) = target {
                    let preserve_ordinal = self
                        .assigned_space_for_window_id(wid)
                        .is_some_and(|assigned| invalidated_spaces.contains(&assigned));
                    self.reassign_window_to_authoritative_space(wid, space, preserve_ordinal);
                } else {
                    self.send_layout_event(LayoutEvent::WindowRemoved(wid));
                }
            }
        }
        self.reconcile_windows_in_authoritative_active_snapshot(
            &active_windows,
            invalidated_spaces,
        );
        // Confirming a transfer is finding nothing owed: the window is on its workspace's
        // Space, by Rift's move or because the user's placement became its assignment.
        for &(wsid, observed) in &active_windows {
            if let Some(window) = self.stores.state.windows.tracked_window_id(wsid)
                && self.space_state.membership_complete
                && observed.is_some()
                && observed == self.assigned_space_for_window_id(window)
            {
                self.stores.state.windows.end_transfer(window);
            }
        }
    }

    fn is_login_window_pid(&self, pid: pid_t) -> bool {
        self.app_manager.apps.get(&pid).and_then(|a| a.info.bundle_id.as_deref())
            == Some("com.apple.loginwindow")
    }

    fn clear_pending_hidden_window_targets(&mut self) {
        let hidden: Vec<_> = self
            .stores
            .state
            .windows
            .iter_windows()
            .map(|(wid, _)| wid)
            .filter(|&wid| self.hidden_assigned_space_for_window_id(wid).is_some())
            .collect();
        // Whatever a parked window answered before the topology changed no longer holds. A
        // write still with its app does: the core keeps it, and sends nothing equal over it.
        if !hidden.is_empty() {
            self.stores.state.step(CoreEvent::Distrust { windows: hidden });
        }
    }

    /// Whether Rift may do `initiative` right now: whether every mode it is in admits it (the
    /// core's mode table, `rift_core::modes`). A question about one window asks the store about
    /// that window instead.
    fn may(&self, initiative: Initiative) -> bool {
        self.verdict(initiative) == modes::Verdict::Admitted
    }

    /// The mode table's verdict on `initiative` now. Under `roc-core` the Roc core decides it
    /// (the mode gate's family; the Rust verdict its shadow).
    fn verdict(&self, initiative: Initiative) -> modes::Verdict<WindowId> {
        let now = self.modes();
        let verdict = now.verdict(initiative);
        #[cfg(feature = "roc-core")]
        let verdict = {
            use crate::roc_path::Word;
            let question = now.map(Word::word);
            let roc = Ok(rift_core_roc::modes::verdict(question, initiative));
            crate::roc_path::decided(
                &crate::roc_path::MODE_GATE,
                "mode verdict",
                &[],
                &(question, initiative),
                verdict,
                &verdict.map(Word::word),
                roc,
                |roc| roc.try_map(crate::roc_path::window_of_word),
            )
        };
        verdict
    }

    /// The modes Rift is in, read from the facts now.
    fn modes(&self) -> modes::Modes<WindowId> {
        modes::Modes {
            pointer: self.stores.state.windows.pointer(),
            menu: match self.menu_manager.menu_state {
                MenuState::Open(_) => modes::Menu::Open,
                MenuState::Closed => modes::Menu::Closed,
            },
            mission_control: match self.mission_control_manager.mission_control_state {
                MissionControlState::Active => modes::MissionControl::Active,
                MissionControlState::Inactive => modes::MissionControl::Inactive,
            },
            modal: if self.transient_blocks_mouse_focus() {
                modes::Modal::Frontmost
            } else {
                modes::Modal::Clear
            },
            viewport: if self.viewport_gesture.as_ref().is_some_and(|s| !s.released) {
                modes::Viewport::Gesturing
            } else {
                modes::Viewport::Free
            },
            focus_claim: if self
                .stores
                .state
                .windows()
                .suppresses_focus_follows_mouse(self.main_window())
            {
                modes::FocusClaim::PausesHover
            } else {
                modes::FocusClaim::Free
            },
            user_spaces: if self.space_state.screens.iter().all(|screen| screen.space.is_none()) {
                modes::UserSpaces::None
            } else {
                modes::UserSpaces::Shown
            },
            wake: self.wake,
            workspace_switch: if self.workspace_switch_manager.active_workspace_switch.is_some()
                || self.workspace_switch_manager.manual_switch_in_progress()
            {
                modes::WorkspaceSwitch::Switching
            } else {
                modes::WorkspaceSwitch::Idle
            },
            topology: self.topology(),
        }
    }

    /// Whether the modes admit input of `class`. Refused input is discarded with one log line.
    fn admit(&self, class: InputClass, input: &dyn std::fmt::Debug) -> bool {
        let modes::Verdict::Refused(mode) = self.verdict(Initiative::UserInput(class)) else {
            return true;
        };
        match class {
            // Sampled pointer positions arrive at mouse rate for as long as the mode lasts.
            InputClass::Hover => {
                trace!(?input, "mode-gate: discarded {class:?} input during {mode:?}")
            }
            InputClass::Steering | InputClass::Arranging | InputClass::Inert => {
                debug!(?input, "mode-gate: discarded {class:?} input during {mode:?}")
            }
        }
        false
    }

    #[cfg(test)]
    fn user_is_dragging(&self) -> bool {
        matches!(self.stores.state.windows.pointer(), Pointer::Dragging(_))
    }

    fn is_native_mission_control_active(&self) -> bool {
        matches!(
            self.mission_control_manager.mission_control_state,
            MissionControlState::Active
        )
    }

    async fn run(reactor: Reactor, events: Receiver, events_tx: Sender) {
        let (raise_manager_tx, raise_manager_rx) = actor::channel();
        let (animation_tx, animation_rx) = AnimationSender::channel();
        let reactor = Rc::new(RefCell::new(reactor));
        let input_tx = {
            let mut reactor = reactor.borrow_mut();
            reactor.communication_manager.raise_manager_tx = raise_manager_tx.clone();
            reactor.animation_tx = Some(animation_tx);
            reactor.communication_manager.input_tx.clone()
        };
        let reactor_task = Self::run_reactor_loop(reactor, events);
        let raise_manager_task = RaiseManager::run(raise_manager_rx, events_tx, input_tx);
        let presenter = std::thread::Builder::new()
            .name("rift-presenter".into())
            .spawn(move || animation::AnimationManager::run(animation_rx))
            .expect("presentation thread");
        let _ = tokio::join!(reactor_task, raise_manager_task);
        let _ = presenter.join();
    }

    async fn run_reactor_loop(reactor: Rc<RefCell<Reactor>>, mut events: Receiver) {
        const MAX_EVENT_BATCH: usize = 64;

        // The reconciler's earliest write deadline, rearmed only when it changes: an app that
        // never answers stops holding back what waits behind its write even if no other event
        // arrives.
        let mut deadline_timer = crate::sys::timer::Timer::manual();
        let mut armed = None;
        loop {
            let deadline = reactor.borrow_mut().stores.state.core.next_deadline();
            if deadline != armed {
                armed = deadline;
                deadline_timer.set_next_fire(armed.map_or(Duration::MAX, |deadline| {
                    deadline.saturating_duration_since(Instant::now())
                }));
            }
            tokio::select! {
                Some(()) = deadline_timer.next(), if armed.is_some() => {
                    // Fires once per arm; rearm next turn even if the deadline is unchanged.
                    armed = None;
                    reactor.borrow_mut().expire_writes();
                }
                received = events.recv() => {
                    let Some((span, event)) = received else { break };
                    let _guard = span.enter();
                    Self::handle_thread_event(&reactor, event);
                    for _ in 1..MAX_EVENT_BATCH {
                        let Ok((span, event)) = events.try_recv() else {
                            break;
                        };
                        let _guard = span.enter();
                        Self::handle_thread_event(&reactor, event);
                    }
                    // Once per batch: the queue drained, or a long burst is cut into batches.
                    reactor.borrow_mut().reread_windows();
                }
            }
        }
        reactor.borrow_mut().gesture_event(crate::actor::gesture::Lifecycle::Reset);
    }

    fn handle_thread_event(reactor: &Rc<RefCell<Reactor>>, event: Event) {
        match event {
            Event::InstallIpc(request) => crate::ipc::install_mach_server(reactor.clone(), request),
            Event::ReleaseClaims(release) => release.apply(&mut reactor.borrow_mut()),
            Event::MouseFocusPending(publisher) => {
                reactor.borrow_mut().handle_hover_sample(publisher.take_latest());
            }
            Event::DragMotionPending(publisher) => {
                let motion = publisher.take_latest();
                let mut reactor = reactor.borrow_mut();
                // The tap publishes every mouse drag (text selection too); only a window drag
                // follows it.
                if let Some(motion) = motion
                    && reactor.stores.state.windows.drag().is_some()
                {
                    reactor.handle_loop_event(Event::DragMotion(motion));
                }
            }
            event => reactor.borrow_mut().handle_loop_event(event),
        }
    }

    fn handle_loop_event(&mut self, event: Event) {
        Self::note_windowserver_activity(&event);
        // Check before fast paths (mouse, gestures, queries that commit a
        // presentation) and before queued invalidation reaches this thread.
        if self.should_quarantine_unstable_topology(&event) {
            self.observe_transient_lifecycle(&event);
            trace!(?event, "quarantined while native topology is unstable");
            return;
        }
        if !self.admit_input(&event) {
            return;
        }
        self.handle_admitted(event);
    }

    /// A pointer sample from the input thread: gated once, before the WindowServer hit test,
    /// and the window under it handled as admitted input. A refused sample is dropped (the next
    /// one re-derives).
    fn handle_hover_sample(&mut self, point: Option<CGPoint>) {
        self.release_if_missed();
        if !self.admit(InputClass::Hover, &point) {
            return;
        }
        let Some(point) = point else { return };
        // Resolve against WindowServer when processing the latest position, rather than
        // preserving an ID from an earlier input callback.
        let Some(window) = window_server::get_window_at_point(point) else {
            trace!(?point, "No window at mouse position");
            return;
        };
        let event = Event::MouseMoved(window);
        if self.should_quarantine_unstable_topology(&event) {
            trace!(?event, "quarantined while native topology is unstable");
            return;
        }
        self.handle_admitted(event);
    }

    /// Handles an event the gate admitted.
    fn handle_admitted(&mut self, event: Event) {
        let event = match event {
            Event::Gesture(event) => {
                self.gesture_event(event);
                return;
            }
            Event::BindingModeChanged { mode } => {
                if self.binding_mode != mode {
                    let previous_mode = std::mem::replace(&mut self.binding_mode, mode.clone());
                    if let Some(tx) = &self.menu_manager.menu_tx {
                        tx.send(menu_bar::Event::BindingModeChanged(mode.clone()));
                    }
                    let _ = self
                        .communication_manager
                        .event_broadcaster
                        .send(BroadcastEvent::BindingModeChanged { previous_mode, mode });
                }
                return;
            }
            Event::CameraFinished => {
                self.commit_presentations();
                return;
            }
            Event::Query(req) => {
                if matches!(
                    req,
                    query::QueryRequest::Workspaces { .. }
                        | query::QueryRequest::Windows { .. }
                        | query::QueryRequest::WindowInfo { .. }
                        | query::QueryRequest::LayoutState { .. }
                ) {
                    self.commit_presentations();
                }
                self.handle_query_request(req);
                return;
            }
            Event::MouseMoved(wsid) => {
                self.wake = modes::Wake::UserPresent;
                if let Some(window) = self.stores.state.windows.tracked_window_id(wsid)
                    && (self.main_window() == Some(window)
                        || crate::sys::app::is_own_window_focused(window))
                    && self.stores.layout.layout_engine.focused_window() == Some(window)
                {
                    if let Some(space) = self.assigned_space_for_window_id(window)
                        && self.is_space_active(space)
                        && self.space_state.screen_by_space(space).is_some()
                    {
                        self.space_state.command_space = Some(space);
                    }
                    self.mouse_inventory_hit = None;
                    // Refresh the command display without native queries or
                    // outcome processing when focus already matches the hit.
                    return;
                }
                Event::MouseMoved(wsid)
            }
            event => event,
        };
        #[cfg(any(test, debug_assertions))]
        let high_frequency = matches!(&event, Event::DragMotion(..));
        self.handle_event(event);
        #[cfg(any(test, debug_assertions))]
        if !high_frequency {
            self.stores.state.windows().debug_assert_invariants();
        }
    }

    /// The one gate for user input: whatever is not input passes; input passes when the pointer
    /// rule allows its class. A release the tap missed is noticed first, so input is not refused
    /// behind a press that has ended.
    fn admit_input(&mut self, event: &Event) -> bool {
        let Some(class) = InputClass::of_event(event) else {
            return true;
        };
        self.release_if_missed();
        self.admit(class, event)
    }

    pub(crate) fn handle_ipc_command(&mut self, command: Command) {
        self.handle_loop_event(Event::Command(command));
    }

    fn note_windowserver_activity(event: &Event) {
        let wsid = match event {
            Event::WindowFrameChanged(wid, ..) => Some(wid.idx.get()),
            Event::WindowCreated(wid, ..) => Some(wid.idx.get()),
            Event::WindowDestroyed(wid) | Event::WindowInvalidated(wid, _) => Some(wid.idx.get()),
            Event::WindowMinimized(wid) => Some(wid.idx.get()),
            Event::WindowDeminiaturized(wid) => Some(wid.idx.get()),
            Event::MouseMoved(..) => None,
            Event::WindowClosed(wsid) => Some(wsid.as_u32()),
            Event::WindowServerHidden(wsid) | Event::WindowServerUnhidden(wsid) => {
                Some(wsid.as_u32())
            }
            Event::WindowServerDestroyed(wsid, ..) => Some(wsid.as_u32()),
            Event::WindowServerAppeared(wsid, ..) => Some(wsid.as_u32()),
            _ => None,
        };
        if let Some(wsid) = wsid {
            window_server::note_windowserver_activity(wsid);
        }
    }

    fn log_event(&self, event: &Event) {
        match event {
            Event::DragMotion(..) => {}
            Event::WindowFrameChanged(..)
            | Event::WindowFrameWriteFailed(..)
            | Event::PointerPressed { .. }
            | Event::PointerReleased(_)
            | Event::MouseMoved(..) => {
                trace!(?event, "Event")
            }
            _ => debug!(?event, "Event"),
        }
    }

    fn should_update_notifications(event: &Event) -> bool {
        matches!(
            event,
            Event::WindowCreated(..)
                | Event::WindowDestroyed(..)
                | Event::WindowClosed(..)
                | Event::WindowInvalidated(..)
                | Event::WindowServerDestroyed(..)
                | Event::WindowServerAppeared(..)
                | Event::WindowsDiscovered { .. }
                | Event::ApplicationLaunched { .. }
                | Event::ApplicationTerminated(..)
                | Event::ApplicationThreadTerminated(..)
                | Event::SpaceStateChanged(..)
        )
    }

    fn should_quarantine_unstable_topology(&self, event: &Event) -> bool {
        let topology = self.topology();
        let class = Asked::new();
        let quarantines =
            rift_core::topology::quarantines(topology, || class.ask(|| event_class(event)));
        #[cfg(feature = "roc-core")]
        let quarantines = {
            use rift_core::topology::plain::Quarantine;
            let question = Quarantine {
                topology,
                class: class.fact(|class| class),
            };
            let roc = rift_core_roc::topology::quarantines(question);
            crate::roc_path::decided(
                &crate::roc_path::TOPOLOGY,
                "quarantines",
                Quarantine::FACTS,
                &question,
                quarantines,
                &quarantines,
                roc,
                Some,
            )
        };
        quarantines
    }

    /// Whether Rift's model of Spaces is authoritative (see [`Self::refreshes_blocked`]).
    fn topology(&self) -> modes::Topology {
        if self.refreshes_blocked() {
            modes::Topology::Unsettled
        } else {
            modes::Topology::Settled
        }
    }

    fn refreshes_blocked(&self) -> bool {
        !self.space_state.authoritative
            || self.topology_guard.invalidated_revision() > self.space_state.revision
    }

    /// A sample older than the accepted model, a topology invalidation, or a held newer
    /// sample can no longer be committed.
    fn space_revision_superseded(&self, revision: u64) -> bool {
        let held = self
            .pending_space_change_manager
            .pending_space_change
            .as_ref()
            .map_or(0, |pending| pending.revision);
        revision
            < self
                .space_state
                .revision
                .max(self.topology_guard.invalidated_revision())
                .max(held)
    }

    /// Remaps, resizes and refresh flags are deltas against the producer's own history, so a
    /// sample dropped before commit would orphan the workspaces keyed by its old Space ids.
    /// Geometry and membership are not carried: the next admitted sample owns them.
    fn carry_superseded_space_deltas(&mut self, stale: ForwardedSpaceState) {
        let slot = &mut self.pending_space_change_manager.pending_space_change;
        *slot = Some(match slot.take() {
            None => stale,
            Some(held) if held.revision < stale.revision => {
                topology_workflow::merge_space_deltas(held, stale)
            }
            Some(held) => topology_workflow::merge_space_deltas(stale, held),
        });
    }

    fn defer_window_inventory_refresh(&mut self) {
        self.window_inventory_manager
            .pending
            .extend(self.app_manager.apps.keys().copied());
    }

    fn flush_deferred_window_inventory_refresh(&mut self) {
        if self.refreshes_blocked() {
            return;
        }
        let pending: Vec<_> = self.window_inventory_manager.pending.iter().copied().collect();
        for pid in pending {
            if !self.window_inventory_manager.in_flight.contains_key(&pid) {
                self.request_window_inventory(pid);
            }
        }
    }

    fn handle_event(&mut self, event: Event) {
        // This signal only releases the lifecycle guard. Ordinary typing must
        // not commit camera presentations or trigger layout/focus side effects.
        if matches!(event, Event::KeyboardInput) {
            self.wake = modes::Wake::UserPresent;
            self.recording_manager.record.on_event(&event);
            return;
        }
        if matches!(event, Event::DragMotion(..)) {
            self.handle_event_inner(event);
        } else {
            self.handle_event_traced(event);
        }
        self.check_lifecycle_shadow();
    }

    /// The core's lifecycle runs in shadow of the store's admission: after every event the two
    /// must agree. A disagreement is a write that bypassed the store's setters. Tests fail on
    /// it; a running Rift logs it (`lifecycle-divergence:`, at debug) and goes on.
    fn check_lifecycle_shadow(&self) {
        #[cfg(test)]
        {
            let workspaces = self.stores.layout.layout_engine.workspaces();
            let divergences = self.stores.state.windows.lifecycle_divergences();
            assert!(divergences.is_empty(), "lifecycle-divergence: {divergences:?}");
            let divergences = self.stores.state.windows().ownership_divergences();
            assert!(divergences.is_empty(), "workspace-divergence: {divergences:?}");
            // A query never initialises a Space (`WorkspaceStore::list_workspaces`): every Space
            // a query can list, each active screen's, is initialised by the events that bring it.
            for screen in &self.space_state.screens {
                if let Some(space) = screen.space.filter(|space| self.is_space_active(*space)) {
                    assert!(
                        workspaces.reading(self.stores.state.windows()).initialized(space),
                        "workspace-unknown: active {space:?} is not initialised"
                    );
                }
            }
        }
        #[cfg(not(test))]
        if tracing::enabled!(tracing::Level::DEBUG) {
            for divergence in self.stores.state.windows.lifecycle_divergences() {
                debug!(
                    ?divergence,
                    "lifecycle-divergence: store and core disagree on admission"
                );
            }
            for divergence in self.stores.state.windows().ownership_divergences() {
                debug!(
                    ?divergence,
                    "workspace-divergence: store and core disagree on a window's ownership"
                );
            }
        }
    }

    #[instrument(name = "reactor::handle_event", skip(self), fields(event=?event))]
    fn handle_event_traced(&mut self, event: Event) { self.handle_event_inner(event) }

    fn handle_event_inner(&mut self, event: Event) {
        if let Event::WindowFrameChanged(wid, ..) = &event
            && self.stores.state.windows.is_gripped(*wid)
        {
            self.release_if_missed();
        }
        let transient_count = self.transient_focus.windows.len();
        self.observe_transient_lifecycle(&event);
        let may_make_ready = matches!(&event, Event::SpaceStateChanged(_));
        let previously_focused_window = self.main_window();
        match self.dispatch_workflow(event) {
            Ok(mut outcome) => {
                outcome.refresh_window_notifications |=
                    transient_count != self.transient_focus.windows.len();
                let focused_window = self.main_window();
                if focused_window != previously_focused_window
                    && let Some(focused_window) = focused_window
                {
                    outcome = outcome.with_focused_window_broadcast(focused_window);
                }
                self.apply_event_outcome(outcome);
                if may_make_ready
                    && self.startup_ready.is_some()
                    && let Some(space) = self.default_query_space()
                    && self.space_state.screen_by_space(space).is_some()
                {
                    self.expose_space_if_known(space);
                    if let Some(tx) = self.startup_ready.take() {
                        let _ = tx.send(());
                    }
                }
            }
            Err(error) => warn!(%error, "reactor workflow failed"),
        }
        self.retire_presentations();
        // Mission Control shows thumbnails, not the windows a preview would outline.
        let held = self
            .stores
            .state
            .windows
            .drag()
            .filter(|_| !self.is_native_mission_control_active());
        self.drag_manager.sync_preview(held);
    }

    fn dispatch_layout_command(
        &mut self,
        command: layout::LayoutCommand,
        command_space: Option<SpaceId>,
    ) -> anyhow::Result<EventOutcome> {
        let post_arrange_mouse_warp =
            self.config.settings.mouse_follows_focus.then(|| self.main_window()).flatten();
        let is_move_node = matches!(command, layout::LayoutCommand::MoveNode(_));
        let (visible_spaces, visible_space_frames) = self.visible_spaces_for_layout(false);
        let outcome = command_workflow::handle_command_layout(
            &mut self.stores.state,
            &mut self.stores.layout,
            &mut self.workspace_switch_manager,
            command_workflow::LayoutCommandPayload {
                command,
                command_space,
                visible_spaces,
                visible_space_frames,
                post_arrange_mouse_warp,
            },
        )?;
        if is_move_node {
            self.follow_focused_window_to_its_display(command_space);
        }
        Ok(outcome)
    }

    fn dispatch_workflow(&mut self, mut event: Event) -> anyhow::Result<EventOutcome> {
        // The one clock read an event's decisions share.
        let now = Instant::now();
        if let Event::AppActorExited(pid, handle) = &event {
            if !self.app_manager.apps.get(pid).is_some_and(|app| app.handle.same_actor(handle)) {
                return Ok(EventOutcome::no_change());
            }
            self.transient_focus.windows.retain(|_, t| t.pid != *pid);
            event = Event::ApplicationThreadTerminated(*pid);
        }
        let restated = |snapshot: &ForwardedSpaceState| {
            !snapshot.authoritative
                || self.space_revision_superseded(snapshot.revision)
                || (!snapshot.presentation_changed(&self.space_state) && !self.refreshes_blocked())
        };
        if let Some(cancelled) = cancels(&event, restated) {
            let windows = match cancelled {
                Cancelled::Window(wid) => vec![wid],
                Cancelled::Closed(wsid) => {
                    self.stores.state.windows.tracked_window_id(wsid).into_iter().collect()
                }
                Cancelled::App(pid) => self.stores.state.windows.window_ids_for_pid(pid).collect(),
                Cancelled::All => {
                    self.stores.state.windows.iter_windows().map(|(wid, _)| wid).collect()
                }
            };
            self.cancel_window_presentations(windows);
        }
        if commits(&event) {
            self.commit_presentations();
        }
        self.log_event(&event);
        self.recording_manager.record.on_event(&event);

        // Wake/unlock produces synthetic activation notifications as loginwindow
        // yields focus back to the pre-sleep application. Only real input makes
        // a subsequent activation a trustworthy request to follow an app to a
        // different virtual workspace.
        if matches!(
            event,
            Event::PointerReleased(_) | Event::MouseMoved(_) | Event::Command(_)
        ) {
            self.wake = modes::Wake::UserPresent;
        }

        match event {
            Event::TopologyInvalidated(revision) => {
                self.invalidate_native_topology(revision);
                return Ok(EventOutcome::default());
            }
            Event::SystemWoke => {
                self.wake = modes::Wake::AwaitingInput;
                debug!("reconcile: re-read everything, woke");
                self.reread.everything();
                return Ok(system_workflow::handle_system_woke()?);
            }
            Event::SessionDidBecomeActive => {
                self.wake = modes::Wake::AwaitingInput;
                return Ok(EventOutcome::default());
            }
            _ => {}
        }

        let should_update_notifications = Self::should_update_notifications(&event);
        let duplicate_global_activation = matches!(
            &event,
            Event::ApplicationGloballyActivated(pid)
                if self.main_window_tracker.is_globally_frontmost(*pid)
        );

        // Reject before updating focus or inventory state.
        if let Event::ApplicationLaunched { pid, handle, .. } = &event
            && self.app_manager.reject_duplicate(*pid, handle)
        {
            return Ok(EventOutcome::no_change());
        }

        let previous_native_focus = self.main_window_tracker.window_server_focus();
        let raised_window = self.main_window_tracker.handle_event(&event);
        match event {
            Event::ApplicationLaunched {
                pid,
                info,
                handle,
                visible_windows,
                window_server_info,
                is_frontmost,
                main_window,
            } => {
                let _ = (is_frontmost, main_window);
                self.forget_window_inventory(pid);
                let mut outcome = application_workflow::handle_application_launched(
                    &mut self.app_manager,
                    application_workflow::ApplicationLaunchedPayload {
                        pid,
                        info,
                        handle,
                        visible_windows,
                        window_server_info,
                    },
                )?;
                if self.spaces_tx.is_some()
                    && let Some(app) = self.app_manager.apps.get_mut(&pid)
                {
                    app.handle.set_topology_authority(
                        &self.topology_guard,
                        self.space_state
                            .revision
                            .saturating_sub(u64::from(!self.space_state.authoritative)),
                    );
                }
                if self.main_window_tracker.is_globally_frontmost(pid) {
                    outcome.app_requests.push((pid, Request::ApplicationGloballyActivated(pid)));
                }
                debug!(pid, "reconcile: re-read the launched app");
                self.reread.app(pid);
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::ApplicationTerminated(pid) => {
                debug!(pid, "reconcile: re-read everything but the quitting app");
                self.reread.everything_but(pid);
                return application_workflow::handle_application_terminated(pid);
            }
            Event::ApplicationThreadTerminated(pid) => {
                self.forget_window_inventory(pid);
                self.clear_menu_state_for_pid(pid);
                // Every window of the app retires at the edge (#702's retire_app_windows).
                self.retire_app_windows(pid);
                return application_workflow::handle_application_thread_terminated(
                    &mut self.app_manager,
                    pid,
                );
            }
            Event::ApplicationActivated(pid, quiet) => {
                self.clear_menu_state_for_non_owner(pid);
                let mut outcome = application_workflow::handle_application_activated(
                    application_workflow::ApplicationActivatedPayload { pid, quiet },
                )?;
                if quiet == Quiet::No && self.main_window_tracker.is_globally_frontmost(pid) {
                    // Prefer the app thread's resolved main window; pending
                    // AX admission can leave the previous main window cached.
                    // Some apps leave AXMainWindow unset, so a sole admitted
                    // window is the only target Rift can follow.
                    let activation_window =
                        if self.stores.state.windows.has_pending_window_for_pid(pid) {
                            None
                        } else {
                            self.main_window_tracker
                                .app_main_window(pid)
                                .or_else(|| self.sole_admitted_window(pid))
                        };
                    if let Some(window) = activation_window {
                        outcome.absorb(self.auto_switch_to_window_workspace(window));
                    }
                    outcome.focused_window = activation_window;
                } else {
                    outcome.focused_window = raised_window;
                }
                return Ok(outcome);
            }
            Event::ApplicationDeactivated(pid) => {
                self.clear_menu_state_for_pid(pid);
            }
            Event::ApplicationGloballyDeactivated(pid) => {
                self.clear_menu_state_for_pid(pid);
            }
            Event::ApplicationGloballyActivated(pid) => {
                if duplicate_global_activation {
                    trace!(pid, "Ignoring duplicate global application activation");
                    return Ok(EventOutcome::focus_changed(None, should_update_notifications));
                }
                self.clear_menu_state_for_non_owner(pid);
                if !self.is_login_window_pid(pid) {
                    if let Some(app) = self.app_manager.apps.get(&pid) {
                        let _ = app.handle.send(Request::ApplicationGloballyActivated(pid));
                    }
                    // Recover missing/stale inventory, but leave apps with only
                    // intentionally excluded windows alone.
                    if self.app_needs_window_inventory(pid) {
                        self.request_window_inventory(pid);
                    }
                }
                // The app thread will resolve the current AX main window and
                // emit ApplicationActivated. Do not replay cached focus here.
                return Ok(EventOutcome::focus_changed(None, should_update_notifications));
            }
            Event::WindowServerFocusChanged(window, reported_space) => {
                if self.window_needs_inventory(window) {
                    // Recover stale admission before the cached-layout-focus
                    // fast path as well, without rescanning excluded windows.
                    self.request_window_inventory(window.pid);
                }
                if self.stores.state.windows.contains_window(window)
                    && self.is_space_active(reported_space)
                    && self.space_state.screen_by_space(reported_space).is_some()
                {
                    self.space_state.command_space = Some(reported_space);
                    // Same-app focus changes have no activation edge. Cross-app
                    // changes still wait for the app thread's resolved activation.
                    if previous_native_focus
                        .is_some_and(|previous| previous.pid == window.pid && previous != window)
                    {
                        let outcome = self.auto_switch_to_window_workspace(window);
                        if !outcome.layout_responses.is_empty() {
                            return Ok(outcome);
                        }
                    }
                }
                if self.stores.layout.layout_engine.focused_window() == Some(window) {
                    LayoutManager::refresh_stack_tabs(self, reported_space);
                    if let Some(input_tx) = &self.communication_manager.input_tx {
                        _ = input_tx.send(crate::actor::input::Request::EnforceHidden);
                    }
                    return Ok(EventOutcome::default());
                }
                if !self.stores.state.windows.contains_window(window) {
                    return Ok(EventOutcome::default());
                }
                return Ok(if self.is_space_active(reported_space) {
                    EventOutcome::default()
                        .with_layout_event(LayoutEvent::WindowFocused(reported_space, window))
                } else {
                    EventOutcome::default()
                });
            }
            Event::RegisterSenders { wm, spaces, topology_guard } => {
                self.spaces_tx = Some(spaces);
                self.topology_guard = topology_guard;
                for app in self.app_manager.apps.values_mut() {
                    app.handle.set_topology_authority(
                        &self.topology_guard,
                        self.space_state
                            .revision
                            .saturating_sub(u64::from(!self.space_state.authoritative)),
                    );
                }
                return Ok(system_workflow::handle_register_wm_sender(
                    &mut self.communication_manager,
                    wm,
                )?);
            }
            Event::WindowInventoryRefreshRequested(pid) => {
                self.request_window_inventory(pid);
                return Ok(EventOutcome::default());
            }
            Event::RaiseTargetsMissing { windows, sequence_id } => {
                let Some(first) = windows.first() else {
                    return Ok(EventOutcome::default());
                };
                self.window_inventory_manager.refocus_after_refresh.insert(first.pid, *first);
                self.request_window_inventory(first.pid);
                let mut outcome = EventOutcome::default();
                for window_id in windows {
                    outcome
                        .raise_requests
                        .push(raise_manager::Event::RaiseCompleted { window_id, sequence_id });
                }
                return Ok(outcome);
            }
            Event::WindowsDiscovered {
                pid,
                token,
                successful,
                new,
                known_visible,
                as_of,
            } => {
                if !self.finish_window_inventory(pid, token, successful) {
                    debug!(pid, ?token, successful, "Discarding stale AX window inventory");
                    return Ok(EventOutcome::default());
                }
                // A window under the user's hand that the refresh found somewhere new: that is
                // a frame observation like any other, and it comes before anything below
                // decides where the window belongs.
                let moved = new.iter().find_map(|(wid, info)| {
                    let known = self.stores.state.windows.window(*wid)?;
                    (self.stores.state.windows.is_gripped(*wid)
                        && !known.frame_monotonic().same_as(info.frame))
                    .then_some((*wid, info.frame))
                });
                if let Some((wid, frame)) = moved {
                    let outcome = self.observe_frame(wid, frame, None)?;
                    self.apply_event_outcome(outcome);
                }
                let refocus = self
                    .window_inventory_manager
                    .refocus_after_refresh
                    .remove(&pid)
                    .is_some_and(|target| new.iter().any(|(wid, _)| *wid == target));
                let mut outcome = application_workflow::handle_windows_discovered(
                    application_workflow::WindowsDiscoveredPayload {
                        pid,
                        new,
                        known_visible,
                        as_of,
                    },
                )?;
                if refocus {
                    outcome = outcome.with_arrange_passes(1);
                }
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::WindowCreated(wid, mut window, ws_info) => {
                self.replace_native_tab(wid, &mut window);
                let mut outcome = window_workflow::handle_window_created(
                    &mut self.stores.state,
                    &mut self.stores.layout,
                    window_workflow::WindowCreatedPayload {
                        window_id: wid,
                        window,
                        window_server_info: ws_info,
                    },
                )?;
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::WindowDestroyed(wid) => {
                // macOS can replace AXUIElements during lifecycle/display churn while the
                // native window remains alive. Recovery already schedules a stable refresh,
                // so preserve topology until then. Outside churn, retain the original AX
                // destruction behavior and remove the window immediately.
                if self.refreshes_blocked() {
                    return Ok(EventOutcome::default());
                }

                if self.retain_native_tab_slot_on_departure(wid) {
                    return Ok(EventOutcome::default());
                }

                let mut outcome = window_workflow::handle_window_destroyed(
                    &mut self.stores.state,
                    window_workflow::WindowDestroyedPayload { window: wid },
                );
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::WindowClosed(wsid) => {
                let Some(wid) = self.stores.state.windows.tracked_window_id(wsid) else {
                    self.stores.state.windows.mark_window_hidden(wsid);
                    return Ok(EventOutcome::default());
                };
                if self.retain_native_tab_slot_on_departure(wid) {
                    return Ok(EventOutcome::default());
                }
                // This is a native window close, unlike AX identity destruction.
                self.stores.state.windows.restore_window_from_native_fullscreen(wid);
                let mut outcome = window_workflow::handle_window_destroyed(
                    &mut self.stores.state,
                    window_workflow::WindowDestroyedPayload { window: wid },
                );
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::WindowServerHidden(wsid) | Event::WindowServerUnhidden(wsid) => {
                let visible = matches!(event, Event::WindowServerUnhidden(_));
                // WindowServer hidden/unhidden means ordered out/in, not AX
                // minimization or application hiding. Keep lifecycle suspension
                // independent of this native visibility evidence.
                if let Some(pid) =
                    self.stores.state.windows.observe_native_visibility(wsid, visible)
                {
                    self.request_window_inventory(pid);
                }
                return Ok(EventOutcome::default());
            }
            Event::WindowInvalidated(wid, source) => {
                // AX elements are routinely invalidated while the display/session is
                // transitioning, and the notification establishing that transition can
                // arrive later. Keep the logical window, workspace assignment, and layout
                // node until WindowServer destruction or an authoritative inventory proves
                // that the native window is gone. Suspend participation while the AX
                // identity is invalid; a positive AX return can restore the retained slot.
                trace!(
                    ?wid,
                    ?source,
                    "Preserving logical window after AX element invalidation"
                );
                let mut outcome = EventOutcome::focus_changed(None, should_update_notifications);
                outcome.absorb(self.invalidate_window_identity(wid));
                return Ok(outcome);
            }
            Event::WindowServerDestroyed(wsid, sid, kind) => {
                let resolved = matches!(kind, SpaceEventKind::User)
                    .then(|| self.resolve_native_space(wsid, None))
                    .flatten();
                self.transient_focus.depart(wsid, sid, resolved);
                if matches!(kind, SpaceEventKind::User)
                    && let Some(space) = resolved.filter(|space| *space != sid)
                    && self.defer_native_space_move(wsid, space)
                {
                    return Ok(EventOutcome::no_change());
                }
                let tracked_window = self.stores.state.windows.tracked_window_id(wsid);
                if matches!(kind, SpaceEventKind::User)
                    && tracked_window
                        .is_some_and(|wid| self.retain_native_tab_slot_on_departure(wid))
                {
                    return Ok(EventOutcome::default());
                }
                let ordered_in = matches!(kind, SpaceEventKind::User)
                    .then(|| window_server::window_ordered_in(wsid))
                    .flatten();
                let observations = topology_workflow::WindowServerDestroyedObservations {
                    resolved_space: resolved,
                    active_spaces: self.active_spaces.clone(),
                    ordered_in,
                    suitable: (ordered_in == Some(false))
                        .then(|| window_server::app_window_suitability(wsid))
                        .flatten(),
                };
                return topology_workflow::handle_window_server_destroyed(
                    &mut self.stores.state,
                    topology_workflow::WindowServerLifecyclePayload {
                        window_server_id: wsid,
                        space: sid,
                        kind,
                    },
                    observations,
                );
            }
            Event::WindowServerAppeared(wsid, sid, kind) => {
                let resolved = self.resolve_native_space(wsid, Some(sid));
                let queried = window_server::get_window_with_transient(wsid);
                if let Some((info, native)) = queried {
                    let space = resolved.unwrap_or(sid);
                    let windows = &self.stores.state.windows;
                    self.transient_focus.native(info.id, info.pid, space, native);
                    if !native
                        && let Some(wid) =
                            windows.tracked_window_id(wsid).filter(|wid| wid.pid == info.pid)
                        && let Some(window) = windows.window(wid)
                    {
                        self.transient_focus.ax(wsid, info.pid, &window.info, space);
                    }
                    self.transient_focus.visibility(wsid, true);
                }
                if let Some(wid) = self.stores.state.windows.tracked_window_id(wsid) {
                    self.sync_native_admission(wid);
                }
                if matches!(kind, SpaceEventKind::User)
                    && let Some(space) = resolved
                    && self.defer_native_space_move(wsid, space)
                {
                    return Ok(EventOutcome::no_change());
                }
                let tracked_window = self.stores.state.windows.tracked_window_id(wsid);
                let last_known_user_space = tracked_window
                    .and_then(|window| self.best_space_for_window_id(window))
                    .or_else(|| self.space_state.iter_known_spaces().next());
                let window_server_info = queried.map(|(info, _)| info);
                let owner_pid = window_server_info.as_ref().map(|info| info.pid);
                let app_known =
                    owner_pid.is_some_and(|pid| self.app_manager.apps.contains_key(&pid));
                let running_app_info = owner_pid.filter(|_| !app_known).and_then(|pid| {
                    objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(
                        pid,
                    )
                    .map(|app| AppInfo::from(&*app))
                });
                let observations = topology_workflow::WindowServerAppearedObservations {
                    resolved_space: resolved,
                    active_spaces: self.active_spaces.clone(),
                    mission_control_active: self.is_native_mission_control_active(),
                    last_known_user_space,
                    window_server_info,
                    app_known,
                    running_app_info,
                };
                return topology_workflow::handle_window_server_appeared(
                    &mut self.stores.state,
                    topology_workflow::WindowServerLifecyclePayload {
                        window_server_id: wsid,
                        space: sid,
                        kind,
                    },
                    observations,
                );
            }
            Event::WindowMinimized(wid) | Event::WindowDeminiaturized(wid) => {
                let was_unavailable = self.stores.state.windows.is_temporarily_unavailable(wid);
                let mut outcome = window_workflow::handle_window_visibility_changed(
                    &mut self.stores.state,
                    wid,
                    matches!(event, Event::WindowDeminiaturized(_)),
                )?;
                if was_unavailable != self.stores.state.windows.is_temporarily_unavailable(wid) {
                    outcome.wm_events.push(WmEvent::OverviewChanged);
                }
                return Ok(outcome);
            }
            Event::WindowFrameChanged(wid, new_frame, last_seen, requested) => {
                // A read Rift asked for is stamped with the newest request the app had applied;
                // a notification is not. What it means, the core decides.
                let as_of = last_seen.filter(|_| requested.0);
                let mut outcome = self.observe_frame(wid, new_frame, as_of)?;
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::WindowFrameWriteFailed(wid, failed) => {
                // The write never reached the app: the core counts the failure, and the next
                // arrange writes the frame again (given up after three in a row). A desire
                // waiting behind it goes out now.
                let request = self.stores.state.tx.next_id();
                if let Some(write) = self.stores.state.write_failed(request, wid, failed) {
                    self.send_arranged(write);
                }
                return Ok(EventOutcome::no_change());
            }
            Event::WindowTitleChanged(wid, new_title) => {
                if self.config.settings.ui.stack_line.enabled
                    && let Some(tx) = &self.communication_manager.stack_line_tx
                {
                    tx.send(stack_line::Event::TitleChanged(wid, new_title.clone()));
                }
                let mut outcome = window_workflow::handle_window_title_changed(
                    &mut self.stores.state,
                    window_workflow::WindowTitleChangedPayload { window: wid, title: new_title },
                )?;
                outcome.focused_window = raised_window;
                return Ok(outcome);
            }
            Event::SpaceStateChanged(space_state) => {
                if !space_state.authoritative {
                    return Ok(EventOutcome::default());
                }
                if self.space_revision_superseded(space_state.revision) {
                    // Once settled, an older sample is a duplicate whose deltas were consumed.
                    if self.refreshes_blocked() {
                        self.carry_superseded_space_deltas(space_state);
                    }
                    return Ok(EventOutcome::default());
                }
                let recovering = self.refreshes_blocked();
                let changed = space_state.revision != self.space_state.revision;
                if recovering {
                    self.abandon_window_inventories_from_instability();
                } else if changed {
                    self.window_inventory_manager
                        .pending
                        .extend(self.window_inventory_manager.in_flight.keys().copied());
                }
                let mut outcome = self.handle_authoritative_space_snapshot(space_state)?;
                if recovering {
                    self.flush_deferred_window_inventory_refresh();
                    debug!("reconcile: re-read everything, topology recovered");
                    self.reread.everything();
                    outcome.refresh_window_inventories = false;
                }
                return Ok(outcome);
            }
            Event::ActiveDisplayChanged { menu_bar_space, command_space } => {
                self.space_state.menu_bar_space = menu_bar_space;
                self.space_state.command_space = command_space;
                return Ok(EventOutcome::default());
            }
            Event::AnimationEnded(request) => {
                self.stores.state.animation_ended(request);
                return Ok(EventOutcome::no_change());
            }
            Event::DragMotion(motion) => {
                let Some((window, session)) = self.stores.state.windows.drag() else {
                    return Ok(EventOutcome::no_change());
                };
                // The display under the pointer is where the drag drops, a native drag's as a
                // modifier drag's: macOS moves a dragged window to the pointer's display too,
                // while most of its frame is still on the old one.
                let space =
                    self.space_state.screen_for_point(motion.point).and_then(|screen| screen.space);
                let entered = session.entering(space).map(|scene_space| {
                    (
                        space,
                        scene_space.map(|s| self.drag_scene(window, s)).unwrap_or_default(),
                    )
                });
                let Some(session) = self.stores.state.windows.drag_on_mut(window) else {
                    return Ok(EventOutcome::no_change());
                };
                let mut intent_changed = false;
                if let Some((space, scene)) = entered {
                    session.enter_display(space, scene);
                    intent_changed = true;
                }
                let settings = &self.config.settings.drag_drop;
                intent_changed |= session.motion(window, settings, motion);
                if intent_changed {
                    session.resolve_preview(
                        window,
                        settings,
                        drop_previews(
                            window,
                            &self.space_state,
                            &self.stores.layout,
                            &self.stores.state.workspaces,
                            &self.config,
                        ),
                    );
                }
                // The session is in hand, so this is the dragged window's own frame: the one
                // write a dragged window gets.
                let Some(frame) = session.interactive_frame() else {
                    return Ok(EventOutcome::no_change());
                };
                let request = self.stores.state.tx.next_id();
                let write = self.stores.state.follow(request, window, frame);
                self.send_interactive(write);
                return Ok(EventOutcome::no_change());
            }
            Event::DragCancel => {
                return Ok(interaction_workflow::handle_cancel(
                    &mut self.stores.state,
                    &mut self.stores.layout,
                ));
            }
            Event::ModifierMouseDown { button, point, action } => {
                // A modifier press is a press: the window under it is pressed, and only that
                // press can become the drag.
                self.pointer_pressed(point, button);
                let source = self.stores.state.windows.gripped().and_then(|window| {
                    let state = self.stores.state.windows.window(window)?;
                    Some((window, state.frame_monotonic(), state.info.sys_id))
                });
                let Some((window, frame, server_id)) = source else {
                    return Ok(EventOutcome::no_change());
                };
                self.stores
                    .layout
                    .layout_engine
                    .forget_native_layout_for_window(self.stores.state.windows(), window);
                let space = self.best_space_for_window(&frame, server_id);
                let tiled = !self.stores.layout.layout_engine.is_window_floating(window);
                let scene = if tiled && action == crate::common::config::MouseAction::Move {
                    space.map(|space| self.drag_scene(window, space)).unwrap_or_default()
                } else {
                    Default::default()
                };
                match Session::modifier(
                    DragSource {
                        origin_frame: frame,
                        last_frame: frame,
                        origin_space: space,
                        current_space: space,
                        tiled,
                    },
                    point,
                    action,
                    scene,
                ) {
                    Some(session) => {
                        debug!(?window, "drag-evidence: drag started (modifier press)");
                        self.stores.state.begin_drag(window, session);
                    }
                    None => _ = self.stores.state.let_go(),
                }
                return Ok(EventOutcome::no_change());
            }
            Event::PointerPressed { point } => {
                self.pointer_pressed(point, MouseButton::Left);
                return Ok(EventOutcome::no_change());
            }
            Event::OverviewSelectWorkspace {
                display,
                workspace,
                window,
                transition,
            } => {
                let Some(space) = self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .workspace_space(workspace)
                else {
                    return Ok(EventOutcome::no_change());
                };
                if !self.is_space_active(space) {
                    return Ok(EventOutcome::no_change());
                }
                let changed = self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .active_workspace(space)
                    != Some(workspace);
                if let Some(stamp) = transition {
                    self.overview_focus =
                        window.map(|window| Expecting::since((space, window), stamp));
                }
                let overview_focusing =
                    self.overview_focus.as_ref().and_then(|focus| focus.live(now)).is_some();
                if transition.is_some() || overview_focusing {
                    self.stop_camera(space);
                }
                self.store_current_floating_positions(space);
                let mut response = self.stores.layout.layout_engine.activate_workspace(
                    &mut self.stores.state.windows_mut(),
                    space,
                    workspace,
                    window,
                );
                if window.is_some() {
                    self.stores.layout.layout_engine.commit_workspace_focus(
                        &mut self.stores.state.windows_mut(),
                        space,
                        response.focus_window,
                    );
                }
                response.changed = changed || window.is_some();
                let mut outcome = if changed {
                    self.workspace_switch_manager
                        .start_workspace_switch(WorkspaceSwitchOrigin::Manual);
                    EventOutcome::layout_changed().with_arrange_space_scope(Some(space))
                } else if window.is_some() {
                    EventOutcome::layout_changed().with_arrange_space_scope(Some(space))
                } else {
                    EventOutcome::focus_changed(None, false)
                };
                outcome.overview_activation = transition.map(|stamp| (workspace, window, stamp));
                outcome.arrange.instant = transition.is_some() || overview_focusing;
                // The cursor is already on the overview's display; follow only a
                // workspace that lives on another one.
                if self
                    .space_state
                    .screen_by_space(space)
                    .is_some_and(|screen| screen.display_uuid != display)
                {
                    outcome.display_switch_warp = Some(space);
                }
                // Covered activation follows the same native focus path as an
                // explicit pick. apply_event_outcome arranges the scrolling
                // viewport and stack first, then dispatches this raise request.
                if let Some(window) = window.filter(|&window| response.focus_window == Some(window))
                {
                    // Explicit overview picks use the same focus path as the CLI.
                    // Workspace fallback focus can reject a parked window using
                    // stale native visibility and silently refocus its neighbour.
                    outcome.absorb(command_workflow::handle_command_reactor_focus_window(
                        &self.stores.state,
                        &self.app_manager,
                        command_workflow::FocusWindowPayload {
                            window_id: window,
                            window_server_id: self.stores.state.windows.server_id(window),
                            resolved_space: Some(space),
                            space_is_active: true,
                        },
                    )?);
                    return Ok(outcome);
                }
                return Ok(outcome.with_layout_response(response, Some(space)));
            }
            Event::OverviewDrop { intent, reply } => {
                let source = self.stores.state.windows().workspace_for_window(intent.window);
                let destination = self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .workspace_space(intent.workspace);
                let valid = self.stores.state.windows.window(intent.window).is_some_and(|window| {
                    self.stores.state.windows().is_admitted(intent.window)
                        && window.info.is_standard
                        && !window.info.is_minimized
                }) && source.zip(destination).is_some_and(|(source, destination)| {
                    [
                        self.stores
                            .layout
                            .layout_engine
                            .workspaces()
                            .reading(self.stores.state.windows())
                            .workspace_space(source)
                            .expect("a listed workspace has a Space"),
                        destination,
                    ]
                    .into_iter()
                    .all(|space| {
                        self.space_state.screen_by_space(space).is_some()
                            && !self.is_fullscreen_space(space)
                    })
                });
                let changed = valid
                    && self
                        .stores
                        .layout
                        .layout_engine
                        .relocate_window_with_drop(&mut self.stores.state.windows_mut(), &intent);
                let _ = reply.send(changed);
                if !changed {
                    return Ok(EventOutcome::no_change());
                }
                let source_space = self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .workspace_space(source.unwrap())
                    .expect("a listed workspace has a Space");
                let destination = destination.unwrap();
                let mut outcome = EventOutcome::layout_changed();
                outcome = outcome.with_arrange_space_scope(Some(destination));
                if source_space != destination {
                    outcome.arrange.secondary_space_scope = Some(source_space);
                }
                if source_space != destination {
                    let frame = intent.frame.unwrap_or_else(|| {
                        let destination = self
                            .space_state
                            .screens
                            .iter()
                            .find(|s| s.space == Some(destination))
                            .unwrap()
                            .frame;
                        let source = self
                            .space_state
                            .screens
                            .iter()
                            .find(|s| s.space == Some(source_space))
                            .map(|s| s.frame)
                            .unwrap_or(destination);
                        let mut frame = self
                            .stores
                            .state
                            .windows
                            .window(intent.window)
                            .unwrap()
                            .frame_monotonic();
                        frame.origin.x += destination.origin.x - source.origin.x;
                        frame.origin.y += destination.origin.y - source.origin.y;
                        frame
                    });
                    outcome.absorb(command_workflow::request_window_transfer(
                        &mut self.stores.state,
                        &mut self.stores.layout,
                        intent.window,
                        Some(frame),
                        true,
                    ));
                }
                return Ok(outcome);
            }
            Event::PointerReleased(button) => {
                debug!(?button, gripped = ?self.stores.state.windows.gripped(), "drag-evidence: release");
                return self.pointer_released(rift_core::Release::Button(button.into()));
            }
            Event::MenuOpened(pid) => {
                return Ok(system_workflow::handle_menu_opened(&mut self.menu_manager, pid)?);
            }
            Event::MenuClosed(pid) => {
                return Ok(system_workflow::handle_menu_closed(&mut self.menu_manager, pid)?);
            }
            Event::MouseMoved(wsid) => {
                let window = self.stores.state.windows.tracked_window_id(wsid);
                if window.is_some_and(|window| {
                    self.pending_mouse_focus.as_ref().and_then(|focus| focus.live(now))
                        == Some(&window)
                }) {
                    return Ok(EventOutcome::default());
                }
                if window.is_none() {
                    if self.mouse_inventory_hit == Some(wsid) {
                        return Ok(EventOutcome::default());
                    }
                    self.mouse_inventory_hit = Some(wsid);
                    trace!(?wsid, "Mouse hit window missing from inventory");
                    if let Some(info) = self
                        .stores
                        .state
                        .windows
                        .get_window_server_info(wsid)
                        .or_else(|| window_server::get_window(wsid))
                        && info.layer == 0
                        && !self.window_inventory_manager.in_flight.contains_key(&info.pid)
                    {
                        self.request_window_inventory(info.pid);
                    }
                    return Ok(EventOutcome::default());
                }
                self.mouse_inventory_hit = None;
                let active_space = window.and_then(|window| {
                    self.stores.state.windows.window(window).and_then(|state| {
                        self.best_space_for_window(&state.frame_monotonic(), state.info.sys_id)
                            .filter(|space| self.is_space_active(*space))
                            .or_else(|| {
                                state
                                    .info
                                    .sys_id
                                    .is_none()
                                    .then(|| self.workspace_command_space())
                                    .flatten()
                            })
                    })
                });
                let needs_layout_sync = window.is_some_and(|window| {
                    self.stores.layout.layout_engine.focused_window() != Some(window)
                });
                if self.mouse_raise_token.is_cancelled() {
                    self.mouse_raise_token = Default::default();
                }
                let outcome = window_workflow::handle_mouse_moved_over_window(
                    &self.app_manager,
                    window_workflow::MouseMovedPayload {
                        window,
                        should_sync: window.is_some_and(|window| {
                            self.should_raise_on_mouse_over(window, active_space)
                        }),
                        is_main: window.is_some_and(|window| {
                            self.main_window() == Some(window)
                                || crate::sys::app::is_own_window_focused(window)
                        }),
                        needs_layout_sync,
                        active_space,
                    },
                    &self.mouse_raise_token,
                )?;
                if !outcome.raise_requests.is_empty() {
                    self.pending_mouse_focus = window.map(|window| Expecting::since(window, now));
                }
                return Ok(outcome);
            }
            Event::MissionControlNativeEntered => {
                return topology_workflow::handle_mission_control_native_entered(
                    &mut self.mission_control_manager,
                    &mut self.stores.state,
                );
            }
            Event::MissionControlNativeExited => {
                return topology_workflow::handle_mission_control_native_exited(
                    &mut self.mission_control_manager,
                );
            }
            Event::RaiseCompleted { window_id, sequence_id } => {
                if self.pending_mouse_focus.as_ref().and_then(|focus| focus.live(now))
                    == Some(&window_id)
                {
                    self.pending_mouse_focus = None;
                }
                let mut outcome = system_workflow::handle_raise_completed(
                    system_workflow::RaiseCompletedPayload {
                        window: window_id,
                        sequence: sequence_id,
                    },
                )?;
                // A late completion still finishes the handoff: the echo is what ends it.
                if let Some((space, selected)) = self
                    .overview_focus
                    .map(|focus| match focus.settle(now) {
                        Echo::Ours(focus) | Echo::Late(focus) => focus,
                    })
                    .filter(|(_, selected)| *selected == window_id)
                {
                    self.overview_focus = None;
                    // The native key-focus query can still report the outgoing
                    // app at raise completion. Keep the explicit overview pick
                    // authoritative; the cover separately verifies native focus.
                    self.stop_camera(space);
                    outcome.absorb(
                        EventOutcome::layout_changed()
                            .with_layout_event(LayoutEvent::WindowFocused(space, selected))
                            .with_arrange_space_scope(Some(space)),
                    );
                    outcome.arrange.instant = true;
                }
                return Ok(outcome);
            }
            Event::RaiseTimeout { sequence_id } => {
                return Ok(system_workflow::handle_raise_timeout(sequence_id)?);
            }
            Event::ConfigUpdated(new_cfg) => {
                if new_cfg.virtual_workspaces.mode == crate::common::config::WorkspaceMode::Global
                    && !crate::sys::screen::displays_have_separate_spaces()
                {
                    warn!(
                        "Global workspaces require separate native Spaces for displays; retaining current configuration"
                    );
                    return Ok(EventOutcome::no_change());
                }
                // Namespace migration preserves ownership; only pins that became
                // effective (including on entering global mode) relocate.
                let pins = |engine: &LayoutEngine, windows: Windows<'_>| -> Vec<_> {
                    let pins = engine.workspaces().reading(windows).rule_displays();
                    pins.map(|(id, display)| (id, display.to_owned())).collect()
                };
                let before = pins(&self.stores.layout.layout_engine, self.stores.state.windows());
                let mut outcome = command_workflow::handle_config_updated(
                    &mut self.config,
                    &mut self.stores.layout,
                    &mut self.stores.state,
                    &mut self.drag_manager,
                    new_cfg,
                )?;
                let after = pins(&self.stores.layout.layout_engine, self.stores.state.windows());
                // A pin that appeared or went away on a visible workspace rebalances the rest
                // (#702).
                let visible_pin_changed = {
                    let workspaces = self.stores.layout.layout_engine.workspaces();
                    before.iter().chain(&after).any(|pin| {
                        before.contains(pin) != after.contains(pin)
                            && workspaces
                                .reading(self.stores.state.windows())
                                .workspace_space(pin.0)
                                .is_some_and(|space| self.active_spaces.contains(&space))
                    })
                };
                let activated: HashSet<_> = after
                    .into_iter()
                    .filter(|pin| !before.contains(pin))
                    .map(|(id, _)| id)
                    .collect();
                if !activated.is_empty() {
                    let workspaces = self.stores.layout.layout_engine.workspaces_mut();
                    for &id in &activated {
                        workspaces[id].rule_standing = RuleStanding::Followed;
                        // The pin, not an earlier explicit move, decides now.
                        workspaces[id].home = workspaces[id].home.automatic();
                    }
                    outcome.absorb(self.reconcile_workspace_placements(
                        &self.active_spaces.clone(),
                        &self.space_state.screens.clone(),
                        false,
                        Some(&activated),
                        &[],
                        &[],
                    ));
                }
                if visible_pin_changed && !self.refreshes_blocked() {
                    outcome.absorb(self.balance_display_workspaces(&[], &HashSet::default()));
                }
                return Ok(outcome);
            }
            Event::Command(Command::Metrics(cmd)) => {
                return command_workflow::handle_command_metrics(cmd);
            }
            Event::Command(Command::Reactor(ReactorCommand::OpenSettings)) => {
                if let Some(tx) = &self.menu_manager.menu_tx {
                    tx.send(menu_bar::Event::OpenSettings);
                }
            }
            Event::Command(Command::Reactor(ReactorCommand::Debug)) => {
                return command_workflow::handle_command_reactor_debug(
                    &self.stores.layout,
                    self.stores.state.windows(),
                    &self.space_state,
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::SaveAndExit)) => {
                let active_space = self.active_display_space();
                return command_workflow::handle_command_reactor_save_and_exit(
                    &self.stores.state,
                    &mut self.stores.layout,
                    active_space,
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::SaveLayout { path })) => {
                let active_space = self.active_display_space();
                return command_workflow::handle_command_reactor_save_layout(
                    &self.stores.state,
                    &mut self.stores.layout,
                    path,
                    active_space,
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::RestoreLayout {
                path,
                scope,
                source,
            })) => {
                let Some(active_space) = self.active_display_space() else {
                    return Ok(EventOutcome::no_change().with_stdout_line(
                        "Could not restore saved layout: no active macOS space is available".into(),
                    ));
                };
                let request = layout::RestoreRequest { scope, active_space, source };
                let mut outcome = EventOutcome::window_membership_changed(false, true);
                let visible: Vec<_> = self.iter_active_spaces().collect();
                let report = self.stores.layout.layout_engine.restore_layout(
                    path,
                    request,
                    &visible,
                    &mut self.stores.state.windows_mut(),
                    &self.config.settings.layout,
                );
                return Ok(match report {
                    Ok(report) => {
                        for &(window, from, to) in &report.moved {
                            // A restored floating frame is already on the display it returns to.
                            let floating =
                                self.stores.layout.layout_engine.is_window_floating(window);
                            let source = if floating { to } else { from };
                            if floating {
                                self.stores.state.windows.clear_floating_display_geometry(window);
                            }
                            let source = self.space_state.screen_by_space(source).map(|s| s.frame);
                            outcome.absorb(self.request_window_transfer(window, to, source));
                        }
                        outcome.with_stdout_line(report.summary())
                    }
                    Err(error) => {
                        tracing::error!(?scope, %error, "Could not restore saved layout");
                        outcome.with_stdout_line(format!("Could not restore saved layout: {error}"))
                    }
                });
            }
            Event::Command(Command::Reactor(ReactorCommand::Serialize)) => {
                let serialized = self.serialize_state();
                return command_workflow::handle_command_reactor_serialize(serialized);
            }
            Event::Command(Command::Reactor(ReactorCommand::SwitchSpace(direction))) => {
                return command_workflow::handle_switch_native_space(direction);
            }
            Event::Command(Command::Reactor(ReactorCommand::ToggleSpaceActivated)) => {
                let space = self.active_display_space();
                let display_uuid = space.and_then(|space| {
                    self.space_state
                        .screen_by_space(space)
                        .and_then(|screen| screen.display_uuid_owned())
                });
                let config = self.activation_cfg();
                return command_workflow::handle_command_reactor_toggle_space_activated(
                    &mut self.space_activation_policy,
                    command_workflow::ToggleSpacePayload { config, space, display_uuid },
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::BindingMode(mode))) => {
                if let Some(input_tx) = &self.communication_manager.input_tx {
                    input_tx.send(input::Request::SetBindingMode(mode));
                }
            }
            Event::Command(Command::Reactor(ReactorCommand::ShowMissionControlAll)) => {
                return command_workflow::handle_mission_control_command(
                    crate::actor::wm_controller::WmCmd::ShowMissionControlAll,
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::ShowMissionControlCurrent)) => {
                return command_workflow::handle_mission_control_command(
                    crate::actor::wm_controller::WmCmd::ShowMissionControlCurrent,
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::DismissMissionControl)) => {
                return command_workflow::handle_mission_control_command(
                    crate::actor::wm_controller::WmCmd::DismissMissionControl,
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::CloseWindow { window_server_id })) => {
                return command_workflow::handle_close_window(
                    window_server_id.map(WindowServerId::new),
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::FocusWindow {
                window_id,
                window_server_id,
            })) => {
                let window_id = WindowId::new(window_id.pid, window_id.idx);
                let window_server_id = window_server_id.map(WindowServerId::new);
                let resolved_space = self.best_space_for_window_id(window_id).or_else(|| {
                    self.stores.state.windows.window(window_id).and_then(|window| {
                        self.best_space_for_window(&window.frame_monotonic(), window.info.sys_id)
                    })
                });
                return command_workflow::handle_command_reactor_focus_window(
                    &self.stores.state,
                    &self.app_manager,
                    command_workflow::FocusWindowPayload {
                        window_id,
                        window_server_id,
                        resolved_space,
                        space_is_active: resolved_space
                            .is_some_and(|space| self.is_space_active(space)),
                    },
                );
            }
            Event::Command(Command::Reactor(ReactorCommand::MoveMouseToDisplay(selector))) => {
                let mut payload = self.display_focus_payload(&selector);
                payload.focus_window_center = None;
                return command_workflow::handle_move_mouse_to_display(&self.app_manager, payload);
            }
            Event::Command(Command::Reactor(ReactorCommand::FocusDisplay(selector))) => {
                let payload = self.display_focus_payload(&selector);
                // Honor explicit display selection before the native notification arrives, even
                // on activation failure. Later spaces-actor updates remain authoritative.
                let activate_display = payload
                    .screen
                    .as_ref()
                    .and_then(|screen| screen.space)
                    .filter(|_| payload.target_is_active);
                return command_workflow::handle_focus_display(&self.app_manager, payload)
                    .map(|outcome| EventOutcome { activate_display, ..outcome });
            }
            Event::Command(Command::Layout(command)) => {
                return self.dispatch_layout_command(command, self.command_context_space());
            }
            Event::Command(Command::Reactor(ReactorCommand::MoveWindowToDisplay {
                selector,
                window_id,
            })) => {
                // Which window the command means: the cursor is asked only without a main window.
                // With none of them, the command does nothing (as upstream).
                let which = match (window_id, self.main_window()) {
                    (Some(index), _) => WindowToMove::Index(index),
                    (None, Some(window)) => WindowToMove::Main(window),
                    (None, None) => match self.window_id_under_cursor() {
                        Some(window) => WindowToMove::UnderCursor(window),
                        None => {
                            warn!(?selector, "Move window to display ignored: no window to move");
                            return Ok(EventOutcome::no_change());
                        }
                    },
                };
                let (window, source_space, target_space) = match self
                    .resolve_window_display_move(&selector, which)
                {
                    Ok(resolved) => resolved,
                    Err(Refusal::Quiet) => return Ok(EventOutcome::no_change()),
                    Err(Refusal::Warn(reason)) => {
                        warn!(?selector, ?window_id, "Move window to display ignored: {reason}");
                        return Ok(EventOutcome::no_change());
                    }
                };
                // Retained scrolling frames belong to the source Space. Fence queued
                // presentation work before the transfer installs its destination frame.
                // An empty display gets a workspace to receive the window (#702).
                if self.ensure_window_move_destination(target_space).is_none() {
                    return Ok(EventOutcome::no_change());
                }
                self.cancel_window_presentations(vec![window]);
                return Ok(self.move_window_to_display(window, source_space, target_space));
            }
            Event::Command(Command::Reactor(ReactorCommand::MoveWorkspaceToDisplay {
                selector,
                wrap_around,
            })) => {
                let resolved = self
                    .workspace_command_space()
                    .ok_or(Refusal::Warn("source space unavailable"))
                    .and_then(|source| {
                        Ok((source, self.target_display(source, &selector, wrap_around)?))
                    });
                let (source_space, (target_screen, target_space)) = match resolved {
                    Ok(resolved) => resolved,
                    Err(Refusal::Quiet) => return Ok(EventOutcome::no_change()),
                    Err(Refusal::Warn(reason)) => {
                        warn!(?selector, "Move workspace to display ignored: {reason}");
                        return Ok(EventOutcome::no_change());
                    }
                };
                let rule_override = self.rule_override(source_space, &target_screen);
                if source_space == target_space {
                    if let Some((id, overridden)) = rule_override {
                        self.stores.layout.layout_engine.workspaces_mut()[id].rule_standing =
                            overridden;
                    }
                    let response = self.stores.layout.layout_engine.move_active_workspace_to_space(
                        &mut self.stores.state.windows_mut(),
                        source_space,
                        target_space,
                        target_screen.frame.size,
                    );
                    return Ok(EventOutcome::no_change().with_layout_response(response, None));
                }

                let windows = self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .windows_in_active_workspace(self.stores.state.windows(), source_space);
                if !windows.is_empty() {
                    self.store_current_floating_positions(source_space);
                }

                let moves = windows
                    .into_iter()
                    .filter_map(|window| {
                        let frame = self.stores.state.windows.window(window)?.frame_monotonic();
                        let source = self
                            .space_state
                            .screen_by_space(source_space)
                            .map(|screen| screen.frame);
                        let target_frame =
                            self.frame_on_display(window, frame, source, target_screen.frame);
                        Some(command_workflow::WorkspaceWindowMove { window, target_frame })
                    })
                    .collect::<Vec<_>>();
                let outcome = command_workflow::handle_command_reactor_move_workspace_to_display(
                    &mut self.stores.state,
                    &mut self.stores.layout,
                    &mut self.workspace_switch_manager,
                    command_workflow::MoveWorkspaceToDisplayPayload {
                        windows: moves,
                        source_space,
                        target_space,
                        target_screen: target_screen.frame,
                    },
                );
                if let Some((id, overridden)) = rule_override {
                    let on_target = self
                        .stores
                        .layout
                        .layout_engine
                        .workspaces()
                        .reading(self.stores.state.windows())
                        .workspace_space(id)
                        == Some(target_space);
                    if on_target {
                        let workspaces = self.stores.layout.layout_engine.workspaces_mut();
                        workspaces[id].rule_standing = overridden;
                    }
                }
                return outcome;
            }
            _ => (),
        }

        Ok(EventOutcome::focus_changed(
            raised_window,
            should_update_notifications,
        ))
    }

    /// Applies workflow follow-up requests in one stable order.
    ///
    /// Explicit transition frames are written before layout calculation so the
    /// resulting layout remains authoritative. Focus selection follows layout
    /// writes, then UI/platform presentation state is refreshed. Broadcast and
    /// discovery requests made directly by a workflow are consequently observed
    /// only after its model mutation is complete.
    fn apply_event_outcome(&mut self, mut outcome: EventOutcome) {
        if outcome.exit {
            std::process::exit(0);
        }
        if let Some(space) = outcome.activate_display {
            self.activate_display(space);
        }
        for write in std::mem::take(&mut outcome.released) {
            self.send_arranged(write);
        }
        // AX activation and inventory replies can arrive after overview preparation.
        // Until its focus completes, native layout work remains covered and instant.
        if let Some(&(space, _)) =
            self.overview_focus.as_ref().and_then(|focus| focus.live(Instant::now()))
        {
            if outcome.arrange.space_scope.is_none_or(|scope| scope == space) {
                outcome.arrange.instant = true;
            }
        }
        let overview_notified =
            outcome.wm_events.iter().any(|e| matches!(e, WmEvent::OverviewChanged));
        let overview_inventory_changed = outcome.refresh_window_notifications
            || outcome.broadcast_selection_changed
            || outcome.focused_window_broadcast.is_some()
            || outcome.layout_responses.iter().any(|(response, _)| response.changed)
            || !outcome.discoveries.is_empty()
            || !outcome.finalize_created_windows.is_empty();
        #[cfg(test)]
        self.event_outcome_phase_trace.push("model");
        if let Some(space) = outcome.display_switch_warp {
            self.workspace_switch_manager.owed_warp = Some(OwedWarp::Display(space));
        }
        if !outcome.window_server_updates.is_empty() {
            self.update_partial_window_server_info(outcome.window_server_updates);
        }
        if outcome.recompute_active_spaces {
            self.recompute_and_set_active_spaces_from_current_screens();
        }
        if outcome.recover_after_mission_control {
            // Apply any SpaceChanged that arrived while Mission Control was active.
            self.try_apply_pending_space_change();
            self.refresh_windows_after_mission_control();
        }
        if outcome.refresh_window_inventories {
            self.request_window_inventories();
        }
        // Discovery responses reconcile model state before layout. Requests
        // which schedule new discovery are deferred to the final phase below.
        for discovery in outcome.discoveries {
            self.on_windows_discovered_with_app_info(
                discovery.pid,
                discovery.new,
                discovery.known_visible,
                discovery.app_info,
                discovery.as_of,
            );
        }
        for window in outcome.reapply_app_rules {
            self.maybe_reapply_app_rules_for_window(window);
        }
        for window in outcome.finalize_created_windows {
            self.sync_native_admission(window);
            if self.stores.state.windows.native_fullscreen_record_for_window(window).is_some() {
                let restored = self.restore_native_fullscreen(None, window, None);
                self.apply_event_outcome(restored);
                continue;
            }
            // Restored windows retain their logical owner even when macOS restores
            // them on the current display or their last frame is parked offscreen.
            let assigned_space = self.assigned_space_for_window_id(window);
            let active_space = assigned_space.or_else(|| {
                self.stores.state.windows.window(window).and_then(|state| {
                    self.best_space_for_window(&state.frame_monotonic(), state.info.sys_id)
                        .filter(|space| self.is_space_active(*space))
                        .or_else(|| {
                            state
                                .info
                                .sys_id
                                .is_none()
                                .then(|| self.workspace_command_space())
                                .flatten()
                        })
                })
            });
            if let Some(space) = active_space {
                if let Some(state) = self.stores.state.windows.window(window)
                    && let Some(id) = state.info.sys_id
                {
                    self.transient_focus.ax(id, window.pid, &state.info, space);
                }

                if let Some(app_info) =
                    self.app_manager.apps.get(&window.pid).map(|app| app.info.clone())
                {
                    self.process_windows_for_app_rules(vec![window], app_info, false);
                }
                if self.stores.state.windows().is_admitted(window) {
                    let space = self.assigned_space_for_window_id(window).unwrap_or(space);
                    self.send_layout_event(LayoutEvent::WindowAdded(space, window));
                    if assigned_space.is_none() {
                        self.place_new_window_on_pointer_display(window, space);
                    }
                }
            }
        }

        for (wsid, space, window) in outcome.fullscreen_restorations {
            let nested = self.reconcile_native_presence(wsid, space, window);
            self.apply_event_outcome(nested);
        }
        for window in outcome.retirements {
            self.retire_window(window);
        }
        for (window, placement) in outcome.memberships {
            self.reconcile_window_membership(window, placement);
        }
        if outcome.reprocess_app_rules {
            let apps: Vec<_> = self
                .app_manager
                .apps
                .iter()
                .map(|(&pid, app)| (pid, app.info.clone()))
                .collect();
            for (pid, info) in apps {
                let windows: Vec<_> = self.stores.state.windows.window_ids_for_pid(pid).collect();
                self.process_windows_for_app_rules(windows, info, false);
            }
        }
        for reassignment in outcome.topology_reassignments {
            self.reassign_window_to_authoritative_space(
                reassignment.window,
                reassignment.space,
                reassignment.preserve_workspace_ordinal,
            );
        }

        #[cfg(test)]
        self.event_outcome_phase_trace.push("frame-writes");
        // Some transitions need to place a window on its destination display
        // before arranging that display. Keep these writes ahead of both layout
        // responses and the arrange pass so tiling always supplies the final frame.
        for placement in outcome.placements {
            self.place_window(placement.window, placement.frame);
        }

        #[cfg(test)]
        self.event_outcome_phase_trace.push("layout");
        for event in outcome.layout_events {
            self.send_layout_event(event);
        }
        for (response, workspace_switch_space) in outcome.layout_responses {
            self.handle_layout_response(response, workspace_switch_space);
        }
        let mut layout_changed = false;
        if outcome.arrange.passes > 0
            && (self.may(Initiative::Arrange) || outcome.arrange.window_was_destroyed)
        {
            // Reducers have finished mutating the model; arrange each affected space once.
            layout_changed = if outcome.arrange.instant || outcome.arrange.force_frames {
                LayoutManager::update_layout_instant(
                    self,
                    outcome.arrange.space_scope,
                    outcome.arrange.force_frames,
                )
                .unwrap_or_else(|error| {
                    warn!(?error, "Covered layout update failed");
                    false
                })
            } else {
                self.update_layout_or_warn(
                    &outcome.arrange.held_cameras,
                    matches!(
                        self.workspace_switch_manager.workspace_switch_state,
                        WorkspaceSwitchState::Active(_)
                    ),
                    outcome.arrange.space_scope,
                )
            };
            if let Some(space) = outcome.arrange.secondary_space_scope
                && outcome.arrange.space_scope.is_some_and(|primary| primary != space)
            {
                layout_changed |=
                    self.update_layout_or_warn(&outcome.arrange.held_cameras, false, Some(space));
            }
            // Publish the menu state once after all affected spaces have been arranged.
            self.maybe_send_menu_update();
        }
        if layout_changed && outcome.drop_haptic && !cfg!(test) {
            let _ = crate::sys::haptics::perform_haptic(
                crate::common::config::HapticPattern::LevelChange,
            );
        }
        if layout_changed
            && let Some(window) = outcome.post_arrange_mouse_warp
            && let Some(center) = self.window_center_on_known_screen(window)
        {
            self.warp_mouse(center);
        }

        #[cfg(test)]
        self.event_outcome_phase_trace.push("raising");
        if !self.mouse_raise_token.is_cancelled() && self.transient_blocks_mouse_focus() {
            self.mouse_raise_token.cancel();
            let _ = self
                .communication_manager
                .raise_manager_tx
                .try_send(raise_manager::Event::MouseRaisesCancelled);
        }
        for request in outcome.raise_requests {
            if let Err(error) = self.communication_manager.raise_manager_tx.try_send(request) {
                warn!(%error, "failed to send raise request");
            }
        }

        #[cfg(test)]
        self.event_outcome_phase_trace.push("focus");
        if let Some((space, window)) =
            focus_service::resolve(outcome.focused_window, |wid| self.best_space_for_window_id(wid))
        {
            self.send_layout_event(LayoutEvent::WindowFocused(space, window));
        }

        if let Some(direction) = outcome.switch_native_space {
            unsafe { window_server::switch_space(direction) };
        }

        for (pid, window) in outcome.make_key_windows {
            if let Err(error) = window_server::make_key_window(pid, window) {
                warn!(?error, "failed to make key window");
            }
        }
        for point in outcome.mouse_warps {
            self.warp_mouse(point);
        }

        for command in outcome.wm_commands {
            if let Some(wm) = self.communication_manager.wm_sender.as_ref() {
                wm.send(crate::actor::wm_controller::WmEvent::Command(
                    crate::actor::wm_controller::WmCommand::Wm(command),
                ));
            }
        }
        for event in outcome.wm_events {
            if let Some(wm) = self.communication_manager.wm_sender.as_ref() {
                wm.send(event);
            }
        }

        if let Some(request) = outcome.close_window {
            let (target, window_server_id) = match request {
                CloseWindowRequest::Window(wsid) => {
                    (self.stores.state.windows.tracked_window_id(wsid), Some(wsid))
                }
                CloseWindowRequest::Focused => (self.main_window(), None),
            };
            if let Some(window) = target {
                self.request_close_window(window.pid, window_server_id);
            } else {
                warn!(?window_server_id, "Close target not found");
            }
        }

        if let Some(config) = outcome.service_config_update {
            if let Some(tx) = &self.communication_manager.stack_line_tx
                && let Err(error) = tx.try_send(stack_line::Event::ConfigUpdated(config.clone()))
            {
                warn!(%error, "failed to update stack line config");
            }
            if let Some(tx) = &self.menu_manager.menu_tx
                && let Err(error) =
                    tx.try_send(menu_bar::Event::ConfigUpdated(Box::new(config.clone())))
            {
                warn!(%error, "failed to update menu bar config");
            }
            if let Some(wm) = &self.communication_manager.wm_sender {
                wm.send(crate::actor::wm_controller::WmEvent::ConfigUpdated(config));
            }
        }
        for line in outcome.stdout_lines {
            println!("{line}");
        }
        if let Some((workspace, window, stamp)) = outcome.overview_activation {
            let frames = self
                .stores
                .state
                .windows()
                .workspace_windows(workspace)
                .into_iter()
                .filter_map(|id| {
                    let state = self.stores.state.windows.window(id)?;
                    (self.stores.state.windows.is_admitted_state(id)
                        && !state.info.is_minimized
                        && state.info.is_standard)
                        .then_some((id, state.frame_monotonic()))
                })
                .collect();
            if let Some(wm) = &self.communication_manager.wm_sender {
                wm.send(WmEvent::OverviewActivationTarget(OverviewTarget {
                    workspace,
                    window,
                    stamp,
                    frames,
                }));
            }
        }
        if !overview_notified
            && (overview_inventory_changed || layout_changed)
            && self.config.settings.ui.mission_control.enabled
            && let Some(wm) = &self.communication_manager.wm_sender
        {
            wm.send(crate::actor::wm_controller::WmEvent::OverviewChanged);
        }
        self.workspace_switch_manager.mark_workspace_switch_inactive();
        if self.workspace_switch_manager.active_workspace_switch.is_some() && !layout_changed {
            self.workspace_switch_manager.active_workspace_switch = None;
            trace!("Workspace switch stabilized with no further frame changes");
        }

        // Pay an owed warp, its target derived from the focus now.
        match self.workspace_switch_manager.owed_warp.take() {
            Some(OwedWarp::Display(space)) => {
                // Land at the same spot within the newly focused window that the cursor
                // held in the old one, or the display itself when the workspace is empty.
                let to = self
                    .stores
                    .layout
                    .layout_engine
                    .selected_window(self.stores.state.windows(), space)
                    .and_then(|wid| self.window_frame_on_known_screen(wid))
                    .or_else(|| self.space_state.screen_by_space(space).map(|screen| screen.frame));
                let from = self
                    .main_window()
                    .and_then(|wid| self.stores.state.windows.window(wid))
                    .map(|window| window.frame_monotonic());
                if let Some(to) = to
                    && let Some(input_tx) = &self.communication_manager.input_tx
                {
                    _ = input_tx.send(crate::actor::input::Request::WarpRelative { from, to });
                }
            }
            Some(OwedWarp::Focus) => {
                if let Some(center) = self
                    .stores
                    .layout
                    .layout_engine
                    .focused_window()
                    .and_then(|wid| self.window_center_on_known_screen(wid))
                {
                    self.warp_mouse(center);
                }
            }
            None => {}
        }

        #[cfg(test)]
        self.event_outcome_phase_trace.push("ui");
        if outcome.refresh_window_notifications {
            let mut ids: Vec<u32> = self
                .stores
                .state
                .windows
                .iter_tracked_window_server_ids()
                .chain(self.transient_focus.windows.keys().copied())
                .map(|wsid| wsid.as_u32())
                .collect();
            ids.sort_unstable();
            ids.dedup();

            if ids != self.notification_manager.last_sls_notification_ids {
                crate::sys::window_notify::update_window_notifications(&ids);

                self.notification_manager.last_sls_notification_ids = ids;
            }
        }
        if outcome.refresh_layout_mode {
            self.update_event_tap_layout_mode();
        }
        #[cfg(test)]
        self.event_outcome_phase_trace.push("broadcasts");
        if outcome.arrange.passes > 0 && layout_changed {
            self.broadcast_layout_state_changed(
                outcome.arrange.space_scope.or_else(|| self.workspace_command_space()),
                rift_protocol::EventKind::LayoutChanged,
            );
        }
        if outcome.broadcast_selection_changed {
            self.broadcast_layout_state_changed(
                outcome.arrange.space_scope.or_else(|| self.workspace_command_space()),
                rift_protocol::EventKind::SelectionChanged,
            );
        }
        for broadcast in outcome.window_title_broadcasts {
            self.broadcast_window_title_changed(
                broadcast.window,
                broadcast.previous_title,
                broadcast.new_title,
            );
        }
        if let Some(window) = outcome.focused_window_broadcast {
            self.broadcast_focused_window_changed(window);
        }
        // Requests which schedule fresh discovery are last so observers see
        // the fully reconciled model, layout, UI, and broadcasts.
        for (pid, request) in outcome.app_requests {
            if let Some(app) = self.app_manager.apps.get(&pid)
                && let Err(error) = app.handle.send(request)
            {
                warn!(pid, %error, "failed to send deferred application request");
            }
        }
        for pid in outcome.window_inventory_requests {
            self.request_window_inventory(pid);
        }
    }

    fn create_window_data(&self, window_id: WindowId) -> Option<RuntimeWindowData> {
        let window_state = self.stores.state.windows.window(window_id)?;
        let externally_managed = self.stores.state.windows().is_claimed(window_id);
        if (!self.stores.state.windows.is_admitted_state(window_id)
            || self.stores.state.windows.is_temporarily_unavailable(window_id))
            && !externally_managed
        {
            return None;
        }
        let app = self.app_manager.apps.get(&window_id.pid)?;

        let app_name = app.info.localized_name.clone();
        let bundle_id = app.info.bundle_id.clone();

        Some(RuntimeWindowData {
            layout_frame: None,
            id: window_id,
            is_floating: self.stores.layout.layout_engine.is_window_floating(window_id),
            externally_managed,
            is_focused: self.main_window() == Some(window_id),
            layout_position: None,
            app_name,
            info: WindowInfo {
                title: window_state.info.title.clone(),
                frame: window_state.frame_monotonic(),
                bundle_id,
                ..window_state.info.clone()
            },
        })
    }

    fn update_complete_window_server_info(&mut self, ws_info: Vec<WindowServerInfo>) {
        self.stores.state.windows.clear_visible_windows();
        self.update_partial_window_server_info(ws_info);
    }

    fn update_partial_window_server_info(&mut self, ws_info: Vec<WindowServerInfo>) {
        for info in ws_info {
            if let Some(wid) = self.stores.state.observe_native_window(info)
                && let Some(Transition::Suspended(..)) =
                    utils::refresh_heuristic(&mut self.stores.state, wid)
            {
                self.send_layout_event(utils::layout_departure(&self.stores.state, wid));
            }
        }
    }

    fn request_window_inventories(&mut self) {
        // AX discovery remains the source of truth for enumerating app windows.
        // Native-space membership/visibility is supplied separately by the spaces
        // actor; do not replace this with the global CG on-screen window list.
        if self.refreshes_blocked() {
            self.defer_window_inventory_refresh();
            return;
        }

        let pids: Vec<_> = self.app_manager.apps.keys().copied().collect();
        for pid in pids {
            if !self
                .window_inventory_manager
                .in_flight
                .get(&pid)
                .is_some_and(|token| token.topology_revision == self.space_state.revision)
            {
                self.request_window_inventory(pid);
            }
        }
    }

    /// Recover confirmed exits once, retaining the record while AX is unavailable.
    fn reconcile_native_fullscreen_exits(&mut self, query_membership: bool) -> EventOutcome {
        let exits: Vec<_> = self
            .stores
            .state
            .windows
            .iter_native_fullscreen_records()
            .filter(|record| {
                matches!(record.transition, NativeFullscreenTransition::ExitObserved(_))
            })
            .collect();
        let mut outcome = EventOutcome::no_change();
        for record in exits {
            // Destruction alone, or a listing while some fullscreen Space (perhaps
            // a replacement) exists, is corroborated by one live membership query.
            // Discovery already queried; it waits for the next accepted topology.
            if record.transition == NativeFullscreenTransition::ExitObserved(None)
                || !self.space_state.fullscreen_spaces.is_empty()
            {
                if !query_membership {
                    continue;
                }
                if let Some(wsid) = record.window_server_id {
                    let membership = self.native.window_spaces(wsid);
                    let known = |space: SpaceId| {
                        self.space_state
                            .display_space_ids
                            .values()
                            .any(|spaces| spaces.contains(&space))
                    };
                    match fullscreen_exit(
                        &membership,
                        record.fullscreen_space,
                        |space| self.is_fullscreen_space(space),
                        known,
                    ) {
                        // macOS can replace a fullscreen Space during display churn without
                        // the window ever returning to normal management.
                        FullscreenExit::Reentered(space) => {
                            self.stores.state.windows_mut().observe_native_fullscreen(
                                wsid,
                                space,
                                record.last_known_user_space,
                                None,
                            );
                            continue;
                        }
                        FullscreenExit::NotYet => continue,
                        FullscreenExit::Over { landed: Some(space) } => {
                            self.stores
                                .state
                                .windows
                                .note_fullscreen_exit(record.current_window_id, space);
                        }
                        FullscreenExit::Over { landed: None } => {}
                    }
                }
            }
            outcome.absorb(self.restore_native_fullscreen(
                record.window_server_id,
                record.current_window_id,
                None,
            ));
        }
        outcome
    }

    fn is_fullscreen_space(&self, space: SpaceId) -> bool {
        self.space_state.fullscreen_spaces.contains(&space)
    }

    fn finalize_space_change(
        &mut self,
        spaces: &[Option<SpaceId>],
        active_windows: Vec<(WindowServerId, Option<SpaceId>)>,
        preserve_missing_assignments: bool,
        invalidated_spaces: &[SpaceId],
    ) {
        self.expose_all_spaces();
        if let Some(main_window) = self.main_window() {
            if let Some(space) = self.main_window_space() {
                self.send_layout_event(LayoutEvent::WindowFocused(space, main_window));
            }
        }
        self.reconcile_authoritative_active_window_snapshot(
            active_windows,
            preserve_missing_assignments,
            invalidated_spaces,
        );
        self.request_window_inventories();

        if let Some(space) = self.workspace_command_space() {
            self.focus_desktop_if_active_workspace_empty(space);
        }

        if let Some(space) = self
            .workspace_command_space()
            .or_else(|| spaces.iter().copied().flatten().find(|space| self.is_space_active(*space)))
        {
            if let Some((workspace_id, workspace_name)) = self
                .stores
                .layout
                .layout_engine
                .ensure_active_workspace_info(&mut self.stores.state.windows_mut(), space)
            {
                let display_uuid = self.display_uuid_for_space(space);
                let broadcast_event = BroadcastEvent::WorkspaceChanged {
                    workspace_id: protocol_workspace_id(workspace_id),
                    workspace_name,
                    space_id: space.get(),
                    display_uuid,
                };
                _ = self.communication_manager.event_broadcaster.send(broadcast_event);
            }
        }
    }

    /// What every per-workspace broadcast names: the active workspace of `space`, if that
    /// space is active.
    pub(crate) fn workspace_header(&self, space: SpaceId) -> Option<WorkspaceHeader> {
        let workspaces = self.stores.layout.layout_engine.workspaces();
        let workspace_id = workspaces
            .reading(self.stores.state.windows())
            .active_workspace(space)
            .filter(|_| self.is_space_active(space))?;
        Some(WorkspaceHeader {
            workspace_id: protocol_workspace_id(workspace_id),
            workspace_index: workspaces
                .reading(self.stores.state.windows())
                .active_workspace_idx(space),
            workspace_name: self
                .stores
                .layout
                .layout_engine
                .workspace_name(self.stores.state.windows(), space, workspace_id)
                .unwrap_or_else(|| format!("Workspace {:?}", workspace_id)),
            space_id: space.get(),
            display_uuid: self.display_uuid_for_space(space),
        })
    }

    fn broadcast_window_title_changed(
        &mut self,
        window_id: WindowId,
        previous_title: String,
        new_title: String,
    ) {
        if previous_title != new_title
            && let Some(space) = self.best_space_for_window_id(window_id)
            && let Some(header) = self.workspace_header(space)
        {
            let WorkspaceHeader {
                workspace_id,
                workspace_index,
                workspace_name,
                space_id,
                display_uuid,
            } = header;
            let event = BroadcastEvent::WindowTitleChanged {
                window_id: protocol_window_id(window_id),
                workspace_id,
                workspace_index,
                workspace_name,
                previous_title,
                new_title,
                space_id,
                display_uuid,
            };
            let _ = self.communication_manager.event_broadcaster.send(event);
        }
    }

    fn broadcast_focused_window_changed(&self, window_id: WindowId) {
        if let Some(space) = self.best_space_for_window_id(window_id)
            && let Some(header) = self.workspace_header(space)
        {
            let WorkspaceHeader {
                workspace_id,
                workspace_index,
                workspace_name,
                space_id,
                display_uuid,
            } = header;
            let event = BroadcastEvent::FocusedWindowChanged {
                window_id: protocol_window_id(window_id),
                workspace_id,
                workspace_index,
                workspace_name,
                space_id,
                display_uuid,
            };
            let _ = self.communication_manager.event_broadcaster.send(event);
        }
    }

    fn broadcast_layout_state_changed(
        &self,
        space: Option<SpaceId>,
        kind: rift_protocol::EventKind,
    ) {
        if let Some(space) = space
            && let Some(header) = self.workspace_header(space)
            && let Some(layout) = self.query_layout_state(Some(space.get()), None)
        {
            let WorkspaceHeader {
                workspace_id,
                workspace_index,
                workspace_name,
                space_id,
                display_uuid,
            } = header;
            let event = match kind {
                rift_protocol::EventKind::LayoutChanged => BroadcastEvent::LayoutChanged {
                    workspace_id,
                    workspace_index,
                    workspace_name,
                    space_id,
                    display_uuid,
                    layout,
                },
                rift_protocol::EventKind::SelectionChanged => BroadcastEvent::SelectionChanged {
                    workspace_id,
                    workspace_index,
                    workspace_name,
                    space_id,
                    display_uuid,
                    layout,
                },
                _ => return,
            };
            let _ = self.communication_manager.event_broadcaster.send(event);
        }
    }

    fn maybe_reapply_app_rules_for_window(&mut self, window_id: WindowId) {
        let configured = if self.config.virtual_workspaces.reapply_app_rules_on_title_change {
            OnTitleChange::Reapply
        } else {
            OnTitleChange::Ignore
        };
        let (space, active, reconcilable) = (Asked::new(), AskedAbout::new(), Asked::new());
        let reapplies = rift_core::lifecycle::reapplies_on_title_change(
            configured,
            || space.ask(|| self.best_space_for_window_id(window_id)),
            |space| active.ask(space, |space| self.is_space_active(space)),
            || {
                reconcilable.ask(|| {
                    self.stores
                        .state
                        .windows
                        .window(window_id)
                        .is_some_and(WindowState::can_reconcile_admission)
                })
            },
        );
        #[cfg(feature = "roc-core")]
        let reapplies = {
            use rift_core::lifecycle::plain::TitleChange;
            let question = TitleChange {
                configured,
                space: space.fact(|space| space.map(Word::word)),
                active: active.answers(Word::word, |active| active),
                reconcilable: reconcilable.fact(|open| open),
            };
            let roc = rift_core_roc::lifecycle::reapplies_on_title_change(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::LIFECYCLE,
                "reapplies_on_title_change",
                TitleChange::FACTS,
                &question,
                reapplies,
                &reapplies,
                roc,
                Some,
            )
        };
        if !reapplies {
            return;
        }

        let app_info = match self.app_manager.apps.get(&window_id.pid) {
            Some(app_state) => app_state.info.clone(),
            None => return,
        };

        self.process_windows_for_app_rules(vec![window_id], app_info, true);
    }

    fn handle_authoritative_space_snapshot(
        &mut self,
        mut space_state: ForwardedSpaceState,
    ) -> anyhow::Result<EventOutcome> {
        if let Some(pending) = self.pending_space_change_manager.pending_space_change.take() {
            // Keep accepted display continuity while the virtual model is deferred.
            // Geometry and membership always come from the newest revision.
            space_state = topology_workflow::merge_space_deltas(pending, space_state);
        }
        let (current, incoming) = (
            topology_workflow::displays(&self.space_state),
            topology_workflow::incoming(&space_state),
        );
        let mission_control = match self.mission_control_manager.mission_control_state {
            MissionControlState::Active => rift_core::topology::MissionControl::Open,
            MissionControlState::Inactive => rift_core::topology::MissionControl::Closed,
        };
        let admission =
            rift_core::topology::admit_space_snapshot(&current, &incoming, mission_control);
        #[cfg(feature = "roc-core")]
        let admission = {
            use rift_core::topology::plain::Admit;
            let question = topology_workflow::plain_admit(&current, &incoming, mission_control);
            let answer = match &admission {
                rift_core::topology::Admission::Hold(why) => {
                    rift_core::topology::Admission::Hold(*why)
                }
                rift_core::topology::Admission::Commit {
                    invalidated,
                    lost_local_desktops,
                } => rift_core::topology::Admission::Commit {
                    invalidated: invalidated.iter().map(|&space| space.word()).collect(),
                    lost_local_desktops: lost_local_desktops
                        .iter()
                        .map(|&space| space.word())
                        .collect(),
                },
            };
            let roc = Ok(rift_core_roc::topology::admit_space_snapshot(question.clone()));
            crate::roc_path::decided(
                &crate::roc_path::TOPOLOGY,
                "admit_space_snapshot",
                Admit::FACTS,
                &question,
                admission,
                &answer,
                roc,
                |roc| {
                    use rift_core::topology::Admission;

                    use crate::roc_path::FromWord;
                    Some(match roc {
                        Admission::Hold(why) => Admission::Hold(why),
                        Admission::Commit {
                            invalidated,
                            lost_local_desktops,
                        } => Admission::Commit {
                            invalidated: invalidated
                                .into_iter()
                                .map(FromWord::from_word)
                                .collect::<Option<_>>()?,
                            lost_local_desktops: lost_local_desktops
                                .into_iter()
                                .map(FromWord::from_word)
                                .collect::<Option<_>>()?,
                        },
                    })
                },
            )
        };
        let (invalidated_spaces, lost_local_desktops) = match admission {
            rift_core::topology::Admission::Hold(why) => {
                trace!(?why, revision = space_state.revision, "space snapshot held");
                self.space_state.authoritative = false;
                self.pending_space_change_manager.pending_space_change = Some(space_state);
                return Ok(EventOutcome::default());
            }
            rift_core::topology::Admission::Commit {
                invalidated,
                lost_local_desktops,
            } => (invalidated, lost_local_desktops),
        };
        let mut outcome = EventOutcome::window_membership_changed(false, true);
        let analysis = topology_workflow::analyze_space_snapshot(
            &self.space_state,
            &self.active_spaces,
            &self.space_activation_policy,
            self.activation_cfg(),
            &space_state,
        );
        self.space_state.revision = space_state.revision;
        self.stores.state.windows.accept_topology_revision(space_state.revision);
        self.space_state.authoritative = true;
        if self.spaces_tx.is_some() {
            for app in self.app_manager.apps.values_mut() {
                app.handle.set_topology_authority(&self.topology_guard, space_state.revision);
            }
        }
        let ForwardedSpaceState {
            screens,
            fullscreen_spaces,
            destroyed_spaces,
            active_spaces,
            menu_bar_space,
            command_space,
            display_space_ids,
            space_remaps,
            display_set_changed,
            should_force_refresh_layout,
            membership_complete,
            resized_spaces,
            active_window_spaces,
            ..
        } = space_state;
        self.space_state.active_window_spaces = active_window_spaces;
        self.space_state.membership_complete = membership_complete;
        let activation_config = self.activation_cfg();
        let topology_workflow::SpaceSnapshotAnalysis {
            spaces,
            authoritative_spaces,
            command_space_only_update,
            invalidates_pending_targets,
        } = analysis;

        let current_display_spaces = screens
            .iter()
            .filter_map(|screen| {
                screen
                    .space
                    .map(|space| (space, screen.display_uuid.clone(), screen.frame.size))
            })
            .collect::<Vec<_>>();
        self.stores.layout.layout_engine.resolve_saved_spaces(
            &mut self.stores.state.windows_mut(),
            &current_display_spaces,
            screens.len(),
            &display_space_ids,
        );

        let empty = HashMap::default();
        self.stores.state.windows.note_fullscreen_exits(
            &fullscreen_spaces,
            &destroyed_spaces,
            if membership_complete {
                &self.space_state.active_window_spaces
            } else {
                &empty
            },
        );
        self.space_state.fullscreen_spaces = fullscreen_spaces;
        self.space_state.active_spaces = active_spaces;
        if command_space_only_update {
            self.space_state.menu_bar_space = menu_bar_space;
            self.space_state.command_space = command_space;
            outcome.arrange.passes = 0;
            outcome.absorb(self.retry_workspace_transfers());
            self.maybe_send_menu_update();
            return Ok(outcome);
        }
        if self.config.settings.ui.mission_control.enabled {
            outcome.wm_events.push(WmEvent::OverviewChanged);
        }
        if display_set_changed {
            if let Some(tx) = &self.animation_tx {
                let _ = tx.send(animation::Message::Displays(
                    screens.iter().map(|s| s.id.as_u32()).collect(),
                ));
            }
        }
        self.space_state.menu_bar_space = menu_bar_space;
        self.space_state.command_space = command_space;
        self.space_state.display_space_ids = display_space_ids;

        if screens.is_empty() {
            if !self.space_state.screens.is_empty() {
                self.space_state.screens.clear();
                self.expose_all_spaces();
            }
            self.recompute_and_set_active_spaces(&[]);
            self.update_complete_window_server_info(Vec::new());
            self.try_apply_pending_space_change();
            return Ok(outcome);
        }

        let previous_screens = std::mem::replace(&mut self.space_state.screens, screens);
        // macOS may resize windows without AX notifications during display changes.
        // Reapply the complete layout even when cached frames still match.
        outcome.arrange.force_frames = display_set_changed
            || previous_screens.iter().map(|s| (&s.display_uuid, s.frame)).ne(self
                .space_state
                .screens
                .iter()
                .map(|s| (&s.display_uuid, s.frame)));
        if invalidates_pending_targets {
            self.clear_pending_hidden_window_targets();
        }
        if display_set_changed || !space_remaps.is_empty() {
            outcome.absorb(self.rederive_refused_transfers());
            debug!("reconcile: re-read everything, displays or Spaces changed");
            self.reread.everything();
        }
        // Without structural change only a display whose Space changed is arranged,
        // and nothing for one now showing a fullscreen Space.
        if !(display_set_changed || should_force_refresh_layout || invalidates_pending_targets) {
            let mut changed = self.space_state.screens.iter().filter(|screen| {
                !previous_screens.iter().any(|previous| {
                    previous.display_uuid == screen.display_uuid && previous.space == screen.space
                })
            });
            if let (Some(screen), None) = (changed.next(), changed.next()) {
                outcome.arrange.passes = u8::from(screen.space.is_some());
                outcome.arrange.space_scope = screen.space;
            }
        }
        let display_count = self.space_state.screens.len();
        // Preserve the shared catalog through remaps on either side of a display change.
        // A remap can replace a destination catalog only if both topologies are local.
        if display_count > 1 {
            self.stores
                .layout
                .layout_engine
                .workspaces_mut()
                .update_display_count(self.stores.state.windows().core.catalog(), display_count);
        }
        for (previous_space, space) in space_remaps {
            if let Some(frame) = self.last_screen_frames.remove(&previous_space) {
                self.last_screen_frames.insert(space, frame);
            }
            self.space_activation_policy.on_space_remapped(previous_space, space);
            self.stores.layout.layout_engine.remap_space(
                &mut self.stores.state.windows_mut(),
                previous_space,
                space,
            );
        }
        if display_count == 1 {
            self.stores
                .layout
                .layout_engine
                .workspaces_mut()
                .update_display_count(self.stores.state.windows().core.catalog(), display_count);
        }
        for screen in &self.space_state.screens {
            let (Some(space), Some(display_uuid)) = (screen.space, screen.display_uuid_opt())
            else {
                continue;
            };
            self.stores.layout.layout_engine.update_space_display(
                self.stores.state.windows(),
                space,
                Some(display_uuid.as_ref()),
            );
        }
        self.space_activation_policy
            .on_spaces_updated(activation_config, &self.space_state.screens);
        let previously_active = self.set_active_spaces_from_snapshot(&authoritative_spaces);
        let engine = &self.stores.layout.layout_engine;
        let mut refits = Vec::new();
        for screen in &self.space_state.screens {
            let Some(space) = screen.space.filter(|space| self.active_spaces.contains(space))
            else {
                continue;
            };
            if let Some(&source) =
                self.last_screen_frames.get(&space).filter(|&&frame| frame != screen.frame)
            {
                refits.extend(
                    engine
                        .workspaces()
                        .reading(self.stores.state.windows())
                        .workspaces_on(space)
                        .map(|workspace| (workspace, space, source, screen.frame)),
                );
            }
        }
        if display_set_changed
            || invalidates_pending_targets
            || previous_screens
                .iter()
                .map(|s| (s.display_uuid_opt(), s.space, s.frame))
                .ne(self
                    .space_state
                    .screens
                    .iter()
                    .map(|s| (s.display_uuid_opt(), s.space, s.frame)))
        {
            outcome.absorb(self.reconcile_workspace_placements(
                &previously_active,
                &previous_screens,
                invalidates_pending_targets,
                None,
                &invalidated_spaces,
                &lost_local_desktops,
            ));
        }
        // Transfers already fitted their frames; refit only workspaces whose native
        // desktop stayed put while its display geometry changed.
        for (workspace, space, source, target) in refits {
            let engine = &mut self.stores.layout.layout_engine;
            if engine
                .workspaces()
                .reading(self.stores.state.windows())
                .workspace_space(workspace)
                != Some(space)
            {
                continue;
            }
            for window in self.stores.state.windows().workspace_windows(workspace) {
                if !engine.is_window_floating(window)
                    || self
                        .stores
                        .state
                        .windows
                        .native_fullscreen_record_for_window(window)
                        .is_some()
                {
                    continue;
                }
                if let Some(frame) = engine.get_floating_position(workspace, window).or_else(|| {
                    self.stores
                        .state
                        .windows()
                        .can_place_window(window)
                        .then(|| self.stores.state.windows().record(window)?.frame())
                        .flatten()
                }) {
                    let projected = self.stores.state.windows.project_floating_frame(
                        window,
                        frame,
                        Some(source),
                        target,
                    );
                    if projected != frame {
                        engine.store_floating_position(workspace, window, projected);
                        outcome.arrange.passes = 1;
                    }
                }
            }
        }
        outcome.absorb(self.retry_workspace_transfers());
        outcome.absorb(self.reconcile_native_fullscreen_exits(true));

        for (space, size) in resized_spaces {
            if !self.is_space_active(space) {
                continue;
            }
            outcome = outcome.with_layout_event(LayoutEvent::SpaceExposed(space, size));
        }
        let active_windows = self.authoritative_active_space_windows();
        self.finalize_space_change(
            &spaces,
            active_windows,
            !membership_complete,
            &invalidated_spaces,
        );
        self.handle_active_space_change(&previously_active);
        self.try_apply_pending_space_change();
        if should_force_refresh_layout {
            outcome = outcome.with_arrange_passes(1);
        }
        self.last_screen_frames.extend(
            self.space_state
                .screens
                .iter()
                .filter_map(|screen| Some((screen.space?, screen.frame))),
        );
        Ok(outcome)
    }

    /// Global-mode visibility is derived here from the accepted snapshot and activation policy.
    /// A connected display on a different desktop is dormant, never a display departure.
    /// Spread the workspaces rift placed itself across the displays (#702); a home the user
    /// chose, and the workspaces a restoration just placed, stay.
    fn balance_display_workspaces(
        &mut self,
        previous_screens: &[ScreenInfo],
        restored: &HashSet<crate::model::VirtualWorkspaceId>,
    ) -> EventOutcome {
        let displays: Vec<_> = self
            .screens_in_physical_order()
            .into_iter()
            .filter_map(|screen| screen.space.filter(|space| self.active_spaces.contains(space)))
            .collect();
        let plan = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .plan_display_balance(&displays, restored);
        let mut outcome = EventOutcome::no_change();
        for (id, target) in plan {
            outcome.absorb(self.place_workspace(
                id,
                target,
                previous_screens,
                crate::model::virtual_workspace::WorkspaceTransferReason::DisplayArrival,
            ));
        }
        outcome
    }

    /// Move a workspace to `target`'s display: the window under the user's hand stays where it
    /// is, the others transfer.
    fn place_workspace(
        &mut self,
        id: crate::model::VirtualWorkspaceId,
        target: SpaceId,
        previous_screens: &[ScreenInfo],
        reason: crate::model::virtual_workspace::WorkspaceTransferReason,
    ) -> EventOutcome {
        let mut outcome = EventOutcome::no_change();
        let Some(screen) = self.space_state.screen_by_space(target).cloned() else {
            return outcome;
        };
        // The window under the user's hand stays where it is: it leaves the workspace's
        // layout and the workspace, placed by nothing until the drop.
        if let Some(held) = self.stores.state.windows().held_member(id) {
            self.send_layout_event(LayoutEvent::WindowRemovedPreserveFloating(held.window()));
            self.stores.state.windows_mut().leave_workspace_held(held);
        }
        let source = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .workspace_space(id)
            .expect("a listed workspace has a Space");
        let source_frame = previous_screens
            .iter()
            .chain(&self.space_state.screens)
            .find(|screen| screen.space == Some(source))
            .map(|screen| screen.frame)
            .or_else(|| self.last_screen_frames.get(&source).copied());
        let response = self.stores.layout.layout_engine.transfer_workspace(
            &mut self.stores.state.windows_mut(),
            id,
            target,
            screen.frame.size,
            screen.display_uuid_opt(),
            reason,
        );
        for window in response.transferred_windows {
            outcome.absorb(self.request_window_transfer(window, target, source_frame));
        }
        if response.changed {
            outcome.arrange.passes = 1;
        }
        outcome
    }

    fn reconcile_workspace_placements(
        &mut self,
        previously_active: &HashSet<SpaceId>,
        previous_screens: &[ScreenInfo],
        preserve_membership: bool,
        pins_only: Option<&HashSet<crate::model::VirtualWorkspaceId>>,
        invalidated_spaces: &[SpaceId],
        lost_local_desktops: &[SpaceId],
    ) -> EventOutcome {
        let mut outcome = EventOutcome::no_change();
        if self.refreshes_blocked() {
            return outcome;
        }
        if self.stores.layout.layout_engine.workspaces().settings.mode
            != crate::common::config::WorkspaceMode::Global
        {
            return outcome;
        }
        let placements = plan_workspace_placements(
            &self.stores.layout.layout_engine,
            self.stores.state.windows(),
            &self.space_state,
            &self.active_spaces,
            previous_screens,
            previously_active,
            preserve_membership,
            pins_only,
            invalidated_spaces,
            lost_local_desktops,
        );
        // Commit ownership and remembered presentation together, then dispatch
        // native effects through the same boundary as commands and app rules.
        let mut restored = HashSet::default();
        for (id, rehome, placement) in placements {
            if let Some(target) = rehome {
                let workspaces = self.stores.layout.layout_engine.workspaces_mut();
                let old = workspaces[id].home.space().unwrap();
                let target = self.space_state.screens[target].space.unwrap();
                workspaces[id].home = workspaces[id].home.with_space(target);
                if workspaces
                    .reading(self.stores.state.windows())
                    .active_workspace_per_space()
                    .get(&old)
                    .is_some_and(|activation| {
                        activation.remembered().or(activation.current()) == Some(id)
                    })
                {
                    let windows = &mut self.stores.state.windows_mut();
                    workspaces.update_activation(windows, old, SpaceActivation::forget_memory);
                    if workspaces.reading(windows.read()).workspace_space(id) == Some(target) {
                        workspaces.set_active_workspace(windows, target, id);
                    } else {
                        workspaces.remember_on(windows, target, id);
                    }
                }
            }
            let Some((target, reason)) = placement else { continue };
            if reason == crate::model::virtual_workspace::WorkspaceTransferReason::Restoration {
                restored.insert(id);
            }
            let target = self.space_state.screens[target].space.unwrap();
            outcome.absorb(self.place_workspace(id, target, previous_screens, reason));
        }
        // A native desktop switch on a connected display keeps its own catalog: balancing
        // runs only when a display arrived (#702).
        let display_available = self.space_state.screens.iter().any(|screen| {
            screen.space.is_some_and(|space| self.active_spaces.contains(&space))
                && !previous_screens.iter().any(|old| {
                    old.display_uuid == screen.display_uuid
                        && (old.space.is_some()
                            || screen
                                .space
                                .is_some_and(|space| self.last_screen_frames.contains_key(&space)))
                })
        });
        if pins_only.is_none() && display_available {
            outcome.absorb(self.balance_display_workspaces(previous_screens, &restored));
        }
        // Topology changes expose displays in finalize_space_change, after restoration.
        // A config-only pin change has no topology finalization, so expose it here.
        if pins_only.is_some() {
            self.expose_all_spaces();
        }
        if preserve_membership {
            let owed: Vec<_> = self
                .stores
                .state
                .windows()
                .iter_workspace_assignments()
                .filter(|&(window, assignment)| {
                    // Native membership will reassign windows from a lost local desktop.
                    let lost = self
                        .stores
                        .layout
                        .layout_engine
                        .workspaces()
                        .reading(self.stores.state.windows())
                        .workspace_space(assignment)
                        .is_some_and(|space| lost_local_desktops.contains(&space));
                    !lost
                        && !matches!(self.placement(window), None | Some(Placement::Home))
                        && self
                            .stores
                            .state
                            .windows()
                            .record(window)
                            .is_some_and(|r| r.transfer().is_none())
                })
                .map(|(window, _)| window)
                .collect();
            for window in owed {
                // Unknown membership keeps the assignment without a speculative write.
                if let Some(unheld) = self.stores.state.windows_mut().unheld(window) {
                    unheld.begin_transfer(false);
                }
            }
        }
        outcome
    }

    /// A new display set or Space identity is a new chance for a transfer macOS refused; an
    /// unchanged topology never is. A refused window still owed a move is moved afresh, to
    /// where its workspace is now.
    fn rederive_refused_transfers(&mut self) -> EventOutcome {
        let owed: Vec<_> = self
            .stores
            .state
            .windows
            .transfers()
            .filter(|(_, transfer)| matches!(transfer, crate::model::Transfer::Refused { .. }))
            .filter_map(|(window, _)| Some((window, self.owed_transfer(window)?)))
            .collect();
        let mut outcome = EventOutcome::no_change();
        for (window, target) in owed {
            outcome.absorb(self.request_window_transfer(window, target, None));
        }
        outcome
    }

    /// Whether the window behind `wsid` keeps its assignment though seen on `observed`,
    /// because of a transfer: see [`Transfer::keeps_assignment`].
    fn transfer_keeps_assignment(&self, wsid: WindowServerId, observed: Option<SpaceId>) -> bool {
        self.stores
            .state
            .windows
            .tracked_window_id(wsid)
            .and_then(|wid| self.stores.state.windows().record(wid)?.transfer())
            .is_some_and(|transfer| transfer.keeps_assignment(observed))
    }

    /// The Space the accepted snapshot shows `window` on.
    fn observed_space(&self, window: WindowId) -> Option<SpaceId> {
        let id = self.stores.state.windows().record(window)?.window_server_id()?;
        self.space_state.active_window_spaces.get(&id).copied()
    }

    /// Where `window` is against where it belongs: the one place that compares the two.
    /// `None` for a window with no workspace.
    fn placement(&self, window: WindowId) -> Option<Placement> {
        let assignment = self.stores.state.windows().workspace_for_window(window)?;
        let target = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .workspace_space(assignment)?;
        let observed = self.observed_space(window).filter(|_| self.space_state.membership_complete);
        Some(match observed {
            Some(observed) if observed == target => Placement::Home,
            Some(_) => Placement::Away(target),
            None => Placement::Unseen(target),
        })
    }

    /// The Space `window` must still be moved to: the one its workspace is on, when an accepted,
    /// complete membership snapshot shows it on another.
    fn owed_transfer(&self, window: WindowId) -> Option<SpaceId> {
        match self.placement(window)? {
            Placement::Away(target) => Some(target),
            Placement::Home | Placement::Unseen(_) => None,
        }
    }

    /// Rift moves `window` to `target` (its workspace's Space) now. `source_frame` is the
    /// display it leaves, when the caller knows it. An unavailable destination writes nothing:
    /// the move waits, and is derived again when a later accepted topology can place it.
    fn request_window_transfer(
        &mut self,
        window: WindowId,
        target: SpaceId,
        source_frame: Option<CGRect>,
    ) -> EventOutcome {
        let available =
            self.space_state.screen_by_space(target).is_some() && self.is_space_active(target);
        let frame = if available {
            self.transfer_frame(window, target, source_frame)
        } else {
            None
        };
        command_workflow::request_window_transfer(
            &mut self.stores.state,
            &mut self.stores.layout,
            window,
            frame,
            available,
        )
    }

    /// Where `window` goes on `target`, from current facts: its tile there when it is tiled in
    /// the active workspace, otherwise its floating position or last frame, carried over from
    /// `source` (by default the display that frame is on).
    fn transfer_frame(
        &mut self,
        window: WindowId,
        target: SpaceId,
        source: Option<CGRect>,
    ) -> Option<CGRect> {
        let screen = self.space_state.screen_by_space(target)?.frame;
        let engine = &self.stores.layout.layout_engine;
        // Its own workspace is the one the target shows (not "none on the target", which a
        // window still assigned elsewhere would read as).
        let tiled_there =
            self.stores
                .state
                .windows()
                .workspace_for_window(window)
                .is_some_and(|workspace| {
                    engine
                        .workspaces()
                        .reading(self.stores.state.windows())
                        .active_workspace(target)
                        == Some(workspace)
                })
                && !engine.is_window_floating(window)
                && engine.active_layout_mode_at(self.stores.state.windows(), target)
                    != crate::layout_engine::SpaceLayout::Shows(
                        crate::common::config::LayoutMode::Floating,
                    );
        if tiled_there
            // Move directly into the destination tile. A source-sized placement
            // followed immediately by a resize can lose one AX size component.
            && let Some(tile) = LayoutManager::calculate_layout(self, Some(target))
                .into_iter()
                .flat_map(|(_, layout)| layout)
                .find_map(|(wid, frame)| (wid == window).then_some(frame))
        {
            return Some(tile);
        }
        let engine = &self.stores.layout.layout_engine;
        let frame = self
            .stores
            .state
            .windows()
            .workspace_for_window(window)
            .filter(|_| engine.is_window_floating(window))
            .and_then(|workspace| engine.get_floating_position(workspace, window))
            .or_else(|| self.stores.state.windows().record(window)?.frame())?;
        let source = source.or_else(|| self.screen_for_point(frame.mid()).map(|s| s.frame));
        Some(self.frame_on_display(window, frame, source, screen))
    }

    /// Mission Control moves windows itself; nothing it shows is a drag or a placement.
    fn mission_control_moved_it(&mut self) -> bool {
        let active = self.is_native_mission_control_active();
        if active {
            self.stores.state.let_go();
        }
        active
    }

    /// What a report settled: `seen`, if the model now takes the window to be there. (The
    /// pending frame the app actor and the space bookkeeping read is the core's projection.)
    fn record_report(&mut self, wid: WindowId, seen: Option<CGRect>) {
        if self.stores.state.windows.window(wid).is_none() {
            return;
        }
        if let Some(seen) = seen {
            self.stores.state.step(CoreEvent::Seen { window: wid, frame: seen });
        }
    }

    /// Every observation of a window's frame comes through here: its change notification, or
    /// an inventory refresh that found it somewhere new. Rift's own echoes are recognised
    /// first; what is left is someone else's move, the user's if their hand is on the window.
    fn observe_frame(
        &mut self,
        wid: WindowId,
        new_frame: CGRect,
        as_of: Option<TransactionId>,
    ) -> anyhow::Result<EventOutcome> {
        let Some(window) = self.stores.state.windows.window(wid) else {
            return Ok(EventOutcome::no_change());
        };
        let (server_id, old_frame) = (window.info.sys_id, window.frame_monotonic());
        // Whose change this is, if not Rift's own, is read off the user's hand: on this
        // window, it is theirs; anywhere else, the app's.
        let gripped = self.stores.state.windows.is_gripped(wid);
        let request = self.stores.state.tx.next_id();
        let (reply, released) = self.stores.state.observe(request, wid, new_frame, as_of);
        // The desire that waited behind an answered write goes out now.
        if let Some(write) = released {
            self.send_arranged(write);
        }
        match reply {
            Reply::NoNews => return Ok(EventOutcome::no_change()),
            // Rift's own frame: where the model takes the window to be.
            Reply::InTransit | Reply::Answered(_) => {
                if !self.mission_control_moved_it() {
                    self.record_report(wid, Some(new_frame));
                }
                return Ok(EventOutcome::no_change());
            }
            // Someone else's move: what follows works out whose, and what it means.
            Reply::Foreign if self.mission_control_moved_it() => {
                return Ok(EventOutcome::no_change());
            }
            Reply::Foreign => {}
        }
        let old_space = self.geometry_space_for_window(&old_frame, server_id);
        let new_space = self.geometry_space_for_window(&new_frame, server_id);
        let resized = !old_frame.size.same_as(new_frame.size);
        // Native space lookup is only needed for a resize. Position
        // notifications arrive continuously while the viewport scrolls.
        let active_resize_space = if resized {
            self.best_space_for_window(&new_frame, server_id)
                .filter(|space| self.is_space_active(*space))
                .or_else(|| server_id.is_none().then(|| self.workspace_command_space()).flatten())
        } else {
            None
        };
        let pending_target_space =
            server_id.and_then(|server| self.pending_target_space_for_window_server_id(server));
        if !gripped {
            // If a trackpad drag shows up here, the tap saw no press for it.
            trace!(?wid, "drag-evidence: window moved with no press on it");
        }
        let assigned_space = self.assigned_space_for_window_id(wid);
        // Only the user's drag vouches for a window seen off its space; any other move
        // stays doubtful until a snapshot confirms it.
        let (old_space, new_space) =
            if assigned_space.is_some() && new_space != assigned_space && !gripped {
                self.request_space_snapshot();
                (assigned_space, assigned_space)
            } else {
                (old_space, new_space)
            };
        let old_space_active = old_space.is_some_and(|space| self.is_space_active(space));
        let new_space_active = new_space.is_some_and(|space| self.is_space_active(space));
        let keep_assigned_for_scrolling = old_space.is_some_and(|space| {
            self.stores
                .layout
                .layout_engine
                .active_layout_mode_at(self.stores.state.windows(), space)
                == crate::layout_engine::SpaceLayout::Shows(
                    crate::common::config::LayoutMode::Scrolling,
                )
                && !self.stores.layout.layout_engine.is_window_floating(wid)
                && self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .assigned_on(space, wid)
                    .is_some()
        });
        let screens = if resized {
            self.space_state
                .screens
                .iter()
                .filter_map(|screen| {
                    Some((screen.space?, screen.frame, screen.display_uuid_owned()))
                })
                .collect()
        } else {
            Vec::new()
        };
        let outcome = window_workflow::handle_window_frame_changed(
            &mut self.stores.state,
            &mut self.stores.layout,
            window_workflow::WindowFrameChangedPayload {
                window: wid,
                new_frame,
                old_space,
                new_space,
                old_space_active,
                new_space_active,
                active_resize_space,
                pending_target_space,
                assigned_space,
                keep_assigned_for_scrolling,
                screens,
            },
        )?;
        Ok(outcome)
    }

    /// The pointer let go: a press ends, a drag drops.
    fn pointer_released(&mut self, released: rift_core::Release) -> anyhow::Result<EventOutcome> {
        // Where the pointer let go, as macOS sees it.
        let final_space = self.stores.state.windows.drag().and_then(|(window, session)| {
            let source = session.source;
            source
                .current_space
                .or_else(|| self.best_space_for_frame(&source.last_frame))
                .or_else(|| self.best_space_for_window_id(window))
        });
        let focused = self
            .window_id_under_cursor()
            .and_then(|window| self.best_space_for_window_id(window).map(|space| (space, window)));
        // The core decides whether the release ends the grip (only its own button does).
        let ended = self.stores.state.release(released);
        let changed = ended.as_ref().is_some_and(|ended| !ended.changed.is_empty());
        let (pressed, dropped) = match ended {
            None => (None, None),
            Some(Ungripped { window, session: None, .. }) => (Some(window), None),
            Some(Ungripped {
                window,
                session: Some(session),
                placed,
                ..
            }) => (None, Some((window, session, placed))),
        };
        let drag_ended = dropped.is_some();
        let mut outcome = match dropped {
            Some((window, commit, placed)) => interaction_workflow::handle_mouse_up(
                &mut self.stores.state,
                &mut self.stores.layout,
                &mut self.drag_manager,
                window,
                commit,
                placed,
                final_space,
            )?,
            None => EventOutcome::layout_changed(),
        };
        if let Some((space, window)) = focused {
            outcome = outcome.with_layout_event(LayoutEvent::WindowFocused(space, window));
        }
        // What the hand held back is re-derived from what is true now, not replayed, and only
        // for what this release ended (a release of another button ends nothing).
        if let Some(window) = pressed {
            // A press moved nothing, but layout may have wanted the pressed window elsewhere,
            // and the press discarded its transfer: whether it still owes one is read now.
            outcome = outcome.with_arrange_passes(1);
            if let Some(target) = self.owed_transfer(window) {
                outcome.absorb(self.request_window_transfer(window, target, None));
            }
        }
        if drag_ended {
            debug!("reconcile: re-read everything, drag ended");
            self.reread.everything();
        }
        // Windows whose model frame changed during the drag had their desires discarded:
        // the core now has them unknown, so this pass writes them.
        if changed {
            outcome = outcome.with_arrange_passes(1);
        }
        Ok(outcome)
    }

    /// The input tap reports every release. This covers one it missed: before an observation
    /// of the gripped window, or user input (which the mode gate refuses while a hand is on a
    /// window), is handled, a fresh read finding the button up lets go first. A modifier
    /// drag's button is captured by the tap, which always reports its real release.
    fn release_if_missed(&mut self) {
        let (Pointer::Pressing(wid) | Pointer::Dragging(wid)) = self.stores.state.windows.pointer()
        else {
            return;
        };
        if self
            .stores
            .state
            .windows
            .drag()
            .is_some_and(|(_, session)| session.is_modifier())
            || (self.read_button)() != Some(MouseState::Up)
        {
            return;
        }
        debug!(window = ?wid, "drag-evidence: release (missed by the tap, button reads up)");
        match self.pointer_released(rift_core::Release::Missed) {
            Ok(outcome) => self.apply_event_outcome(outcome),
            Err(error) => warn!(%error, "releasing a missed pointer failed"),
        }
    }

    /// The pointer went down at `point`: the tracked, admitted window under it is pressed.
    /// Anything else (empty space, a window Rift doesn't manage) presses nothing, and whatever
    /// the pointer held before is let go.
    fn pointer_pressed(&mut self, point: CGPoint, button: MouseButton) {
        let window = self
            .tracked_window_at(point)
            .filter(|wid| self.stores.state.windows().is_admitted(*wid));
        debug!(?window, ?point, "drag-evidence: press");
        if let Some(window) = window {
            // The user places this window now: a transition Rift was presenting stops.
            self.cancel_window_presentations(vec![window]);
        }
        self.stores.state.step(CoreEvent::Press { window, button: button.into() });
    }

    fn tracked_window_at(&self, point: CGPoint) -> Option<WindowId> {
        self.native.tracked_window_at(point, self.stores.state.windows())
    }

    /// On every accepted, complete snapshot, what each transfer still owes is derived again
    /// from the window's assignment and where the snapshot shows it: nothing (it is home, and
    /// the transfer ends), or one more write of the frame it should have there now.
    fn retry_workspace_transfers(&mut self) -> EventOutcome {
        let mut outcome = EventOutcome::no_change();
        if self.refreshes_blocked() || !self.space_state.membership_complete {
            return outcome;
        }
        let windows: Vec<_> =
            self.stores.state.windows.transfers().map(|(window, _)| window).collect();
        for window in windows {
            let target = match self.placement(window) {
                None | Some(Placement::Home) => {
                    self.stores.state.windows.end_transfer(window);
                    continue;
                }
                Some(Placement::Away(target) | Placement::Unseen(target)) => target,
            };
            let available = self.is_space_active(target);
            let observed = self.observed_space(window);
            let revision = self.space_state.revision;
            if self
                .stores
                .state
                .windows_mut()
                .unheld(window)
                .is_some_and(|unheld| unheld.retry_transfer(revision, available, observed))
                && let Some(frame) = self.transfer_frame(window, target, None)
            {
                if self.stores.state.windows.window(window).is_some() {
                    self.stores.state.step(CoreEvent::Seen { window, frame });
                }
                self.stores.layout.layout_engine.prepare_window_placement(
                    &mut self.stores.state.windows_mut(),
                    window,
                    frame,
                );
                outcome.absorb(
                    EventOutcome::layout_changed()
                        .with_arrange_space_scope(Some(target))
                        .with_placement(window, frame),
                );
            }
        }
        outcome
    }

    fn try_apply_pending_space_change(&mut self) {
        if self.is_native_mission_control_active() {
            return;
        }
        if let Some(pending) = self.pending_space_change_manager.pending_space_change.take() {
            // Re-enter the same admission/commit path: valid pending snapshots can
            // release a hold, while superseded ones stay pending for their deltas.
            if let Ok(outcome) = self.dispatch_workflow(Event::SpaceStateChanged(pending)) {
                self.apply_event_outcome(outcome);
            }
        }
    }

    fn on_windows_discovered_with_app_info(
        &mut self,
        pid: pid_t,
        mut new: Vec<(WindowId, WindowInfo)>,
        known_visible: Vec<WindowId>,
        app_info: Option<AppInfo>,
        as_of: HashMap<WindowId, TransactionId>,
    ) {
        // Rebind the visible tab before inventory retirement removes its old slot.
        for (wid, info) in &mut new {
            self.replace_native_tab(*wid, info);
        }
        let app_info =
            app_info.or_else(|| self.app_manager.apps.get(&pid).map(|app| app.info.clone()));
        // AX can observe a native move before the display callback. It may refresh
        // window metadata, but existing workspace ownership comes from the snapshot.
        // Resolve each native identity once for this inventory observation.
        let mut native_spaces = HashMap::default();
        let mut fullscreen_observations = HashMap::default();
        for wsid in self
            .stores
            .state
            .windows
            .window_ids_for_pid(pid)
            .filter_map(|wid| self.stores.state.windows().record(wid)?.window_server_id())
            .chain(new.iter().filter_map(|(_, info)| info.sys_id))
        {
            native_spaces.entry(wsid).or_insert_with(|| {
                let standing = if self
                    .stores
                    .state
                    .windows
                    .native_fullscreen_record_for_window_server_id(wsid)
                    .is_some()
                    || self
                        .stores
                        .state
                        .windows
                        .pending_native_fullscreen_record_for_window_server_id(wsid)
                        .is_some()
                {
                    Standing::RecoveringFullscreen
                } else if self.stores.state.windows.tracked_window_id(wsid).is_none() {
                    Standing::Untracked
                } else {
                    Standing::Tracked
                };
                let (live, observable, recorded, resolved) =
                    (Asked::new(), AskedAbout::new(), Asked::new(), Asked::new());
                let discovered = discovered_space(
                    standing,
                    || live.ask(|| native::Native::window_spaces(&self.native, wsid)),
                    |space| {
                        observable.ask(space, |space| {
                            self.is_fullscreen_space(space)
                                || self
                                    .space_state
                                    .display_space_ids
                                    .values()
                                    .any(|spaces| spaces.contains(&space))
                        })
                    },
                    || recorded.ask(|| self.stores.state.windows.window_server_space(wsid)),
                    || resolved.ask(|| self.resolve_native_space(wsid, None)),
                );
                #[cfg(feature = "roc-core")]
                let discovered = {
                    use rift_core::topology::DiscoveredSpace;
                    use rift_core::topology::plain::Discovered;
                    let question = Discovered {
                        standing,
                        live: live.fact(|spaces| spaces.into_iter().map(Word::word).collect()),
                        observable: observable.answers(Word::word, |seen| seen),
                        recorded: recorded.fact(|space| space.map(Word::word)),
                        resolved: resolved.fact(|space| space.map(Word::word)),
                    };
                    let answer = match discovered {
                        DiscoveredSpace::Observed(space) => DiscoveredSpace::Observed(space.word()),
                        DiscoveredSpace::Live(space) => DiscoveredSpace::Live(space.word()),
                        DiscoveredSpace::Fallback(space) => {
                            DiscoveredSpace::Fallback(space.map(Word::word))
                        }
                    };
                    let roc = rift_core_roc::topology::discovered_space(question.clone());
                    crate::roc_path::decided(
                        &crate::roc_path::TOPOLOGY,
                        "discovered_space",
                        Discovered::FACTS,
                        &question,
                        discovered,
                        &answer,
                        roc,
                        |roc| {
                            use crate::roc_path::FromWord;
                            Some(match roc {
                                DiscoveredSpace::Observed(space) => {
                                    DiscoveredSpace::Observed(FromWord::from_word(space)?)
                                }
                                DiscoveredSpace::Live(space) => {
                                    DiscoveredSpace::Live(FromWord::from_word(space)?)
                                }
                                DiscoveredSpace::Fallback(space) => {
                                    DiscoveredSpace::Fallback(match space {
                                        Some(space) => Some(FromWord::from_word(space)?),
                                        None => None,
                                    })
                                }
                            })
                        },
                    )
                };
                if let Some(space) = discovered.observation() {
                    fullscreen_observations.insert(wsid, space);
                }
                discovered.native()
            });
        }
        if self.stores.state.windows.window_ids_for_pid(pid).any(|wid| {
            let assigned = self.assigned_space_for_window_id(wid);
            let native = self
                .stores
                .state
                .windows()
                .record(wid)
                .and_then(|record| record.window_server_id())
                .and_then(|wsid| native_spaces[&wsid]);
            let misplaced = rift_core::lifecycle::misplaced(assigned, native);
            #[cfg(feature = "roc-core")]
            let misplaced = {
                use rift_core::lifecycle::plain::Misplaced;
                let question = Misplaced {
                    assigned: assigned.map(Word::word),
                    native: native.map(Word::word),
                };
                let roc = Ok(rift_core_roc::lifecycle::misplaced(question));
                crate::roc_path::decided(
                    &crate::roc_path::LIFECYCLE,
                    "misplaced",
                    Misplaced::FACTS,
                    &question,
                    misplaced,
                    &misplaced,
                    roc,
                    Some,
                )
            };
            misplaced
        }) {
            self.request_space_snapshot();
        }
        let inactive_windows = self
            .stores
            .state
            .windows
            .window_ids_for_pid(pid)
            .filter(|wid| {
                let native = self
                    .stores
                    .state
                    .windows()
                    .record(*wid)
                    .and_then(|record| record.window_server_id())
                    .and_then(|wsid| native_spaces[&wsid]);
                let (assigned, active, parked) = (Asked::new(), AskedAbout::new(), Asked::new());
                let out_of_view = rift_core::lifecycle::out_of_inventory_view(
                    native,
                    || assigned.ask(|| self.assigned_space_for_window_id(*wid)),
                    |space| active.ask(space, |space| self.is_space_active(space)),
                    || parked.ask(|| self.hidden_assigned_space_for_window_id(*wid).is_some()),
                );
                #[cfg(feature = "roc-core")]
                let out_of_view = {
                    use rift_core::lifecycle::plain::OutOfView;
                    let question = OutOfView {
                        native: native.map(Word::word),
                        assigned: assigned.fact(|space| space.map(Word::word)),
                        active: active.answers(Word::word, |active| active),
                        parked: parked.fact(|parked| parked),
                    };
                    let roc = rift_core_roc::lifecycle::out_of_inventory_view(question.clone());
                    crate::roc_path::decided(
                        &crate::roc_path::LIFECYCLE,
                        "out_of_inventory_view",
                        OutOfView::FACTS,
                        &question,
                        out_of_view,
                        &out_of_view,
                        roc,
                        Some,
                    )
                };
                out_of_view
            })
            .collect();
        // A returned native identity protects its previous AX key until rekeying.
        let mut observed = known_visible.clone();
        observed.extend(new.iter().filter_map(|(_, info)| {
            info.sys_id.and_then(|wsid| self.stores.state.windows.tracked_window_id(wsid))
        }));
        let retired = if !self.may(Initiative::RetireWindows) {
            Vec::new()
        } else {
            self.stores.state.reconcile_app_inventory(
                pid,
                &observed,
                &inactive_windows,
                |wsid, cached_info| crate::model::window_store::InventoryWindowObservation {
                    info: cached_info.or_else(|| window_server::get_window(wsid)),
                    suitable: window_server::app_window_suitability(wsid),
                    ordered_in: window_server::window_ordered_in(wsid),
                },
            )
        };
        let mut outcome = EventOutcome::default();
        for window in retired {
            outcome.absorb(window_workflow::apply_window_retirement(
                &self.stores.state.tx,
                window,
            ));
        }
        for (wid, info) in &new {
            if let Some(id) = info.sys_id
                && let Some(space) =
                    native_spaces[&id].or_else(|| self.best_space_for_frame(&info.frame))
            {
                self.transient_focus.ax(id, wid.pid, info, space);
            }
        }
        let observed_windows = new
            .into_iter()
            .map(|(wid, info)| window_discovery::ObservedWindow {
                as_of: as_of.get(&wid).copied(),
                wid,
                info,
            })
            .collect();
        let (new_windows, resumed, process_outcome) = window_discovery::process_window_list(
            &mut self.stores.state,
            &mut self.stores.layout,
            observed_windows,
        );
        outcome.absorb(process_outcome);
        let new_window_ids: Vec<_> = new_windows.iter().map(|(wid, _)| *wid).collect();
        window_discovery::update_window_states(&mut self.stores.state, new_windows);
        for id in native_spaces.keys() {
            if let Some(wid) = self.stores.state.windows.tracked_window_id(*id) {
                self.sync_native_admission(wid);
            }
        }
        for (wsid, space) in fullscreen_observations {
            if self.is_fullscreen_space(space) {
                let user = self
                    .stores
                    .state
                    .windows
                    .tracked_window_id(wsid)
                    .and_then(|window| self.assigned_space_for_window_id(window));
                if let Some(window) = self.stores.state.windows_mut().observe_native_fullscreen(
                    wsid,
                    space,
                    user,
                    Some(pid),
                ) {
                    outcome = outcome.with_layout_event(LayoutEvent::WindowSuspended(window));
                }
            } else if let Some(window) = self.stores.state.windows.tracked_window_id(wsid) {
                self.stores.state.windows.observe_native_space(
                    wsid,
                    space,
                    self.is_space_active(space),
                );
                outcome.absorb(self.restore_native_fullscreen(Some(wsid), window, Some(space)));
            }
        }
        outcome.absorb(self.reconcile_native_fullscreen_exits(false));
        let has_admitted_windows = new_window_ids
            .iter()
            .any(|wid| self.stores.state.windows.is_admitted_state(*wid));

        let window_spaces = self
            .stores
            .state
            .windows
            .window_ids_for_pid(pid)
            .filter(|wid| self.stores.state.windows.contains_window(*wid))
            .chain(known_visible.iter().copied().filter(|wid| wid.pid == pid))
            .map(|wid| {
                let native = self
                    .stores
                    .state
                    .windows()
                    .record(wid)
                    .and_then(|record| record.window_server_id())
                    .and_then(|wsid| native_spaces[&wsid]);
                (wid, self.discovery_spaces_for_window(wid, native))
            })
            .collect();
        self.transient_focus.windows.retain(|id, t| {
            t.native || t.pid != pid || self.stores.state.windows.tracked_window_id(*id).is_some()
        });
        let active_spaces = self
            .space_state
            .screens
            .iter()
            .filter_map(|screen| screen.space)
            .filter(|space| self.is_space_active(*space))
            .collect();
        let focused_window = self
            .focused_window_for_discovery(pid, &window_spaces)
            .filter(|(_, wid)| !has_admitted_windows || new_window_ids.contains(wid));
        outcome.absorb(window_discovery::emit_layout_events(
            &mut self.stores.state,
            &mut self.stores.layout,
            window_discovery::EmitLayoutPayload {
                pid,
                known_visible: &known_visible,
                resumed: &resumed,
                app_info: &app_info,
                window_spaces,
                active_spaces,
                focused_window,
            },
        ));
        self.apply_event_outcome(outcome);
    }

    fn best_space_for_window(
        &self,
        frame: &CGRect,
        window_server_id: Option<WindowServerId>,
    ) -> Option<SpaceId> {
        self.space_for_window_observation(frame, window_server_id, || {
            window_server_id.and_then(|wsid| self.resolve_native_space(wsid, None))
        })
    }

    fn space_for_window_observation(
        &self,
        frame: &CGRect,
        wsid: Option<WindowServerId>,
        native: impl FnOnce() -> Option<SpaceId>,
    ) -> Option<SpaceId> {
        if wsid.is_some_and(|wsid| self.is_known_fullscreen_window(wsid)) {
            return None;
        }
        native()
            .or_else(|| self.hidden_assigned_space_for_frame(wsid, frame))
            .or_else(|| self.best_space_for_frame(frame))
    }

    fn best_space_for_frame(&self, frame: &CGRect) -> Option<SpaceId> {
        self.space_state.best_space_for_frame(frame)
    }

    fn drag_scene(&self, source: WindowId, space: SpaceId) -> DragScene {
        interaction_workflow::build_drag_scene(
            &self.stores.state,
            &self.stores.layout,
            source,
            space,
        )
    }

    fn refresh_active_drag_scene(&mut self) {
        let Some((window, session)) = self.stores.state.windows.drag() else {
            return;
        };
        let Some(space) = session.scene_space() else { return };
        let scene = self.drag_scene(window, space);
        let Some(session) = self.stores.state.windows.drag_on_mut(window) else {
            return;
        };
        let settings = &self.config.settings.drag_drop;
        session.replace_scene(window, settings, scene);
        session.resolve_preview(
            window,
            settings,
            drop_previews(
                window,
                &self.space_state,
                &self.stores.layout,
                &self.stores.state.workspaces,
                &self.config,
            ),
        );
    }

    #[cfg(test)]
    fn start_modifier_drag(&mut self, window: WindowId, source: DragSource, point: CGPoint) {
        let action = crate::common::config::MouseAction::Move;
        let session = Session::modifier(source, point, action, DragScene::default());
        self.stores.state.press_and_drag(window, MouseButton::Left, session.unwrap());
    }

    /// Moves the pointer of the current drag `dx` to the right.
    #[cfg(test)]
    fn nudge_drag(&mut self, dx: f64) {
        let (window, session) = self.stores.state.windows.drag_mut().unwrap();
        let point = CGPoint::new(session.pointer.x + dx, session.pointer.y);
        session.motion(
            window,
            &self.config.settings.drag_drop,
            crate::actor::drag::DragMotion { point },
        );
    }

    #[cfg(test)]
    fn ensure_active_drag(&mut self, wid: WindowId, frame: &CGRect) {
        if self.stores.state.windows.drag_on(wid).is_none() {
            let server_id = self.stores.state.windows.server_id(wid);
            let origin_space = self.best_space_for_window(frame, server_id);
            self.stores.state.press_and_drag(
                wid,
                MouseButton::Left,
                Session::native(
                    DragSource {
                        origin_frame: *frame,
                        last_frame: *frame,
                        origin_space,
                        current_space: origin_space,
                        tiled: true,
                    },
                    Default::default(),
                ),
            );
        }
    }

    fn best_space_for_window_state(&self, window: &WindowState) -> Option<SpaceId> {
        self.best_space_for_window(&window.frame_monotonic(), window.info.sys_id)
    }

    fn hidden_assigned_space_for_frame(
        &self,
        window_server_id: Option<WindowServerId>,
        _frame: &CGRect,
    ) -> Option<SpaceId> {
        let wsid = window_server_id?;
        let wid = self.stores.state.windows.tracked_window_id(wsid)?;
        let assigned_space = self.assigned_space_for_window_id(wid)?;
        if !self.is_space_active(assigned_space)
            || !self.window_in_non_active_workspace(assigned_space, wid)
        {
            return None;
        }

        Some(assigned_space)
    }

    fn hidden_assigned_space_for_window_id(&self, wid: WindowId) -> Option<SpaceId> {
        let window = self.stores.state.windows.window(wid)?;
        self.hidden_assigned_space_for_frame(window.info.sys_id, &window.frame_monotonic())
    }

    fn assigned_space_for_window_id(&self, wid: WindowId) -> Option<SpaceId> {
        self.stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .workspace_space(self.stores.state.windows().workspace_for_window(wid)?)
    }

    fn pending_target_space_for_window_server_id(&self, wsid: WindowServerId) -> Option<SpaceId> {
        let wid = self.stores.state.windows.tracked_window_id(wsid)?;
        // A transfer decides: a refused one the user has since moved owes nothing, even
        // though its last frame write is still pending below.
        if let Some(transfer) = self.stores.state.windows().record(wid)?.transfer() {
            return transfer
                .keeps_assignment(self.observed_space(wid))
                .then(|| self.assigned_space_for_window_id(wid))
                .flatten();
        }
        let target_frame = self.stores.state.tx.target(wsid)?;
        let assigned_space = self.assigned_space_for_window_id(wid)?;
        let target_space = self
            .hidden_assigned_space_for_frame(Some(wsid), &target_frame)
            .or_else(|| self.best_space_for_frame(&target_frame))?;
        (target_space == assigned_space).then_some(target_space)
    }

    fn reconcile_windows_in_authoritative_active_snapshot(
        &mut self,
        active_windows: &[(WindowServerId, Option<SpaceId>)],
        invalidated_spaces: &[SpaceId],
    ) {
        if self.refreshes_blocked() {
            self.defer_window_inventory_refresh();
            return;
        }

        let windows: Vec<_> = active_windows
            .iter()
            .filter_map(|&(wsid, observed_space)| {
                let wid = self.stores.state.windows.tracked_window_id(wsid)?;
                let authoritative_space =
                    self.stores.state.windows.window_server_space(wsid).or(observed_space)?;
                if self.stores.state.windows.native_fullscreen_record_for_window(wid).is_some()
                    || self.transfer_keeps_assignment(wsid, Some(authoritative_space))
                {
                    return None;
                }
                Some((wid, authoritative_space))
            })
            .collect();
        self.stores
            .layout
            .layout_engine
            .begin_native_reconcile(self.stores.state.windows(), &windows);
        for (wid, authoritative_space) in windows {
            let preserve_ordinal = self
                .assigned_space_for_window_id(wid)
                .is_some_and(|space| invalidated_spaces.contains(&space));
            self.reassign_window_to_authoritative_space(wid, authoritative_space, preserve_ordinal);
        }
        self.stores
            .layout
            .layout_engine
            .finish_native_reconcile(self.stores.state.windows());
    }

    #[cfg(test)]
    fn reconcile_windows_with_authoritative_spaces(&mut self) {
        let active_windows: Vec<_> = self
            .stores
            .state
            .windows
            .iter_windows()
            .filter_map(|(wid, state)| {
                let wsid = state.info.sys_id?;
                Some((wsid, self.authoritative_space_for_window_id(wid)))
            })
            .collect();
        self.reconcile_windows_in_authoritative_active_snapshot(&active_windows, &[])
    }

    fn current_reported_space_for_window_id(&self, wid: WindowId) -> Option<SpaceId> {
        self.stores
            .state
            .windows
            .server_id(wid)
            .and_then(|wsid| self.resolve_native_space(wsid, None))
    }

    fn authoritative_space_for_window_id(&self, wid: WindowId) -> Option<SpaceId> {
        self.current_reported_space_for_window_id(wid)
            .or_else(|| self.assigned_space_for_window_id(wid))
    }

    pub(crate) fn resolve_native_space(
        &self,
        wsid: WindowServerId,
        observation: Option<SpaceId>,
    ) -> Option<SpaceId> {
        if self.transfer_keeps_assignment(wsid, observation) {
            return observation.or_else(|| self.stores.state.windows.window_server_space(wsid));
        }
        let pending = self.pending_target_space_for_window_server_id(wsid);
        let live =
            if observation.is_none() || pending.is_some_and(|target| observation != Some(target)) {
                self.native.window_space(wsid)
            } else {
                None
            };
        let resolved =
            self.stores.state.windows.resolve_native_space(wsid, observation, pending, live);
        trace!(
            ?wsid,
            ?observation,
            ?pending,
            ?live,
            ?resolved,
            "Resolved native space"
        );
        resolved
    }

    fn best_space_for_window_id(&self, wid: WindowId) -> Option<SpaceId> {
        self.authoritative_space_for_window_id(wid).or_else(|| {
            self.stores
                .state
                .windows
                .window(wid)
                .and_then(|window| self.best_space_for_window_state(window))
        })
    }

    fn discovery_spaces_for_window(
        &self,
        wid: WindowId,
        native: Option<SpaceId>,
    ) -> (Option<SpaceId>, Option<SpaceId>) {
        let standing =
            if self.stores.state.windows.native_fullscreen_record_for_window(wid).is_some() {
                DiscoveryStanding::FullscreenRecorded
            } else if !self.stores.state.windows.contains_window(wid) {
                DiscoveryStanding::Placeholder
            } else {
                DiscoveryStanding::Admissible
            };
        let assigned = self.assigned_space_for_window_id(wid);
        let by_frame = Asked::new();
        let spaces = discovery_spaces(standing, native, assigned, || {
            by_frame.ask(|| {
                let window = self.stores.state.windows.window(wid)?;
                self.best_space_for_frame(&window.frame_monotonic()).filter(|space| {
                    self.is_space_active(*space)
                        || !window
                            .info
                            .sys_id
                            .is_some_and(|wsid| self.is_known_fullscreen_window(wsid))
                })
            })
        });
        #[cfg(feature = "roc-core")]
        let spaces = {
            use rift_core::topology::plain::Discovery;
            let question = Discovery {
                standing,
                native: native.map(Word::word),
                assigned: assigned.map(Word::word),
                by_frame: by_frame.fact(|space| space.map(Word::word)),
            };
            let roc = rift_core_roc::topology::discovery_spaces(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::TOPOLOGY,
                "discovery_spaces",
                Discovery::FACTS,
                &question,
                spaces,
                &(spaces.0.map(Word::word), spaces.1.map(Word::word)),
                roc,
                |(first, second)| {
                    let space = |word: Option<u64>| match word {
                        Some(word) => crate::roc_path::FromWord::from_word(word).map(Some),
                        None => Some(None),
                    };
                    Some((space(first)?, space(second)?))
                },
            )
        };
        spaces
    }

    pub(crate) fn geometry_space_for_window(
        &self,
        frame: &CGRect,
        window_server_id: Option<WindowServerId>,
    ) -> Option<SpaceId> {
        if let Some(wsid) = window_server_id
            && self.is_known_fullscreen_window(wsid)
        {
            return None;
        }

        if let Some(space) = self.hidden_assigned_space_for_frame(window_server_id, frame) {
            return Some(space);
        }

        self.best_space_for_frame(frame)
    }

    fn is_known_fullscreen_window(&self, wsid: WindowServerId) -> bool {
        self.stores.state.windows.is_window_server_id_native_fullscreen_suspended(wsid)
    }

    fn window_frame_on_known_screen(&self, wid: WindowId) -> Option<CGRect> {
        let frame = self.stores.state.windows.window(wid)?.frame_monotonic();
        self.screen_for_point(frame.mid()).map(|_| frame)
    }

    fn window_center_on_known_screen(&self, wid: WindowId) -> Option<CGPoint> {
        self.window_frame_on_known_screen(wid).map(|frame| frame.mid())
    }

    pub fn warp_mouse(&mut self, point: CGPoint) {
        let Some(input_tx) = self.communication_manager.input_tx.clone() else {
            return;
        };
        _ = input_tx.send(crate::actor::input::Request::Warp(point));
    }

    fn warp_mouse_to_space_center(&mut self, space: SpaceId) -> bool {
        let Some(screen) = self.space_state.screen_by_space(space) else {
            return false;
        };
        self.warp_mouse(screen.frame.mid());
        true
    }

    fn try_focus_or_warp_without_raise(
        &mut self,
        warp_space: Option<SpaceId>,
        focus_window: &mut Option<WindowId>,
    ) -> bool {
        if let Some(wid) = self.window_id_under_cursor() {
            *focus_window = Some(wid);
            return false;
        }
        if self.focus_untracked_window_under_cursor() {
            return true;
        }
        self.config.settings.mouse_follows_focus
            && warp_space.is_some_and(|space| self.warp_mouse_to_space_center(space))
    }

    fn insert_app_handle_for_window(
        &self,
        app_handles: &mut HashMap<pid_t, AppThreadHandle>,
        wid: WindowId,
    ) {
        if let Some(app) = self.app_manager.apps.get(&wid.pid) {
            app_handles.insert(wid.pid, app.handle.clone());
        }
    }

    fn expose_all_spaces(&mut self) {
        let spaces: Vec<SpaceId> = (self.screens_in_physical_order().into_iter())
            .filter_map(|screen| screen.space)
            .filter(|space| self.is_space_active(*space))
            .collect();
        let screens = &self.space_state.screens;
        let rule_space = |preferences: &[String]| {
            crate::sys::screen::resolve_display_preference(preferences, screens, |screen| {
                screen.space.is_some_and(|space| spaces.contains(&space))
            })
            .and_then(|screen| screen.space)
        };
        self.stores.layout.layout_engine.workspaces_mut().ensure_visible_spaces(
            &mut self.stores.state.windows_mut(),
            &spaces,
            screens.len(),
            rule_space,
        );
        for space in spaces {
            self.expose_space_if_known(space);
        }
    }

    fn window_is_standard(&self, id: WindowId) -> bool {
        self.stores.state.windows().is_admitted(id)
    }

    pub(crate) fn visible_spaces_for_layout(
        &self,
        include_inactive: bool,
    ) -> (Vec<SpaceId>, HashMap<SpaceId, CGRect>) {
        let visible_spaces_input: Vec<(SpaceId, CGRect)> = self
            .space_state
            .screens
            .iter()
            .filter_map(|screen| {
                let space = screen.space?;
                if !include_inactive && !self.is_space_active(space) {
                    return None;
                }
                Some((space, screen.frame))
            })
            .collect();

        let mut visible_space_frames = HashMap::default();
        for (space, frame) in &visible_spaces_input {
            visible_space_frames.insert(*space, *frame);
        }

        let visible_spaces = order_visible_spaces_by_position(
            visible_spaces_input.iter().map(|(space, frame)| (*space, frame.mid())),
        );

        (visible_spaces, visible_space_frames)
    }

    fn send_layout_event(&mut self, event: LayoutEvent) {
        // The engine normalizes the event itself (#688).
        // Discovery and title-rule refreshes share this effect boundary. Logical
        // assignment has already resolved the target, while native observations
        // continue to describe physical placement until membership catches up.
        if let LayoutEvent::WindowObserved(source, resolved) = &event {
            let window = resolved.info.window_id;
            let target = self
                .stores
                .layout
                .layout_engine
                .workspaces()
                .reading(self.stores.state.windows())
                .workspace_space(resolved.effects.workspace_id)
                .expect("a listed workspace has a Space");
            let record = self.stores.state.windows().record(window);
            // A transfer already under way is retried by the next snapshot.
            let needs_transfer = record.is_some_and(|record| {
                record.transfer().is_none()
                    && self
                        .stores
                        .state
                        .windows()
                        .native_space(window)
                        .map_or(*source != target, |space| space != target)
            });
            if needs_transfer {
                let outcome = self.request_window_transfer(window, target, None);
                self.apply_event_outcome(outcome);
            }
        }

        let focus_changed = matches!(
            &event,
            LayoutEvent::WindowFocused(_, window)
                if self.stores.layout.layout_engine.focused_window() != Some(*window)
        );
        let event_space = match &event {
            LayoutEvent::WindowFocused(space, _) | LayoutEvent::WindowAdded(space, _) => {
                Some(*space)
            }
            LayoutEvent::WindowRemoved(wid)
            | LayoutEvent::WindowRemovedPreserveFloating(wid)
            | LayoutEvent::WindowSuspended(wid) => self.assigned_space_for_window_id(*wid),
            _ => None,
        };
        let focus_desktop = matches!(
            event,
            LayoutEvent::WindowRemoved(wid)
                if self.stores.layout.layout_engine.focused_window() == Some(wid)
        );
        self.prepare_refocus_before_removal(&event);
        let event_clone = event.clone();
        let layout_outcome = self
            .stores
            .layout
            .layout_engine
            .handle_event(&mut self.stores.state.windows_mut(), event);
        let mut response = layout_outcome.response;
        let crate::model::app_rules::AppRuleOutcome { frame, workspace_focus } =
            layout_outcome.app_rules;
        let (placements, resizes) = match frame {
            rift_core::placement::RuleFrame::Place(placement) => (vec![placement], vec![]),
            rift_core::placement::RuleFrame::Resize(resize) => (vec![], vec![resize]),
            rift_core::placement::RuleFrame::Keep => (vec![], vec![]),
        };
        self.apply_app_rule_placements(placements);
        self.apply_app_rule_resizes(resizes);
        let workspace_switch_space = workspace_focus.map(|request| request.space);
        if let Some(request) = workspace_focus {
            self.store_current_floating_positions(request.space);
            self.workspace_switch_manager
                .start_workspace_switch(WorkspaceSwitchOrigin::Auto);
            response = self.stores.layout.layout_engine.activate_workspace(
                &mut self.stores.state.windows_mut(),
                request.space,
                request.workspace,
                Some(request.window),
            );
        }
        if focus_changed && let Some(input_tx) = &self.communication_manager.input_tx {
            _ = input_tx.send(crate::actor::input::Request::HideOnFocus);
        }
        // Upstream's engine reports an added window as a change (#688); ours arranges where the
        // admission that added it asks to (once per Space), as before, not once per window.
        let geometry_changed =
            response.changed && !matches!(event_clone, LayoutEvent::WindowAdded(..));
        self.prepare_refocus_after_layout_event(&event_clone);
        self.handle_layout_response(response, workspace_switch_space);
        if geometry_changed
            && (self.may(Initiative::Arrange)
                || matches!(event_clone, LayoutEvent::WindowRemoved(_)))
        {
            self.update_layout_or_warn(
                &HeldCameras::none(),
                workspace_switch_space.is_some(),
                workspace_switch_space.or(event_space),
            );
            self.refresh_active_drag_scene();
        }
        if !geometry_changed && let Some(space) = event_space {
            LayoutManager::refresh_stack_tabs(self, space);
        }
        if matches!(
            event_clone,
            LayoutEvent::WindowRemoved(_)
                | LayoutEvent::WindowRemovedPreserveFloating(_)
                | LayoutEvent::WindowSuspended(_)
                | LayoutEvent::AppClosed(_)
        ) {
            self.maybe_send_menu_update();
        }
        if focus_desktop && let Some(space) = self.workspace_command_space() {
            self.focus_desktop_if_active_workspace_empty(space);
        }
        for space in self.space_state.iter_known_spaces() {
            self.stores.layout.layout_engine.debug_tree_desc(
                self.stores.state.windows(),
                space,
                "after event",
                false,
            );
        }
    }

    fn apply_app_rule_placements(
        &mut self,
        placements: Vec<crate::model::app_rules::AppRulePlacement>,
    ) {
        for placement in placements {
            let Some(window) = self.stores.state.windows.window(placement.window) else {
                continue;
            };
            let frame = if matches!(placement.position, rift_core::rules::Position::At(_)) {
                let Some(screen) = self.space_state.screen_by_space(placement.space) else {
                    warn!(
                        window = ?placement.window,
                        space = ?placement.space,
                        "could not apply app-rule position without screen geometry"
                    );
                    continue;
                };
                placement.resolve_frame(window.frame_monotonic(), screen.frame)
            } else {
                placement.resolve_frame(window.frame_monotonic(), CGRect::default())
            };

            self.stores.state.windows.clear_floating_display_geometry(placement.window);
            if let Some(workspace) = self
                .stores
                .layout
                .layout_engine
                .workspaces()
                .reading(self.stores.state.windows())
                .assigned_on(placement.space, placement.window)
                && self.stores.layout.layout_engine.workspaces().workspaces[workspace].layout_mode()
                    == crate::common::config::LayoutMode::Floating
            {
                self.stores.layout.layout_engine.store_floating_position(
                    workspace,
                    placement.window,
                    frame,
                );
            }
            self.place_window(placement.window, frame);
        }
    }

    fn apply_app_rule_resizes(&mut self, resizes: Vec<crate::model::app_rules::AppRuleResize>) {
        for resize in resizes {
            let Some(window) = self.stores.state.windows.window(resize.window) else {
                continue;
            };
            let Some(screen) = self.space_state.screen_by_space(resize.space) else {
                warn!(
                    window = ?resize.window,
                    space = ?resize.space,
                    "could not apply app-rule resize without screen geometry"
                );
                continue;
            };
            let old_frame = window.frame_monotonic();
            let mut new_frame = old_frame;
            if let Some(width) = resize.size.w {
                new_frame.size.width = width;
            }
            if let Some(height) = resize.size.h {
                new_frame.size.height = height;
            }
            self.stores.layout.layout_engine.apply_app_rule_resize(
                self.stores.state.windows(),
                resize,
                old_frame,
                new_frame,
                screen.frame,
                Some(screen.display_uuid.as_str()),
            );
        }
    }

    fn sync_native_admission(&mut self, wid: WindowId) {
        let Some(window) = self.stores.state.windows.window(wid) else {
            return;
        };
        let entry = window
            .info
            .sys_id
            .and_then(|id| self.transient_focus.windows.get(&id))
            .map(|t| (transient_origin(t.native), t.pid));
        let exempt = Asked::new();
        let transient = rift_core::lifecycle::is_native_transient(entry, wid.pid, || {
            exempt.ask(|| crate::sys::app::is_ibkr_desktop_dialog(&window.info))
        });
        #[cfg(feature = "roc-core")]
        let transient = {
            use rift_core::lifecycle::plain::NativeTransient;
            let question = NativeTransient {
                entry: entry.map(|(origin, pid)| (origin, pid.word())),
                owner: wid.pid.word(),
                exempt: exempt.fact(|exempt| exempt),
            };
            let roc = rift_core_roc::lifecycle::is_native_transient(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::LIFECYCLE,
                "is_native_transient",
                NativeTransient::FACTS,
                &question,
                transient,
                &transient,
                roc,
                Some,
            )
        };
        if let Some(Transition::Suspended(..)) =
            self.stores.state.windows.set_native_transient(wid, transient)
        {
            self.send_layout_event(LayoutEvent::WindowSuspended(wid));
        }
    }

    fn observe_transient_lifecycle(&mut self, event: &Event) {
        let departure = match *event {
            Event::WindowDestroyed(wid) => Departure::Destroyed(
                self.stores.state.windows().record(wid).and_then(|w| w.window_server_id()),
            ),
            Event::WindowClosed(id) => Departure::Closed(id),
            Event::ApplicationTerminated(pid) | Event::ApplicationThreadTerminated(pid) => {
                Departure::AppGone(pid)
            }
            Event::WindowServerHidden(id) | Event::WindowServerUnhidden(id) => {
                self.transient_focus
                    .visibility(id, matches!(event, Event::WindowServerUnhidden(_)));
                return;
            }
            _ => return,
        };
        self.transient_focus.windows.retain(|&id, t| {
            let origin = transient_origin(t.native);
            let keeps = rift_core::lifecycle::keeps_transient(departure, id, origin, t.pid);
            #[cfg(feature = "roc-core")]
            let keeps = {
                use rift_core::lifecycle::plain::KeepsTransient;
                let question = KeepsTransient {
                    departure: match departure {
                        Departure::Destroyed(gone) => Departure::Destroyed(gone.map(Word::word)),
                        Departure::Closed(gone) => Departure::Closed(gone.word()),
                        Departure::AppGone(pid) => Departure::AppGone(pid.word()),
                    },
                    id: id.word(),
                    origin,
                    owner: t.pid.word(),
                };
                let roc = Ok(rift_core_roc::lifecycle::keeps_transient(question));
                crate::roc_path::decided(
                    &crate::roc_path::LIFECYCLE,
                    "keeps_transient",
                    KeepsTransient::FACTS,
                    &question,
                    keeps,
                    &keeps,
                    roc,
                    Some,
                )
            };
            keeps
        });
    }

    fn transient_blocks_mouse_focus(&self) -> bool {
        self.transient_focus.windows.iter().any(|(id, t)| {
            t.visible
                && self.main_window_tracker.is_globally_frontmost(t.pid)
                && self.active_spaces.contains(&t.space)
                // A rule-admitted AXDialog window is managed content. Its guard
                // entry comes from the heuristic the rule overrode, so it must
                // not disable focus-follows-mouse. Native transients always block.
                && (t.native
                    || self
                        .stores.state
                        .windows
                        .tracked_window_id(*id)
                        .is_none_or(|wid| !self.stores.state.windows().is_admitted(wid)))
        })
    }

    // Returns true if the window should be raised on mouse over considering
    // active workspace membership and potential occlusion of floating windows above it.
    pub(crate) fn should_raise_on_mouse_over(&self, wid: WindowId, space: Option<SpaceId>) -> bool {
        use rift_core::focus::{Hovered, MouseRaise, Unraised};
        let window = self.stores.state.windows.window(wid).map(|window| Hovered {
            frame: plain_rect(window.frame_monotonic()),
            server: window.info.sys_id.map(|wsid| wsid.as_u32()),
        });
        let facts = AskedRaise::new(RaiseQuery { reactor: self, window: wid });
        let raise = rift_core::focus::mouse_raise(window, space, &facts);
        #[cfg(feature = "roc-core")]
        let raise = {
            use rift_core::focus::plain::Raise;
            let question = facts.plain(window, space);
            let roc = rift_core_roc::focus::mouse_raise(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "mouse_raise",
                Raise::FACTS,
                &question,
                raise,
                &raise,
                roc,
                Some,
            )
        };
        match raise {
            MouseRaise::Raise => true,
            MouseRaise::Skip(why) => {
                match why {
                    Unraised::OutsideAdmission => trace!(
                        ?wid,
                        "Skipping mouse focus for a window outside admission policy"
                    ),
                    Unraised::NoSpace => {
                        trace!(?wid, "Skipping mouse focus without a resolved space")
                    }
                    Unraised::InactiveSpace => {
                        trace!(?wid, ?space, "Skipping mouse focus on an inactive space")
                    }
                    Unraised::OutsideActiveWorkspace => {
                        trace!("Ignoring mouse over window {:?} - not in active workspace", wid)
                    }
                    Unraised::Unknown | Unraised::BuriesFloater => {}
                }
                false
            }
        }
    }

    fn process_windows_for_app_rules(
        &mut self,
        window_ids: Vec<WindowId>,
        app_info: AppInfo,
        reapply_effects: bool,
    ) {
        if window_ids.is_empty() {
            return;
        }

        let run = if reapply_effects {
            RuleRun::Reapply
        } else {
            RuleRun::Admission
        };
        let (reconcilable, spaces, active) =
            (AskedAbout::new(), AskedAbout::new(), AskedAbout::new());
        let targets = rift_core::lifecycle::rule_targets(
            &window_ids,
            run,
            |wid| {
                reconcilable.ask(wid, |wid| {
                    self.stores.state.windows().can_reconcile_admission(wid)
                })
            },
            |wid| {
                spaces.ask(wid, |wid| {
                    self.assigned_space_for_window_id(wid)
                        .or_else(|| self.best_space_for_window_id(wid))
                })
            },
            |space| active.ask(space, |space| self.is_space_active(space)),
        );
        #[cfg(feature = "roc-core")]
        let targets = {
            use rift_core::lifecycle::plain::RuleTargets;
            let question = RuleTargets {
                windows: window_ids.iter().map(|&wid| wid.word()).collect(),
                run,
                reconcilable: reconcilable.answers(Word::word, |open| open),
                spaces: spaces.answers(Word::word, |space| space.map(Word::word)),
                active: active.answers(Word::word, |active| active),
            };
            let answer: Vec<(u64, Vec<u64>)> = targets
                .iter()
                .map(|(space, wids)| (space.word(), wids.iter().map(|&wid| wid.word()).collect()))
                .collect();
            let roc = rift_core_roc::lifecycle::rule_targets(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::LIFECYCLE,
                "rule_targets",
                RuleTargets::FACTS,
                &question,
                targets,
                &answer,
                roc,
                |roc| {
                    use crate::roc_path::FromWord;
                    roc.into_iter()
                        .map(|(space, windows)| {
                            let windows = windows.into_iter().map(FromWord::from_word);
                            Some((FromWord::from_word(space)?, windows.collect::<Option<_>>()?))
                        })
                        .collect()
                },
            )
        };

        let visible: Vec<_> = self.iter_active_spaces().collect();
        for (space, wids) in targets {
            let mut windows_needing_layout_refresh = Vec::new();

            for wid in &wids {
                let (previous_workspace, was_floating, was_ignored) = {
                    let engine = &self.stores.layout.layout_engine;
                    (
                        self.stores
                            .layout
                            .layout_engine
                            .workspaces()
                            .reading(self.stores.state.windows())
                            .assigned_on(space, *wid),
                        engine.is_window_floating(*wid),
                        self.stores.state.windows.manage_override(*wid) == Some(false),
                    )
                };
                let (effects, removal) = window_discovery::assign_window(
                    &mut self.stores.state,
                    &mut self.stores.layout,
                    *wid,
                    crate::model::virtual_workspace::WorkspaceContext { space, visible: &visible },
                    Some(&app_info),
                    reapply_effects,
                );
                if let Some(event) = removal {
                    self.send_layout_event(event);
                }
                if let Some(assignment) = effects {
                    let outcome = rift_core::lifecycle::RuleOutcome {
                        workspace_before: previous_workspace,
                        workspace: assignment.workspace_id,
                        floating_before: was_floating,
                        floating: assignment.should_float(was_floating),
                        was_ignored,
                        unavailable: self.stores.state.windows.is_temporarily_unavailable(*wid),
                    };
                    let refreshes = rift_core::lifecycle::rule_refreshes_layout(run, &outcome);
                    #[cfg(feature = "roc-core")]
                    let refreshes = {
                        use rift_core::lifecycle::RuleOutcome;
                        use rift_core::lifecycle::plain::RuleRefresh;
                        let question = RuleRefresh {
                            run,
                            outcome: RuleOutcome {
                                workspace_before: outcome.workspace_before.map(Word::word),
                                workspace: outcome.workspace.word(),
                                floating_before: outcome.floating_before,
                                floating: outcome.floating,
                                was_ignored: outcome.was_ignored,
                                unavailable: outcome.unavailable,
                            },
                        };
                        let roc = Ok(rift_core_roc::lifecycle::rule_refreshes_layout(question));
                        crate::roc_path::decided(
                            &crate::roc_path::LIFECYCLE,
                            "rule_refreshes_layout",
                            RuleRefresh::FACTS,
                            &question,
                            refreshes,
                            &refreshes,
                            roc,
                            Some,
                        )
                    };
                    if refreshes {
                        windows_needing_layout_refresh.push((*wid, assignment));
                    }
                }
            }

            if windows_needing_layout_refresh.is_empty() {
                continue;
            }

            for (wid, effects) in windows_needing_layout_refresh {
                let Some(window) = self.stores.state.windows.window(wid) else {
                    continue;
                };
                self.send_layout_event(LayoutEvent::WindowObserved(space, ResolvedWindow {
                    info: window.layout_info(wid),
                    effects,
                }));
            }
        }
    }

    fn sole_admitted_window(&self, pid: pid_t) -> Option<WindowId> {
        let mut windows = self
            .stores
            .state
            .windows
            .window_ids_for_pid(pid)
            .filter(|wid| self.stores.state.windows().is_admitted(*wid));
        let window = windows.next()?;
        windows.next().is_none().then_some(window)
    }

    fn auto_switch_to_window_workspace(&mut self, window: WindowId) -> EventOutcome {
        let Some((space, workspace)) = self.auto_switch_target(window) else {
            return EventOutcome::no_change();
        };
        debug!(
            ?workspace,
            pid = window.pid,
            "Auto-switching to focused window's workspace"
        );
        self.store_current_floating_positions(space);
        self.workspace_switch_manager
            .start_workspace_switch(WorkspaceSwitchOrigin::Auto);
        let response = self.stores.layout.layout_engine.activate_workspace(
            &mut self.stores.state.windows_mut(),
            space,
            workspace,
            Some(window),
        );
        EventOutcome::layout_changed().with_layout_response(response, Some(space))
    }

    /// Whether an activation of `window` follows it to its workspace, and where: its space and
    /// workspace, when that is not the active one and nothing says not to.
    fn auto_switch_target(
        &self,
        window: WindowId,
    ) -> Option<(SpaceId, crate::model::VirtualWorkspaceId)> {
        let pid = window.pid;
        let facts = AskedActivation::new(ActivationQuery { reactor: self, window });
        let follow = rift_core::focus::activation_follow(&facts);
        #[cfg(feature = "roc-core")]
        let follow = {
            use rift_core::focus::plain::Activation;
            let question = facts.plain();
            let answer = match &follow {
                Follow::To(space, workspace) => Follow::To(space.word(), workspace.word()),
                Follow::Stay(why) => Follow::Stay(match why {
                    Stay::NotStandard => Stay::NotStandard,
                    Stay::Unavailable => Stay::Unavailable,
                    Stay::NoSpace => Stay::NoSpace,
                    Stay::NoWorkspace => Stay::NoWorkspace,
                    Stay::AlreadyActive => Stay::AlreadyActive,
                    Stay::PendingWindow => Stay::PendingWindow,
                    Stay::Mode(axis) => Stay::Mode(axis.map(Word::word)),
                    Stay::FullscreenActive => Stay::FullscreenActive,
                    Stay::Unmanageable(wsid) => Stay::Unmanageable(wsid.word()),
                    Stay::NoBundleId => Stay::NoBundleId,
                    Stay::Blacklisted => Stay::Blacklisted,
                }),
            };
            let roc = rift_core_roc::focus::activation_follow(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "activation_follow",
                Activation::FACTS,
                &question,
                follow,
                &answer,
                roc,
                |roc| {
                    use crate::roc_path::FromWord;
                    Some(match roc {
                        Follow::To(space, workspace) => {
                            Follow::To(FromWord::from_word(space)?, FromWord::from_word(workspace)?)
                        }
                        Follow::Stay(why) => Follow::Stay(match why {
                            Stay::NotStandard => Stay::NotStandard,
                            Stay::Unavailable => Stay::Unavailable,
                            Stay::NoSpace => Stay::NoSpace,
                            Stay::NoWorkspace => Stay::NoWorkspace,
                            Stay::AlreadyActive => Stay::AlreadyActive,
                            Stay::PendingWindow => Stay::PendingWindow,
                            Stay::Mode(axis) => {
                                Stay::Mode(axis.try_map(crate::roc_path::window_of_word)?)
                            }
                            Stay::FullscreenActive => Stay::FullscreenActive,
                            Stay::Unmanageable(wsid) => {
                                Stay::Unmanageable(FromWord::from_word(wsid)?)
                            }
                            Stay::NoBundleId => Stay::NoBundleId,
                            Stay::Blacklisted => Stay::Blacklisted,
                        }),
                    })
                },
            )
        };
        match follow {
            Follow::To(space, workspace) => Some((space, workspace)),
            Follow::Stay(why) => {
                match why {
                    Stay::Mode(mode) => {
                        debug!(pid, "mode-gate: discarded activation follow during {mode:?}")
                    }
                    Stay::FullscreenActive => debug!(
                        pid,
                        "Skipping auto workspace switch: the active space is fullscreen"
                    ),
                    Stay::Unmanageable(wsid) => debug!(
                        ?wsid,
                        pid,
                        "Skipping auto workspace switch: the activated window is not manageable"
                    ),
                    Stay::Blacklisted => debug!(
                        pid,
                        "Blacklisted for auto-focus workspace switching, ignoring activation"
                    ),
                    Stay::NotStandard
                    | Stay::Unavailable
                    | Stay::NoSpace
                    | Stay::NoWorkspace
                    | Stay::AlreadyActive
                    | Stay::PendingWindow
                    | Stay::NoBundleId => {}
                }
                None
            }
        }
    }

    fn handle_layout_response(
        &mut self,
        response: layout::EventResponse,
        workspace_switch_space: Option<SpaceId>,
    ) {
        let workspace_switch_space = response.workspace_space.or(workspace_switch_space);
        if let Some(space) = response.workspace_space {
            self.activate_display(space);
        }
        if !self.may(Initiative::SwitchWorkspaceFocus) {
            self.workspace_switch_manager.mark_workspace_switch_inactive();
            return;
        }

        if !response.changed
            && let Some(window) = response.focus_window
        {
            if let Some(space) =
                workspace_switch_space.or_else(|| self.best_space_for_window_id(window))
            {
                LayoutManager::refresh_stack_tabs(self, space);
            }
        }

        let mut pending_refocus_space =
            match std::mem::replace(&mut self.refocus_manager.refocus_state, RefocusState::None) {
                RefocusState::Pending(space) => Some(space),
                RefocusState::None => None,
            };
        let layout::EventResponse {
            changed: _,
            raise_windows,
            mut focus_window,
            boundary_hit,
            ..
        } = response;

        if let Some(space) = workspace_switch_space
            && matches!(
                self.workspace_switch_manager.workspace_switch_state,
                WorkspaceSwitchState::Active(_)
            )
        {
            focus_window = self.visible_focus_candidate_in_active_workspace(space, focus_window);
        }

        if let Some(dir) = boundary_hit
            && self.config.settings.layout.scrolling.gestures.propagate_to_workspace_swipe
        {
            let invert = self.config.settings.layout.scrolling.gestures.invert_horizontal;
            let next = match dir {
                Direction::Left => Some(invert),
                Direction::Right => Some(!invert),
                _ => None,
            };
            if let (Some(next), Some(space)) = (
                next,
                workspace_switch_space.or_else(|| self.command_context_space()),
            ) {
                self.swipe_workspace(
                    space,
                    Some(self.config.settings.gestures.skip_empty),
                    next,
                    self.config
                        .settings
                        .gestures
                        .haptics_enabled
                        .then_some(self.config.settings.gestures.haptic_pattern),
                );
                return;
            }
        }

        let original_focus = focus_window;

        let mut focus_quiet = workspace_switch_space.map_or(Quiet::No, |_| Quiet::Yes);

        let handled_without_raise = if raise_windows.is_empty() && focus_window.is_none() {
            // An active switch alone is not a focus request. Only its explicit
            // response may choose fallback focus; later observations must not
            // reactivate the window beneath the old cursor.
            if let Some(space) = workspace_switch_space
                && matches!(
                    self.workspace_switch_manager.workspace_switch_state,
                    WorkspaceSwitchState::Active(_)
                )
            {
                if let Some(wid) = self.window_id_under_cursor().filter(|wid| {
                    self.assigned_space_for_window_id(*wid) == Some(space)
                        && self
                            .stores
                            .layout
                            .layout_engine
                            .workspaces()
                            .reading(self.stores.state.windows())
                            .is_window_in_active_workspace(space, *wid)
                }) {
                    // Avoid duplicate focus events for the already focused window.
                    if self.main_window() != Some(wid) {
                        focus_window = Some(wid);
                    }
                    false
                } else if self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .windows_in_active_workspace(self.stores.state.windows(), space)
                    .is_empty()
                {
                    self.focus_desktop_if_active_workspace_empty(space)
                } else {
                    self.try_focus_or_warp_without_raise(Some(space), &mut focus_window)
                }
            } else if let Some(space) = pending_refocus_space.take() {
                // Automatic fallback focus must not become a user workspace activation
                // if its raise completes after another workspace has been selected.
                focus_quiet = Quiet::Yes;
                let selected = self
                    .stores
                    .layout
                    .layout_engine
                    .selected_window(self.stores.state.windows(), space);
                if let Some(wid) = self.visible_focus_candidate_in_active_workspace(space, selected)
                {
                    focus_window = Some(wid);
                    false
                } else if self.may(Initiative::WarpFocus) {
                    self.try_focus_or_warp_without_raise(Some(space), &mut focus_window)
                } else {
                    false
                }
            } else {
                false
            }
        } else {
            false
        };

        if let Some(wid) = focus_window
            && let Some(state) = self.stores.state.windows.window(wid)
            && state.info.sys_id.is_some()
        {
            let best_space = self.best_space_for_window_state(state);
            if self.stores.state.windows.is_temporarily_unavailable(wid) {
                focus_window = None;
                if let Some(space) = workspace_switch_space
                    && self.may(Initiative::WarpFocus)
                {
                    let _ = self.try_focus_or_warp_without_raise(Some(space), &mut focus_window);
                }
            } else if !best_space.is_some_and(|space| self.is_space_active(space)) {
                focus_window = None;
            }
        }

        if let Some(space) = pending_refocus_space {
            if focus_window.is_some() {
                // A newer focus intent supersedes the refocus: discarded, not replayed later.
                debug!(
                    ?space,
                    ?focus_window,
                    "refocus: superseded by an explicit focus; discarded"
                );
            } else if matches!(self.refocus_manager.refocus_state, RefocusState::None) {
                // Not superseded, only not handled by this response (it raised windows).
                self.refocus_manager.refocus_state = RefocusState::Pending(space);
            }
        }

        if raise_windows.is_empty() && focus_window.is_none() {
            if handled_without_raise {
                self.workspace_switch_manager.mark_workspace_switch_inactive();
            }
            return;
        }

        let mut app_handles = HashMap::default();
        for &wid in raise_windows.iter() {
            self.insert_app_handle_for_window(&mut app_handles, wid);
        }

        // Refocus after removal can select a survivor even when the layout
        // response had no focus target. Include its app so the raise manager
        // can deliver the focus request.
        for wid in original_focus.into_iter().chain(focus_window) {
            self.insert_app_handle_for_window(&mut app_handles, wid);
        }

        let raise_windows: Vec<WindowId> = raise_windows
            .into_iter()
            .filter(|wid| self.is_window_on_active_space(*wid))
            .collect();
        let focus_window = focus_window.filter(|wid| self.is_window_on_active_space(*wid));
        if let Some(space) = workspace_switch_space {
            self.stores.layout.layout_engine.commit_workspace_focus(
                &mut self.stores.state.windows_mut(),
                space,
                focus_window,
            );
        }
        let mut windows_by_app_and_screen = HashMap::default();
        for &wid in &raise_windows {
            windows_by_app_and_screen
                .entry((wid.pid, self.best_space_for_window_id(wid)))
                .or_insert(vec![])
                .push(wid);
        }
        let focus_window_with_warp = focus_window.map(|wid| {
            let warp = if matches!(
                self.workspace_switch_manager.owed_warp,
                Some(OwedWarp::Display(_))
            ) || (self.config.settings.mouse_follows_focus
                && (matches!(
                    self.workspace_switch_manager.workspace_switch_state,
                    WorkspaceSwitchState::Active(_)
                ) || self.assigned_space_for_window_id(wid).is_some_and(|space| {
                    self.stores
                        .layout
                        .layout_engine
                        .active_layout_mode_at(self.stores.state.windows(), space)
                        == crate::layout_engine::SpaceLayout::Shows(
                            crate::common::config::LayoutMode::Scrolling,
                        )
                }))) {
                // Scrolling resolves against the destination; workspace switches stay deferred.
                self.workspace_switch_manager.owe_focus_warp();
                None
            } else if self.config.settings.mouse_follows_focus {
                self.window_center_on_known_screen(wid)
            } else {
                None
            };
            (wid, warp)
        });

        let msg = raise_manager::Event::RaiseRequest(RaiseRequest {
            raise_windows: windows_by_app_and_screen.into_values().collect(),
            focus_window: focus_window_with_warp,
            app_handles,
            focus_quiet,
        });

        if let Err(e) = self.communication_manager.raise_manager_tx.try_send(msg) {
            warn!("Failed to send raise request to raise manager: {}", e);
        }
    }

    pub(crate) fn window_id_under_cursor(&self) -> Option<WindowId> {
        self.tracked_window_under_cursor().map(|(_, wid)| wid)
    }

    fn window_server_id_under_cursor(&self) -> Option<WindowServerId> {
        self.native.window_under_cursor()
    }

    fn tracked_window_under_cursor(&self) -> Option<(WindowServerId, WindowId)> {
        let wsid = self.window_server_id_under_cursor()?;
        let wid = self.stores.state.windows.tracked_window_id(wsid)?;
        Some((wsid, wid))
    }

    fn activation_from_unmanageable_window(&self, pid: pid_t) -> Option<WindowServerId> {
        let (wsid, wid) = self.tracked_window_under_cursor()?;
        self.stores.state.windows.window(wid)?;
        (wid.pid == pid && !self.stores.state.windows().is_admitted(wid)).then_some(wsid)
    }

    fn focus_untracked_window_under_cursor(&mut self) -> bool {
        // The fallback exists for ordinary application windows intentionally outside Rift's
        // model; system surfaces must never be made key because the pointer crossed them.
        let under_cursor = self.window_server_id_under_cursor();
        let (tracked, known) = (Asked::new(), Asked::new());
        let decision = rift_core::focus::untracked_focus(
            under_cursor,
            |wsid| tracked.ask(|| self.stores.state.windows.tracked_window_id(wsid).is_some()),
            |wsid| {
                known.ask(|| {
                    self.stores
                        .state
                        .windows
                        .get_window_server_info(wsid)
                        .or_else(|| window_server::get_window(wsid))
                        .map(|info| (info.layer, info.pid))
                })
            },
        );
        #[cfg(feature = "roc-core")]
        let decision = {
            use rift_core::focus::plain::Untracked;
            let question = Untracked {
                under_cursor: under_cursor.map(Word::word),
                tracked: tracked.fact(|tracked| tracked),
                known: known.fact(|known| known.map(|(layer, pid)| (layer, pid.word()))),
            };
            let answer = match decision {
                UntrackedFocus::Nothing => UntrackedFocus::Nothing,
                UntrackedFocus::SystemSurface { layer, window } => {
                    UntrackedFocus::SystemSurface { layer, window: window.word() }
                }
                UntrackedFocus::MakeKey(pid, window) => {
                    UntrackedFocus::MakeKey(pid.word(), window.word())
                }
            };
            let roc = rift_core_roc::focus::untracked_focus(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "untracked_focus",
                Untracked::FACTS,
                &question,
                decision,
                &answer,
                roc,
                |roc| {
                    use crate::roc_path::FromWord;
                    Some(match roc {
                        UntrackedFocus::Nothing => UntrackedFocus::Nothing,
                        UntrackedFocus::SystemSurface { layer, window } => {
                            UntrackedFocus::SystemSurface {
                                layer,
                                window: FromWord::from_word(window)?,
                            }
                        }
                        UntrackedFocus::MakeKey(pid, window) => UntrackedFocus::MakeKey(
                            FromWord::from_word(pid)?,
                            FromWord::from_word(window)?,
                        ),
                    })
                },
            )
        };
        match decision {
            UntrackedFocus::Nothing => false,
            UntrackedFocus::SystemSurface { layer, window: wsid } => {
                trace!(?wsid, layer, "Skipping non-application surface under cursor");
                false
            }
            UntrackedFocus::MakeKey(pid, wsid) => window_server::make_key_window(pid, wsid).is_ok(),
        }
    }

    fn focus_desktop_if_active_workspace_empty(&mut self, space: SpaceId) -> bool {
        let active = self.is_space_active(space);
        let workspace_empty = Asked::new();
        let focuses = rift_core::focus::focuses_desktop(active, || {
            workspace_empty.ask(|| {
                self.stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .windows_in_active_workspace(self.stores.state.windows(), space)
                    .is_empty()
            })
        });
        #[cfg(feature = "roc-core")]
        let focuses = {
            use rift_core::focus::plain::Desktop;
            let question = Desktop {
                active,
                workspace_empty: workspace_empty.fact(|empty| empty),
            };
            let roc = rift_core_roc::focus::focuses_desktop(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "focuses_desktop",
                Desktop::FACTS,
                &question,
                focuses,
                &focuses,
                roc,
                Some,
            )
        };
        if !focuses {
            return false;
        }
        let Some(screen) = self.space_state.screen_by_space(space) else {
            return false;
        };
        if !window_server::focus_desktop_window(screen) {
            return false;
        }

        self.stores.layout.layout_engine.commit_workspace_focus(
            &mut self.stores.state.windows_mut(),
            space,
            None,
        );
        true
    }

    fn last_focused_window_in_space(&self, space: SpaceId) -> Option<WindowId> {
        let active_workspace = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .active_workspace(space)?;
        let wid = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .last_focused_window(space, active_workspace)?;
        let window = self.stores.state.windows.window(wid)?;

        if self.best_space_for_window_id(wid)? != space {
            return None;
        }
        if window
            .info
            .sys_id
            .is_some_and(|wsid| !self.stores.state.windows.is_window_visible(wsid))
        {
            return None;
        }
        Some(wid)
    }

    fn visible_focus_candidate_in_active_workspace(
        &self,
        space: SpaceId,
        preferred: Option<WindowId>,
    ) -> Option<WindowId> {
        let is_visible_in_space = |wid: WindowId| {
            let Some(window) = self.stores.state.windows.window(wid) else {
                return false;
            };
            window.info.sys_id.is_some()
                && !self.stores.state.windows.is_temporarily_unavailable(wid)
                && self.best_space_for_window_id(wid) == Some(space)
                && self
                    .stores
                    .layout
                    .layout_engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .is_window_in_active_workspace(space, wid)
        };

        let (last_focused, in_workspace, visible) = (Asked::new(), Asked::new(), AskedAbout::new());
        let candidate = rift_core::focus::focus_candidate(
            preferred,
            || last_focused.ask(|| self.last_focused_window_in_space(space)),
            || {
                in_workspace.ask(|| {
                    self.stores
                        .layout
                        .layout_engine
                        .workspaces()
                        .reading(self.stores.state.windows())
                        .windows_in_active_workspace(self.stores.state.windows(), space)
                })
            },
            |wid| visible.ask(wid, is_visible_in_space),
        );
        #[cfg(feature = "roc-core")]
        let candidate = {
            use rift_core::focus::plain::Candidate;
            let question = Candidate {
                preferred: preferred.map(Word::word),
                last_focused: last_focused.fact(|last| last.map(Word::word)),
                in_workspace: in_workspace
                    .fact(|windows| windows.into_iter().map(Word::word).collect()),
                visible: visible.answers(Word::word, |shown| shown),
            };
            let roc = rift_core_roc::focus::focus_candidate(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "focus_candidate",
                Candidate::FACTS,
                &question,
                candidate,
                &candidate.map(Word::word),
                roc,
                |roc| match roc {
                    Some(word) => crate::roc_path::FromWord::from_word(word).map(Some),
                    None => Some(None),
                },
            )
        };
        candidate
    }

    fn request_refocus_if_hidden(&mut self, space: SpaceId, window_id: WindowId) {
        // Membership refreshes also observe unfocused windows on inactive
        // workspaces. Only hidden focus needs a replacement; otherwise this
        // would activate that display's selection and warp the cursor back.
        let (main, focused) = (
            self.main_window(),
            self.stores.layout.layout_engine.focused_window(),
        );
        let in_inactive_workspace = Asked::new();
        let hides = rift_core::focus::hides_focus(window_id, main, focused, || {
            in_inactive_workspace.ask(|| self.window_in_non_active_workspace(space, window_id))
        });
        #[cfg(feature = "roc-core")]
        let hides = {
            use rift_core::focus::plain::Hides;
            let question = Hides {
                window: window_id.word(),
                main: main.map(Word::word),
                focused: focused.map(Word::word),
                in_inactive_workspace: in_inactive_workspace.fact(|inactive| inactive),
            };
            let roc = rift_core_roc::focus::hides_focus(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "hides_focus",
                Hides::FACTS,
                &question,
                hides,
                &hides,
                roc,
                Some,
            )
        };
        if hides {
            self.refocus_manager.refocus_state = RefocusState::Pending(space);
        }
    }

    fn window_in_non_active_workspace(&self, space: SpaceId, window_id: WindowId) -> bool {
        let Some(active_workspace) = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .active_workspace(space)
        else {
            return false;
        };
        self.stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .assigned_on(space, window_id)
            .is_some_and(|window_workspace| window_workspace != active_workspace)
    }

    fn prepare_refocus_before_removal(&mut self, event: &LayoutEvent) {
        let removal = match *event {
            LayoutEvent::AppClosed(pid) => Removal::AppClosed(pid),
            LayoutEvent::WindowRemoved(wid) => Removal::WindowRemoved(wid),
            _ => return,
        };
        let focused = self.stores.layout.layout_engine.focused_window().or_else(|| {
            // AX suspension clears current focus before authoritative removal arrives.
            // Use workspace history without visibility filtering: the departing window
            // may already be ordered out or absent from the window store.
            let space = self.workspace_command_space()?;
            let workspaces = self.stores.layout.layout_engine.workspaces();
            workspaces.reading(self.stores.state.windows()).last_focused_window(
                space,
                workspaces.reading(self.stores.state.windows()).active_workspace(space)?,
            )
        });
        // A native tab departure can arrive before either AX or the debounced WindowServer
        // focus notification, so native focus is sampled before a fallback is raised.
        let (removed_space, native_focus) = (Asked::new(), Asked::new());
        let (successors, inactive) = (AskedAbout::new(), AskedAbout::new());
        let decision = rift_core::focus::removal_focus(
            removal,
            focused,
            |window| window.pid,
            |window| {
                removed_space.ask(|| {
                    self.stores
                        .layout
                        .layout_engine
                        .space_with_window(self.stores.state.windows(), window)
                        .filter(|space| self.is_space_active(*space))
                        .or_else(|| self.workspace_command_space())
                })
            },
            |space| native_focus.ask(|| self.native.key_focused_window(space)),
            |native| {
                successors.ask(native, |native| {
                    self.stores
                        .state
                        .windows
                        .tracked_window_id(WindowServerId::new(native.idx.get()))
                        .unwrap_or(native)
                })
            },
            |space, successor| {
                inactive.ask(successor, |successor| {
                    self.window_in_non_active_workspace(space, successor)
                })
            },
        );
        #[cfg(feature = "roc-core")]
        let decision = {
            use rift_core::focus::plain::RemovalQuestion;

            use crate::roc_path::window;
            let question = RemovalQuestion {
                removal: match removal {
                    Removal::AppClosed(pid) => Removal::AppClosed(pid),
                    Removal::WindowRemoved(gone) => Removal::WindowRemoved(window(gone)),
                },
                focused: focused.map(window),
                removed_space: removed_space.fact(|space| space.map(Word::word)),
                native_focus: native_focus.fact(|native| native.map(window)),
                successors: successors.answers(window, window),
                inactive: inactive.answers(window, |hidden| hidden),
            };
            let answer = match decision {
                RemovalFocus::Unaffected => RemovalFocus::Unaffected,
                RemovalFocus::KeepNative(successor) => RemovalFocus::KeepNative(window(successor)),
                RemovalFocus::Refocus(space) => RemovalFocus::Refocus(space.word()),
            };
            let roc = rift_core_roc::focus::removal_focus(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "removal_focus",
                RemovalQuestion::FACTS,
                &question,
                decision,
                &answer,
                roc,
                |roc| {
                    Some(match roc {
                        RemovalFocus::Unaffected => RemovalFocus::Unaffected,
                        RemovalFocus::KeepNative(successor) => {
                            RemovalFocus::KeepNative(crate::roc_path::window_of_plain(successor)?)
                        }
                        RemovalFocus::Refocus(space) => {
                            RemovalFocus::Refocus(crate::roc_path::FromWord::from_word(space)?)
                        }
                    })
                },
            )
        };
        match decision {
            RemovalFocus::Unaffected => {}
            RemovalFocus::KeepNative(successor) => {
                if !self.stores.state.windows.contains_window(successor) {
                    self.request_window_inventory(successor.pid);
                }
                debug!(?successor, "Preserving native focus during window removal");
            }
            RemovalFocus::Refocus(space) => {
                self.refocus_manager.refocus_state = RefocusState::Pending(space);
            }
        }
    }

    fn prepare_refocus_after_layout_event(&mut self, event: &LayoutEvent) {
        match event {
            LayoutEvent::WindowAdded(space, wid) => {
                self.request_refocus_if_hidden(*space, *wid);
            }
            LayoutEvent::WindowObserved(space, window) => {
                self.request_refocus_if_hidden(*space, window.info.window_id);
            }
            _ => {}
        }
    }

    #[instrument(skip(self))]
    fn clear_menu_state_for_pid(&mut self, pid: pid_t) {
        if matches!(self.menu_manager.menu_state, MenuState::Open(owner) if owner == pid) {
            debug!(pid, "Clearing menu-open state for deactivated app");
            self.menu_manager.menu_state = MenuState::Closed;
        }
    }

    fn clear_menu_state_for_non_owner(&mut self, pid: pid_t) {
        if matches!(self.menu_manager.menu_state, MenuState::Open(owner) if owner != pid) {
            debug!(pid, "Clearing stale menu-open state after app focus changed");
            self.menu_manager.menu_state = MenuState::Closed;
        }
    }

    fn update_event_tap_layout_mode(&mut self) {
        let Some(input_tx) = self.communication_manager.input_tx.as_ref() else {
            return;
        };

        let last_modes = &self.notification_manager.last_layout_modes_by_space;
        let mut modes: Vec<(SpaceId, crate::actor::input::GestureSpace)> =
            Vec::with_capacity(self.space_state.screens.len());
        let mut changed = false;

        for screen in &self.space_state.screens {
            let Some(space) = screen.space else {
                continue;
            };

            // Native visibility does not imply Rift management is enabled. Do
            // not let input claim gestures that the reactor will reject.
            if !self.is_space_active(space) {
                continue;
            }

            // Keep first occurrence only if multiple screens briefly report the same space.
            if modes.iter().any(|(existing, _)| *existing == space) {
                continue;
            }

            let engine = &self.stores.layout.layout_engine;
            use crate::actor::input::{GestureSpace, Strip};
            use crate::layout_engine::SpaceLayout;
            // What the Space shows, as the gesture router reads it: a scrolling Space says
            // whether its strip offers viewport gestures (an empty or fullscreen strip does not).
            let mode = match engine.active_layout_mode_at(self.stores.state.windows(), space) {
                SpaceLayout::NoWorkspace => GestureSpace::NoWorkspace,
                SpaceLayout::Shows(crate::common::config::LayoutMode::Scrolling) => {
                    let populated = engine
                        .workspaces()
                        .reading(self.stores.state.windows())
                        .active_layout_for_space(space)
                        .is_some_and(|(ws, layout)| {
                            matches!(&engine.workspaces()[ws].layout_system,
                                crate::layout_engine::LayoutSystemKind::Scrolling(system)
                                    if system.viewport_gesture_available(layout))
                        });
                    GestureSpace::Scrolling(if populated {
                        Strip::Populated
                    } else {
                        Strip::Empty
                    })
                }
                SpaceLayout::Shows(mode) => GestureSpace::Other(mode),
            };
            if last_modes.get(&space).copied() != Some(mode) {
                changed = true;
            }
            modes.push((space, mode));
        }

        if !changed && modes.len() == last_modes.len() {
            return;
        }

        let modes_by_space = modes.iter().copied().collect();
        self.notification_manager.last_layout_modes_by_space = modes_by_space;
        input_tx.send(crate::actor::input::Request::LayoutModesChanged(modes));
    }

    fn refresh_windows_after_mission_control(&mut self) {
        debug!("Refreshing window state after Mission Control");
        // AX inventories are space-filtered, so only request one when a user Space
        // is active. The inventory coordinator rejects replies from older topology.
        if !self.has_user_space_context() {
            return;
        }
        let active_windows = self.authoritative_active_space_windows();
        self.refresh_windows_after_mission_control_with_active_windows(active_windows);
    }

    fn refresh_windows_after_mission_control_with_active_windows(
        &mut self,
        active_windows: Vec<(WindowServerId, Option<SpaceId>)>,
    ) {
        if self.refreshes_blocked() {
            self.defer_window_inventory_refresh();
            return;
        }

        // Mission Control can move windows between native spaces without emitting a
        // matching destroy/appear pair for the origin space. Reconcile the active
        // spaces from the same space-aware WS-id list used everywhere else so we do
        // not depend on the global CG on-screen window list during recovery.
        self.reconcile_authoritative_active_window_snapshot(
            active_windows,
            !self.space_state.membership_complete,
            &[],
        );
        self.request_window_inventories();
        self.update_layout_or_warn(&HeldCameras::none(), false, None);
        self.maybe_send_menu_update();
    }

    fn has_user_space_context(&self) -> bool {
        self.raw_command_space().is_some_and(|space| !self.is_fullscreen_space(space))
    }

    fn request_close_window(&mut self, pid: pid_t, window_server_id: Option<WindowServerId>) {
        if let Some(app) = self.app_manager.apps.get(&pid) {
            if let Err(err) = app.handle.send(Request::CloseWindow(window_server_id)) {
                warn!(
                    pid,
                    ?window_server_id,
                    "Failed to send close window request: {}",
                    err
                );
            }
        }
    }

    pub(crate) fn main_window(&self) -> Option<WindowId> { self.main_window_tracker.main_window() }

    fn main_window_space(&self) -> Option<SpaceId> {
        // TODO: Optimize this with a cache or something.
        let wid = self.main_window()?;
        self.best_space_for_window_id(wid)
    }

    /// Window discovery is scoped to one application. It may restore that
    /// application's current focus after its windows have been inserted into
    /// the layout, but it must never replay another application's global main
    /// window. Requiring the command space also prevents a refresh racing an
    /// active-display change from restoring focus on the display being left.
    fn focused_window_for_discovery(
        &self,
        pid: pid_t,
        spaces: &HashMap<WindowId, (Option<SpaceId>, Option<SpaceId>)>,
    ) -> Option<(SpaceId, WindowId)> {
        let window = self.main_window().filter(|window| window.pid == pid)?;
        let &(authoritative, discovery) = spaces.get(&window)?;
        let space = authoritative.or_else(|| {
            let wsid = self.stores.state.windows().record(window)?.window_server_id();
            (!wsid.is_some_and(|wsid| self.is_known_fullscreen_window(wsid)))
                .then_some(discovery)
                .flatten()
        })?;
        (self.workspace_command_space() == Some(space)).then_some((space, window))
    }

    fn raw_command_space(&self) -> Option<SpaceId> { self.space_state.command_space }

    fn active_display_space(&self) -> Option<SpaceId> {
        self.raw_command_space()
            .filter(|space| {
                self.space_state.active_spaces.contains(space)
                    && self.space_state.screens.iter().any(|screen| screen.space == Some(*space))
            })
            .or_else(|| {
                self.space_state
                    .screens
                    .iter()
                    .filter_map(|screen| screen.space)
                    .find(|space| self.space_state.active_spaces.contains(space))
            })
    }

    fn workspace_command_space(&self) -> Option<SpaceId> {
        self.active_display_space().filter(|space| self.is_space_active(*space))
    }

    fn command_context_space(&self) -> Option<SpaceId> {
        self.workspace_command_space().or_else(|| {
            self.stores
                .layout
                .layout_engine
                .focused_window()
                .and_then(|wid| {
                    self.assigned_space_for_window_id(wid)
                        .or_else(|| self.best_space_for_window_id(wid))
                })
                .filter(|space| self.is_space_active(*space))
                .or_else(|| self.main_window_space().filter(|space| self.is_space_active(*space)))
        })
    }

    fn screen_for_point(&self, point: CGPoint) -> Option<&ScreenInfo> {
        self.space_state.screen_for_point(point)
    }

    fn current_screen_center(&self) -> Option<CGPoint> {
        if let Some(space) = self.raw_command_space() {
            if let Some(screen) = self.space_state.screen_by_space(space) {
                return Some(screen.frame.mid());
            }
        }

        self.space_state.screens.first().map(|screen| screen.frame.mid())
    }

    fn screen_for_direction_from_point(
        &self,
        origin: CGPoint,
        direction: Direction,
        excluded_origin: Option<CGPoint>,
    ) -> Option<&ScreenInfo> {
        fn interval_gap(a_min: f64, a_max: f64, b_min: f64, b_max: f64) -> f64 {
            if a_max < b_min {
                b_min - a_max
            } else if b_max < a_min {
                a_min - b_max
            } else {
                0.0
            }
        }

        let mut best: Option<(f64, f64, &ScreenInfo)> = None;

        for screen in &self.space_state.screens {
            let frame = screen.frame;

            if frame.contains(origin) || excluded_origin.is_some_and(|point| frame.contains(point))
            {
                continue;
            }

            let min = frame.min();
            let max = frame.max();

            let (edge, orth_gap) = match direction {
                Direction::Left => (
                    CGPoint::new(max.x, origin.y),
                    interval_gap(min.y, max.y, origin.y, origin.y),
                ),
                Direction::Right => (
                    CGPoint::new(min.x, origin.y),
                    interval_gap(min.y, max.y, origin.y, origin.y),
                ),
                Direction::Up => (
                    CGPoint::new(origin.x, max.y),
                    interval_gap(min.x, max.x, origin.x, origin.x),
                ),
                Direction::Down => (
                    CGPoint::new(origin.x, min.y),
                    interval_gap(min.x, max.x, origin.x, origin.x),
                ),
            };
            let Some(primary_dist) =
                (origin.x, origin.y).distance_in_direction((edge.x, edge.y), direction)
            else {
                continue;
            };

            let should_replace = best.as_ref().map_or(true, |(best_primary, best_orth, _)| {
                primary_dist < *best_primary
                    || (primary_dist == *best_primary && orth_gap < *best_orth)
            });

            if should_replace {
                best = Some((primary_dist, orth_gap, screen));
            }
        }

        best.map(|(_, _, screen)| screen)
    }

    fn screen_for_selector(
        &self,
        selector: &DisplaySelector,
        origin_override: Option<CGPoint>,
    ) -> Option<&ScreenInfo> {
        match selector {
            DisplaySelector::Direction(direction) => {
                let origin = origin_override.or_else(|| self.current_screen_center())?;
                self.screen_for_direction_from_point(origin, *direction, None)
            }
            DisplaySelector::Index(index) => self.screens_in_physical_order().get(*index).copied(),
            DisplaySelector::Uuid(uuid) => {
                self.space_state.screens.iter().find(|screen| screen.display_uuid == *uuid)
            }
        }
    }

    fn screen_for_selector_wrapping(
        &self,
        selector: &DisplaySelector,
        origin_override: Option<CGPoint>,
    ) -> Option<&ScreenInfo> {
        if let Some(screen) = self.screen_for_selector(selector, origin_override) {
            return Some(screen);
        }
        let DisplaySelector::Direction(direction) = selector else {
            return None;
        };
        let origin = origin_override.or_else(|| self.current_screen_center())?;
        let screens = &self.space_state.screens;
        let wrapped_origin = match direction {
            Direction::Right => CGPoint::new(
                screens
                    .iter()
                    .map(|screen| screen.frame.min().x)
                    .min_by(|a, b| a.total_cmp(b))?
                    - 1.0,
                origin.y,
            ),
            Direction::Left => CGPoint::new(
                screens
                    .iter()
                    .map(|screen| screen.frame.max().x)
                    .max_by(|a, b| a.total_cmp(b))?
                    + 1.0,
                origin.y,
            ),
            Direction::Down => CGPoint::new(
                origin.x,
                screens
                    .iter()
                    .map(|screen| screen.frame.min().y)
                    .min_by(|a, b| a.total_cmp(b))?
                    - 1.0,
            ),
            Direction::Up => CGPoint::new(
                origin.x,
                screens
                    .iter()
                    .map(|screen| screen.frame.max().y)
                    .max_by(|a, b| a.total_cmp(b))?
                    + 1.0,
            ),
        };
        // The source can be the outermost display on both edges when displays
        // overlap along this axis (for example, vertically stacked displays).
        // Wrapping must still choose another display.
        self.screen_for_direction_from_point(wrapped_origin, *direction, Some(origin))
    }

    fn frame_on_display(
        &mut self,
        window: WindowId,
        frame: CGRect,
        source: Option<CGRect>,
        target: CGRect,
    ) -> CGRect {
        if self.stores.layout.layout_engine.is_window_floating(window) {
            self.stores.state.windows.project_floating_frame(window, frame, source, target)
        } else {
            crate::sys::geometry::frame_on_display(frame, source, target, Default::default())
        }
    }

    /// In global mode, open a new window on the pointer's display unless an app rule
    /// names its workspace: launchers can activate an app on another display.
    fn place_new_window_on_pointer_display(&mut self, window: WindowId, space: SpaceId) {
        let engine = &self.stores.layout.layout_engine;
        let new_window = match self.stores.state.windows.window(window) {
            None => NewWindow::Untracked,
            Some(state) if !state.info.is_standard => NewWindow::NotStandard,
            Some(state) => NewWindow::Standard(state),
        };
        let mode = match engine.workspaces().settings.mode {
            crate::common::config::WorkspaceMode::PerDisplay => WorkspaceMode::PerDisplay,
            crate::common::config::WorkspaceMode::Global => WorkspaceMode::Global,
        };
        #[cfg(feature = "roc-core")]
        let plain_window = match new_window {
            NewWindow::Untracked => NewWindow::Untracked,
            NewWindow::NotStandard => NewWindow::NotStandard,
            NewWindow::Standard(_) => NewWindow::Standard(()),
        };
        let (pointer, active, names_workspace) = (Asked::new(), AskedAbout::new(), Asked::new());
        let target = rift_core::lifecycle::pointer_display_target(
            mode,
            space,
            || {
                pointer.ask(|| {
                    window_server::current_cursor_location()
                        .ok()
                        .and_then(|point| self.screen_for_point(point))
                        .and_then(|screen| screen.space)
                })
            },
            |space| active.ask(space, |space| self.is_space_active(space)),
            new_window,
            |state| {
                names_workspace.ask(|| {
                    let app = self.app_manager.apps.get(&window.pid).map(|app| &app.info);
                    engine.app_rule_names_workspace(crate::model::WindowRuleContext {
                        app_bundle_id: app.and_then(|info| info.bundle_id.as_deref()),
                        app_name: app.and_then(|info| info.localized_name.as_deref()),
                        window_title: Some(&state.info.title),
                        ax_role: state.info.ax_role.as_deref(),
                        ax_subrole: state.info.ax_subrole.as_deref(),
                        window_tags: state
                            .info
                            .sys_id
                            .and_then(crate::sys::window_server::window_tags),
                    })
                })
            },
        );
        #[cfg(feature = "roc-core")]
        let target = {
            use rift_core::lifecycle::plain::PointerTarget;
            let question = PointerTarget {
                mode,
                opened_on: space.word(),
                pointer: pointer.fact(|space| space.map(Word::word)),
                active: active.answers(Word::word, |active| active),
                window: plain_window,
                rule_names_workspace: names_workspace.fact(|names| names),
            };
            let roc = rift_core_roc::lifecycle::pointer_display_target(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::LIFECYCLE,
                "pointer_display_target",
                PointerTarget::FACTS,
                &question,
                target,
                &target.map(Word::word),
                roc,
                |roc| match roc {
                    Some(word) => crate::roc_path::FromWord::from_word(word).map(Some),
                    None => Some(None),
                },
            )
        };
        let Some(target) = target else {
            return;
        };
        let outcome = self.move_window_to_display(window, space, target);
        self.apply_event_outcome(outcome);
    }

    /// Moves one window into the destination's active workspace. Accepted visible
    /// topology seeds empty displays without relocating an existing workspace.
    /// The workspace a window moved to `space` lands in: its active one, or (global mode) a new
    /// one when the display has none.
    fn ensure_window_move_destination(
        &mut self,
        space: SpaceId,
    ) -> Option<crate::model::VirtualWorkspaceId> {
        let workspaces = self.stores.layout.layout_engine.workspaces_mut();
        if let Some(id) = workspaces.reading(self.stores.state.windows()).active_workspace(space) {
            return Some(id);
        }
        if workspaces.effective_mode() != crate::common::config::WorkspaceMode::Global {
            return None;
        }
        match workspaces.create_workspace(&mut self.stores.state.windows_mut(), space, None) {
            Ok(id) => {
                self.expose_space_if_known(space);
                Some(id)
            }
            Err(error) => {
                warn!(?space, ?error, "Cannot move window to an empty display");
                None
            }
        }
    }

    fn move_window_to_display(
        &mut self,
        window: WindowId,
        source: SpaceId,
        target: SpaceId,
    ) -> EventOutcome {
        let Some(screen) = self.space_state.screen_by_space(target) else {
            return EventOutcome::no_change();
        };
        let response = self.stores.layout.layout_engine.move_window_to_space(
            &mut self.stores.state.windows_mut(),
            source,
            target,
            screen.frame.size,
            window,
        );
        if !response.changed {
            return EventOutcome::no_change();
        }
        let source_frame = self.space_state.screen_by_space(source).map(|screen| screen.frame);
        let mut outcome = EventOutcome::layout_changed().with_layout_response(response, None);
        outcome.absorb(self.request_window_transfer(window, target, source_frame));
        outcome
    }

    fn center_frame_on_screen(frame: CGRect, screen: CGRect) -> CGRect {
        let min = screen.min();
        let max = screen.max();
        let max_x = (max.x - frame.size.width).max(min.x);
        let max_y = (max.y - frame.size.height).max(min.y);
        let mut origin = screen.mid();
        origin.x = (origin.x - frame.size.width / 2.0).clamp(min.x, max_x);
        origin.y = (origin.y - frame.size.height / 2.0).clamp(min.y, max_y);
        CGRect::new(origin, frame.size)
    }

    /// macOS moves its active display with the key window only later; until then the
    /// next command would act on the display move-node just carried the window off.
    fn follow_focused_window_to_its_display(&mut self, previous_space: Option<SpaceId>) {
        let focused_space = self
            .stores
            .layout
            .layout_engine
            .focused_window()
            .and_then(|window| self.assigned_space_for_window_id(window));
        let (active, on_known_display) = (AskedAbout::new(), AskedAbout::new());
        let follow = rift_core::focus::display_to_follow(
            focused_space,
            previous_space,
            |space| active.ask(space, |space| self.is_space_active(space)),
            |space| {
                on_known_display.ask(space, |space| self.display_uuid_for_space(space).is_some())
            },
        );
        #[cfg(feature = "roc-core")]
        let follow = {
            use rift_core::focus::plain::DisplayFollow;
            let question = DisplayFollow {
                focused_space: focused_space.map(Word::word),
                previous: previous_space.map(Word::word),
                active: active.answers(Word::word, |active| active),
                on_known_display: on_known_display.answers(Word::word, |known| known),
            };
            let roc = rift_core_roc::focus::display_to_follow(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::FOCUS,
                "display_to_follow",
                DisplayFollow::FACTS,
                &question,
                follow,
                &follow.map(Word::word),
                roc,
                |roc| match roc {
                    Some(word) => crate::roc_path::FromWord::from_word(word).map(Some),
                    None => Some(None),
                },
            )
        };
        let Some(space) = follow else {
            return;
        };
        self.activate_display(space);
    }

    /// The window a MoveWindowToDisplay moves, the active Space it is on, and the active Space
    /// of the display `selector` names from there.
    fn resolve_window_display_move(
        &self,
        selector: &DisplaySelector,
        which: WindowToMove,
    ) -> Result<(WindowId, SpaceId, SpaceId), Refusal> {
        let command_space = self.workspace_command_space();
        let workspaces = self.stores.layout.layout_engine.workspaces();
        let windows = self.stores.state.windows();
        let window = match which {
            WindowToMove::Index(index) => workspaces
                .reading(self.stores.state.windows())
                .resolve_window_index(command_space, |space| self.is_space_active(space), index),
            WindowToMove::Main(window) | WindowToMove::UnderCursor(window) => Some(window),
        }
        // Only a window rift may move keeps its assignment through the move (#702).
        .filter(|&window| windows.movable_assignment(window).is_some())
        .ok_or(Refusal::Warn("no target window was resolved"))?;
        let state = self
            .stores
            .state
            .windows
            .window(window)
            .ok_or(Refusal::Warn("unknown window"))?;
        let source = self
            .assigned_space_for_window_id(window)
            .or_else(|| self.best_space_for_window_id(window))
            .or_else(|| self.best_space_for_window(&state.frame_monotonic(), state.info.sys_id))
            .filter(|space| self.is_space_active(*space))
            .ok_or(Refusal::Warn("source space unavailable"))?;
        let target = self.target_display(source, selector, false)?.1;
        if source == target {
            return Err(Refusal::Quiet);
        }
        Ok((window, source, target))
    }

    /// Moving `source`'s active workspace to `target`'s display: the workspace a display rule
    /// pins, and whether the move overrides that rule. An explicit destination overrides the pin
    /// even while its display is unavailable; reconnecting must not undo the user's choice.
    fn rule_override(
        &self,
        source: SpaceId,
        target: &ScreenInfo,
    ) -> Option<(crate::model::VirtualWorkspaceId, RuleStanding)> {
        let workspaces = self.stores.layout.layout_engine.workspaces();
        let active = workspaces.reading(self.stores.state.windows()).active_workspace(source)?;
        let (_, display) = workspaces
            .reading(self.stores.state.windows())
            .rule_displays()
            .find(|(id, _)| *id == active)?;
        let preferred = crate::sys::screen::resolve_display_preference(
            display,
            &self.space_state.screens,
            |screen| screen.space.is_some_and(|space| self.active_spaces.contains(&space)),
        );
        let standing = if preferred.is_none_or(|screen| screen.display_uuid != target.display_uuid)
        {
            RuleStanding::Overridden
        } else {
            RuleStanding::Followed
        };
        Some((active, standing))
    }

    /// The display `selector` names from `source`'s display (wrapping at the ends if `wrap`),
    /// and its active Space.
    fn target_display(
        &self,
        source: SpaceId,
        selector: &DisplaySelector,
        wrap: bool,
    ) -> Result<(ScreenInfo, SpaceId), Refusal> {
        let source_center =
            self.space_state.screen_by_space(source).map(|screen| screen.frame.mid());
        let (current_center, screens, active) =
            (Asked::new(), AskedAbout::new(), AskedAbout::new());
        let target = rift_core::topology::target_display(
            source_center,
            || current_center.ask(|| self.current_screen_center()),
            |origin| {
                screens
                    .ask(origin, |origin| {
                        if wrap {
                            self.screen_for_selector_wrapping(selector, origin)
                        } else {
                            self.screen_for_selector(selector, origin)
                        }
                    })
                    .map(|screen| (screen, screen.space))
            },
            |space| active.ask(space, |space| self.is_space_active(space)),
        );
        #[cfg(feature = "roc-core")]
        let target = {
            use rift_core::topology::plain::Target;

            use crate::roc_path::point;
            let question = Target {
                source_center: source_center.map(point),
                current_center: current_center.fact(|center| center.map(point)),
                screen: screens.answers(
                    |origin| origin.map(point),
                    |screen| {
                        screen.map(|screen| {
                            (u64::from(screen.id.as_u32()), screen.space.map(Word::word))
                        })
                    },
                ),
                active: active.answers(Word::word, |active| active),
            };
            let answer = target
                .as_ref()
                .map(|(screen, space)| (u64::from(screen.id.as_u32()), space.word()))
                .map_err(|why| *why);
            let roc = rift_core_roc::topology::target_display(question.clone());
            crate::roc_path::decided(
                &crate::roc_path::TOPOLOGY,
                "target_display",
                Target::FACTS,
                &question,
                target,
                &answer,
                roc,
                |roc| match roc {
                    Ok((id, space)) => {
                        let screen = self
                            .space_state
                            .screens
                            .iter()
                            .find(|screen| u64::from(screen.id.as_u32()) == id)?;
                        Some(Ok((screen, crate::roc_path::FromWord::from_word(space)?)))
                    }
                    Err(why) => Some(Err(why)),
                },
            )
        };
        match target {
            Ok((screen, space)) => Ok((screen.clone(), space)),
            Err(rift_core::topology::NoTarget::DisplayNotFound) => {
                Err(Refusal::Warn("target display not found"))
            }
            Err(rift_core::topology::NoTarget::SpaceUnavailable) => {
                Err(Refusal::Warn("target space unavailable"))
            }
        }
    }

    /// The display `selector` names, whether it is active, and the window focusing it would
    /// focus there (its last focused, else the first in its active workspace) and its center.
    fn display_focus_payload(
        &self,
        selector: &DisplaySelector,
    ) -> command_workflow::DisplayFocusPayload {
        let screen = self.screen_for_selector(selector, None).cloned();
        let space = screen.as_ref().and_then(|screen| screen.space);
        let focus_window = space.and_then(|space| {
            self.last_focused_window_in_space(space).or_else(|| {
                let engine = &self.stores.layout.layout_engine;
                engine
                    .workspaces()
                    .reading(self.stores.state.windows())
                    .windows_in_active_workspace(self.stores.state.windows(), space)
                    .first()
                    .copied()
            })
        });
        command_workflow::DisplayFocusPayload {
            target_is_active: space.is_none_or(|space| self.is_space_active(space)),
            focus_window_center: focus_window
                .and_then(|wid| self.stores.state.windows.window(wid))
                .map(|window| window.frame_monotonic().mid()),
            screen,
            focus_window,
        }
    }

    /// Points commands, and the menu bar if macOS takes it, at `space`'s display.
    fn activate_display(&mut self, space: SpaceId) {
        self.space_state.command_space = Some(space);
        if let Some(screen) = self.space_state.screen_by_space(space)
            && crate::sys::screen::set_active_menu_bar_display_uuid(&screen.display_uuid)
        {
            self.space_state.menu_bar_space = Some(space);
        }
    }

    fn screens_in_physical_order(&self) -> Vec<&ScreenInfo> {
        let mut screens: Vec<&ScreenInfo> = self.space_state.screens.iter().collect();
        screens.sort_by(|a, b| {
            (a.frame.origin.x.total_cmp(&b.frame.origin.x))
                .then(a.frame.origin.y.total_cmp(&b.frame.origin.y))
                .then_with(|| a.display_uuid.cmp(&b.display_uuid))
        });
        screens
    }

    fn store_current_floating_positions(&mut self, space: SpaceId) {
        let floating_windows_in_workspace = self
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.stores.state.windows())
            .windows_in_active_workspace(self.stores.state.windows(), space)
            .into_iter()
            .filter(|&wid| self.stores.layout.layout_engine.is_window_floating(wid))
            .filter_map(|wid| {
                self.stores
                    .state
                    .windows
                    .window(wid)
                    .map(|window_state| (wid, window_state.frame_monotonic()))
            })
            .collect::<Vec<_>>();

        if !floating_windows_in_workspace.is_empty() {
            self.stores.layout.layout_engine.store_floating_window_positions(
                self.stores.state.windows(),
                space,
                &floating_windows_in_workspace,
            );
        }
    }

    pub(crate) fn update_layout_or_warn(
        &mut self,
        held_cameras: &HeldCameras,
        is_workspace_switch: bool,
        space_scope: Option<SpaceId>,
    ) -> bool {
        self.update_layout_or_warn_with(
            held_cameras,
            is_workspace_switch,
            space_scope,
            "Layout update failed",
        )
    }

    pub(crate) fn update_layout_or_warn_with(
        &mut self,
        held_cameras: &HeldCameras,
        is_workspace_switch: bool,
        space_scope: Option<SpaceId>,
        context: &'static str,
    ) -> bool {
        #[cfg(test)]
        {
            self.layout_update_count += 1;
        }
        LayoutManager::update_layout(self, held_cameras, is_workspace_switch, space_scope)
            .unwrap_or_else(|e| {
                warn!(error = ?e, "{}", context);
                false
            })
    }
}

/// Which workspaces move home (a screen index) or move display (a screen index and why) after a
/// topology change, planned only from the accepted topology: `space_state` and `active_spaces`
/// now, `previous_screens` and `previously_active` before.
#[allow(clippy::too_many_arguments)]
fn plan_workspace_placements(
    engine: &crate::layout_engine::LayoutEngine,
    windows: Windows<'_>,
    space_state: &ForwardedSpaceState,
    active_spaces: &HashSet<SpaceId>,
    previous_screens: &[ScreenInfo],
    previously_active: &HashSet<SpaceId>,
    preserve_membership: bool,
    pins_only: Option<&HashSet<crate::model::VirtualWorkspaceId>>,
    invalidated_spaces: &[SpaceId],
    lost_local_desktops: &[SpaceId],
) -> Vec<(
    crate::model::VirtualWorkspaceId,
    Option<usize>,
    Option<(usize, crate::model::virtual_workspace::WorkspaceTransferReason)>,
)> {
    use crate::model::virtual_workspace::WorkspaceTransferReason;
    let screens = &space_state.screens;
    let live =
        |screen: &ScreenInfo| screen.space.is_some_and(|space| active_spaces.contains(&space));
    // Native desktop switches (including entering fullscreen) do not change
    // physical ownership. Retry deferred pins when a user desktop returns.
    let resolve_pins = pins_only.is_some()
        || preserve_membership
        || screens.len() != previous_screens.len()
        || screens.iter().any(|screen| {
            previous_screens
                .iter()
                .find(|old| old.display_uuid == screen.display_uuid)
                .is_none_or(|old| {
                    old.frame != screen.frame || (old.space.is_none() && screen.space.is_some())
                })
        });
    // Plan only from the accepted topology. Switching away from a desktop
    // still in the native inventory is dormancy; losing it is departure,
    // even when its display stays connected and borrows another desktop.
    {
        // Resolve each configured display once, rather than scanning all pins
        // and displays again for every workspace.
        let mut rule_targets = HashMap::default();
        engine
            .workspaces()
            .reading(windows)
            .catalog()
            .enumerate()
            .filter(|(_, id)| pins_only.is_none_or(|ids| ids.contains(id)))
            .filter_map(|(index, id)| {
                let workspace = &engine.workspaces()[id];
                let workspace_space = engine.workspaces().reading(windows).workspace_space(id)?;
                if lost_local_desktops.contains(&workspace_space) {
                    return None;
                }
                let owner = engine.display_uuid_for_space(workspace_space);
                let home = workspace.home.on_display().filter(|_| pins_only.is_none());
                let native_owner =
                    space_state.display_space_ids.iter().find_map(|(display, spaces)| {
                        spaces.contains(&workspace_space).then_some(display.as_str())
                    });
                let desktop_lost =
                    invalidated_spaces.contains(&workspace_space) && native_owner.is_none();
                let home_target = home.and_then(|(space, display)| {
                    let target = screens.iter().position(|screen| {
                        live(screen) && screen.display_uuid_opt() == Some(display)
                    })?;
                    let returned = !previous_screens
                        .iter()
                        .any(|screen| screen.display_uuid_opt() == Some(display))
                        && space_state
                            .display_space_ids
                            .get(display)
                            .is_some_and(|spaces| !spaces.contains(&space));
                    (screens[target].space == Some(space) || returned).then_some(target)
                });
                let rehome =
                    home_target.filter(|&target| screens[target].space != workspace.home.space());
                let ruled = engine
                    .workspaces()
                    .workspace_display(index, &workspace.name)
                    .preferences()
                    .filter(|_| {
                        workspace.rule_standing == RuleStanding::Followed && screens.len() > 1
                    })
                    .and_then(|rule_display| {
                        *rule_targets.entry(rule_display).or_insert_with(|| {
                            crate::sys::screen::resolve_display_preference(
                                rule_display,
                                screens,
                                live,
                            )
                            .and_then(|target| {
                                screens.iter().position(|screen| std::ptr::eq(screen, target))
                            })
                        })
                    });
                let placement = if let Some(target) = ruled {
                    ((resolve_pins || desktop_lost)
                        && (native_owner.or(owner) != screens[target].display_uuid_opt()
                            || desktop_lost))
                        .then_some((
                            target,
                            if desktop_lost {
                                WorkspaceTransferReason::DisplayDeparture
                            } else {
                                WorkspaceTransferReason::Restoration
                            },
                        ))
                } else if let Some(target) =
                    home_target.filter(|&target| screens[target].space != Some(workspace_space))
                {
                    Some((target, WorkspaceTransferReason::Restoration))
                } else if pins_only.is_none()
                    && (desktop_lost
                        || (home.is_some()
                            && owner.is_some_and(|display| {
                                !screens
                                    .iter()
                                    .any(|screen| screen.display_uuid_opt() == Some(display))
                                    && (previously_active.contains(&workspace_space)
                                        || engine.last_space_for_display_uuid(display)
                                            == Some(workspace_space))
                            })))
                {
                    screens
                        .iter()
                        .position(|screen| live(screen) && screen.display_uuid_opt() == owner)
                        .or_else(|| screens.iter().position(live))
                        .map(|target| (target, WorkspaceTransferReason::DisplayDeparture))
                } else {
                    None
                };
                (rehome.is_some() || placement.is_some()).then_some((id, rehome, placement))
            })
            .collect()
    }
}

/// The window a MoveWindowToDisplay means: the one at an index in the active workspaces, else
/// the main window, else the one under the cursor.
#[derive(Debug, Clone, Copy, PartialEq)]
enum WindowToMove {
    Index(u32),
    Main(WindowId),
    UnderCursor(WindowId),
}

/// Why a command does nothing: quietly (there is nothing to do), or with a reason worth a warning.
#[derive(Debug, PartialEq)]
enum Refusal {
    Quiet,
    Warn(&'static str),
}

/// The Space a window missing from an authoritative snapshot of the active Spaces resolves to,
/// with what macOS says about it.
#[derive(Debug, PartialEq)]
enum Resolved {
    Unknown,
    Fullscreen(SpaceId),
    /// An active Space, and the Spaces the window is live on.
    Active {
        space: SpaceId,
        live: Vec<SpaceId>,
    },
    /// An inactive Space, and whether it is a user desktop.
    Inactive {
        space: SpaceId,
        user: bool,
    },
}

/// What the reactor knows of an activated window, for [`rift_core::focus::activation_follow`].
struct ActivationQuery<'a> {
    reactor: &'a Reactor,
    window: WindowId,
}

impl ActivationFacts for ActivationQuery<'_> {
    type Mode = modes::Axis<WindowId>;
    type Server = WindowServerId;
    type Space = SpaceId;
    type Workspace = crate::model::VirtualWorkspaceId;

    fn standard(&self) -> bool { self.reactor.window_is_standard(self.window) }

    fn unavailable(&self) -> bool {
        self.reactor.stores.state.windows.is_temporarily_unavailable(self.window)
    }

    fn space(&self) -> Option<SpaceId> { self.reactor.best_space_for_window_id(self.window) }

    fn workspace(&self, space: SpaceId) -> Option<Self::Workspace> {
        let reactor = self.reactor;
        reactor
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(reactor.stores.state.windows())
            .assigned_on(space, self.window)
    }

    fn active_workspace(&self, space: SpaceId) -> Option<Self::Workspace> {
        self.reactor
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.reactor.stores.state.windows())
            .active_workspace(space)
    }

    fn pending_window(&self) -> bool {
        self.reactor.stores.state.windows.has_pending_window_for_pid(self.window.pid)
    }

    fn mode_refusal(&self) -> Option<modes::Axis<WindowId>> {
        match self.reactor.verdict(Initiative::FollowActivation) {
            modes::Verdict::Refused(axis) => Some(axis),
            modes::Verdict::Admitted => None,
        }
    }

    fn active_space_fullscreen(&self) -> bool {
        self.reactor
            .raw_command_space()
            .is_some_and(|active| self.reactor.is_fullscreen_space(active))
    }

    fn unmanageable_source(&self) -> Option<WindowServerId> {
        self.reactor.activation_from_unmanageable_window(self.window.pid)
    }

    fn blacklisted(&self) -> Option<bool> {
        let reactor = self.reactor;
        let bundle_id = reactor.app_manager.apps.get(&self.window.pid)?.info.bundle_id.as_ref()?;
        Some(reactor.config.settings.auto_focus_blacklist.contains(bundle_id))
    }
}

/// An activation's facts as the Rust decision asks them, each remembered for the Roc core's
/// question (see `roc_path`).
struct AskedActivation<'a> {
    query: ActivationQuery<'a>,
    standard: Asked<bool>,
    unavailable: Asked<bool>,
    space: Asked<Option<SpaceId>>,
    workspace: Asked<Option<crate::model::VirtualWorkspaceId>>,
    active_workspace: Asked<Option<crate::model::VirtualWorkspaceId>>,
    pending_window: Asked<bool>,
    mode_refusal: Asked<Option<modes::Axis<WindowId>>>,
    active_space_fullscreen: Asked<bool>,
    unmanageable_source: Asked<Option<WindowServerId>>,
    blacklisted: Asked<Option<bool>>,
}

impl<'a> AskedActivation<'a> {
    fn new(query: ActivationQuery<'a>) -> Self {
        AskedActivation {
            query,
            standard: Asked::new(),
            unavailable: Asked::new(),
            space: Asked::new(),
            workspace: Asked::new(),
            active_workspace: Asked::new(),
            pending_window: Asked::new(),
            mode_refusal: Asked::new(),
            active_space_fullscreen: Asked::new(),
            unmanageable_source: Asked::new(),
            blacklisted: Asked::new(),
        }
    }

    /// The facts asked, as the Roc core's question.
    #[cfg(feature = "roc-core")]
    fn plain(self) -> rift_core::focus::plain::Activation {
        rift_core::focus::plain::Activation {
            standard: self.standard.fact(|standard| standard),
            unavailable: self.unavailable.fact(|unavailable| unavailable),
            space: self.space.fact(|space| space.map(Word::word)),
            workspace: self.workspace.fact(|workspace| workspace.map(Word::word)),
            active_workspace: self.active_workspace.fact(|active| active.map(Word::word)),
            pending_window: self.pending_window.fact(|pending| pending),
            mode_refusal: self.mode_refusal.fact(|mode| mode.map(|axis| axis.map(Word::word))),
            active_space_fullscreen: self.active_space_fullscreen.fact(|fullscreen| fullscreen),
            unmanageable_source: self.unmanageable_source.fact(|wsid| wsid.map(Word::word)),
            blacklisted: self.blacklisted.fact(|listed| listed),
        }
    }
}

impl rift_core::focus::ActivationFacts for AskedActivation<'_> {
    type Mode = modes::Axis<WindowId>;
    type Server = WindowServerId;
    type Space = SpaceId;
    type Workspace = crate::model::VirtualWorkspaceId;

    fn standard(&self) -> bool { self.standard.ask(|| self.query.standard()) }

    fn unavailable(&self) -> bool { self.unavailable.ask(|| self.query.unavailable()) }

    fn space(&self) -> Option<SpaceId> { self.space.ask(|| self.query.space()) }

    fn workspace(&self, space: SpaceId) -> Option<Self::Workspace> {
        self.workspace.ask(|| self.query.workspace(space))
    }

    fn active_workspace(&self, space: SpaceId) -> Option<Self::Workspace> {
        self.active_workspace.ask(|| self.query.active_workspace(space))
    }

    fn pending_window(&self) -> bool { self.pending_window.ask(|| self.query.pending_window()) }

    fn mode_refusal(&self) -> Option<modes::Axis<WindowId>> {
        self.mode_refusal.ask(|| self.query.mode_refusal())
    }

    fn active_space_fullscreen(&self) -> bool {
        self.active_space_fullscreen.ask(|| self.query.active_space_fullscreen())
    }

    fn unmanageable_source(&self) -> Option<WindowServerId> {
        self.unmanageable_source.ask(|| self.query.unmanageable_source())
    }

    fn blacklisted(&self) -> Option<bool> { self.blacklisted.ask(|| self.query.blacklisted()) }
}

/// A frame as the core's plain data.
fn plain_rect(frame: CGRect) -> rift_core::plain::Rect {
    rift_core::plain::Rect {
        x: frame.origin.x,
        y: frame.origin.y,
        w: frame.size.width,
        h: frame.size.height,
    }
}

/// What the reactor knows of the window under the pointer, for
/// [`rift_core::focus::mouse_raise`].
struct RaiseQuery<'a> {
    reactor: &'a Reactor,
    window: WindowId,
}

impl rift_core::focus::RaiseFacts for RaiseQuery<'_> {
    type Levels = (objc2_app_kit::NSWindowLevel, std::ffi::c_int);
    type Server = u32;
    type Space = SpaceId;

    fn claimed(&self) -> bool { self.reactor.stores.state.windows().is_claimed(self.window) }

    fn admitted(&self) -> bool { self.reactor.stores.state.windows.is_admitted_state(self.window) }

    fn floating(&self) -> bool {
        self.reactor.stores.layout.layout_engine.is_window_floating(self.window)
    }

    fn active(&self, space: SpaceId) -> bool { self.reactor.is_space_active(space) }

    fn in_active_workspace(&self, space: SpaceId) -> bool {
        let reactor = self.reactor;
        reactor
            .stores
            .layout
            .layout_engine
            .workspaces()
            .reading(self.reactor.stores.state.windows())
            .is_window_in_active_workspace(space, self.window)
    }

    fn could_occlude(&self) -> bool {
        let reactor = self.reactor;
        let Some(window) = reactor.stores.state.windows.window(self.window) else {
            return false;
        };
        let frame = window.frame_monotonic();
        reactor.stores.state.windows.iter_windows().any(|(other, state)| {
            other != self.window
                && state.info.sys_id.is_some()
                && reactor.stores.layout.layout_engine.is_window_floating(other)
                && frame.contains_rect(state.frame_monotonic())
        })
    }

    fn order(&self, space: SpaceId) -> Vec<u32> {
        crate::sys::window_server::space_window_list_for_connection(&[space.get()], 0, false)
    }

    fn floater(&self, above: u32) -> Option<rift_core::plain::Rect> {
        let reactor = self.reactor;
        let above = reactor.stores.state.windows.tracked_window_id(WindowServerId::new(above))?;
        reactor.stores.layout.layout_engine.is_window_floating(above).then_some(())?;
        Some(plain_rect(
            reactor.stores.state.windows.window(above)?.frame_monotonic(),
        ))
    }

    fn levels(&self, wsid: u32) -> Option<Self::Levels> {
        Some((window_level(wsid)?, window_sub_level(wsid)))
    }
}

/// A mouse raise's facts as the Rust decision asks them, each remembered for the Roc core's
/// question (see `roc_path`).
struct AskedRaise<'a> {
    query: RaiseQuery<'a>,
    claimed: Asked<bool>,
    admitted: Asked<bool>,
    floating: Asked<bool>,
    active: Asked<bool>,
    in_active_workspace: Asked<bool>,
    could_occlude: Asked<bool>,
    order: Asked<Vec<u32>>,
    floaters: AskedAbout<u32, Option<rift_core::plain::Rect>>,
    levels: AskedAbout<u32, Option<(objc2_app_kit::NSWindowLevel, std::ffi::c_int)>>,
}

impl<'a> AskedRaise<'a> {
    fn new(query: RaiseQuery<'a>) -> Self {
        AskedRaise {
            query,
            claimed: Asked::new(),
            admitted: Asked::new(),
            floating: Asked::new(),
            active: Asked::new(),
            in_active_workspace: Asked::new(),
            could_occlude: Asked::new(),
            order: Asked::new(),
            floaters: AskedAbout::new(),
            levels: AskedAbout::new(),
        }
    }

    /// The facts asked, as the Roc core's question about `window` on `space`.
    #[cfg(feature = "roc-core")]
    fn plain(
        self,
        window: Option<rift_core::focus::Hovered<u32>>,
        space: Option<SpaceId>,
    ) -> rift_core::focus::plain::Raise {
        rift_core::focus::plain::Raise {
            window: window.map(|window| rift_core::focus::Hovered {
                frame: window.frame,
                server: window.server.map(u64::from),
            }),
            space: space.map(Word::word),
            claimed: self.claimed.fact(|claimed| claimed),
            admitted: self.admitted.fact(|admitted| admitted),
            floating: self.floating.fact(|floating| floating),
            active: self.active.fact(|active| active),
            in_active_workspace: self.in_active_workspace.fact(|inside| inside),
            could_occlude: self.could_occlude.fact(|occludes| occludes),
            order: self.order.fact(|order| order.into_iter().map(u64::from).collect()),
            floaters: self.floaters.answers(u64::from, |frame| frame),
            levels: self.levels.answers(u64::from, |levels| {
                levels.map(|(level, sub_level)| (level as i64, sub_level))
            }),
        }
    }
}

impl rift_core::focus::RaiseFacts for AskedRaise<'_> {
    type Levels = (objc2_app_kit::NSWindowLevel, std::ffi::c_int);
    type Server = u32;
    type Space = SpaceId;

    fn claimed(&self) -> bool { self.claimed.ask(|| self.query.claimed()) }

    fn admitted(&self) -> bool { self.admitted.ask(|| self.query.admitted()) }

    fn floating(&self) -> bool { self.floating.ask(|| self.query.floating()) }

    fn active(&self, space: SpaceId) -> bool { self.active.ask(|| self.query.active(space)) }

    fn in_active_workspace(&self, space: SpaceId) -> bool {
        self.in_active_workspace.ask(|| self.query.in_active_workspace(space))
    }

    fn could_occlude(&self) -> bool { self.could_occlude.ask(|| self.query.could_occlude()) }

    fn order(&self, space: SpaceId) -> Vec<u32> { self.order.ask(|| self.query.order(space)) }

    fn floater(&self, above: u32) -> Option<rift_core::plain::Rect> {
        self.floaters.ask(above, |above| self.query.floater(above))
    }

    fn levels(&self, wsid: u32) -> Option<Self::Levels> {
        self.levels.ask(wsid, |wsid| self.query.levels(wsid))
    }
}

/// What an event is, to an unsettled topology's quarantine.
fn event_class(event: &Event) -> rift_core::topology::EventClass {
    use rift_core::topology::EventClass;
    match event {
        Event::WindowCreated(..)
        | Event::WindowDestroyed(..)
        | Event::WindowInvalidated(..)
        | Event::WindowServerDestroyed(..)
        | Event::WindowServerAppeared(..)
        | Event::WindowFrameChanged(..)
        | Event::WindowMinimized(..)
        | Event::WindowDeminiaturized(..)
        | Event::WindowTitleChanged(..)
        | Event::WindowClosed(..)
        | Event::WindowServerHidden(..)
        | Event::WindowServerUnhidden(..)
        | Event::WindowServerFocusChanged(..) => EventClass::WindowReport,
        Event::DragMotion(..)
        | Event::ModifierMouseDown { .. }
        | Event::PointerPressed { .. }
        | Event::Gesture(..) => EventClass::WindowInput,
        _ => EventClass::Other,
    }
}

/// Where a transient entry's evidence came from.
fn transient_origin(native: bool) -> TransientOrigin {
    if native {
        TransientOrigin::Native
    } else {
        TransientOrigin::Heuristic
    }
}

/// What a window missing from an authoritative snapshot of the active Spaces comes to.
#[derive(Debug, PartialEq)]
enum Missing {
    /// Not evidence of anything: live membership can precede the accepted Space inventory, and
    /// fullscreen topology can precede a positive entry observation.
    Keep,
    /// It went fullscreen there.
    Fullscreen(SpaceId),
    /// It is gone from the active Spaces; to `inactive_target` if that is a user desktop.
    Absent { inactive_target: Option<SpaceId> },
}

fn missing_window(resolved: Resolved, fullscreen_topology: bool) -> Missing {
    match resolved {
        Resolved::Fullscreen(space) => Missing::Fullscreen(space),
        Resolved::Active { space, live } if live == [space] => Missing::Keep,
        Resolved::Inactive { space, user: true } => {
            Missing::Absent { inactive_target: Some(space) }
        }
        Resolved::Unknown | Resolved::Active { .. } | Resolved::Inactive { user: false, .. }
            if fullscreen_topology =>
        {
            Missing::Keep
        }
        Resolved::Unknown | Resolved::Active { .. } | Resolved::Inactive { user: false, .. } => {
            Missing::Absent { inactive_target: None }
        }
    }
}

/// What a reported fullscreen exit comes to, read off the Spaces the window is on now.
#[derive(Debug, PartialEq)]
enum FullscreenExit {
    /// It is in another fullscreen Space.
    Reentered(SpaceId),
    /// It is still in its fullscreen Space, or in one no display has: not over yet.
    NotYet,
    /// Over; it landed on `landed` if it is on exactly one Space.
    Over { landed: Option<SpaceId> },
}

fn fullscreen_exit(
    membership: &[SpaceId],
    fullscreen_space: SpaceId,
    is_fullscreen: impl Fn(SpaceId) -> bool,
    known: impl Fn(SpaceId) -> bool,
) -> FullscreenExit {
    if let Some(&space) = membership.iter().find(|&&space| is_fullscreen(space)) {
        return FullscreenExit::Reentered(space);
    }
    if membership.iter().any(|&space| space == fullscreen_space || !known(space)) {
        return FullscreenExit::NotYet;
    }
    FullscreenExit::Over {
        landed: (membership.len() == 1).then(|| membership[0]),
    }
}

/// The workspace part of a broadcast (`Reactor::workspace_header`).
pub(crate) struct WorkspaceHeader {
    pub workspace_id: rift_protocol::WorkspaceId,
    pub workspace_index: Option<u64>,
    pub workspace_name: String,
    pub space_id: u64,
    pub display_uuid: Option<String>,
}

/// Whose presentations (animations, cameras) an event ends before it is handled.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cancelled {
    Window(WindowId),
    Closed(WindowServerId),
    App(pid_t),
    All,
}

/// The presentations `event` ends: a window's when it goes away, an app's when it quits, all of
/// them when the topology changes. A space snapshot that is `restated` (not authoritative,
/// superseded, or presenting nothing new) is not a topology transition: cancelling then would
/// strand a window midway through an otherwise valid animation.
fn cancels(
    event: &Event,
    restated: impl FnOnce(&ForwardedSpaceState) -> bool,
) -> Option<Cancelled> {
    match event {
        Event::WindowDestroyed(wid) | Event::WindowInvalidated(wid, _) => {
            Some(Cancelled::Window(*wid))
        }
        Event::WindowClosed(wsid) => Some(Cancelled::Closed(*wsid)),
        Event::ApplicationTerminated(pid) | Event::ApplicationThreadTerminated(pid) => {
            Some(Cancelled::App(*pid))
        }
        Event::SpaceStateChanged(snapshot) if restated(snapshot) => None,
        Event::MissionControlNativeEntered
        | Event::TopologyInvalidated(_)
        | Event::SpaceStateChanged(_)
        | Event::SystemWoke => Some(Cancelled::All),
        _ => None,
    }
}

/// Whether presentations commit before `event` is handled: all but the notifications that
/// neither inspect camera position nor edit geometry.
fn commits(event: &Event) -> bool {
    !matches!(
        event,
        Event::WindowFrameChanged(_, _, _, Requested(true))
            | Event::WindowFrameWriteFailed(..)
            | Event::WindowTitleChanged(..)
            | Event::MenuOpened(_)
            | Event::MenuClosed(_)
            | Event::WindowInventoryRefreshRequested(_)
            | Event::RaiseCompleted { .. }
            | Event::RaiseTimeout { .. }
            | Event::ApplicationDeactivated(_)
            | Event::ApplicationGloballyDeactivated(_)
            | Event::SessionDidBecomeActive
            | Event::ActiveDisplayChanged { .. }
    )
}

/// What the layout makes of each drop of `window` a drag offers: the frame it would give it.
fn drop_previews<'a>(
    window: WindowId,
    space_state: &'a ForwardedSpaceState,
    layout: &'a LayoutManager,
    core: &'a crate::roc_twin::TwinnedWorkspaces,
    config: &'a Config,
) -> impl Fn(&crate::actor::drag::DropIntent) -> Option<crate::layout_engine::engine::DropPreview> + 'a
{
    move |intent| {
        let screen = space_state.screen_by_space(intent.space)?;
        layout.layout_engine.drop_preview_frame(
            core,
            intent.space,
            window,
            intent.window,
            intent.action,
            screen.frame,
            screen.display_uuid_opt(),
            &config.settings.ui.stack_line,
        )
    }
}
