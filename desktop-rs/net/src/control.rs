//! An immutable origin per control stream. Switching Hosts must never redirect
//! an outstanding receipt or reuse the next connection's bearer.
use crate::api::auth_headers;
use clarp_core::endpoint::{normalize_base, resolve};
use reqwest::{Client, Method};
use serde_json::Value;
use std::time::Duration;
use url::Url;

#[derive(Clone)]
pub struct Channel {
    base: Url,
    client: Client,
    v2: bool,
}

impl Channel {
    pub fn new(base: Url, token: &str) -> Result<Self, String> {
        let client = Client::builder()
            .user_agent(crate::USER_AGENT)
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(auth_headers(token, "application/json"))
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            base: normalize_base(base),
            client,
            v2: false,
        })
    }

    pub fn with_v2(mut self, offered: bool) -> Self {
        self.v2 = offered;
        self
    }

    pub(crate) async fn send(
        &self,
        method: Method,
        path: &str,
        data: Option<&Value>,
    ) -> Result<Value, String> {
        let url = resolve(&self.base, path).ok_or("invalid control path")?;
        let mut req = self.client.request(method, url);
        if let Some(data) = data {
            req = req
                .header("content-type", "application/json")
                .body(data.to_string());
        }
        let res = req.send().await.map_err(|_| "Computer unavailable")?;
        if !res.status().is_success() {
            return Err(format!("the computer answered {}", res.status().as_u16()));
        }
        let bytes = res.bytes().await.map_err(|_| "incomplete response")?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| "invalid response")?;
        if value["ok"] == false {
            return Err("the computer refused the request".into());
        }
        Ok(value)
    }

    pub async fn pending(&self, device: &str) -> Result<Vec<Value>, String> {
        let data = self
            .send(
                Method::GET,
                &format!("client-control/devices/{device}/pending"),
                None,
            )
            .await?;
        data["commands"]
            .as_array()
            .cloned()
            .ok_or_else(|| "missing commands".into())
    }

    pub async fn state(&self, device: &str, state: &Value) -> Result<(), String> {
        if self.v2 {
            return self
                .send(Method::POST, "client-control/state", Some(state))
                .await
                .map(drop);
        }
        self.send(
            Method::PUT,
            &format!("client-control/devices/{device}/state"),
            Some(state),
        )
        .await
        .map(drop)
    }

    pub async fn receipt(&self, id: &str, receipt: &Value) -> Result<(), String> {
        if !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || id.is_empty()
        {
            return Err("invalid command id".into());
        }
        self.send(
            Method::POST,
            &format!("client-control/commands/{id}/receipt"),
            Some(receipt),
        )
        .await
        .map(drop)
    }

    pub async fn group(&self, action: &str, body: &Value) -> Result<Value, String> {
        let path = match action {
            "get" => return self.send(Method::GET, "calls", None).await,
            "start" => "calls".into(),
            "add" | "remove" | "hold" | "resume" | "switch" | "end" => format!("calls/{action}"),
            _ => return Err("Unknown group action".into()),
        };
        self.send(Method::POST, &path, Some(body)).await
    }

    pub async fn return_to_oracle(&self) -> Result<(), String> {
        self.send(
            Method::POST,
            "oracle/connect",
            Some(&serde_json::json!({"agent":"oracle"})),
        )
        .await
        .map(drop)
    }

    pub async fn meeting_transcript(&self, id: &str) -> Result<String, String> {
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err("Invalid recording".into());
        }
        let url = |path: &str| resolve(&self.base, path).ok_or("Invalid endpoint");
        let audio = self
            .client
            .get(url(&format!("recordings/{id}/audio"))?)
            .timeout(Duration::from_secs(180))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| "Audio unavailable")?;
        let size = audio.content_length().ok_or("Missing audio length")?;
        let result = self
            .client
            .post(url("transcribe")?)
            .timeout(Duration::from_secs(600))
            .header("Content-Type", "audio/wav")
            .header("Content-Length", size)
            .header("X-Hands-Free", "0")
            .header("X-Transcription-ID", uuid::Uuid::new_v4().to_string())
            .body(reqwest::Body::wrap_stream(audio.bytes_stream()))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|_| "Transcription unavailable on this Host")?
            .bytes()
            .await
            .map_err(|_| "Incomplete transcript")?;
        let data: Value = serde_json::from_slice(&result).map_err(|_| "Invalid transcript")?;
        data["text"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "No speech detected".into())
    }

    pub async fn call(&self, request: &Value) -> Result<Value, String> {
        self.send(Method::POST, "calls/live", Some(request)).await
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
