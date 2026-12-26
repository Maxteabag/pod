//! A managed Host never receives the resource provider's access tokens.
//! Only a verified member Host forwards connector traffic, and only to
//! the administrator-configured organization base.
use super::*;
use std::time::Duration;

pub struct MemberHost<'a> {
    pub base: &'a str,
    pub token: &'a str,
    pub member: &'a str,
    pub agent: &'a str,
    pub session: &'a str,
}
impl MemberHost<'_> {
    pub async fn forward(&self, method: &str, path: &str, body: &[u8]) -> Result<Response> {
        if !matches!(method, "GET" | "POST")
            || body.len() > 1_048_576
            || (!path.is_empty() && (path.split('/').count() > 2 || !path.split('/').all(valid_id)))
        {
            return Err(Error::Forbidden);
        }
        let mut url = format!("{}/v1/connectors", self.base.trim_end_matches('/'));
        if !path.is_empty() {
            url.push('/');
            url.push_str(path);
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(75))
            .build()?;
        let req = if method == "POST" {
            client
                .post(url)
                .header("content-type", "application/json")
                .body(body.to_vec())
        } else {
            client.get(url)
        };
        let response = req
            .bearer_auth(self.token)
            .header("x-pod-connector-user", self.member)
            .header("x-pod-connector-agent", self.agent)
            .header("x-pod-connector-session", self.session)
            .send()
            .await?;
        match response.status().as_u16() {
            200 => (),
            400 => return Err(Error::Invalid),
            401 => return Err(Error::Forbidden),
            404 => return Err(Error::Missing),
            status @ (403 | 409) => {
                // Preserve only known public error codes, never upstream text.
                let error = if response.content_length().is_some_and(|n| n <= 1024) {
                    response.json::<Value>().await.unwrap_or_default()
                } else {
                    Value::Null
                };
                return Err(match (status, error["error"].as_str()) {
                    (403, Some("connector_insufficient_scope")) => Error::InsufficientScope,
                    (403, Some("connector_login_required")) => Error::Reconnect,
                    (409, Some("connector_issuer_mismatch")) => Error::Issuer,
                    (409, _) => Error::Conflict,
                    _ => Error::Forbidden,
                });
            }
            422 => return Err(Error::Registration),
            status => {
                let detail = if response.content_length().is_none_or(|n| n <= 2048) {
                    response.json::<Value>().await.ok()
                } else {
                    None
                };
                if let Some(v) = detail {
                    if v["error"].as_str() == Some("connector_upstream_failed") {
                        let upstream_status = v["upstream_status"]
                            .as_u64()
                            .and_then(|n| u16::try_from(n).ok());
                        let rpc_code = v["rpc_code"].as_i64();
                        let reason = v["detail"].as_str().and_then(|s| sanitize_reason(s, None));
                        return Err(Error::upstream_detail(upstream_status, rpc_code, reason));
                    }
                }
                return Err(Error::upstream_detail(Some(status), None, None));
            }
        }
        let content = net::json_response(response).await?;
        Ok(([("cache-control", "no-store")], Json(content)).into_response())
    }
}
