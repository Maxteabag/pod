use crate::{client_events, edge::App};
use regex::Regex;
use serde_json::{Value, json};
use std::sync::LazyLock;
use tokio_tungstenite::tungstenite::{Error, Message};

#[derive(Debug)]
pub(in crate::oracle) struct Failure {
    close_code: Option<u16>,
    error_code: Option<Value>,
    message: String,
    client_detail: bool,
}

impl Failure {
    pub(in crate::oracle) fn new(message: impl Into<String>) -> Self {
        Self {
            close_code: None,
            error_code: None,
            message: message.into(),
            client_detail: false,
        }
    }

    pub(in crate::oracle) fn protocol(event: &Value) -> Option<Self> {
        let error = event
            .get("error")
            .or_else(|| event["message"].get("error"))
            .unwrap_or(&Value::Null);
        let typed = event["event_type"]
            .as_str()
            .or_else(|| event["type"].as_str());
        if typed != Some("error") && (typed.is_some() || error.is_null()) {
            return None;
        }
        let mut failure = Self::new(
            error["message"]
                .as_str()
                .or_else(|| error.as_str())
                .unwrap_or("The provider rejected the voice request"),
        );
        failure.client_detail = true;
        failure.error_code = match &error["code"] {
            code @ (Value::String(_) | Value::Number(_)) => Some(code.clone()),
            _ => error["status"]
                .as_str()
                .or_else(|| error["type"].as_str())
                .map(|status| json!(status)),
        };
        Some(failure)
    }

    pub(in crate::oracle) fn http(action: &str, code: u16) -> Self {
        Self {
            error_code: Some(json!(code)),
            ..Self::new(format!("{action} returned HTTP {code}"))
        }
    }

    // Never print a WebSocket error's URI, HTTP headers or response body.
    pub(in crate::oracle) fn upgrade(error: Error) -> Self {
        match error {
            Error::Http(response) => Self::http("WebSocket handshake", response.status().as_u16()),
            Error::Io(error) => {
                Self::new(format!("WebSocket connection failed ({})", error.kind()))
            }
            Error::Tls(_) => Self::new("WebSocket TLS handshake failed"),
            _ => Self::new("WebSocket handshake failed"),
        }
    }

    pub(in crate::oracle) fn close(frame: &Message) -> Option<Self> {
        let Message::Close(frame) = frame else {
            return None;
        };
        let frame = frame.as_ref()?;
        let code = u16::from(frame.code);
        if code == 1000 {
            return None;
        }
        Some(Self {
            close_code: Some(code),
            client_detail: true,
            ..Self::new(if frame.reason.is_empty() {
                format!("The provider closed the connection (code {code})")
            } else {
                frame.reason.to_string()
            })
        })
    }

    pub(super) fn has_client_detail(&self) -> bool {
        self.client_detail
    }

    pub(in crate::oracle) fn record(
        &self,
        app: &App,
        provider: &str,
        model: &str,
        secrets: &[String],
    ) -> Value {
        let message = safe(&self.message, secrets);
        let code = self.error_code.as_ref().map(|code| match code.as_str() {
            Some(code) => json!(safe(code, secrets)),
            None => code.clone(),
        });
        let event = json!({
            "kind":"oracle_upstream_error", "provider":provider, "model":safe(model, secrets),
            "close_code":self.close_code, "error_code":code, "message":message,
        });
        eprintln!("oracleV2UpstreamError {event}");
        app.capture.oracle_upstream(app.clock.now_ms(), event);
        json!({"type":"error","error":{"message":format!("{provider}: {message}")}})
    }
}

fn safe(text: &str, secrets: &[String]) -> String {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:https?|wss?)://[^\s"'<>]+|\?[a-z0-9_%.-]+=[^\s"'<>]+"#)
            .unwrap_or_else(|err| panic!("Oracle URL redaction pattern: {err}"))
    });
    static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(?:api[ _-]?key|xi-api-key|key|token|secret|password)\s*["']?\s*[:=]\s*(?:"[^"]*"|'[^']*'|[^\s,;'"&]+)|\b(?:AIza[A-Za-z0-9_-]{20,}|sk-[A-Za-z0-9_-]{12,})\b"#)
            .unwrap_or_else(|err| panic!("Oracle credential redaction pattern: {err}"))
    });
    let mut text = text.to_owned();
    for secret in secrets.iter().filter(|s| !s.is_empty()) {
        text = text.replace(secret, "[redacted]");
        let encoded = clarp_oracle::encode_query_secret(secret);
        if encoded != *secret {
            text = text.replace(&encoded, "[redacted]");
        }
    }
    let text = URL.replace_all(&text, "[redacted URL]");
    let text = CREDENTIAL.replace_all(&text, "[redacted credential]");
    client_events::redact_text(&text)
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(300)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oracle_provider_error_sanitizes_urls_credentials_and_log_lines() {
        let clean = safe(
            "Rejected\nURL wss://user:pass@host/live?other=private&key=api-key. token: 'hidden' (test-key)",
            &["test-key".into()],
        );
        assert_eq!(
            clean,
            "Rejected URL [redacted URL] [redacted credential] ([redacted])"
        );
    }
}
