pub(crate) mod core_geometry;
pub mod engine;
mod floating;
pub(crate) mod graph;
pub mod systems;
pub mod utils;
pub(crate) mod workspaces;

pub(crate) use core_geometry::{
    Shadow, cg_rect, core_gaps, core_rect, layout_divergences, layout_shadows,
};
pub(crate) use engine::{AwaitedDiscovery, WindowLayoutInfo};
pub use engine::{
    EventResponse, LayoutCommand, LayoutEngine, LayoutEvent, LayoutEventOutcome, ResolvedWindow,
    RestoreReport, RestoreRequest, RestoreScope, RestoreSource, SpaceLayout, StartingLayout,
};
pub(crate) use floating::FloatingManager;
pub use graph::{Direction, LayoutKind, Orientation, ResizeOrientation};

/// What a dropped window does to its target: the core's action, over the layout's directions.
pub type WindowDropAction = rift_core::placement::WindowDropAction<Direction>;

impl From<crate::common::config::MouseDropAction> for WindowDropAction {
    fn from(action: crate::common::config::MouseDropAction) -> Self {
        match action {
            crate::common::config::MouseDropAction::Swap => Self::Swap,
            crate::common::config::MouseDropAction::Stack => Self::Stack,
        }
    }
}

/// The user's destination and placement; source membership and classification are authoritative.
#[derive(Debug, Clone)]
pub struct WorkspaceDropRequest {
    pub window: crate::actor::app::WindowId,
    pub workspace: VirtualWorkspaceId,
    pub target: Option<(crate::actor::app::WindowId, WindowDropAction)>,
    pub frame: Option<objc2_core_foundation::CGRect>,
}

pub(crate) struct WindowDropRequest {
    pub source: crate::actor::app::WindowId,
    pub target: crate::actor::app::WindowId,
    pub space: crate::sys::screen::SpaceId,
    pub action: WindowDropAction,
}
pub(crate) use systems::LayoutId;
pub use systems::{
    BspLayoutSystem, LayoutSystem, LayoutSystemKind, MasterStackLayoutSystem,
    ScrollingLayoutSystem, StackLayoutSystem, TraditionalLayoutSystem,
};

pub use crate::model::virtual_workspace::{VirtualWorkspaceId, WorkspaceStore};
