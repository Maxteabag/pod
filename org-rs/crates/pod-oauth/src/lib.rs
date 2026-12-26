//! OAuth connector broker. Transport adapters provide authenticated identities
//! and the local approval UI. Neither adapter handles provider credentials.
mod catalog;
mod challenge;
mod forward;
pub use forward::MemberHost;
mod mcp;
mod net;
mod oauth;
mod policy;
pub use policy::Policy;
mod store;
mod tools;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use catalog::{load, valid_id, Config};
pub use catalog::{require_write_approval, Config as ConnectorConfig};
use oauth::{Grant, Pending};
use ring::{
    digest::SHA256,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, Weak},
    time::SystemTime,
};
use store::audit;
pub use store::offboard;
use tokio::sync::Mutex as AsyncMutex;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpstreamDetail {
    pub http_status: Option<u16>,
    pub rpc_code: Option<i64>,
    pub reason: Option<String>,
}

#[derive(Debug)]
pub enum Error {
    Invalid,
    Forbidden,
    Missing,
    Reconnect,
    Upstream(UpstreamDetail),
    Issuer,
    Registration,
    InsufficientScope,
    Store,
    Conflict,
    Unauthorized,
}
impl Error {
    pub(crate) fn upstream() -> Self {
        Self::Upstream(UpstreamDetail::default())
    }

    pub(crate) fn upstream_reason(reason: impl Into<String>) -> Self {
        Self::Upstream(UpstreamDetail {
            http_status: None,
            rpc_code: None,
            reason: sanitize_reason(&reason.into(), None),
        })
    }

    pub(crate) fn upstream_detail(
        http_status: Option<u16>,
        rpc_code: Option<i64>,
        reason: Option<String>,
    ) -> Self {
        Self::Upstream(UpstreamDetail {
            http_status,
            rpc_code,
            reason,
        })
    }

    pub(crate) fn audit_detail(&self) -> Option<String> {
        match self {
            Self::Upstream(detail) => {
                let mut obj = serde_json::Map::new();
                obj.insert("error".into(), json!("connector_upstream_failed"));
                if let Some(status) = detail.http_status {
                    obj.insert("upstream_status".into(), json!(status));
                }
                if let Some(code) = detail.rpc_code {
                    obj.insert("rpc_code".into(), json!(code));
                }
                if let Some(reason) = &detail.reason {
                    obj.insert("detail".into(), json!(reason));
                }
                serde_json::to_string(&Value::Object(obj)).ok()
            }
            Self::Reconnect => Some(r#"{"error":"connector_login_required"}"#.into()),
            Self::InsufficientScope => Some(r#"{"error":"connector_insufficient_scope"}"#.into()),
            _ => None,
        }
    }
}

pub(crate) fn sanitize_reason(raw: &str, grant: Option<&Grant>) -> Option<String> {
    let redacted = match grant {
        Some(g) => g.redact(raw),
        None => raw.to_owned(),
    };
    let mut clean = String::with_capacity(redacted.len().min(204));
    let mut prev_space = true;
    for ch in redacted.chars() {
        let mapped = if ch.is_control() || ch.is_whitespace() {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if !prev_space {
                clean.push(' ');
                prev_space = true;
            }
        } else {
            clean.push(mapped);
            prev_space = false;
        }
    }
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    if grant.is_some_and(|g| g.contains_secret(trimmed)) {
        return Some("[redacted]".into());
    }
    const MAX_LEN: usize = 200;
    if trimmed.chars().count() <= MAX_LEN {
        Some(trimmed.to_owned())
    } else {
        let mut out: String = trimmed.chars().take(MAX_LEN).collect();
        out.push_str("...");
        Some(out)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Store
    }
}
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Store
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self::Store
    }
}
impl From<reqwest::Error> for Error {
    fn from(err: reqwest::Error) -> Self {
        let status = err.status().map(|s| s.as_u16());
        let reason = if err.is_timeout() {
            Some("upstream request timed out".to_string())
        } else if err.is_connect() {
            Some("upstream connection failed".to_string())
        } else if err.is_decode() || err.is_body() {
            Some("upstream response body error".to_string())
        } else {
            None
        };
        Self::Upstream(UpstreamDetail {
            http_status: status,
            rpc_code: None,
            reason,
        })
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Self::Upstream(detail) = self {
            let mut body = serde_json::Map::new();
            body.insert("error".into(), json!("connector_upstream_failed"));
            if let Some(status) = detail.http_status {
                body.insert("upstream_status".into(), json!(status));
            }
            if let Some(rpc_code) = detail.rpc_code {
                body.insert("rpc_code".into(), json!(rpc_code));
            }
            if let Some(reason) = detail.reason.filter(|s| !s.is_empty()) {
                body.insert("detail".into(), json!(reason));
            }
            return (StatusCode::BAD_GATEWAY, Json(Value::Object(body))).into_response();
        }
        let (status, code) = match self {
            Self::Invalid => (StatusCode::BAD_REQUEST, "invalid_connector_request"),
            Self::Forbidden => (StatusCode::FORBIDDEN, "connector_forbidden"),
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "authentication_required"),
            Self::Missing => (StatusCode::NOT_FOUND, "connector_missing"),
            Self::Reconnect => (StatusCode::FORBIDDEN, "connector_login_required"),
            Self::Upstream(_) => unreachable!(),
            Self::Issuer => (StatusCode::CONFLICT, "connector_issuer_mismatch"),
            Self::InsufficientScope => (StatusCode::FORBIDDEN, "connector_insufficient_scope"),
            Self::Registration => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "connector_registration_failed",
            ),
            Self::Store => (StatusCode::INTERNAL_SERVER_ERROR, "connector_store_failed"),
            Self::Conflict => (StatusCode::CONFLICT, "connector_changed"),
        };
        (status, Json(json!({"error":code}))).into_response()
    }
}
pub struct Identity {
    pub user: String,
    pub origin: String,
    pub manage: bool,
    pub agent: Option<String>,
    pub org: bool,
}
pub trait Access: Sync {
    fn identify(&self, db: &Connection) -> Result<Identity>;
    fn policy(&self, _db: &Connection, _id: &str, _url: &str) -> Result<Policy> {
        Ok(Policy::default())
    }
    fn request(
        &self,
        _session: &str,
        _connector: &str,
        _tool: &str,
        _args: &Value,
    ) -> impl Future<Output = Result<String>> + Send {
        async { Err(Error::Forbidden) }
    }
    fn pending(&self, _session: &str, _id: &str) -> Option<(Value, i64)> {
        None
    }
    fn accepted(&self, _session: &str, _id: &str) -> bool {
        false
    }
}
/// Tokens a provider has issued and no login holds yet. Nothing else knows of them, so they are
/// queued to be revoked unless `secret` is taken first.
struct Issued {
    broker: Broker,
    user: String,
    id: String,
    resource: String,
    secret: Option<Vec<u8>>,
}
impl Drop for Issued {
    fn drop(&mut self) {
        let Some(secret) = self.secret.take() else {
            return;
        };
        if self.broker.discard(&self.user, &self.id, &secret).is_err() {
            eprintln!("connector tokens nobody holds could not be queued for revocation");
        }
    }
}

