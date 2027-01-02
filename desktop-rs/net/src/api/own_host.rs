//! One's own Host, asked about the organizations it works for and about what
//! its artifacts were before. A request goes to the Host it was made for and
//! as the device that was paired then, or it goes nowhere.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clarp_core::endpoint::{error_message, resolve};
use clarp_core::json::Object;
use clarp_core::org_client::OrgFailure;
use clarp_core::own_host::{HostMembership, SeatRequest, parse_memberships};
use reqwest::header::{CONTENT_TYPE, HeaderValue};
use reqwest::{Method, StatusCode};
use serde_json::Value;
use url::Url;

use super::{ApiClient, JSON_ACCEPT, auth_headers_with_value};

const TIMEOUT: Duration = Duration::from_secs(30);

/// Why a Host did not do it. The address is in none of it: it names a room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostRefusal {
    Unreachable,
    /// In its own words, and all it answered.
    Said { status: u16, why: String, answer: Object },
}

impl HostRefusal {
    /// It was not done, though the computer did not refuse it, or was not
    /// asked. `code` is told as everywhere.
    fn here(code: &str) -> Self {
        let answer = Object::from_iter([("error".to_owned(), Value::from(code))]);
        let why = OrgFailure::read(403, &Value::Object(answer.clone()).to_string()).sentence();
        Self::Said { status: 403, why, answer }
    }
}

#[derive(Clone)]
pub struct OwnHost {
    base: Url,
    auth: Option<HeaderValue>,
    http: reqwest::Client,
    generation: Arc<AtomicU64>,
    made_at: u64,
    /// It can be told that an agent has this app ask.
    hears_agents: bool,
    /// One does.
    by_agent: bool,
}

impl ApiClient {
    pub fn own_host(&self) -> Option<OwnHost> {
        let endpoint = self.endpoint.read().ok()?;
        Some(OwnHost {
            base: endpoint.base.clone()?,
            auth: endpoint.auth_header.clone(),
            http: self.api.clone(),
            generation: self.generation.clone(),
            made_at: self.generation.load(Ordering::SeqCst),
            hears_agents: false,
            by_agent: false,
        })
    }
}

impl OwnHost {
    /// The same computer, and not only the one that is connected now.
    pub fn is_same(&self, other: &Self) -> bool {
        self.base == other.base && self.made_at == other.made_at
    }

    /// `hears`: what an agent has this app do, it does not take for what the
    /// person does here. One from before would.
    pub fn hearing_agents(mut self, hears: bool) -> Self {
        self.hears_agents = hears;
        self
    }

    /// The same computer, asked by an agent or by the person.
    pub fn for_agent(&self, agent: bool) -> Self {
        Self { by_agent: agent, ..self.clone() }
    }

    /// The organizations it works for, and its agents there.
    pub async fn memberships(&self) -> Result<Vec<HostMembership>, HostRefusal> {
        Ok(parse_memberships(&self.ask(Method::GET, "/orgs", None).await?))
    }

    pub async fn seat(&self, asked: &SeatRequest) -> Result<(), HostRefusal> {
        self.ask(Method::POST, asked.path(), Some(asked.body())).await.map(drop)
    }

    /// Whether it can be asked to change something. An agent only reads where
    /// the computer cannot be told of it.
    pub fn may_change(&self) -> Result<(), HostRefusal> {
        if self.by_agent && !self.hears_agents { Err(HostRefusal::here("owner_only")) } else { Ok(()) }
    }

    /// What changes something is done for whoever asks.
    pub(crate) async fn ask(&self, method: Method, path: &str, body: Option<Value>) -> Result<Object, HostRefusal> {
        let changes = method != Method::GET;
        if changes {
            self.may_change()?;
        }
        let by_agent = changes && self.by_agent;
        let url = resolve(&self.base, path).filter(|_| self.generation.load(Ordering::SeqCst) == self.made_at);
        let request = self.http.request(method, url.ok_or(HostRefusal::Unreachable)?).timeout(TIMEOUT);
        let request = request.headers(auth_headers_with_value(self.auth.as_ref(), JSON_ACCEPT));
        let request = if by_agent { request.header(crate::by_agent::HEADER, "1") } else { request };
        let request = match body {
            Some(body) => request.header(CONTENT_TYPE, JSON_ACCEPT).body(body.to_string()),
            None => request,
        };
        let answer = request.send().await.map_err(|_| HostRefusal::Unreachable)?;
        let status = answer.status();
        let bytes = answer.bytes().await.map_err(|_| HostRefusal::Unreachable)?;
        if !status.is_success() {
            let gone = matches!(status, StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE | StatusCode::GATEWAY_TIMEOUT);
            let why = error_message(&bytes, "");
            if gone && why.is_empty() {
                return Err(HostRefusal::Unreachable);
            }
            let answer = serde_json::from_slice(&bytes).unwrap_or_default();
            return Err(HostRefusal::Said { status: status.as_u16(), why, answer });
        }
        let answer: Object = serde_json::from_slice(&bytes).map_err(|_| HostRefusal::Unreachable)?;
        // It asks the person about what an agent wants, and does nothing
        // before they have answered.
        if changes && answer.get("asked").is_some_and(Value::is_object) {
            return Err(HostRefusal::here("asks_first"));
        }
        Ok(answer)
    }
}
