use objc2_core_foundation::{CGPoint, CGRect};
use regex::{Regex, RegexBuilder};
use tracing::warn;

use crate::actor::app::WindowId;
use crate::common::config::{AppRulePosition, AppRuleSize, AppWorkspaceRule, WorkspaceSelector};
use crate::model::VirtualWorkspaceId;
use crate::sys::screen::SpaceId;

#[derive(Debug, Clone, Copy, Default)]
pub struct WindowRuleContext<'a> {
    pub app_bundle_id: Option<&'a str>,
    pub app_name: Option<&'a str>,
    pub window_title: Option<&'a str>,
    pub ax_role: Option<&'a str>,
    pub ax_subrole: Option<&'a str>,
    pub window_tags: Option<u64>,
}

/// A matching rule's action, parsed once from its configuration (config slice C1).
pub type AppRuleDecision =
    rift_core::rules::Action<WorkspaceSelector, AppRulePosition, AppRuleSize>;

/// A rule's configured effects as its action: each optional field or flag a named choice. The
/// file format is unchanged; what validation warns is ignored is left out here (a position on a
/// tiled rule, an unmanaged rule's effects but its workspace), as it always was ignored.
pub(crate) fn parse_action(
    manage: Option<bool>,
    workspace: Option<WorkspaceSelector>,
    floating: bool,
    position: Option<AppRulePosition>,
    size: Option<AppRuleSize>,
    respect_min_size: bool,
    focus: bool,
) -> AppRuleDecision {
    use rift_core::rules::{
        Action, Focus, Managed, Management, MinSize, Placement, Position, Size, WorkspaceTarget,
    };
    let workspace = match workspace {
        Some(selector) => WorkspaceTarget::To(selector),
        None => WorkspaceTarget::Stay,
    };
    let management = match manage {
        Some(false) => return Action::Unmanaged { workspace },
        Some(true) => Management::Forced,
        None => Management::Heuristic,
    };
    let size = match size {
        Some(size) => Size::To(size),
        None => Size::Keep,
    };
    Action::Managed(Managed {
        management,
        workspace,
        placement: if floating {
            Placement::Floating {
                position: match position {
                    Some(position) => Position::At(position),
                    None => Position::Keep,
                },
                size,
            }
        } else {
            Placement::Tiled { size }
        },
        focus: if focus { Focus::Take } else { Focus::Leave },
        min_size: if respect_min_size {
            MinSize::Respect
        } else {
            MinSize::Ignore
        },
    })
}

/// Complete result of applying a managed app rule to workspace policy.
///
/// The layout engine consumes this as one unit so rule effects do not get
/// independently re-derived at each integration point.
#[derive(Debug, Clone, Copy)]
pub struct AppRuleEffects {
    /// Source captured by the membership mutation, used only to update layout projections.
    pub source_workspace: Option<VirtualWorkspaceId>,
    pub workspace_id: VirtualWorkspaceId,
    pub placement: rift_core::rules::Placement<AppRulePosition, AppRuleSize>,
    pub min_size: rift_core::rules::MinSize,
    /// The rule's focus, emitted only for a real transition.
    pub focus: rift_core::rules::Focus,
    /// Whether the rule applied before this one floated the window.
    pub earlier: rift_core::rules::EarlierRule,
}

impl AppRuleEffects {
    /// Whether the rule's window floats (as the core's rule float decision reads its facts).
    pub(crate) fn should_float(self, was_floating: bool) -> bool {
        rift_core::rules::should_float(self.placement.kind(), self.earlier, was_floating)
    }

    /// A floating rule's placement request, if it names a position or a size.
    pub(crate) fn floating_placement(
        self,
        window: WindowId,
        space: SpaceId,
    ) -> Option<AppRulePlacement> {
        let (position, size) = rift_core::rules::floating_request(&self.placement)?;
        Some(AppRulePlacement { window, space, position, size })
    }

    /// A tiled rule's resize request, if it names a size (whether it applies is the frame
    /// decision's).
    pub(crate) fn tiled_resize(self, window: WindowId, space: SpaceId) -> Option<AppRuleResize> {
        let size = rift_core::rules::tiled_size(&self.placement)?;
        Some(AppRuleResize {
            window,
            space,
            workspace_id: self.workspace_id,
            size,
        })
    }
}

