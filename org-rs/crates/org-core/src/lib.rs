pub mod acts;
pub mod artifacts;
pub mod aside;
pub mod audit;
pub mod auth;
pub mod calls;
pub mod control;
pub mod crypto;
pub mod db;
pub mod desk_cards;
pub mod devices;
pub mod error;
pub mod events;
pub mod group_slug;
pub mod hosts;
pub mod hub;
pub mod media;
pub mod models;
pub mod net;
pub mod paging;
pub mod people;
pub mod push;
pub mod remote;
pub mod renewal;
pub mod ringing;
pub mod rooms;
pub mod search;
pub mod served;
pub mod settings;
pub mod turns;

pub use audit::{record_audit, verify_audit_chain, AuditEntry, GENESIS_HASH};
pub use auth::{
    authenticate_token, create_test_user_and_token, extract_bearer_token, issue_device_tokens,
    load_user_groups, Principal, ACCESS_TOKEN_TTL_MS, HOST_TOKEN_TTL_MS, REFRESH_TOKEN_TTL_MS,
    RUNNER_ENROLLMENT_TTL_MS, UNKNOWN_DEVICE,
};
pub use crypto::{
    canonical_json_bytes, constant_time_eq, hex_encode, now_ms, random_token_hex,
    random_two_digits, random_user_code, sha256_hex, OrgSigningKey,
};
pub use db::{
    bump_policy_revision_conn, current_policy_revision_conn, get_meta_conn, set_meta_conn, Db,
};
pub use devices::{DeviceKind, NewDevice, SignedIn};
pub use error::ApiError;
pub use hub::{RoomEventHub, RoomSseEvent};
pub use models::{
    classification_rank, governance_policy_rank, is_policy_locked, is_valid_governance_policy,
    is_valid_mcp_auth_mode, max_classification, merge_routing_policies, GroupPolicy,
    GroupPolicyRule, GroupRoutingPolicy, ManagedHostPublic, McpServerPublic, ModelProfile,
    ModelProfilePublic, OrgPolicy, PolicyRule, Role, RoutingPolicy, SkillSummary, UserProfile,
};
pub use net::{
    is_blocked_ip, resolve_and_pin_outbound_url, validate_outbound_url, validate_upstream_headers,
    PinnedOutboundTarget,
};

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Server-side hook configuration. Keep secrets out of Debug, SQL and client responses.
#[derive(Clone, Default)]
pub struct HostHooks {
    pub wake: Option<String>,
    pub manual_ingress: bool,
    pub provision: Option<String>,
    pub private_ip: Option<String>,
    pub deprovision: Option<String>,
    pub token: Option<String>,
}

