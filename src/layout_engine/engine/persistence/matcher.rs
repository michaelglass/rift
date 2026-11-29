use super::*;
use crate::layout_engine::systems::WindowChange;

/// Which saved windows a live window is matched against.
pub(super) enum Pool<'a> {
    /// The startup restore's, awaiting their live identities.
    Startup,
    /// An explicit restore's, matched within the call and never awaiting, beside the startup's.
    Restore(&'a mut HashMap<WindowId, SavedWindow>),
}

/// Which saved destinations a live window may adopt.
#[derive(Clone, Copy)]
pub(super) enum MatchScope<'a> {
    /// Discovery: the window's current native Space.
    Space(SpaceId),
    /// An explicit restore: exactly the workspaces it replaced.
    Workspaces(&'a [VirtualWorkspaceId]),
}

impl LayoutEngine {
    fn saved_window_in_scope(
        &self,
        windows: Windows<'_>,
        saved: &SavedWindow,
        scope: MatchScope<'_>,
    ) -> bool {
        match scope {
            MatchScope::Workspaces(targets) => targets.contains(&saved.workspace),
            MatchScope::Space(space) => {
                let destination = self
                    .workspaces
                    .reading(windows)
                    .workspace_space(saved.workspace)
                    .expect("a listed workspace has a Space");
                // A shared workspace carries its windows between native Spaces, while a
                // per-display workspace is defined by the one it belongs to.
                !self.persistence.machine().unresolved(&destination)
                    && (destination == space
                        || self.workspaces.effective_mode() == WorkspaceMode::Global)
            }
        }
    }

    /// The closest saved size among same-app, same-title candidates; a tie is rejected rather than
    /// assigning a slot arbitrarily. Size only disambiguates: it is layout output, so it must not
    /// veto a restarted application's unique title.
    fn fuzzy_saved_window(
        &self,
        windows: Windows<'_>,
        candidates: &[(WindowId, &SavedWindow)],
        live: &WindowFingerprint,
        scope: MatchScope<'_>,
    ) -> Option<WindowId> {
        let mut closest = None;
        let mut closest_delta = f64::INFINITY;
        let mut tied = false;
        for &(window, saved) in candidates {
            let fingerprint = &saved.fingerprint;
            if !fingerprint.same_known_app(live)
                || !fingerprint.same_title(live)
                || !self.saved_window_in_scope(windows, saved, scope)
            {
                continue;
            }
            let delta = fingerprint.size_delta(live);
            if delta < closest_delta {
                closest = Some(window);
                closest_delta = delta;
                tied = false;
            } else if delta == closest_delta {
                tied = true;
            }
        }
        (!tied).then_some(closest).flatten()
    }

