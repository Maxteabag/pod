use crate::{
    Error, Result,
    ledger::{CreditLedger, Usage},
};
use axum::{
    body::Bytes,
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};

pub const PATHS: [&str; 5] = [
    "chat/completions",
    "messages",
    "audio/speech",
    "audio/transcriptions",
    "realtime/sessions",
];
pub struct Request<'a> {
    pub path: &'a str,
    pub content_type: &'a str,
    pub body: &'a [u8],
}
pub struct Reply {
    pub usage: Usage,
    pub body: Vec<u8>,
    pub content_type: String,
}
pub trait UpstreamDriver: Send + Sync {
    fn call(&self, request: Request<'_>, route: &Route) -> Result<Reply>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub driver: String,
    pub endpoint: Option<String>,
    pub key_env: Option<String>,
    pub model: Option<String>,
    pub rates: Usage,
    pub limits: Usage,
    pub margin_bps: u32,
    pub budget_micros: i64,
    pub fixture: Option<Usage>,
}
impl Route {
    pub fn cost(&self, usage: Usage) -> Result<i64> {
        let mut total = 0u128;
        for ((count, rate), max) in usage
            .units()
            .into_iter()
            .zip(self.rates.units())
            .zip(self.limits.units())
        {
            if count > max || (count > 0 && rate == 0) {
                return Err(Error::Upstream);
            }
            total = total
                .checked_add(u128::from(count) * u128::from(rate))
                .ok_or(Error::Upstream)?;
        }
        let marked = total
            .checked_mul(10000 + u128::from(self.margin_bps))
            .ok_or(Error::Upstream)?;
        let cost = i64::try_from(marked.div_ceil(10000)).map_err(|_| Error::Upstream)?;
        if cost > self.budget_micros {
            return Err(Error::Upstream);
        }
        Ok(cost)
    }
    fn validate(&self, path: &str) -> Result<()> {
        if !PATHS.contains(&path)
            || self.budget_micros <= 0
            || self.cost(self.limits)? != self.budget_micros
        {
            return Err(Error::Invalid);
        }
        let units = self.limits.units();
        let allowed = match path {
            "chat/completions" | "messages" => [true, true, false, false, false],
            "audio/speech" => [false, false, true, false, false],
            "audio/transcriptions" => [false, false, false, true, false],
            _ => [false, false, false, false, true],
        };
        if units.map(|u| u > 0) != allowed {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

pub struct Gateway(HashMap<String, (Route, Box<dyn UpstreamDriver>)>);
impl Gateway {
    pub fn new(routes: HashMap<String, Route>) -> Result<Self> {
        let mut gateway = Self(HashMap::new());
        for (path, route) in routes {
            let driver: Box<dyn UpstreamDriver> = if route.driver == "loopback" {
                if route.cost(route.fixture.ok_or(Error::Invalid)?)? == 0 {
                    return Err(Error::Invalid);
                }
                Box::new(Loopback)
            } else {
                // A plain vendor key endpoint cannot enforce a prepaid session lease.
                if (path == "realtime/sessions") != (route.driver == "realtime_broker") {
                    return Err(Error::Invalid);
                }
                Box::new(HttpDriver::new(&route)?)
            };
            gateway.register(path, route, driver)?;
        }
        Ok(gateway)
    }
    pub fn register(
        &mut self,
        path: String,
        route: Route,
        driver: Box<dyn UpstreamDriver>,
    ) -> Result<()> {
        route.validate(&path)?;
        self.0.insert(path, (route, driver));
        Ok(())
    }
    pub fn proxy(
        &self,
        ledger: &CreditLedger,
        account: &str,
        path: &str,
        headers: &HeaderMap,
        body: Bytes,
    ) -> Result<Response> {
        let (route, driver) = self.0.get(path).ok_or(Error::Missing)?;
        let hold = ledger.reserve(account, route.budget_micros)?;
        let content_type = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/json");
        let request = Request {
            path,
            content_type,
            body: &body,
        };
        let reply = match driver.call(request, route) {
            Ok(reply) => reply,
            Err(e) => {
                // A transport failure may have consumed quota. Only void known non-dispatches.
                if matches!(e, Error::Invalid | Error::Denied) {
                    ledger.settle(hold, 0, None)?;
                }
                return Err(e);
            }
        };
        let cost = route.cost(reply.usage)?;
        if cost == 0 {
            return Err(Error::Upstream);
        }
        ledger.settle(hold, cost, Some(reply.usage))?;
        tracing::info!(target:"pod_provider::meter",cost_micros=cost,usage=?reply.usage);
        Ok(([("content-type", reply.content_type)], reply.body).into_response())
    }
}

struct Loopback;
impl UpstreamDriver for Loopback {
    fn call(&self, request: Request<'_>, route: &Route) -> Result<Reply> {
        let usage = route.fixture.ok_or(Error::Invalid)?;
        let mut reply = json!({"usage":usage,"result":"loopback-response"});
        if request.path == "realtime/sessions" {
            reply["session"] = json!({"test_only":true,"duration_seconds":usage.realtime_seconds,"budget_micros":route.cost(usage)?});
        }
        Ok(Reply {
            usage,
            body: reply.to_string().into_bytes(),
            content_type: "application/json".into(),
        })
    }
}

struct HttpDriver {
    agent: ureq::Agent,
    url: String,
    header: &'static str,
    value: String,
}
impl HttpDriver {
    fn new(route: &Route) -> Result<Self> {
        let url = route.endpoint.as_deref().ok_or(Error::Invalid)?;
        if !crate::https(url) {
            return Err(Error::Invalid);
        }
        let key = crate::secret(route.key_env.as_deref().ok_or(Error::Invalid)?)?;
        let (header, value) = match route.driver.as_str() {
            "vertex" | "openai" | "realtime_broker" => ("authorization", format!("Bearer {key}")),
            "azure_openai" => ("api-key", key),
            "anthropic" => ("x-api-key", key),
            "elevenlabs" => ("xi-api-key", key),
            "deepgram" => ("authorization", format!("Token {key}")),
            _ => return Err(Error::Invalid),
        };
        let agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        Ok(Self {
            agent,
            url: url.into(),
            header,
            value,
        })
    }
}

fn payload(req: &Request<'_>, route: &Route) -> Result<Vec<u8>> {
    if req.path == "realtime/sessions" {
        // Only the configured session broker may mint a capped lease. No client overrides.
        let lease = json!({
            "model":route.model,
            "max_duration_seconds":route.limits.realtime_seconds,
            "budget_micros":route.budget_micros
        });
        return Ok(lease.to_string().into_bytes());
    }
    if req.path == "audio/transcriptions" {
        return Ok(req.body.to_vec());
    }
    let mut v: Value = serde_json::from_slice(req.body).map_err(|_| Error::Invalid)?;
    if !v.is_object() || v["stream"] == true {
        return Err(Error::Invalid);
    }
    if let Some(model) = &route.model {
        v["model"] = json!(model)
    }
    if matches!(req.path, "messages" | "chat/completions") {
        let max = v
            .get("max_tokens")
            .or_else(|| v.get("max_completion_tokens"))
            .map_or(Ok(route.limits.output_tokens), |v| {
                v.as_u64().ok_or(Error::Invalid)
            })?;
        v["max_tokens"] = json!(max.min(route.limits.output_tokens));
        if let Some(obj) = v.as_object_mut() {
            obj.remove("max_completion_tokens");
            obj.remove("n");
        }
    }
    if req.path == "audio/speech"
        && v["input"]
            .as_str()
            .or(v["text"].as_str())
            .is_none_or(|s| s.chars().count() as u64 > route.limits.tts_chars)
    {
        return Err(Error::Invalid);
    }
    Ok(v.to_string().into_bytes())
}

impl UpstreamDriver for HttpDriver {
    fn call(&self, req: Request<'_>, route: &Route) -> Result<Reply> {
        let data = payload(&req, route)?;
        let mime = if req.path == "audio/transcriptions" {
            req.content_type
        } else {
            "application/json"
        };
        let mut post = self
            .agent
            .post(&self.url)
            .header(self.header, &self.value)
            .header("content-type", mime);
        if route.driver == "anthropic" {
            post = post.header("anthropic-version", "2023-06-01")
        }
        let mut response = post.send(&data[..]).map_err(|e| match e {
            ureq::Error::StatusCode(400..=499) => Error::Invalid,
            _ => Error::Upstream,
        })?;
        if !response.status().is_success() {
            return Err(Error::Upstream);
        }
        let headers = response.headers();
        let content_type = headers
            .get("content-type")
            .and_then(|s| s.to_str().ok())
            .unwrap_or("application/json")
            .to_owned();
        let count = headers
            .get("x-tts-chars")
            .or_else(|| headers.get("character-cost"))
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok());
        let body = response
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Error::Upstream)?;
        let key = self
            .value
            .split_once(' ')
            .map_or(self.value.as_str(), |(_, key)| key);
        if !key.is_empty()
            && (content_type.contains(key) || body.windows(key.len()).any(|v| v == key.as_bytes()))
        {
            return Err(Error::Upstream);
        }
        let usage = if let ("audio/speech", Some(tts_chars)) = (req.path, count) {
            Usage {
                tts_chars,
                ..Usage::default()
            }
        } else {
            let json: Value = serde_json::from_slice(&body).map_err(|_| Error::Upstream)?;
            parse_usage(&json, req.path, route)?
        };
        Ok(Reply {
            usage,
            body,
            content_type,
        })
    }
}

fn parse_usage(json: &Value, path: &str, route: &Route) -> Result<Usage> {
    let get = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| json.pointer(key)?.as_u64())
            .ok_or(Error::Upstream)
    };
    let mut usage = Usage::default();
    match path {
        "chat/completions" | "messages" => {
            usage.input_tokens = get(&[
                "/usage/input_tokens",
                "/usage/prompt_tokens",
                "/usageMetadata/promptTokenCount",
            ])?;
            usage.output_tokens = get(&[
                "/usage/output_tokens",
                "/usage/completion_tokens",
                "/usageMetadata/candidatesTokenCount",
            ])?;
        }
        "audio/speech" => usage.tts_chars = get(&["/usage/tts_chars"])?,
        "audio/transcriptions" => {
            usage.stt_seconds = get(&[
                "/usage/stt_seconds",
                "/usage/seconds",
                "/metadata/duration",
                "/duration",
            ])?
        }
        "realtime/sessions" => {
            usage.realtime_seconds = get(&["/usage/realtime_seconds"])?;
            if json
                .pointer("/client_secret/value")
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
                || get(&["/client_secret/expires_at"])?
                    <= time::OffsetDateTime::now_utc().unix_timestamp() as u64
                || get(&["/max_duration_seconds"])? != usage.realtime_seconds
                || get(&["/budget_micros"])? != route.cost(usage)? as u64
            {
                return Err(Error::Upstream);
            }
        }
        _ => return Err(Error::Invalid),
    }
    Ok(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lease_uses_only_trusted_limits_and_requires_matching_usage() -> Result<()> {
        let route: Route = serde_json::from_value(json!({
        "driver":"realtime_broker","model":"voice","rates":{"realtime_seconds":5},
        "limits":{"realtime_seconds":60},"margin_bps":1000,"budget_micros":330
        }))
        .map_err(|_| Error::Invalid)?;
        let req = Request {
            path: "realtime/sessions",
            content_type: "application/json",
            body: br#"{"max_duration_seconds":120,"budget_micros":999}"#,
        };
        let request: Value =
            serde_json::from_slice(&payload(&req, &route)?).map_err(|_| Error::Invalid)?;
        assert_eq!(
            request,
            json!({"model":"voice","max_duration_seconds":60,"budget_micros":330})
        );
        let mut response = json!({"client_secret":{"value":"test","expires_at":time::OffsetDateTime::now_utc().unix_timestamp()+30},
 "usage":{"realtime_seconds":60},"max_duration_seconds":60,"budget_micros":330});
        assert_eq!(
            parse_usage(&response, req.path, &route)?.realtime_seconds,
            60
        );
        response["budget_micros"] = json!(331);
        assert!(parse_usage(&response, req.path, &route).is_err());
        response["budget_micros"] = json!(330);
        response["max_duration_seconds"] = json!(61);
        assert!(parse_usage(&response, req.path, &route).is_err());
        response["usage"]["realtime_seconds"] = json!(61);
        assert!(parse_usage(&response, req.path, &route).is_err());
        Ok(())
    }

    #[test]
    fn usage_requires_explicit_counts() -> Result<()> {
        let route: Route = serde_json::from_value(json!({
        "driver":"openai","rates":{"input_tokens":1,"output_tokens":1},
        "limits":{"input_tokens":10,"output_tokens":5},"margin_bps":0,"budget_micros":15
        }))
        .map_err(|_| Error::Invalid)?;
        for response in [
            json!({"usage":{"prompt_tokens":4,"completion_tokens":2}}),
            json!({"usage":{"input_tokens":4,"output_tokens":2}}),
            json!({"usageMetadata":{"promptTokenCount":4,"candidatesTokenCount":2}}),
        ] {
            let usage = parse_usage(&response, "chat/completions", &route)?;
            assert_eq!(route.cost(usage)?, 6);
        }
        assert!(parse_usage(&json!({"usage":{"input_tokens":4}}), "messages", &route).is_err());
        assert_eq!(
            parse_usage(&json!({"usage":{"tts_chars":3}}), "audio/speech", &route)?.tts_chars,
            3
        );
        assert_eq!(
            parse_usage(
                &json!({"metadata":{"duration":8}}),
                "audio/transcriptions",
                &route
            )?
            .stt_seconds,
            8
        );
        Ok(())
    }
}
