//! Resolve only the check. The shared Deep defaults and the chat stay untouched.

use super::{AgentRecord, App, PROVIDERS, Settings, Track, held, runs_for};
use crate::config::EffectiveGateway;
use crate::models::Offers;
use crate::once;

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub fallback: String,
    alternate: Option<(String, String)>,
    deep: Option<(String, String)>,
}

impl Settings {
    pub(super) async fn for_check(app: &App, agent_id: &str) -> Self {
        let (tool, on) = {
            let dir = app.fleet.directory();
            let settings = Self::of(&dir);
            let Some(member) = dir.by_id(agent_id) else {
                return settings;
            };
            if !settings.follow_agent
                || !runs_for(&dir, &settings, Track::SecondThought, &member.record)
                || EffectiveGateway::for_app(app).profiles_only()
            {
                return settings;
            }
            let provider = clarp_backend::canonical_id(&member.record.backend);
            (provider.to_owned(), PROVIDERS.contains(&provider))
        };
        let offers = if on {
            Some(app.models.offers(app, &tool).await)
        } else {
            None
        };
        // Read the current row again after discovery, including any change of provider.
        let mut selected = {
            let dir = app.fleet.directory();
            let settings = Self::of(&dir);
            let Some(member) = dir.by_id(agent_id) else {
                return settings;
            };
            let same = clarp_backend::canonical_id(&member.record.backend) == tool;
            settings
                .resolved(
                    &app.models,
                    &member.record,
                    offers.as_ref().filter(|_| same),
                )
                .await
        };
        if selected.follow_agent
            && selected.selection.deep.is_none()
            && !selected.selection.fallback.is_empty()
        {
            selected.deep_effort(app).await;
        }
        selected
    }

    /// When the agent's tool was selected, Deep was saved only as a
    /// fallback for a model rejection. A login probe must not replace
    /// the chosen provider, model or effort with that fallback.
    pub(super) async fn ready_for_check(
        &mut self,
        app: &App,
        agent: &AgentRecord,
    ) -> Result<(), String> {
        use crate::logins::sign_in::{self, Unavailable};
        if self.selection.deep.is_none() {
            self.ready(app).await?;
            if self.follow_agent {
                // Readiness can select a different Deep tool or restore its
                // saved effort. Use the highest effort on the final model.
                self.deep_effort(app).await;
                self.explain_deep(clarp_backend::canonical_id(&agent.backend));
            }
            return Ok(());
        }
        match sign_in::ready(app, &self.provider, false).await {
            // An inconclusive probe leaves the selected CLI to answer for itself.
            Ok(()) | Err(Unavailable::Unknown(_)) => Ok(()),
            Err(why) => Err(format!("{} {why}", self.provider)),
        }
    }

    pub(super) async fn for_tap(app: &App, agent_id: &str) -> Self {
        let directory = app.fleet.directory();
        let settings = Self::of(&directory);
        match directory.by_id(agent_id) {
            Some(member) => settings.resolved(&app.models, &member.record, None).await,
            None => settings,
        }
    }

    pub(super) async fn for_finding(app: &App, finding: &held::Held) -> Self {
        if finding.track() == Track::Lingering {
            Self::of(&app.fleet.directory())
        } else {
            Self::for_tap(app, &finding.agent_id).await
        }
    }

    pub(super) async fn resolved(
        mut self,
        models: &crate::models::Shelf,
        agent: &AgentRecord,
        live: Option<&Offers>,
    ) -> Self {
        if !self.follow_agent {
            return self;
        }
        let provider = clarp_backend::canonical_id(&agent.backend);
        if PROVIDERS.contains(&provider) {
            let recent;
            let offers = match live {
                Some(list) => list,
                None => {
                    recent = models.recent_offers(provider).await;
                    &recent
                }
            };
            if let Some(choice) = offers.strongest(provider, &agent.model) {
                self.selection.deep = Some((self.provider, self.model));
                self.provider = provider.to_owned();
                self.model = choice.model;
                self.effort = choice.effort;
                if provider == "claude" {
                    self.selection.alternate = choice.next;
                }
                if let Some(reason) = choice.reason {
                    self.explain(reason);
                }
                return self;
            }
        }
        let list = models.recent_offers(&self.provider).await;
        self.effort = list.at_max(&self.provider, &self.model).1;
        self.explain_deep(provider);
        self
    }