    /// Every saved window a live one may be matched against: the startup's, and an explicit
    /// restore's own (their keys are disjoint: a restore's window forgets the startup's under the
    /// same key before it joins the pool).
    fn candidates<'s>(&'s self, pool: &'s Pool<'_>) -> Vec<(WindowId, &'s SavedWindow)> {
        let startup = self.persistence.iter().map(|(window, saved)| (*window, saved));
        match pool {
            Pool::Startup => startup.collect(),
            Pool::Restore(own) => {
                startup.chain(own.iter().map(|(window, saved)| (*window, saved))).collect()
            }
        }
    }

    fn take_saved(&mut self, pool: &mut Pool<'_>, window: WindowId) -> Option<SavedWindow> {
        match pool {
            Pool::Restore(own) if own.contains_key(&window) => own.remove(&window),
            Pool::Restore(_) | Pool::Startup => self.persistence.remove(&window),
        }
    }

    /// Resolve what a live window means for pending restoration; true if it adopted a placement.
    ///
    /// Exact evidence proves its placeholder stale wherever it is: the window stays put if the
    /// destination is out of scope, and duplicates of its server id go with it. A slot under the
    /// window's own id that it did not select describes a different window it must not inherit.
    pub(super) fn reconcile_saved_window(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        window: WindowId,
        live: &WindowFingerprint,
        scope: MatchScope<'_>,
        pool: &mut Pool<'_>,
    ) -> bool {
        let assigned = window_store.read().workspace_for_window(window);
        let (selected, stale) = {
            let candidates = self.candidates(pool);
            let direct = candidates.iter().any(|(candidate, saved)| {
                *candidate == window && saved.fingerprint.same_process_window(live)
            });
            let exact = direct.then_some(window).or_else(|| {
                (candidates.iter())
                    .filter(|(_, saved)| saved.fingerprint.same_server_window(live))
                    .max_by_key(|(candidate, saved)| {
                        (
                            self.saved_window_in_scope(window_store.read(), saved, scope),
                            Some(saved.workspace) == assigned,
                            std::cmp::Reverse(*candidate),
                        )
                    })
                    .map(|(candidate, _)| *candidate)
            });
            let selected = exact
                .or_else(|| self.fuzzy_saved_window(window_store.read(), &candidates, live, scope));
            let stale: Vec<_> = (candidates.iter())
                .filter(|(candidate, saved)| {
                    Some(*candidate) != selected
                        && (*candidate == window
                            || (exact.is_some()
                                && live.window_server_id.is_some()
                                && saved.fingerprint.window_server_id == live.window_server_id))
                })
                .map(|(candidate, _)| *candidate)
                .collect();
            (selected, stale)
        };
        for candidate in stale {
            if let Some(saved) = self.take_saved(pool, candidate) {
                self.discard_saved_window(candidate, saved);
            }
        }
        let Some(selected) = selected else {
            return false;
        };
        let saved = self.take_saved(pool, selected).expect("a selected window is a candidate");
        if self.saved_window_in_scope(window_store.read(), &saved, scope) {
            self.adopt_saved_window(window_store, selected, window, saved);
            return true;
        }
        self.discard_saved_window(selected, saved);
        false
    }

    fn adopt_saved_window(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        old: WindowId,
        live: WindowId,
        saved: SavedWindow,
    ) {
        if let Some(previous) = window_store
            .read()
            .workspace_for_window(live)
            .filter(|id| *id != saved.workspace)
        {
            self.workspaces[previous].layout_system.update(WindowChange::Remove(live));
            self.floats.remove_workspace_window(previous, live);
        }
        self.transfer_persistent_window_identity(old, live);
        if let Some(frame) = saved.frame {
            self.workspaces[saved.workspace]
                .layout_system
                .update(WindowChange::Remove(live));
            self.floats.add_floating(live);
            self.floats.store(saved.workspace, live, frame);
        } else {
            self.floats.remove_floating(live);
            self.floats.remove_workspace_window(saved.workspace, live);
        }
        let space = self
            .workspaces
            .reading(window_store.read())
            .workspace_space(saved.workspace)
            .expect("a listed workspace has a Space");
        let _ =
            self.workspaces
                .assign_window_to_workspace(window_store, space, live, saved.workspace);
    }

    pub(super) fn discard_saved_window(&mut self, window: WindowId, saved: SavedWindow) {
        let workspace = &mut self.workspaces[saved.workspace];
        if saved.frame.is_none() {
            workspace.layout_system.update(WindowChange::Remove(window));
        }
        if workspace.last_focused() == Some(window) {
            workspace.set_last_focused(None);
        }
        if self.floats.last_focus() == Some(window) {
            self.floats.set_last_focus(None);
        }
    }

    pub(super) fn discard_saved_windows(&mut self, windows: Vec<WindowId>) -> usize {
        let count = windows.len();
        for window in windows {
            self.forget_persisted_window(window);
        }
        count
    }

    pub(crate) fn discard_unmatched_candidates_for_app(
        &mut self,
        windows: Windows<'_>,
        pid: pid_t,
        app_id: Option<&str>,
        discovered_spaces: &[SpaceId],
    ) -> usize {
        use rift_core::persistence::Discovery;
        match self.persistence.discovery_finished(pid, app_id, discovered_spaces) {
            Discovery::Settle => {}
            Discovery::Queued | Discovery::Nothing => return 0,
        }
        let finished = self
            .persistence
            .iter()
            .filter(|(window, saved)| {
                (window.pid == pid
                    || app_id.is_some_and(|id| saved.fingerprint.app_id.as_deref() == Some(id)))
                    && discovered_spaces.contains(
                        &self
                            .workspaces
                            .reading(windows)
                            .workspace_space(saved.workspace)
                            .expect("a listed workspace has a Space"),
                    )
            })
            .map(|(window, _)| *window)
            .collect();
        self.discard_saved_windows(finished)
    }

    /// Catch up on what happened while the topology was unknown: windows assigned then, in
    /// discovery's own terms, and then the discoveries that finished.
    pub(super) fn settle_awaited_windows(
        &mut self,
        window_store: &mut WindowsMut<'_>,
        discoveries: Vec<AwaitedDiscovery>,
    ) {
        let assigned: Vec<_> = (window_store.iter_windows())
            .filter_map(|(window, state)| {
                let workspace = window_store.read().workspace_for_window(window)?;
                Some((window, WindowFingerprint::of(window, state), workspace))
            })
            .collect();
        for (window, live, workspace) in assigned {
            let scope = MatchScope::Space(
                self.workspaces
                    .reading(window_store.read())
                    .workspace_space(workspace)
                    .expect("a listed workspace has a Space"),
            );
            if self.is_restoring()
                && self.reconcile_saved_window(
                    window_store,
                    window,
                    &live,
                    scope,
                    &mut Pool::Startup,
                )
            {
                let owner = window_store.read().workspace_for_window(window).unwrap_or(workspace);
                let owner_space = self
                    .workspaces
                    .reading(window_store.read())
                    .workspace_space(owner)
                    .expect("a listed workspace has a Space");
                self.add_window_to_layout(window_store.read(), owner_space, window);
            }
        }
        for discovery in discoveries {
            self.discard_unmatched_candidates_for_app(
                window_store.read(),
                discovery.pid,
                discovery.app_id.as_deref(),
                &discovery.spaces,
            );
        }
    }

    /// A stale WindowServer id is not enough to reject a candidate: the same application may have
    /// restarted and can still supply a fuzzy match. Only candidates with neither a running
    /// application nor an exact live window are removed, so the per-window query runs only for a
    /// window whose application is not running.
    pub(super) fn discard_unmatchable_startup_candidates(
        &mut self,
        mut window_server_identity_exists: impl FnMut(WindowId, u32) -> bool,
        mut application_identity_exists: impl FnMut(&str) -> bool,
    ) -> usize {
        let mut running: HashMap<&str, bool> = HashMap::default();
        let unmatchable = self
            .persistence
            .iter()
            .filter(|(window, saved)| {
                let application_exists =
                    saved.fingerprint.app_id.as_deref().is_some_and(|app_id| {
                        *running
                            .entry(app_id)
                            .or_insert_with(|| application_identity_exists(app_id))
                    });
                !application_exists
                    && !saved
                        .fingerprint
                        .window_server_id
                        .is_some_and(|id| window_server_identity_exists(**window, id))
            })
            .map(|(window, _)| *window)
            .collect();
        self.discard_saved_windows(unmatchable)
    }
}