/// Workspace-policy result for one evaluated window.
#[derive(Debug, Clone, Copy)]
pub enum AppRuleResult {
    Managed(AppRuleEffects),
    Rejected(AppRuleRejection),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppRuleRejection {
    ExplicitRule,
    Heuristic,
}

/// Frame and workspace requests from observing a single window.
#[derive(Debug, Default)]
pub(crate) struct AppRuleOutcome {
    pub(crate) frame: AppRuleFrame,
    pub(crate) workspace_focus: Option<AppRuleWorkspaceFocus>,
}

/// An app rule's frame request: the core's, over the placement and resize it carries.
pub(crate) type AppRuleFrame = rift_core::placement::RuleFrame<AppRulePlacement, AppRuleResize>;

/// One-shot frame request derived from a floating app rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AppRulePlacement {
    pub(crate) window: WindowId,
    pub(crate) space: SpaceId,
    pub(crate) position: rift_core::rules::Position<AppRulePosition>,
    pub(crate) size: rift_core::rules::Size<AppRuleSize>,
}

impl AppRulePlacement {
    pub(crate) fn resolve_frame(self, current: CGRect, screen: CGRect) -> CGRect {
        use rift_core::rules::{Position, Size};
        let mut frame = current;
        if let Size::To(size) = self.size {
            if let Some(width) = size.w {
                frame.size.width = width;
            }
            if let Some(height) = size.h {
                frame.size.height = height;
            }
        }
        if let Position::At(position) = self.position {
            let travel_x = (screen.size.width - frame.size.width).max(0.0);
            let travel_y = (screen.size.height - frame.size.height).max(0.0);
            frame.origin = CGPoint::new(
                screen.origin.x + travel_x * position.x,
                screen.origin.y + travel_y * position.y,
            );
        }
        frame
    }
}

/// One-time tiled resize applied after the window has entered its layout tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AppRuleResize {
    pub(crate) window: WindowId,
    pub(crate) space: SpaceId,
    pub(crate) workspace_id: VirtualWorkspaceId,
    pub(crate) size: AppRuleSize,
}

/// Reactor-owned part of a focus rule: switching workspaces requires saving
/// the currently visible floating frames before the engine activates the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AppRuleWorkspaceFocus {
    pub(crate) window: WindowId,
    pub(crate) space: SpaceId,
    pub(crate) workspace: VirtualWorkspaceId,
}

#[derive(Debug, Clone)]
struct CompiledRule {
    action: AppRuleDecision,
    app_id: Option<String>,
    app_name: Option<String>,
    title_regex: Option<Regex>,
    title_substring: Option<String>,
    ax_role: Option<String>,
    ax_subrole: Option<String>,
    window_tags: Option<u64>,
    specificity: usize,
}

/// Compiles and evaluates app policy without depending on workspaces, windows,
/// the reactor, or the layout engine.
#[derive(Debug, Clone, Default)]
pub struct AppRuleEngine {
    /// The compiled rules, in configuration order (the selection's tie-break).
    rules: Vec<CompiledRule>,
}

impl AppRuleEngine {
    pub fn new(rules: &[AppWorkspaceRule]) -> Self {
        Self {
            rules: (rules.iter().cloned().enumerate())
                .filter_map(|(index, rule)| CompiledRule::new(index, rule))
                .collect(),
        }
    }

    pub fn evaluate(&self, context: WindowRuleContext<'_>) -> Option<AppRuleDecision> {
        self.evaluate_observation(context, false, || None)
    }

    pub fn evaluate_for_title_change(
        &self,
        context: WindowRuleContext<'_>,
    ) -> Option<AppRuleDecision> {
        self.evaluate_observation(context, true, || None)
    }

    pub(crate) fn evaluate_observation(
        &self,
        context: WindowRuleContext<'_>,
        title_change: bool,
        read_tags: impl FnOnce() -> Option<u64>,
    ) -> Option<AppRuleDecision> {
        use rift_core::rules::{Fallback, Observation, SelectAsk, Selection};
        let read_tags = std::cell::LazyCell::new(|| context.window_tags.or_else(read_tags));
        let ask = SelectAsk {
            candidates: self.candidates(context, || *read_tags),
            observation: if title_change {
                Observation::TitleChange
            } else {
                Observation::Discovery
            },
        };
        match crate::layout_engine::LayoutEngine::configuring(&ask) {
            Selection::NoRule => None,
            Selection::Rule { position, fallback } => {
                let decision = self.rules[position].action.clone();
                Some(match fallback {
                    Fallback::AsIs => decision,
                    Fallback::TitleIndependent => decision.title_independent_fallback(),
                })
            }
        }
    }

