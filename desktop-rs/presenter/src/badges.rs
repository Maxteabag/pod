//! Module-gated badge and attention summaries for the navigation rail.

use clarp_core::features::{DesktopFeatureRegistry, NavBadgeKind};
use clarp_core::modules::ClarpModule;

use crate::ports::{BadgeSummaryPort, Presenter};

/// Projected badge counts for navigation rail items.
/// Disabled feature modules always project zero so hidden surfaces never leak
/// stale counts into chrome or accessibility summaries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NavBadgesVm {
    pub goals: i32,
    pub artifacts: i32,
    pub attention: i32,
    pub intentions_attention: i32,
}

impl NavBadgesVm {
    pub fn count_for(&self, kind: NavBadgeKind) -> i32 {
        match kind {
            NavBadgeKind::Goals => self.goals,
            NavBadgeKind::Artifacts => self.artifacts,
            NavBadgeKind::Attention => self.attention,
            NavBadgeKind::IntentionsAttention => self.intentions_attention,
        }
    }

    pub fn total_attention(&self) -> i32 {
        self.attention.saturating_add(self.intentions_attention)
    }
}

/// Stateless presenter projecting [`NavBadgesVm`] from a [`BadgeSummaryPort`]
/// and the active [`DesktopFeatureRegistry`].
#[derive(Debug, Default, Clone, Copy)]
pub struct BadgeSummaryPresenter;

impl<'a, P: BadgeSummaryPort + ?Sized> Presenter<(&'a DesktopFeatureRegistry, &'a P), NavBadgesVm>
    for BadgeSummaryPresenter
{
    fn project(&self, (registry, port): (&'a DesktopFeatureRegistry, &'a P)) -> NavBadgesVm {
        project_nav_badges(registry, port)
    }
}

/// Computes module-gated badge counts for the navigation rail.
pub fn project_nav_badges(
    registry: &DesktopFeatureRegistry,
    port: &(impl BadgeSummaryPort + ?Sized),
) -> NavBadgesVm {
    let artifacts = if registry.is_feature_active(ClarpModule::Core) {
        port.artifact_library_count() as i32
    } else {
        0
    };
    let attention = if registry.is_feature_active(ClarpModule::Updates) {
        port.attention_count() as i32
    } else {
        0
    };
    let intentions_attention = if registry.is_feature_active(ClarpModule::Intentions) {
        port.intentions_attention_count() as i32
    } else {
        0
    };
    let goals = if registry.is_feature_active(ClarpModule::Goals) {
        port.active_goal_count() as i32
    } else {
        0
    };
    NavBadgesVm {
        goals,
        artifacts,
        attention,
        intentions_attention,
    }
}
