//! Resolve a single-chat check without changing the shared Deep settings.

use super::{AgentRecord, App, PROVIDERS, Settings, Track, held, runs_for};
use crate::config::EffectiveGateway;

impl Settings {
    /// Let the picker verify the current login before each new check. Calls and held
    /// findings use its last answer directly so discovery never delays a live call.
    pub(super) async fn for_check(app: &App, agent_id: &str) -> Self {
        let discover = {
            let directory = app.fleet.directory();
            let settings = Self::of(&directory);
            settings.follow_agent
                && directory.by_id(agent_id).is_some_and(|member| {
                    PROVIDERS.contains(&clarp_backend::canonical_id(&member.record.backend))
                        && runs_for(&directory, &settings, Track::SecondThought, &member.record)
                })
        };
        if discover && !EffectiveGateway::for_app(app).profiles_only() {
            app.models.told(app.clock.now_ms()).await;
        }
        Self::for_tap(app, agent_id)
    }

    /// Read the current row, since the agent may have changed models while the check waited.
    pub(super) fn for_tap(app: &App, agent_id: &str) -> Self {
        let directory = app.fleet.directory();
        let settings = Self::of(&directory);
        match directory.by_id(agent_id) {
            Some(member) => settings.resolved(&app.models, &member.record),
            None => settings,
        }
    }

    pub(super) fn for_finding(app: &App, finding: &held::Held) -> Self {
        if finding.track() == Track::Lingering {
            Self::of(&app.fleet.directory())
        } else {
            Self::for_tap(app, &finding.agent_id)
        }
    }

    pub(super) fn resolved(mut self, models: &crate::models::Shelf, agent: &AgentRecord) -> Self {
        if self.follow_agent {
            let provider = clarp_backend::canonical_id(&agent.backend);
            if PROVIDERS.contains(&provider)
                && let Some((model, effort)) = models.strongest(provider, &agent.model)
            {
                self.provider = provider.to_owned();
                self.model = model;
                self.effort = effort;
            } else if let Some((model, effort)) = models.highest_effort(&self.provider, &self.model)
            {
                self.model = model;
                self.effort = effort;
            } else if let Some(level) = clarp_backend::efforts(&self.provider).last() {
                self.effort = (*level).to_owned();
            }
        }
        self
    }
}