    /// Every rule's match against the window, in configuration order (the window's tags are read
    /// only for a rule whose other fields match, and once).
    fn candidates(
        &self,
        context: WindowRuleContext<'_>,
        tags: impl Fn() -> Option<u64>,
    ) -> Vec<rift_core::rules::Match> {
        use rift_core::rules::{Match, MatchedOn};
        let app_id = context.app_bundle_id.map(str::to_ascii_lowercase);
        let app_name = context.app_name.map(str::to_lowercase);
        let title = context.window_title.map(str::to_lowercase);
        (self.rules.iter())
            .map(|rule| {
                let matched =
                    rule.matches(context, app_id.as_deref(), app_name.as_deref(), title.as_deref())
                        && rule
                            .window_tags
                            .is_none_or(|mask| tags().is_some_and(|tags| tags & mask == mask));
                match matched {
                    false => Match::Unmatched,
                    true => Match::Matched {
                        specificity: rule.specificity,
                        on: if rule.matches_title() {
                            MatchedOn::Title
                        } else {
                            MatchedOn::Other
                        },
                    },
                }
            })
            .collect()
    }
}

impl CompiledRule {
    fn matches_title(&self) -> bool { self.title_regex.is_some() || self.title_substring.is_some() }

    fn new(index: usize, rule: AppWorkspaceRule) -> Option<Self> {
        let AppWorkspaceRule {
            app_id,
            workspace,
            floating,
            position,
            size,
            respect_min_size,
            focus,
            manage,
            app_name,
            title_regex,
            title_substring,
            ax_role,
            ax_subrole,
            window_tags,
        } = rule;
        if window_tags == Some(0) {
            return None;
        }
        let app_id = nonempty(app_id).map(|value| value.to_ascii_lowercase());
        let app_name = nonempty(app_name).map(|value| value.to_lowercase());
        let title_substring = nonempty(title_substring).map(|value| value.to_lowercase());
        let ax_role = nonempty(ax_role);
        let ax_subrole = nonempty(ax_subrole);
        let title_regex = match nonempty(title_regex) {
            Some(pattern) => match RegexBuilder::new(&pattern).case_insensitive(true).build() {
                Ok(regex) => Some(regex),
                Err(error) => {
                    warn!(%error, %pattern, index, "Ignoring app rule with invalid title regex");
                    return None;
                }
            },
            None => None,
        };
        let specificity = [
            app_id.is_some(),
            app_name.is_some(),
            title_regex.is_some(),
            title_substring.is_some(),
            ax_role.is_some(),
            ax_subrole.is_some(),
            window_tags.is_some(),
        ]
        .into_iter()
        .filter(|present| *present)
        .count();
        if specificity == 0 {
            warn!(index, "Ignoring app rule without a matcher");
            return None;
        }
        Some(Self {
            action: parse_action(
                manage,
                workspace,
                floating,
                position,
                size,
                respect_min_size,
                focus,
            ),
            app_id,
            app_name,
            title_regex,
            title_substring,
            ax_role,
            ax_subrole,
            window_tags,
            specificity,
        })
    }

    fn matches(
        &self,
        context: WindowRuleContext<'_>,
        app_id: Option<&str>,
        app_name: Option<&str>,
        title: Option<&str>,
    ) -> bool {
        self.app_id.as_deref().is_none_or(|rule| app_id == Some(rule))
            && self.app_name.as_deref().is_none_or(|rule| {
                app_name.is_some_and(|actual| rule.contains(actual) || actual.contains(rule))
            })
            && self.title_regex.as_ref().is_none_or(|regex| {
                context.window_title.is_some_and(|actual| regex.is_match(actual))
            })
            && self
                .title_substring
                .as_deref()
                .is_none_or(|rule| title.is_some_and(|actual| actual.contains(rule)))
            && self.ax_role.as_deref().is_none_or(|rule| context.ax_role == Some(rule))
            && self.ax_subrole.as_deref().is_none_or(|rule| context.ax_subrole == Some(rule))
    }
}

