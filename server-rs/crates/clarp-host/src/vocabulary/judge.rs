//! Optional small-decision judgment service (junk transcript filtering and working-label checks).
//! Delegates provider resolution, circuit breaking, request/response framing, and settings
//! validation to [`clarp_vocabulary::judge`] while keeping only HTTP transport here.
use crate::edge::App;
use clarp_vocabulary::judge::{
    self as domain, LABELS_SYSTEM_PROMPT, ProviderAvailability, SITES, SettingsSnapshot,
};
use serde_json::{Value, json};
use std::time::Duration;

pub(crate) use clarp_vocabulary::judge::{Judge, Provider, Resolved};
#[cfg(test)]
pub(crate) use clarp_vocabulary::judge::{normalize_provider, parse_json_text};

fn budget(dir: &crate::fleet::Directory) -> u64 {
    domain::parse_timeout_setting(dir.setting("judgments.timeout_ms"))
}

fn configured_provider(dir: &crate::fleet::Directory) -> &'static str {
    dir.setting("judgments.provider")
        .and_then(domain::normalize_provider)
        .unwrap_or("auto")
}

fn configured_model(dir: &crate::fleet::Directory) -> String {
    domain::normalize_model_override(dir.setting("judgments.model"))
}

/// Resolve the active decision-model provider, credential, and model for this Host.
/// In `"auto"` mode, preserves backwards compatibility by preferring `"typesafe"` when its key is
/// configured, otherwise selecting the first available key among OpenAI, Anthropic, and Google.
pub(crate) fn resolve(app: &App) -> Option<Resolved> {
    let dir = app.fleet.directory();
    let configured = configured_provider(&dir);
    let model_override = configured_model(&dir);
    domain::resolve_provider(configured, &model_override, |name| app.ears.key(name))
}

fn provider_endpoint(app: &App, provider: Provider, model: &str) -> String {
    domain::provider_endpoint(&app.config.judge_endpoint, provider, model)
}

pub(crate) async fn post(
    url: String,
    key: String,
    state: Value,
    timeout: u64,
) -> Result<Value, bool> {
    post_headers(
        url,
        vec![("Authorization".into(), format!("Bearer {key}"))],
        state,
        timeout,
    )
    .await
}

async fn post_headers(
    url: String,
    headers: Vec<(String, String)>,
    body: Value,
    timeout: u64,
) -> Result<Value, bool> {
    tokio::task::spawn_blocking(move || {
        let client: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_millis(timeout)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        let mut req = client.post(url);
        for (name, value) in &headers {
            req = req.header(name, value);
        }
        let mut response = req.send_json(body).map_err(|_| false)?;
        if !response.status().is_success() {
            return Err(response.status().as_u16() == 402);
        }
        let answer: Value = response.body_mut().read_json().map_err(|_| false)?;
        Ok(answer)
    })
    .await
    .unwrap_or(Err(false))
}

async fn call_chat_json(
    url: String,
    provider: Provider,
    key: String,
    model: String,
    system_prompt: &str,
    user_payload: Value,
    timeout: u64,
) -> Result<(Value, i64, i64), bool> {
    let spec = domain::build_chat_request(provider, &key, &model, system_prompt, &user_payload)
        .ok_or(false)?;
    let raw = post_headers(url, spec.headers, spec.body, timeout).await?;
    domain::parse_chat_response(provider, &raw).ok_or(false)
}

/// Evaluate a batch of label-audit questions through the configured decision-model provider,
/// returning a normalized response shape `{"answers": ..., "usage": {"input_tokens", "output_tokens"}}`.
pub(crate) async fn evaluate_batch(
    app: &App,
    resolved: &Resolved,
    mut body: Value,
    timeout: u64,
) -> Result<Value, bool> {
    let url = provider_endpoint(app, resolved.provider, &resolved.model);
    if resolved.provider == Provider::TypeSafe {
        body["model"] = json!(resolved.model);
        return post(url, resolved.key.clone(), body, timeout).await;
    }
    let payload = json!({
        "state": body["state"],
        "questions": body["questions"]
    });
    let (parsed, input_tokens, output_tokens) = call_chat_json(
        url,
        resolved.provider,
        resolved.key.clone(),
        resolved.model.clone(),
        LABELS_SYSTEM_PROMPT,
        payload,
        timeout,
    )
    .await?;
    Ok(domain::normalize_batch_response(
        parsed,
        input_tokens,
        output_tokens,
    ))
}

