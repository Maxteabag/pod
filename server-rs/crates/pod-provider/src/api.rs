use crate::{
    Error, Result,
    billing::BillingAdapter,
    config::Catalog,
    docker::DockerRuntime,
    gateway::Gateway,
    ledger::CreditLedger,
    token::{self, Claims},
    valid_id,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, Uri},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use clarp_e2e::{
    PodProviderManifest,
    hosting::{
        PodRuntime, PodSpec, PodStatus, ProviderKind, ResourceTier, RuntimeError, WakePolicy,
    },
    provider::{Billing, DISCOVERY_PATH},
};
use ring::hmac;
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
    time::Duration,
};
use subtle::ConstantTimeEq;
use time::OffsetDateTime;

impl From<RuntimeError> for Error {
    fn from(e: RuntimeError) -> Self {
        match e {
            RuntimeError::Missing => Self::Missing,
            RuntimeError::Conflict => Self::Conflict,
            RuntimeError::Denied => Self::Denied,
            _ => Self::Storage,
        }
    }
}

pub trait ManagedRuntime: PodRuntime {
    fn gateway_socket(&self, _: &str, _: &str) -> Result<Option<tokio::net::UnixListener>> {
        Ok(None)
    }
    fn install_token(&self, id: &str, token: &str) -> std::result::Result<(), RuntimeError>;
}
impl ManagedRuntime for DockerRuntime {
    fn gateway_socket(&self, id: &str, alias: &str) -> Result<Option<tokio::net::UnixListener>> {
        Ok(Some(self.bind(id, alias)?))
    }
    fn install_token(&self, id: &str, token: &str) -> std::result::Result<(), RuntimeError> {
        self.deliver_token(id, token)
    }
}