fn nonempty(value: Option<String>) -> Option<String> { value.filter(|value| !value.is_empty()) }

#[cfg(test)]
mod tests {
    use super::*;

    /// The workspace a decision names.
    fn workspace(decision: &AppRuleDecision) -> Option<WorkspaceSelector> {
        use rift_core::rules::{Action, Managed, WorkspaceTarget};
        match decision {
            Action::Unmanaged { workspace } | Action::Managed(Managed { workspace, .. }) => {
                match workspace {
                    WorkspaceTarget::To(selector) => Some(selector.clone()),
                    WorkspaceTarget::Stay => None,
                }
            }
        }
    }

    fn rule(app_id: &str, workspace: usize) -> AppWorkspaceRule {
        AppWorkspaceRule {
            app_id: Some(app_id.into()),
            workspace: Some(WorkspaceSelector::Index(workspace)),
            ..Default::default()
        }
    }

    #[test]
    fn tag_mask_requires_all_bits_and_known_tags() {
        let engine = AppRuleEngine::new(&[AppWorkspaceRule {
            window_tags: Some(130),
            floating: true,
            ..Default::default()
        }]);
        for (tags, matches) in [
            (Some(130), true),
            (Some(131), true),
            (Some(2), false),
            (Some(128), false),
            (Some(0), false),
            (None, false),
        ] {
            assert_eq!(
                engine
                    .evaluate(WindowRuleContext {
                        window_tags: tags,
                        ..Default::default()
                    })
                    .is_some(),
                matches
            );
        }
        let encoded = toml::to_string(&AppWorkspaceRule {
            window_tags: Some(130),
            ..Default::default()
        })
        .unwrap();
        assert!(encoded.contains("window_tags = 130"));
        assert_eq!(
            toml::from_str::<AppWorkspaceRule>(&encoded).unwrap().window_tags,
            Some(130)
        );
    }

    #[test]
    fn evaluates_without_workspace_or_layout_state() {
        let rule = AppWorkspaceRule {
            app_id: Some("com.example.Editor".into()),
            workspace: None,
            floating: true,
            position: Some(AppRulePosition { x: 0.4, y: 0.7 }),
            size: Some(AppRuleSize { w: Some(640.0), h: Some(480.0) }),
            focus: true,
            manage: Some(true),
            title_regex: Some("project \\d+".into()),
            ..Default::default()
        };
        let engine = AppRuleEngine::new(&[rule]);
        assert_eq!(
            engine.evaluate(WindowRuleContext {
                app_bundle_id: Some("COM.EXAMPLE.EDITOR"),
                window_title: Some("Project 42"),
                ..Default::default()
            }),
            Some(rift_core::rules::Action::Managed(rift_core::rules::Managed {
                management: rift_core::rules::Management::Forced,
                workspace: rift_core::rules::WorkspaceTarget::Stay,
                placement: rift_core::rules::Placement::Floating {
                    position: rift_core::rules::Position::At(AppRulePosition { x: 0.4, y: 0.7 }),
                    size: rift_core::rules::Size::To(AppRuleSize {
                        w: Some(640.0),
                        h: Some(480.0)
                    }),
                },
                focus: rift_core::rules::Focus::Take,
                min_size: rift_core::rules::MinSize::Ignore,
            }))
        );
    }