    fn explain_deep(&mut self, provider: &str) {
        self.selection.fallback.clear();
        self.explain(&format!(
            "{provider} cannot run this check. I used the shared Deep setting."
        ));
    }

    async fn deep_effort(&mut self, app: &App) {
        if self.model.is_empty() {
            self.effort.clear();
        } else {
            let offers = app.models.offers(app, &self.provider).await;
            (self.model, self.effort) = offers.at_max(&self.provider, &self.model);
        }
    }

    fn explain(&mut self, reason: &str) {
        let model = if self.model.is_empty() {
            "default model"
        } else {
            &self.model
        };
        super::second_thought::add_line(
            &mut self.selection.fallback,
            &format!("{reason} Selected {} ({model}).", self.provider),
        );
    }

    /// Retry only an explicit model availability error, never a policy refusal,
    /// a timeout, or a failed run that might already have used tools.
    pub(super) async fn act(
        &mut self,
        app: &App,
        member: &super::Member,
        mut question: clarp_backend::Question,
        schema: &str,
        workspace: &once::Workspace,
    ) -> Result<once::Acted, once::Unanswered> {
        let began = std::time::Instant::now();
        let mut attempted = Vec::new();
        loop {
            let left = super::WITHIN
                .checked_sub(began.elapsed())
                .ok_or(once::Unanswered::TimedOut)?;
            let error =
                match once::act_on(app, &self.provider, &question, schema, workspace, left).await {
                    Ok(acted) => return Ok(acted),
                    Err(error) => error,
                };
            if self.provider != "claude"
                || self.selection.deep.is_none()
                || !model_unavailable(&error)
            {
                return Err(error);
            }
            attempted.push(self.model.clone());
            let refused = format!("Claude Code could not run {}.", self.model);
            if let Some((model, effort)) = self.selection.alternate.take() {
                self.model = model;
                self.effort = effort;
                self.explain(&format!("{refused} I tried the next available model."));
            } else if let Some((provider, model)) = self.selection.deep.take() {
                if provider == self.provider && attempted.contains(&model) {
                    self.selection
                        .fallback
                        .push_str(&format!(" {refused} The Deep setting is the same model."));
                    return Err(error);
                }
                self.provider = provider;
                self.model = model;
                self.deep_effort(app).await;
                self.explain(&format!("{refused} I used the shared Deep setting."));
            } else {
                return Err(error);
            }
            if !super::still_on(app, member, Track::SecondThought)
                || EffectiveGateway::for_app(app).profiles_only()
            {
                return Err(error);
            }
            question.model = self.model_asked();
            question.effort = self.effort_asked();
        }
    }
}

fn model_unavailable(error: &once::Unanswered) -> bool {
    let once::Unanswered::Failed(failed) = error else {
        return false;
    };
    if failed.denied || !failed.moves_on {
        return false;
    }
    let line = failed.line.to_ascii_lowercase();
    clarp_kernel::failures::classify_error(&line) == clarp_kernel::failures::ACCOUNT_PLAN
        || [
            "unknown model",
            "invalid model",
            "no such model",
            "model not found",
            "model is not available",
            "model is unavailable",
            "model may not exist",
            "issue with the selected model",
            "update claude code to use",
        ]
        .iter()
        .any(|text| line.contains(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_model_selection_failure_can_cross_to_another_attempt() {
        for (line, retry) in [
            ("Unknown model: unavailable", true),
            ("permission denied: unknown model", false),
            ("Usage limit reached", false),
            ("network connection lost", false),
            ("the model refused to answer", false),
        ] {
            let failed =
                clarp_kernel::failures::cli_failure("claude", line, "a separate question", Some(1));
            assert_eq!(
                model_unavailable(&once::Unanswered::Failed(failed)),
                retry,
                "{line}"
            );
        }
    }
}
