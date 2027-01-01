//! A chat tool, a read-only question and a proactive turn require different
//! backend operations. Check the operation before looking up any sign-in.

use super::{JanitorDefaults, Tier, read};
use crate::edge::App;
use crate::proactive;

#[derive(Clone, Copy)]
pub(crate) enum Job {
    Agent,
    Reader,
    Attention,
    Proactive,
}

impl Job {
    fn accepts(self, tool: &str) -> bool {
        match self {
            Self::Agent => clarp_backend::by_id(tool).is_some(),
            Self::Reader => crate::once::supports_read_only(tool),
            Self::Attention => {
                crate::pusher::attention_arbiter::supported_read_backend(tool).is_some()
            }
            Self::Proactive => proactive::PROVIDERS.contains(&tool),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Agent => "janitor turn",
            Self::Reader | Self::Attention => "read-only question",
            Self::Proactive => "proactive check",
        }
    }
}

/// A model belongs to its tool. Choosing a different tool loses the first
/// tool's defaults. Never move an explicit choice to another account.
pub(crate) async fn choose<F>(
    job: Job,
    preferred: JanitorDefaults,
    pinned: bool,
    ready: impl Fn(String) -> F + Send,
) -> Result<JanitorDefaults, String>
where
    F: std::future::Future<Output = Result<(), &'static str>> + Send,
{
    let mut missing = Vec::new();
    let first = preferred.backend.as_str();
    let alternatives = super::LOOKED_FOR
        .into_iter()
        .chain(["deepseek"])
        .filter(|id| !pinned && *id != first);
    for tool in std::iter::once(first).chain(alternatives) {
        if !job.accepts(tool) {
            missing.push(format!("{tool} cannot do this job"));
            continue;
        }
        match ready(tool.to_owned()).await {
            Ok(()) if tool == first => return Ok(preferred.clone()),
            Ok(()) => {
                return Ok(JanitorDefaults {
                    backend: tool.to_owned(),
                    model: if matches!(job, Job::Proactive) && tool == proactive::DEFAULT_PROVIDER {
                        proactive::DEFAULT_MODEL.to_owned()
                    } else {
                        String::new()
                    },
                    effort: String::new(),
                });
            }
            Err(reason) => missing.push(format!("{tool} {reason}")),
        }
    }
    Err(format!(
        "No tool is ready for this {}. {}",
        job.name(),
        missing.join(", ")
    ))
}

pub(crate) async fn for_job(
    app: &App,
    job: Job,
    tier: Tier,
    backend: &str,
    model: &str,
    effort: &str,
) -> Result<JanitorDefaults, String> {
    let stored = match tier {
        Tier::Fast => read(app, tier),
        Tier::Deep => proactive::Settings::stored_runtime(&app.fleet.directory()),
    };
    let pinned = !backend.is_empty()
        || !model.is_empty()
        || !stored.backend.is_empty()
        || !stored.model.is_empty();
    let preferred = super::resolve(app, tier, backend, model, effort);
    // An explicitly selected agent adapter that manages its own sign-in
    // still gets to answer for itself. It is never an automatic fallback.
    if pinned
        && matches!(job, Job::Agent)
        && (preferred.backend == "muse" || clarp_backend::program(&preferred.backend).is_none())
    {
        return Ok(preferred);
    }
    choose(job, preferred, pinned, |tool| async move {
        crate::logins::sign_in::ready(app, &tool).await
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn portable_reader_can_use_a_signed_in_dedicated_profile() {
        let choice = choose(
            Job::Reader,
            JanitorDefaults {
                backend: "deepseek".into(),
                ..Default::default()
            },
            true,
            |tool| async move {
                if tool == "deepseek" {
                    Ok(())
                } else {
                    Err("no profile")
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(choice.backend, "deepseek");
        assert!(
            choose(Job::Proactive, choice, true, |_| std::future::ready(Ok(())))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn portable_job_selection_preserves_pins_and_checks_both_requirements() {
        let first = JanitorDefaults {
            backend: "claude".into(),
            model: "provider-specific".into(),
            effort: "high".into(),
        };
        let available = |tool: String| {
            std::future::ready(match tool.as_str() {
                "claude" => Err("needs sign-in"),
                "opencode" | "grok" => Ok(()),
                _ => Err("is not installed"),
            })
        };
        let found = choose(Job::Reader, first.clone(), false, available)
            .await
            .unwrap();
        assert_eq!(found.backend, "opencode");
        assert!(found.model.is_empty() && found.effort.is_empty());
        let pinned = choose(Job::Reader, first.clone(), true, available)
            .await
            .unwrap_err();
        assert!(pinned.contains("claude needs sign-in"));
        assert!(
            choose(Job::Proactive, first, false, available)
                .await
                .is_err()
        );
        let grok = JanitorDefaults {
            backend: "grok".into(),
            ..Default::default()
        };
        assert!(
            choose(Job::Reader, grok.clone(), true, available)
                .await
                .is_err()
        );
        assert_eq!(
            choose(Job::Agent, grok, true, available)
                .await
                .unwrap()
                .backend,
            "grok"
        );
    }
}