    #[test]
    fn specificity_wins_then_earlier_configuration_order_breaks_ties() {
        let first = rule("com.example.Editor", 0);
        let mut equally_specific = rule("com.example.Editor", 1);
        equally_specific.title_substring = Some("project".into());
        let mut most_specific = rule("com.example.Editor", 2);
        most_specific.title_substring = Some("project".into());
        most_specific.ax_role = Some("AXWindow".into());
        let mut tied_later = most_specific.clone();
        tied_later.workspace = Some(WorkspaceSelector::Index(3));
        let engine = AppRuleEngine::new(&[first, equally_specific, most_specific, tied_later]);

        let decision = engine
            .evaluate(WindowRuleContext {
                app_bundle_id: Some("com.example.editor"),
                window_title: Some("Project notes"),
                ax_role: Some("AXWindow"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(workspace(&decision), Some(WorkspaceSelector::Index(2)));
    }

    #[test]
    fn invalid_or_empty_matchers_never_become_wildcards() {
        let mut invalid_regex = rule("com.example.Editor", 1);
        invalid_regex.title_regex = Some("[".into());
        let mut empty = rule("", 2);
        empty.app_id = Some(String::new());
        let engine = AppRuleEngine::new(&[invalid_regex, empty]);

        assert!(
            engine
                .evaluate(WindowRuleContext {
                    app_bundle_id: Some("com.example.Editor"),
                    window_title: Some("anything"),
                    ..Default::default()
                })
                .is_none()
        );
    }

    #[test]
    fn title_change_does_not_reassert_workspace_from_non_title_fallback() {
        let generic = rule("com.example.Editor", 1);
        let mut titled = rule("com.example.Editor", 2);
        titled.title_substring = Some("special".into());
        titled.size = Some(AppRuleSize { w: Some(80.0), h: None });
        let engine = AppRuleEngine::new(&[generic, titled]);

        let fallback = engine
            .evaluate_for_title_change(WindowRuleContext {
                app_bundle_id: Some("com.example.Editor"),
                window_title: Some("ordinary window"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(workspace(&fallback), None);

        let title_match = engine
            .evaluate_for_title_change(WindowRuleContext {
                app_bundle_id: Some("com.example.Editor"),
                window_title: Some("special window"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(workspace(&title_match), Some(WorkspaceSelector::Index(2)));
        assert_eq!(
            title_match,
            rift_core::rules::Action::Managed(rift_core::rules::Managed {
                management: rift_core::rules::Management::Heuristic,
                workspace: rift_core::rules::WorkspaceTarget::To(WorkspaceSelector::Index(2)),
                placement: rift_core::rules::Placement::Tiled {
                    size: rift_core::rules::Size::To(AppRuleSize { w: Some(80.0), h: None }),
                },
                focus: rift_core::rules::Focus::Leave,
                min_size: rift_core::rules::MinSize::Ignore,
            })
        );
    }
}

/// Config slice C1 parses each rule into its action at the boundary; nothing gets stricter. For
/// each of today's validation warnings, the configuration still loads with the warning, and the
/// rule is kept (with the warned-of effect left out, as it always was ignored) or dropped exactly
/// as before.
#[cfg(test)]
mod warnings_stay_warnings {
    use rift_core::rules::{Action, Managed, Placement, Size, WorkspaceTarget};

    use super::*;
    use crate::common::config::VirtualWorkspaceSettings;

    const APP: &str = "com.example.app";

    fn base() -> AppWorkspaceRule {
        AppWorkspaceRule {
            app_id: Some(APP.into()),
            ..Default::default()
        }
    }

    fn warns(rule: &AppWorkspaceRule, needle: &str) {
        let settings = VirtualWorkspaceSettings {
            app_rules: vec![rule.clone()],
            ..Default::default()
        };
        let issues = settings.validate();
        assert!(
            issues.iter().any(|issue| issue.contains(needle)),
            "warns {needle:?}: {issues:?}"
        );
    }

    fn evaluated(
        rule: AppWorkspaceRule,
        context: WindowRuleContext<'_>,
    ) -> Option<AppRuleDecision> {
        AppRuleEngine::new(&[rule]).evaluate(context)
    }

    fn app() -> WindowRuleContext<'static> {
        WindowRuleContext {
            app_bundle_id: Some(APP),
            ..Default::default()
        }
    }

    #[test]
    fn each_warning_keeps_or_drops_its_rule_as_before() {
        // Kept, effect as configured.
        let far = AppWorkspaceRule {
            workspace: Some(WorkspaceSelector::Index(99)),
            ..base()
        };
        warns(&far, "references workspace 99");
        assert!(evaluated(far, app()).is_some_and(|d| d.names_workspace()));

        let odd = AppWorkspaceRule {
            app_id: Some("nodots".into()),
            ..Default::default()
        };
        warns(&odd, "suspicious app_id");
        assert!(
            evaluated(odd, WindowRuleContext {
                app_bundle_id: Some("nodots"),
                ..Default::default()
            })
            .is_some()
        );

        let wide = AppWorkspaceRule {
            window_tags: Some(u64::MAX),
            ..base()
        };
        warns(&wide, "window_tags must be between");
        assert!(
            evaluated(wide, WindowRuleContext {
                window_tags: Some(u64::MAX),
                ..app()
            })
            .is_some(),
            "kept: it matches its own tags"
        );

        let nan = AppWorkspaceRule {
            floating: true,
            position: Some(AppRulePosition { x: f64::NAN, y: 2.0 }),
            ..base()
        };
        warns(&nan, "position x and y must be finite");
        assert!(matches!(
            evaluated(nan, app()),
            Some(Action::Managed(Managed {
                placement: Placement::Floating { .. },
                ..
            }))
        ));

        let empty_size = AppWorkspaceRule {
            size: Some(AppRuleSize { w: None, h: None }),
            ..base()
        };
        warns(&empty_size, "size must specify at least one of w or h");
        assert!(matches!(
            evaluated(empty_size, app()),
            Some(Action::Managed(Managed {
                placement: Placement::Tiled {
                    size: Size::To(AppRuleSize { w: None, h: None })
                },
                ..
            }))
        ));

        let negative = AppWorkspaceRule {
            size: Some(AppRuleSize { w: Some(-1.0), h: None }),
            ..base()
        };
        warns(&negative, "size dimensions must be finite positive values");
        assert!(evaluated(negative, app()).is_some());

        // Kept, the warned-of effect left out (it was never applied).
        let tiled_position = AppWorkspaceRule {
            position: Some(AppRulePosition { x: 0.5, y: 0.5 }),
            ..base()
        };
        warns(&tiled_position, "position only applies when floating = true");
        assert!(matches!(
            evaluated(tiled_position, app()),
            Some(Action::Managed(Managed {
                placement: Placement::Tiled { size: Size::Keep },
                ..
            }))
        ));

        let unmanaged = AppWorkspaceRule {
            manage: Some(false),
            workspace: Some(WorkspaceSelector::Index(1)),
            floating: true,
            focus: true,
            ..base()
        };
        warns(&unmanaged, "sets manage = false");
        assert_eq!(
            evaluated(unmanaged, app()),
            Some(Action::Unmanaged {
                workspace: WorkspaceTarget::To(WorkspaceSelector::Index(1))
            }),
            "only the workspace is kept: the new-window placement question reads it"
        );

        // Kept, an empty matcher field counted as absent.
        let empty_role = AppWorkspaceRule {
            ax_role: Some(String::new()),
            ..base()
        };
        warns(&empty_role, "has empty ax_role");
        assert!(evaluated(empty_role, app()).is_some());

        // A duplicate is kept and never wins (the earlier rule wins the tie).
        let first = AppWorkspaceRule {
            workspace: Some(WorkspaceSelector::Index(0)),
            ..base()
        };
        let second = AppWorkspaceRule {
            workspace: Some(WorkspaceSelector::Index(1)),
            ..base()
        };
        let settings = VirtualWorkspaceSettings {
            app_rules: vec![first.clone(), second.clone()],
            ..Default::default()
        };
        assert!(settings.validate().iter().any(|issue| issue.contains("never applies")));
        assert_eq!(
            AppRuleEngine::new(&[first.clone(), second]).evaluate(app()),
            AppRuleEngine::new(&[first]).evaluate(app())
        );

        // Dropped.
        let no_matcher = AppWorkspaceRule {
            floating: true,
            ..Default::default()
        };
        warns(&no_matcher, "needs at least one matching condition");
        assert!(evaluated(no_matcher, WindowRuleContext::default()).is_none());

        let zero_tags = AppWorkspaceRule {
            window_tags: Some(0),
            ..Default::default()
        };
        warns(&zero_tags, "window_tags must be between");
        assert!(
            evaluated(zero_tags, WindowRuleContext {
                window_tags: Some(0),
                ..Default::default()
            })
            .is_none()
        );

        let bad_regex = AppWorkspaceRule {
            title_regex: Some("(".into()),
            ..base()
        };
        warns(&bad_regex, "invalid title_regex");
        assert!(
            evaluated(bad_regex, WindowRuleContext {
                window_title: Some("("),
                ..app()
            })
            .is_none()
        );

        let empty_regex = AppWorkspaceRule {
            app_id: None,
            title_regex: Some(String::new()),
            ..Default::default()
        };
        warns(&empty_regex, "has empty title_regex");
        assert!(
            evaluated(empty_regex, WindowRuleContext {
                window_title: Some("x"),
                ..Default::default()
            })
            .is_none(),
            "its only matcher empty: no matcher"
        );
    }
}