/// The exchange of one authorization code, with all it needs to end without its caller.
struct Redemption {
    broker: Broker,
    user: String,
    id: String,
    claim: String,
    policy: Policy,
}
impl Redemption {
    async fn run(self, pending: Pending, data: Value) -> Result<Issued> {
        let Self {
            broker,
            user,
            id,
            claim,
            policy,
        } = self;
        let exchange = pending.exchange(broker.net, &policy, &data).await;
        if exchange.is_err() {
            broker.write(|db| {
                db.execute(
                    "DELETE FROM connector_pending WHERE who=? AND id=? AND state=?",
                    (&user, &id, &claim),
                )?;
                audit(db, &user, &id, "authorization_failed")
            })?;
        }
        let grant = exchange?;
        let secret = broker.key.seal(&user, &id, "grant", &grant)?;
        Ok(Issued {
            broker,
            user,
            id,
            resource: grant.resource,
            secret: Some(secret),
        })
    }
}

type Locks = HashMap<(String, String), Weak<AsyncMutex<()>>>;
#[derive(Clone)]
pub struct Broker {
    db: Arc<Mutex<Connection>>,
    key: Arc<store::Key>,
    net: net::Network,
    locks: Arc<Mutex<Locks>>,
    drain: Arc<AsyncMutex<()>>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn digest(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(ring::digest::digest(&SHA256, bytes))
}
fn random() -> Result<String> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| Error::Store)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
impl Broker {
    pub async fn respond(
        &self,
        actor: &impl Access,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Response {
        let mut response = match self.dispatch(actor, method, path, body).await {
            Ok(v) => Json(v).into_response(),
            Err(e) => e.into_response(),
        };
        response.headers_mut().insert(
            "cache-control",
            axum::http::HeaderValue::from_static("no-store"),
        );
        response
    }
    async fn dispatch(
        &self,
        actor: &impl Access,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<Value> {
        let (id, action) = path.split_once('/').unwrap_or((path, ""));
        if (!id.is_empty() && !valid_id(id)) || body.len() > 1_048_576 {
            return Err(Error::Invalid);
        }
        let data = if body.is_empty() {
            json!({})
        } else {
            serde_json::from_slice(body).map_err(|_| Error::Invalid)?
        };
        if method == "GET" && action == "approvals" {
            return self.approvals(actor, id);
        }
        if method == "POST" {
            match action {
                "connect" => return self.begin(actor, id, &data).await,
                "callback" => return self.finish(actor, id, &data).await,
                "cancel" => {
                    return self.authorized(actor, |db, p| {
                        let state =
                            digest(data["state"].as_str().ok_or(Error::Invalid)?.as_bytes());
                        db.execute(
                            "DELETE FROM connector_pending WHERE who=? AND id=? AND state=?",
                            (&p.user, id, state),
                        )?;
                        Ok(json!({"ok":true}))
                    })
                }
                "tools" | "call" => return self.invoke(actor, id, action, &data).await,
                _ => (),
            }
        }
        let mut out = self.catalog(actor, method, id, action, data)?;
        if method != "GET" {
            let who = self.authorized(actor, |_, p| Ok(p.user.clone()))?;
            self.flush_for(&who).await;
            out["revocations_pending"] = json!(self.authorized(actor, |db, p| {
                Ok(db.query_row(
                    "SELECT count(*) FROM connector_revocations WHERE who=?",
                    [&p.user],
                    |r| r.get::<_, i64>(0),
                )?)
            })?);
        }
        Ok(out)
    }
    async fn begin(&self, actor: &impl Access, id: &str, data: &Value) -> Result<Value> {
        let redirect = data["redirect_uri"].as_str().ok_or(Error::Invalid)?;
        if !oauth::valid_redirect(redirect) {
            return Err(Error::Invalid);
        }
        // Reserve before discovery so a disconnect or newer attempt during
        // network I/O cannot be undone by a late discovery response.
        let state = random()?;
        let reservation = format!("starting:{}", random()?);
        let (user, config, policy) = self.authorized(actor, |db, p| {
            let (mut config, _) = load(db, id)?;
            config.issuer = config.expected_issuer(db)?;
            db.execute(
                "INSERT OR REPLACE INTO connector_pending VALUES(?,?,?,x'',?)",
                (&p.user, id, &reservation, now() + 600),
            )?;
            let policy = actor.policy(db, id, &config.url)?;
            policy.allow_url(&config.url)?;
            Ok((p.user.clone(), config, policy))
        })?;
        let (pending, url) = Pending::begin(self.net, &config, &policy, redirect, &state).await?;
        let secret = self.key.seal(&user, id, "pending", &pending)?;
        self.authorized(actor, |db, p| {
            if user != p.user
                || policy != actor.policy(db, id, &config.url)?
                || db.execute(
                    "UPDATE connector_pending SET state=?, secret=?
                 WHERE who=? AND id=? AND state=?",
                    (digest(state.as_bytes()), secret, &user, id, reservation),
                )? != 1
            {
                return Err(Error::Conflict);
            }
            config.bind_issuer(db, &pending.issuer)?;
            audit(db, &user, id, "authorization_started")
        })?;
        Ok(json!({"authorization_url":url,"state":state,"redirect_uri":redirect}))
    }
    async fn finish(&self, actor: &impl Access, id: &str, data: &Value) -> Result<Value> {
        let state = digest(data["state"].as_str().ok_or(Error::Invalid)?.as_bytes());
        let claim = format!("claimed:{}", random()?);
        let (user, pending, policy) = self.authorized(actor, |db, p| {
            let blob: Vec<u8> = db
                .query_row(
                    "UPDATE connector_pending SET state=?
                 WHERE who=? AND id=? AND state=? RETURNING secret",
                    (&claim, &p.user, id, &state),
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::Forbidden)?;
            Ok((
                p.user.clone(),
                self.key
                    .open_record::<Pending>(&p.user, id, "pending", &blob)?,
                actor.policy(db, id, &load(db, id)?.0.url)?,
            ))
        })?;
        // The code is good for one exchange. A caller that hangs up during it leaves tokens
        // behind that nobody holds, and that are revoked when `issued` is let go of.
        let redemption = Redemption {
            broker: self.clone(),
            user: user.clone(),
            id: id.to_owned(),
            claim: claim.clone(),
            policy: policy.clone(),
        };
        let mut issued = tokio::spawn(redemption.run(pending, data.clone()))
            .await
            .map_err(|_| Error::Store)??;
        let result = self.authorized(actor, |db, p| {
            if user != p.user
                || policy != actor.policy(db, id, &issued.resource)?
                || db.execute(
                    "DELETE FROM connector_pending WHERE who=? AND id=? AND state=?",
                    (&user, id, claim),
                )? != 1
            {
                return Err(Error::Forbidden);
            }
            db.execute(
                "DELETE FROM connector_grants WHERE who=? AND id=?",
                (&user, id),
            )?;
            db.execute(
                "INSERT INTO connector_grants(who,id,secret,login) VALUES(?,?,?,?)",
                (&user, id, &issued.secret, random()?),
            )?;
            audit(db, &user, id, "connected")
        });
        if result.is_ok() {
            issued.secret = None;
        }
        drop(issued);
        self.flush_for(&user).await;
        result?;
        Ok(json!({"connected":true}))
    }
    fn discard(&self, who: &str, id: &str, blob: &[u8]) -> Result<()> {
        self.write(|db| {
            db.execute(
                "INSERT INTO connector_revocations(who,id,secret) VALUES(?,?,?)",
                (who, id, blob),
            )?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