impl HostHooks {
    fn from_env() -> Self {
        let setting = |name| std::env::var(name).ok().filter(|s| !s.trim().is_empty());
        Self {
            wake: setting("HOST_WAKE_URL"),
            manual_ingress: setting("HOST_MANUAL_WAKE_ON_INGRESS").as_deref() == Some("1"),
            provision: setting("HOST_PROVISIONER_URL"),
            private_ip: setting("HOST_PROVISIONER_PRIVATE_IP"),
            deprovision: setting("HOST_DEPROVISIONER_URL"),
            token: setting("HOST_PROVISIONER_TOKEN"),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub connectors: pod_oauth::Broker,
    pub org_id: String,
    pub org_name: String,
    pub signing_key: Arc<OrgSigningKey>,
    pub host_hooks: HostHooks,
    /// How phones are told of something while their app is not running, if they are.
    pub push: Option<Arc<dyn push::Push>>,
    /// Where the members find this server, if it was told. An invitation says it.
    pub public_url: Option<String>,
    /// What calls are made with. `None`: this organization has none.
    pub calls: Option<Arc<calls::Calls>>,
    /// Where recordings of calls are until they are text. It is known also where no call is
    /// transcribed any more, so that nothing of those before is left there.
    pub call_audio: Option<PathBuf>,
    pub http_client: reqwest::Client,
    pub edge_work: Arc<tokio::sync::Notify>,
    pub room_events: Arc<RoomEventHub>,
    /// Rung after a commit that added to the log of events. It wakes the streams of this process;
    /// what there is to tell, they read from the log.
    pub org_events: Arc<tokio::sync::watch::Sender<()>>,
    pub passing: tokio::sync::broadcast::Sender<events::Passing>,
    /// The apps that listen now, for whoever calls one of their members.
    pub listeners: ringing::Listeners,
    pub media: Arc<media::MediaStore>,
    /// How large a file may be that a member sends.
    pub max_file_bytes: u64,
    /// Whether files go that nothing has shown for seven days.
    pub deletes_unshown: bool,
    /// Strictly `false` in production; enabled only in explicit local-mock tests.
    pub allow_loopback_outbound: bool,
}

impl AppState {
    pub fn open(
        data_dir: &Path,
        org_name: Option<&str>,
        bootstrap_token: Option<&str>,
    ) -> Result<(Self, Option<String>), ApiError> {
        std::fs::create_dir_all(data_dir)?;
        let db = Db::open(&data_dir.join("org.db"))?;
        let signing_key = Arc::new(db.write(|_| {
            crypto::clear_staging(data_dir)?;
            OrgSigningKey::load_or_generate(&data_dir.join("org.key"))
        })?);
        Self::init_with_db(db, signing_key, Some(data_dir), org_name, bootstrap_token)
    }

    pub fn new_in_memory(org_name: &str) -> Result<Self, ApiError> {
        let (state, _) = Self::new_in_memory_with_bootstrap(org_name, "test-bootstrap-token")?;
        Ok(state)
    }

    pub fn new_in_memory_with_bootstrap(
        org_name: &str,
        bootstrap_token: &str,
    ) -> Result<(Self, Option<String>), ApiError> {
        let db = Db::open_in_memory()?;
        let signing_key = Arc::new(OrgSigningKey::generate_ephemeral()?);
        Self::init_with_db(db, signing_key, None, Some(org_name), Some(bootstrap_token))
    }

    /// Explicitly opts an in-memory test `AppState` into talking to local `127.0.0.1` / `localhost`
    /// mock servers (OIDC IdP or upstream MCP). Never called by `AppState::open` / `pod-org-host`.
    pub fn with_test_loopback_outbound(mut self) -> Self {
        self.allow_loopback_outbound = true;
        self.connectors.with_test_loopback();
        self
    }

    fn init_with_db(
        db: Db,
        signing_key: Arc<OrgSigningKey>,
        data_dir: Option<&Path>,
        org_name_opt: Option<&str>,
        bootstrap_token_opt: Option<&str>,
    ) -> Result<(Self, Option<String>), ApiError> {
        // Verify any existing connector key before rotating bootstrap state.
        let connectors = pod_oauth::Broker::new(db.conn.clone(), data_dir, false)
            .map_err(|_| ApiError::internal("connector store unavailable"))?;
        // Concurrent first starts must agree on one durable organization ID.
        let (org_id, org_name, plain_bootstrap) = db.write(|conn| {
            control::track_catalog(conn)?;
            let org_id = match get_meta_conn(conn, "org_id")? {
                Some(existing) => existing,
                None => {
                    let generated = format!("org_{}", uuid::Uuid::new_v4().simple());
                    set_meta_conn(conn, "org_id", &generated)?;
                    generated
                }
            };

            let org_name = match (org_name_opt, get_meta_conn(conn, "org_name")?) {
                (Some(provided), _) => {
                    set_meta_conn(conn, "org_name", provided)?;
                    provided.to_string()
                }
                (None, Some(existing)) => existing,
                (None, None) => {
                    let default_name = "Pod Organization".to_string();
                    set_meta_conn(conn, "org_name", &default_name)?;
                    default_name
                }
            };

            if get_meta_conn(conn, "policy_revision")?.is_none() {
                set_meta_conn(conn, "policy_revision", "1")?;
            }

            let owner_exists: i64 = conn.query_row(
                "SELECT COUNT(1) FROM users WHERE role = 'org_owner'",
                [],
                |row| row.get(0),
            )?;
            let already_bootstrapped = get_meta_conn(conn, "bootstrapped")?.as_deref() == Some("1");

            let plain_bootstrap = if owner_exists == 0 && !already_bootstrapped {
                let token = bootstrap_token_opt
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("pod_boot_{}", random_token_hex(24)));
                set_meta_conn(conn, "bootstrap_token_hash", &sha256_hex(token.as_bytes()))?;
                Some(token)
            } else {
                None
            };

            Ok((org_id, org_name, plain_bootstrap))
        })?;

        let max_file_bytes = media::largest_file(std::env::var("POD_ORG_MAX_FILE_MIB").ok())?;
        let media = match data_dir {
            Some(dir) => media::MediaStore::open(dir, max_file_bytes)?,
            None => media::MediaStore::temporary(max_file_bytes),
        };
        let http_client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|e| ApiError::internal(format!("http client init failed: {e}")))?;

        let state = Self {
            connectors,
            db,
            org_id,
            org_name,
            signing_key,
            host_hooks: HostHooks::from_env(),
            push: push::configured(std::env::var("POD_ORG_PUSH").ok())?,
            public_url: net::public_url(std::env::var("POD_ORG_PUBLIC_URL").ok())?,
            calls: None,
            call_audio: calls::audio_dir(data_dir),
            http_client,
            edge_work: Arc::new(tokio::sync::Notify::new()),
            room_events: Arc::new(RoomEventHub::new()),
            org_events: Arc::default(),
            passing: tokio::sync::broadcast::Sender::new(256),
            listeners: ringing::Listeners::default(),
            media: Arc::new(media),
            max_file_bytes,
            deletes_unshown: media::deletes_unshown(std::env::var("POD_ORG_UNSHOWN_FILES").ok())?,
            allow_loopback_outbound: false,
        };

        Ok((state, plain_bootstrap))
    }

    /// What the disk has free that recordings of calls are on. `None`: there are none, or it does
    /// not say.
    pub fn room_for_calls(&self) -> Option<media::Room> {
        media::Room::at(self.call_audio.as_ref()?, self.max_file_bytes).ok()
    }

    pub fn bump_policy_revision(&self) -> Result<u64, ApiError> {
        self.db.with_conn(bump_policy_revision_conn)
    }

    pub fn current_policy_revision(&self) -> Result<u64, ApiError> {
        self.db.with_conn(current_policy_revision_conn)
    }
}