pub(super) fn provider_availability(app: &App) -> ProviderAvailability {
    ProviderAvailability {
        openai: app.ears.key("openai").is_some(),
        anthropic: app.ears.key("anthropic").is_some(),
        google: app.ears.key("gemini").is_some(),
        typesafe: app.ears.key("typesafe").is_some(),
    }
}

pub(super) fn status(app: &App) -> Value {
    let dir = app.fleet.directory();
    let sites: serde_json::Map<_, _> = SITES
        .iter()
        .map(|s| {
            (
                s.to_string(),
                json!(dir.setting(&format!("judgments.{s}")) == Some("true")),
            )
        })
        .collect();
    let provider = configured_provider(&dir);
    let model = configured_model(&dir);
    let resolved = resolve(app);
    domain::build_status(SettingsSnapshot {
        enabled: dir.setting("judgments.enabled") == Some("true"),
        timeout_ms: budget(&dir),
        breaker_remaining_secs: app.ears.judge.remaining(),
        provider,
        model: &model,
        sites,
        resolved: resolved.as_ref(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    #[test]
    fn advertised_sites_only_include_implemented_ones() {
        assert_eq!(SITES, ["labels"]);
    }

    #[test]
    fn provider_normalization_keeps_aliases_and_rejects_unknowns() {
        assert_eq!(normalize_provider(""), Some("auto"));
        assert_eq!(normalize_provider("AUTO"), Some("auto"));
        assert_eq!(normalize_provider("openai"), Some("openai"));
        assert_eq!(normalize_provider("anthropic"), Some("anthropic"));
        assert_eq!(normalize_provider("google"), Some("google"));
        assert_eq!(normalize_provider("gemini"), Some("google"));
        assert_eq!(normalize_provider("typesafe"), Some("typesafe"));
        assert_eq!(normalize_provider("jev"), Some("typesafe"));
        assert_eq!(normalize_provider("unknown-provider"), None);
    }

    #[test]
    fn strip_code_fences_unwraps_markdown_json() {
        let fenced = "```json\n{\"answers\":{\"l_a1\":{\"choice\":\"accurate\"}}}\n```";
        let parsed = parse_json_text(fenced).unwrap();
        assert_eq!(parsed["answers"]["l_a1"]["choice"], "accurate");
    }

    #[tokio::test]
    async fn openai_chat_json_dispatch_parses_labels_and_tokens() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut lines = Vec::new();
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                lines.push(line.trim().to_lowercase());
            }
            assert!(lines.iter().any(|l| l == "authorization: bearer sk-test"));
            let length: usize = lines
                .iter()
                .find_map(|l| l.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes).unwrap();
            let request: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(request["response_format"]["type"], "json_object");
            let body = json!({
                "choices": [{
                    "message": {
                        "content": "{\"answers\":{\"l_a1\":{\"choice\":\"accurate\"}}}"
                    }
                }],
                "usage": { "prompt_tokens": 42, "completion_tokens": 11 }
            })
            .to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            request
        });
        let (parsed, input_tokens, output_tokens) = call_chat_json(
            url,
            Provider::OpenAi,
            "sk-test".into(),
            "gpt-5.4".into(),
            LABELS_SYSTEM_PROMPT,
            json!({"state":{},"questions":{}}),
            2000,
        )
        .await
        .unwrap();
        assert_eq!(parsed["answers"]["l_a1"]["choice"], "accurate");
        assert_eq!((input_tokens, output_tokens), (42, 11));
        let req = peer.join().unwrap();
        assert_eq!(req["messages"][0]["role"], "system");
    }

    #[tokio::test]
    async fn openai_chat_json_surfaces_billing_and_transport_errors_for_fallback() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let _peer = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            write!(
                stream,
                "HTTP/1.1 402 Payment Required\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .unwrap();
        });
        let err = call_chat_json(
            url,
            Provider::OpenAi,
            "sk-test".into(),
            "gpt-5.4".into(),
            LABELS_SYSTEM_PROMPT,
            json!({"state":{},"questions":{}}),
            2000,
        )
        .await
        .unwrap_err();
        assert!(err, "402 should report billing=true");
    }
}
