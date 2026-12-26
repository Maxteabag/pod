//! The router of the Oracle's calls, as this Host reaches it.
//!
//! The voice of a call holds no tools: what the user asked is shown to a second model, the
//! router, which answers with what is to be done ([`clarp_kernel::oracle::routing`]). It is a
//! provider's, asked with the owner's key over the web; in a test it is a stand-in on this
//! machine. Which model it is, is the owner's choice ([`choose`]). A router that does not
//! answer, or answers with anything but a record, did not answer: nothing of what it said
//! instead is kept or told.

use std::time::{Duration, Instant};

use clarp_kernel::python;
use serde_json::{Value, json};

use crate::edge::App;
use crate::features::package_control::{JanitorDefaults, read_janitor_defaults_from};

/// Where the router is asked.
const ROUTER_URL: &str = "https://api.openai.com/v1/responses";
/// How long the router has to answer. One detailed hand-off to each of twelve agents took a
/// frontier model 30 to 46 seconds; an ordinary request takes about two.
const ANSWERS_WITHIN: Duration = Duration::from_secs(90);

/// The model a routing is asked of, and whose choice it was.
#[derive(Debug, PartialEq, Eq)]
struct Runtime {
    model: String,
    /// `None`: the model's own.
    effort: Option<String>,
    chosen_by: &'static str,
}

/// The owner's model for a routing. The router is asked over OpenAI's API, so it is the Janitor
/// Defaults' where they name Codex, whose models that API runs, and else the owner's model of
/// Codex. A tool started for each question instead would hold a call up for 15 seconds or more.
/// Where the owner named none, it is the first of the Host's catalogue.
fn choose(defaults: &JanitorDefaults, codex: (Option<String>, Option<String>)) -> Runtime {
    let named = |text: &str| Some(text.trim().to_string()).filter(|text| !text.is_empty());
    let (codex_model, codex_effort) = codex;
    let inherits = clarp_backend::canonical_id(defaults.backend.trim()) == "codex";
    let (model, effort) = if inherits {
        (named(&defaults.model), named(&defaults.effort))
    } else {
        (None, None)
    };
    let (model, effort, chosen_by) = match (model, codex_model) {
        (Some(model), _) => (model, effort, "janitor_defaults"),
        (None, Some(model)) => (model, effort.or(codex_effort), "codex_model"),
        (None, None) => {
            let models = &clarp_backend::catalogue::declared("codex")["models"];
            let first = models[0]["id"].as_str().unwrap_or_default().to_string();
            (first, effort.or(codex_effort), "catalogue")
        }
    };
    Runtime {
        model,
        effort: effort.as_deref().and_then(api_effort).map(str::to_string),
        chosen_by,
    }
}

/// An effort by the name the API has for it. Codex has more names than the API, which refuses
/// the whole question for one it does not know.
fn api_effort(effort: &str) -> Option<&str> {
    match effort {
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => Some(effort),
        "ultra" => Some("max"),
        _ => None,
    }
}

async fn runtime(app: &App) -> Runtime {
    let data = app.config.data_dir.clone();
    let defaults = tokio::task::spawn_blocking(move || read_janitor_defaults_from(&data));
    let (defaults, model) = tokio::join!(defaults, crate::models::default_for(app, "codex"));
    let effort = crate::owner::text_at(&app.mouth.owners(), &["agents", "codex_reasoning_effort"]);
    choose(&defaults.unwrap_or_default(), (model, effort))
}

/// Asks the router with the owner's key and model. `None`: it did not answer.
pub(crate) async fn asked(app: &App, key: &str, mut question: Value) -> Option<Value> {
    let began = Instant::now();
    let Runtime {
        model,
        effort,
        chosen_by,
    } = runtime(app).await;
    question["model"] = json!(model);
    if let Some(effort) = &effort {
        question["reasoning"] = json!({ "effort": effort });
    }
    let address = match app.config.router_endpoint.as_str() {
        "" => ROUTER_URL.to_string(),
        stand_in => stand_in.to_string(),
    };
    let bearer = format!("Bearer {key}");
    let asked = tokio::task::spawn_blocking(move || {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(ANSWERS_WITHIN))
            .http_status_as_error(false)
            .build();
        let agent: ureq::Agent = config.into();
        let request = agent
            .post(&address)
            .header("Authorization", &bearer)
            .header("Content-Type", "application/json");
        let mut response = request
            .send(python::dumps_ascii(&question))
            .map_err(|error| error.to_string())?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("HTTP {status}"));
        }
        response
            .body_mut()
            .read_json::<Value>()
            .map_err(|error| error.to_string())
    });
    let answered = asked.await.unwrap_or_else(|error| Err(error.to_string()));
    // Neither the question nor what came back is said: only which model was asked, how long it
    // took, and why there is no answer.
    let who = format!(
        "model={model} effort={} chosen_by={chosen_by} ms={}",
        effort.as_deref().unwrap_or("default"),
        began.elapsed().as_millis()
    );
    match answered {
        Ok(answer) => {
            eprintln!("oracleRouterAnswered {who}");
            Some(answer)
        }
        Err(why) => {
            eprintln!("oracleRouterFailed {why} {who}");
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn defaults(backend: &str, model: &str, effort: &str) -> JanitorDefaults {
        JanitorDefaults {
            backend: backend.into(),
            model: model.into(),
            effort: effort.into(),
        }
    }

    fn chosen(defaults: &JanitorDefaults, model: Option<&str>, effort: Option<&str>) -> Runtime {
        choose(
            defaults,
            (model.map(str::to_string), effort.map(str::to_string)),
        )
    }

    fn runs(model: &str, effort: Option<&str>, chosen_by: &'static str) -> Runtime {
        Runtime {
            model: model.into(),
            effort: effort.map(str::to_string),
            chosen_by,
        }
    }

    #[test]
    fn a_routing_runs_on_the_model_the_owner_chose() {
        // The Janitor Defaults, where the API runs their model.
        assert_eq!(
            chosen(
                &defaults("codex", "gpt-owner", "high"),
                Some("gpt-other"),
                Some("low")
            ),
            runs("gpt-owner", Some("high"), "janitor_defaults")
        );
        // Defaults of another tool, or without a model: the owner's model of Codex. Another
        // tool's effort is not taken along.
        assert_eq!(
            chosen(
                &defaults("agy-acp", "gemini-owner", "high"),
                Some("gpt-owner"),
                None
            ),
            runs("gpt-owner", None, "codex_model")
        );
        assert_eq!(
            chosen(
                &defaults("codex", " ", "high"),
                Some("gpt-owner"),
                Some("low")
            ),
            runs("gpt-owner", Some("high"), "codex_model")
        );
        // Nothing chosen: what the catalogue lists first, at its own effort.
        let first = clarp_backend::catalogue::declared("codex")["models"][0]["id"].clone();
        assert_eq!(
            chosen(&defaults("", "", ""), None, None),
            runs(first.as_str().unwrap(), None, "catalogue")
        );
    }

    #[test]
    fn an_effort_the_api_does_not_know_never_reaches_it() {
        let asked = |effort| chosen(&defaults("codex", "gpt-owner", effort), None, None).effort;
        assert_eq!(asked("ultra").as_deref(), Some("max"));
        assert_eq!(asked("persistent"), None);
        assert_eq!(asked("low").as_deref(), Some("low"));
    }
}
