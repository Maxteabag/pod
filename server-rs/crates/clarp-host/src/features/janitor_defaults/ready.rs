//! A chat tool, a read-only question and a proactive turn require different
//! backend operations. Check the operation before looking up any sign-in.

use super::{JanitorDefaults, Tier, read};
use crate::edge::App;
use crate::logins::sign_in::Unavailable;
use crate::proactive;

#[derive(Clone, Copy)]
pub(crate) enum Job {
    Agent,
    Reader,
    /// Restrict automatic selection for private input. An explicit tool
    /// still uses the ordinary read-only capability check.
    ReaderFrom(&'static [&'static str]),
    Attention,
    Proactive,
}

impl Job {
    fn accepts(self, tool: &str) -> bool {
        match self {
            Self::Agent => clarp_backend::by_id(tool).is_some(),
            Self::Reader | Self::ReaderFrom(_) => crate::once::supports_read_only(tool),
            Self::Attention => {
                crate::pusher::attention_arbiter::supported_read_backend(tool).is_some()
            }
            Self::Proactive => proactive::PROVIDERS.contains(&tool),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Agent => "janitor turn",
            Self::Reader | Self::ReaderFrom(_) | Self::Attention => "read-only question",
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
    F: std::future::Future<Output = Result<(), Unavailable>> + Send,
{
    let mut missing = Vec::new();
    let first = preferred.backend.as_str();
    let alternatives = super::LOOKED_FOR
        .into_iter()
        .chain(["deepseek"])
        .filter(|id| !pinned && *id != first);
    for tool in std::iter::once(first).chain(alternatives) {
        if !pinned
            && let Job::ReaderFrom(allowed) = job
            && !allowed.contains(&tool)
        {
            continue;
        }
        if !job.accepts(tool) {
            missing.push(format!("{tool} cannot do this job"));
            continue;
        }
        match ready(tool.to_owned()).await {
            // An inconclusive check neither justifies moving the input away
            // from the original tool nor establishes a new destination.
            Err(Unavailable::Unknown(why))
                if tool == first && !pinned && matches!(job, Job::ReaderFrom(_)) =>
            {
                return Err(format!("{tool} {why}"));
            }
            Ok(()) | Err(Unavailable::Unknown(_)) if tool == first => return Ok(preferred.clone()),
            Ok(()) => {
                eprintln!(
                    "clarp-host: {} uses {tool} because {}",
                    job.name(),
                    missing.join(", ")
                );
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
    // A model name alone must not authorize a different, implicitly
    // discovered program. Keep the pin, including its model and effort.
    let implicit_tool = backend.is_empty() && stored.backend.is_empty();
    if let Job::ReaderFrom(allowed) = job
        && implicit_tool
        && pinned
        && !allowed.contains(&preferred.backend.as_str())
    {
        return Err("Choose a tool for this reader".into());
    }
    choose(job, preferred, pinned, |tool| async move {
        crate::logins::sign_in::ready(app, &tool, pinned).await
    })
    .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use Unavailable::{NotReady, Unknown};

    #[tokio::test]
    async fn scoped_reader_checks_the_preferred_tool_and_every_automatic_alternative() {
        let job = Job::ReaderFrom(&proactive::PROVIDERS);
        let prefer = |id: &str| JanitorDefaults {
            backend: id.into(),
            ..Default::default()
        };
        for name in ["claude", "opencode", "deepseek"] {
            let result = choose(job, prefer(name), false, |tool| async move {
                assert!(proactive::PROVIDERS.contains(&tool.as_str()));
                Err(Unavailable::SignedOut)
            })
            .await;
            assert!(result.is_err());
        }
        for name in ["claude", "codex", "agy-acp"] {
            let selected = choose(job, prefer("claude"), false, |tool| async move {
                if tool == name {
                    Ok(())
                } else {
                    Err(Unavailable::SignedOut)
                }
            })
            .await
            .unwrap();
            assert_eq!(selected.backend, name);
        }
        assert!(
            choose(job, prefer("claude"), false, |_| std::future::ready(Err(
                Unknown("unknown")
            )))
            .await
            .is_err()
        );
        for name in ["opencode", "deepseek"] {
            assert_eq!(
                choose(job, prefer(name), true, |_| std::future::ready(Ok(())))
                    .await
                    .unwrap()
                    .backend,
                name
            );
        }
    }

    #[tokio::test]
    async fn portable_unknown_login_never_moves_input_between_providers() {
        let preferred = JanitorDefaults {
            backend: "claude".into(),
            model: "mine".into(),
            ..Default::default()
        };
        let unavailable = Unknown("sign-in could not be checked");
        let found = choose(Job::Reader, preferred.clone(), false, |tool| async move {
            if tool == "claude" {
                Err(unavailable)
            } else {
                Ok(())
            }
        })
        .await
        .unwrap();
        assert_eq!(found, preferred);
        let failure = choose(Job::Reader, preferred, false, |tool| async move {
            if tool == "claude" {
                Err(NotReady("needs sign-in"))
            } else {
                Err(unavailable)
            }
        })
        .await
        .unwrap_err();
        assert!(failure.contains("codex sign-in could not be checked"));
    }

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
                    Err(NotReady("no profile"))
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
                "claude" => Err(NotReady("needs sign-in")),
                "opencode" | "grok" => Ok(()),
                _ => Err(NotReady("is not installed")),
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
