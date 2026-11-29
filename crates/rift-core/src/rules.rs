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
}