pub struct Member {
    pub user: String,
    pub pod: String,
    pub bearer: String,
    pub org: Option<String>,
    pub monthly_micros: i64,
}
impl Member {
    fn alias(&self) -> String {
        format!(
            "{}:{}:{}",
            self.org.as_deref().unwrap_or(""),
            self.user,
            self.pod
        )
    }
    pub fn account(&self) -> String {
        match &self.org {
            None => format!("user:{}", self.user),
            Some(org) => {
                let now = OffsetDateTime::now_utc();
                format!(
                    "seat:{org}:{}:{}-{}",
                    self.user,
                    now.year(),
                    now.month() as u8
                )
            }
        }
    }
}
pub struct Provider {
    pub manifest: PodProviderManifest,
    pub catalog: Catalog,
    pub ledger: CreditLedger,
    pub gateway: Gateway,
    pub runtime: Arc<dyn ManagedRuntime>,
    pub image_digest: [u8; 32],
    pub signing_key: Vec<u8>,
    pub admin: String,
    pub members: Vec<Member>,
    pub payments: HashMap<String, Box<dyn BillingAdapter>>,
}
struct Service {
    p: Provider,
    key: hmac::Key,
    // Lifecycle writers drain in-flight gateway readers for this Pod only.
    epochs: HashMap<String, RwLock<Option<String>>>,
}
impl Provider {
    pub fn router(self) -> Result<Router> {
        self.manifest.validate().map_err(|_| Error::Invalid)?;
        self.catalog.validate()?;
        let mut users = HashSet::new();
        let mut secrets = HashSet::from([self.admin.as_str()]);
        let mut epochs = HashMap::new();
        if self.signing_key.len() < 32 || self.admin.len() < 32 {
            return Err(Error::Invalid);
        }
        for m in &self.members {
            if !valid_id(&m.user)
                || !valid_id(&m.pod)
                || m.bearer.len() < 32
                || !secrets.insert(&m.bearer)
                || !users.insert(&m.user)
                || epochs.insert(m.pod.clone(), RwLock::new(None)).is_some()
                || m.org.is_some() != (self.manifest.billing == Billing::OrgManagedSeat)
                || m.org
                    .as_ref()
                    .is_some_and(|o| !valid_id(o) || m.monthly_micros <= 0)
            {
                return Err(Error::Invalid);
            }
        }
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.signing_key);
        let state = Arc::new(Service {
            p: self,
            key,
            epochs,
        });
        let mut sockets = Vec::new();
        for m in &state.p.members {
            if let Some(listener) = state.p.runtime.gateway_socket(&m.pod, &m.alias())? {
                sockets.push((listener, m.pod.clone()));
            }
        }
        for (listener, id) in sockets {
            let pod = axum::http::HeaderValue::from_str(&id).map_err(|_| Error::Invalid)?;
            let local = Router::new()
                .route("/v1/gateway/{*path}", post(dispatch))
                .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
                .layer(axum::middleware::from_fn(
                    move |mut request: axum::extract::Request, next: axum::middleware::Next| {
                        request.headers_mut().insert("x-pod-id", pod.clone());
                        async move { next.run(request).await }
                    },
                ))
                .with_state(state.clone());
            tokio::spawn(async move { axum::serve(listener, local).await });
        }
        Ok(Router::new()
            .route(DISCOVERY_PATH, get(discovery))
            .route("/v1/connectors/catalog", get(catalog))
            .route("/v1/gateway/{*path}", post(dispatch))
            .route("/v1/billing/balance", get(dispatch))
            .route("/v1/billing/{adapter}/{action}", post(dispatch))
            .route("/v1/pods", post(dispatch))
            .route("/v1/pods/{id}/wake", post(dispatch))
            .route("/v1/pods/{id}/sleep", post(dispatch))
            .route("/v1/pods/{id}/status", get(dispatch))
            .route("/v1/pods/{id}", delete(dispatch))
            .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
            .with_state(state))
    }
}
async fn discovery(State(s): State<Arc<Service>>) -> Response {
    Json(&s.p.manifest).into_response()
}
async fn catalog(State(s): State<Arc<Service>>) -> Response {
    Json(&s.p.catalog).into_response()
}
async fn dispatch(
    State(s): State<Arc<Service>>,
    uri: Uri,
    h: HeaderMap,
    b: Bytes,
) -> Result<Response> {
    tokio::task::spawn_blocking(move || s.handle(uri.path(), h, b))
        .await
        .map_err(|_| Error::Storage)?
}
fn bearer(h: &HeaderMap) -> Result<&str> {
    h.get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or(Error::Unauthorized)
}
fn equal(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

impl Service {
    fn member(&self, user: &str) -> Result<&Member> {
        self.p
            .members
            .iter()
            .find(|m| m.user == user)
            .ok_or(Error::Denied)
    }
    fn authenticate(&self, h: &HeaderMap) -> Result<&Member> {
        let token = bearer(h)?;
        self.p
            .members
            .iter()
            .find(|m| equal(&m.bearer, token))
            .ok_or(Error::Unauthorized)
    }
    fn handle(self: &Arc<Self>, path: &str, h: HeaderMap, b: Bytes) -> Result<Response> {
        let now = OffsetDateTime::now_utc().unix_timestamp() as u64;
        if let Some(endpoint) = path.strip_prefix("/v1/gateway/") {
            let c = token::verify(&self.key, bearer(&h)?, now)?;
            let m = self.member(&c.user)?;
            if c.provider != self.p.manifest.provider_id
                || m.pod != c.pod
                || h.get("x-pod-id").is_none_or(|v| v != m.pod.as_str())
            {
                return Err(Error::Denied);
            }
            let active = self.epochs[&m.pod].read().map_err(|_| Error::Storage)?;
            if c.expires <= OffsetDateTime::now_utc().unix_timestamp() as u64
                || active.as_ref() != Some(&c.epoch)
                || self.p.runtime.status(&m.pod)? != PodStatus::Running
            {
                return Err(Error::Denied);
            }
            return self
                .p
                .gateway
                .proxy(&self.p.ledger, &m.account(), endpoint, &h, b);
        }
        if let Some(adapter) = path.strip_prefix("/v1/billing/") {
            return self.billing(adapter, &h, &b, now);
        }
        let m = self.authenticate(&h)?;
        let action = if path == "/v1/pods" {
            "provision"
        } else {
            let target = path.strip_prefix("/v1/pods/").ok_or(Error::Missing)?;
            let (id, action) = target.split_once('/').unwrap_or((target, "destroy"));
            if id != m.pod {
                return Err(Error::Denied);
            }
            action
        };
        self.lifecycle(m, action)
    }
    fn billing(&self, adapter: &str, h: &HeaderMap, b: &[u8], now: u64) -> Result<Response> {
        let ledger = &self.p.ledger;
        let managed = self.p.manifest.billing == Billing::OrgManagedSeat;
        let credited = match adapter {
            "balance" => {
                return Ok(Json(ledger.balance(&self.authenticate(h)?.account())?).into_response());
            }
            "org-seat/allocate" if managed => {
                if !equal(bearer(h)?, &self.p.admin) {
                    return Err(Error::Denied);
                }
                #[derive(serde::Deserialize)]
                struct Seat {
                    user_id: String,
                }
                let seat: Seat = serde_json::from_slice(b).map_err(|_| Error::Invalid)?;
                let m = self.member(&seat.user_id)?;
                let account = m.account();
                ledger.credit(&account, &account, m.monthly_micros)?
            }
            _ if !managed => {
                let grant = self
                    .p
                    .payments
                    .get(adapter)
                    .ok_or(Error::Missing)?
                    .verify(h, b, now)?;
                let m = self.member(&grant.user)?;
                if adapter != "stripe/webhook" && self.authenticate(h)?.user != grant.user {
                    return Err(Error::Denied);
                }
                ledger.credit(&m.account(), &grant.transaction, grant.micros)?
            }
            _ => return Err(Error::Denied),
        };
        Ok(Json(json!({"credited":credited})).into_response())
    }
    fn issue(&self, m: &Member, generation: &str) -> Result<()> {
        let token = token::sign(
            &self.key,
            &Claims {
                provider: self.p.manifest.provider_id.clone(),
                user: m.user.clone(),
                pod: m.pod.clone(),
                epoch: generation.into(),
                expires: OffsetDateTime::now_utc().unix_timestamp() as u64 + 300,
            },
        )?;
        self.p.runtime.install_token(&m.pod, &token)?;
        Ok(())
    }
    fn renew(self: &Arc<Self>, m: &Member, generation: String) {
        let weak = Arc::downgrade(self);
        let user = m.user.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(240)).await;
                let Some(state) = weak.upgrade() else { return };
                let user = user.clone();
                let generation = generation.clone();
                let result = tokio::task::spawn_blocking(move || {
                    let m = state.member(&user)?;
                    let current = state.epochs[&m.pod].read().map_err(|_| Error::Storage)?;
                    if current.as_ref() != Some(&generation) {
                        return Err(Error::Denied);
                    }
                    state.issue(m, &generation)
                })
                .await;
                if !matches!(result, Ok(Ok(()))) {
                    return;
                }
            }
        });
    }
    fn lifecycle(self: &Arc<Self>, m: &Member, action: &str) -> Result<Response> {
        let runtime = &self.p.runtime;
        let id = &m.pod;
        let mut epoch = self.epochs[id].write().map_err(|_| Error::Storage)?;
        match action {
            "provision" => {
                if self.p.ledger.balance(&m.account())?.balance_micros <= 0 {
                    return Err(Error::Payment);
                }
                runtime.provision(&PodSpec {
                    pod_id: id.clone(),
                    image_digest: self.p.image_digest,
                    provider: ProviderKind::LocalSelfHosted,
                    vault_alias: m.alias(),
                    wake_policy: WakePolicy {
                        idle_cooldown: Duration::from_secs(300),
                        drain_grace: Duration::from_secs(30),
                        tier: ResourceTier::Standard,
                    },
                })?;
            }
            "wake" => {
                if self.p.ledger.balance(&m.account())?.balance_micros <= 0 {
                    return Err(Error::Payment);
                }
                runtime.wake(id)?;
                let generation = token::nonce()?;
                self.issue(m, &generation)?;
                self.renew(m, generation.clone());
                *epoch = Some(generation);
            }
            "sleep" => {
                runtime.sleep(id)?;
                *epoch = None;
            }
            "destroy" => {
                *epoch = None;
                runtime.destroy(id)?;
                return Ok(Json(json!({"destroyed":true})).into_response());
            }
            "status" => {}
            _ => return Err(Error::Missing),
        }
        Ok(
            Json(json!({"pod_id":id,"status":format!("{:?}",runtime.status(id)?).to_lowercase()}))
                .into_response(),
        )
    }
}
