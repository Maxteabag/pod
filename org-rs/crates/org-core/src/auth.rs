use crate::acts::{self, ByAgent, ThisRequest};
use crate::artifacts;
use crate::crypto::{now_ms, random_token_hex, sha256_hex};
use crate::devices::DeviceKind;
use crate::error::ApiError;
use crate::models::Role;
use crate::renewal;
use crate::{AppState, Db};
use axum::extract::FromRequestParts;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use rusqlite::{params, Connection, OptionalExtension};

pub const ACCESS_TOKEN_TTL_MS: i64 = 3_600_000; // 1 hour
pub const REFRESH_TOKEN_TTL_MS: i64 = 30 * 24 * 3_600_000; // 30 days
pub const HOST_TOKEN_TTL_MS: i64 = 365 * 24 * 3_600_000; // 1 year
pub const RUNNER_ENROLLMENT_TTL_MS: i64 = 24 * 3_600_000; // 1 day

/// Stands for the device behind a Host credential issued before that was recorded. Such a
/// credential ends with any device of its member, for it may have come from that one.
pub const UNKNOWN_DEVICE: &str = "unknown";

#[derive(Debug, Clone)]
pub struct Principal {
    pub user_id: String,
    pub email: String,
    pub display_name: String,
    pub role: Role,
    pub device_id: Option<String>,
    /// What holds the device. A Host token is not a device.
    pub device_kind: DeviceKind,
    /// From when on the device reads direct messages. `None`: not at all.
    pub private_from_ms: Option<i64>,
    pub host_id: Option<String>,
    pub is_runner: bool,
    pub groups: Vec<String>,
    pub admin_groups: Vec<String>,
    /// The one agent of a Host that something is read for. `None`: whichever it has.
    pub agent: Option<String>,
    /// The agent that does this in their place. `None`: they do it themselves, or nobody says.
    pub by: Option<ByAgent>,
}

impl Principal {
    /// Who they are when something is looked for on their behalf. That an administrator may look
    /// into it does not make it meant for them, so what a member would not see is left out. An
    /// `agent` sees of the direct messages only those that it sits in itself.
    pub fn for_themselves(mut self, agent: Option<&str>) -> Self {
        if self.is_org_admin() {
            self.role = Role::Member;
            self.admin_groups.clear();
        }
        self.agent = agent.map(str::to_string);
        self
    }

    /// Who waits for it where each person has one thing done at a time: a member for their own, and
    /// the agents on one Host for theirs.
    pub fn whose(&self) -> String {
        let host = self.host_id.as_deref().unwrap_or_default();
        format!("{} {host}", self.user_id)
    }

    pub fn is_human(&self) -> bool {
        !self.is_runner && self.host_id.is_none() && self.device_id.is_some()
    }

    /// Somebody themselves, and none of their agents. A Host may also be signed in as a device.
    pub fn is_person(&self) -> bool {
        self.is_human() && self.device_kind != DeviceKind::Host
    }

    pub fn is_org_owner(&self) -> bool {
        self.role == Role::OrgOwner
    }

    pub fn is_org_admin(&self) -> bool {
        matches!(self.role, Role::OrgOwner | Role::OrgAdmin)
    }

    pub fn is_external_guest(&self) -> bool {
        self.role == Role::ExternalGuest
    }

    pub fn is_member_of(&self, group_slug: &str) -> bool {
        self.groups.iter().any(|g| g == group_slug)
    }

    pub fn is_admin_of_group(&self, group_slug: &str) -> bool {
        if self.is_external_guest() {
            return false;
        }
        self.is_org_admin() || self.admin_groups.iter().any(|g| g == group_slug)
    }

    pub fn can_manage_scope(&self, scope: &str) -> bool {
        if self.is_external_guest() {
            return false;
        }
        if scope == "org" {
            return self.is_org_admin();
        }
        if let Some(slug) = scope.strip_prefix("group:") {
            return !slug.is_empty() && self.is_admin_of_group(slug);
        }
        false
    }

    pub fn can_read_scope(&self, scope: &str) -> bool {
        artifacts::reads_scope(&self.role, &self.groups, scope)
    }

    pub fn trust_tier(&self) -> &'static str {
        if self.is_external_guest() {
            "external_peer"
        } else {
            "internal"
        }
    }
}

pub fn extract_bearer_token(parts: &Parts) -> Result<String, ApiError> {
    bearer_from_headers(&parts.headers)
}

pub fn bearer_from_headers(headers: &axum::http::HeaderMap) -> Result<String, ApiError> {
    let header = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ApiError::unauthorized("missing_authorization", "missing Authorization header")
        })?;
    let token = header
        .strip_prefix("Bearer ")
        .or_else(|| header.strip_prefix("bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ApiError::unauthorized("invalid_authorization", "expected Bearer token"))?;
    Ok(token.to_string())
}

pub fn load_user_groups(
    conn: &Connection,
    user_id: &str,
) -> Result<(Vec<String>, Vec<String>), ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT g.slug, gm.is_group_admin
         FROM group_members gm
         JOIN groups g ON g.id = gm.group_id
         WHERE gm.user_id = ?1
         ORDER BY g.slug ASC",
    )?;
    let mut rows = stmt.query(params![user_id])?;
    let mut groups = Vec::new();
    let mut admin_groups = Vec::new();
    while let Some(row) = rows.next()? {
        let slug: String = row.get(0)?;
        let is_admin: i64 = row.get(1)?;
        groups.push(slug.clone());
        if is_admin != 0 {
            admin_groups.push(slug);
        }
    }
    Ok((groups, admin_groups))
}

struct TokenRow {
    kind: String,
    user_id: Option<String>,
    device_id: Option<String>,
    host_id: Option<String>,
    revoked: i64,
    ended_by: Option<String>,
    expires_at: i64,
    /// Nobody has used it yet, and the refresh token before it may be shown again.
    new: bool,
}

// Enrolled Hosts can also exist independently of the managed directory.
// For a managed Host, check the current assignment as well as token revocation.
fn managed_scope(conn: &Connection, host: &str, user: &str, hash: &str) -> Result<bool, ApiError> {
    let (managed, eligible): (bool, bool) = conn
        .prepare_cached(
            "SELECT m.id IS NOT NULL OR j.host_id IS NOT NULL,
                m.disabled=0 AND (m.user_id IS NULL OR m.user_id=?2)
                AND (m.group_slug IS NULL OR EXISTS(
                    SELECT 1 FROM group_members gm JOIN groups g ON g.id=gm.group_id
                    WHERE gm.user_id=?2 AND g.slug=m.group_slug))
                AND (j.host_id IS NULL OR (j.phase='ready' AND j.org_hash=?3
                     AND j.user_id=?2 AND j.org_id=m.org_id AND m.user_id=?2))
         FROM (SELECT ?1 AS id) h LEFT JOIN managed_hosts m ON m.id=h.id
         LEFT JOIN host_jobs j ON j.host_id=h.id",
        )?
        .query_row(params![host, user, hash], |row| {
            Ok((row.get(0)?, row.get::<_, Option<bool>>(1)?.unwrap_or(false)))
        })?;
    if managed && !eligible {
        return Err(ApiError::unauthorized(
            "host_inactive",
            "Host is not assigned",
        ));
    }
    Ok(managed)
}

pub fn authenticate_token(conn: &Connection, raw_token: &str) -> Result<Principal, ApiError> {
    let token_hash = sha256_hex(raw_token.as_bytes());
    let now = now_ms();
    let token_row: Option<TokenRow> = conn
        .prepare_cached(
            "SELECT kind, user_id, device_id, host_id, revoked, ended_by, expires_at,
                    follows IS NOT NULL
             FROM tokens WHERE token_hash = ?1",
        )?
        .query_row(params![token_hash], |row| {
            Ok(TokenRow {
                kind: row.get(0)?,
                user_id: row.get(1)?,
                device_id: row.get(2)?,
                host_id: row.get(3)?,
                revoked: row.get(4)?,
                ended_by: row.get(5)?,
                expires_at: row.get(6)?,
                new: row.get(7)?,
            })
        })
        .optional()?;

    let Some(TokenRow {
        kind,
        user_id,
        device_id,
        host_id,
        revoked,
        ended_by,
        expires_at,
        new,
    }) = token_row
    else {
        return Err(ApiError::unauthorized("invalid_token", "invalid token"));
    };

    if revoked != 0 || expires_at <= now {
        let message = "token is revoked or expired";
        let over = ApiError::unauthorized("token_revoked_or_expired", message);
        return Err(over.with("signed_out_by", ended_by));
    }
    if new {
        renewal::arrived(conn, &token_hash)?;
    }

    match kind.as_str() {
        "access" | "host" => {
            let (mut device_kind, mut private_from_ms) = (DeviceKind::Unknown, None);
            if kind == "access" {
                if let Some(ref dev_id) = device_id {
                    let device: Option<(i64, String, Option<i64>)> = conn
                        .prepare_cached(
                            "SELECT revoked, kind, private_from_ms FROM devices WHERE id = ?1",
                        )?
                        .query_row(params![dev_id], |row| {
                            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                        })
                        .optional()?;
                    let Some((0, kind, from)) = device else {
                        return Err(ApiError::unauthorized(
                            "device_revoked",
                            "device is revoked",
                        ));
                    };
                    device_kind = DeviceKind::from_column(&kind);
                    private_from_ms = device_kind.reads_from(from);
                }
            }
            let uid = user_id.ok_or_else(|| {
                ApiError::unauthorized("invalid_token", "token missing user binding")
            })?;
            let user_row: Option<(String, String, String, i64)> = conn
                .prepare_cached(
                    "SELECT email, display_name, role, active FROM users WHERE id = ?1",
                )?
                .query_row(params![uid], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()?;
            let Some((email, display_name, role_str, active)) = user_row else {
                return Err(ApiError::unauthorized("user_not_found", "user not found"));
            };
            if active == 0 {
                return Err(ApiError::unauthorized("user_inactive", "user is inactive"));
            }
            let mut role = Role::from_str_role(&role_str)
                .ok_or_else(|| ApiError::unauthorized("invalid_role", "invalid user role"))?;
            let (groups, mut admin_groups) = load_user_groups(conn, &uid)?;
            if kind == "host" {
                let id = host_id.as_deref().ok_or_else(|| {
                    ApiError::unauthorized("invalid_token", "missing Host binding")
                })?;
                if managed_scope(conn, id, &uid, &token_hash)? {
                    if role == Role::ExternalGuest {
                        return Err(ApiError::unauthorized(
                            "host_inactive",
                            "Host is not assigned",
                        ));
                    }
                    // An owner's personal Host cannot administer the organization.
                    role = Role::Member;
                    admin_groups.clear();
                }
            }
            Ok(Principal {
                user_id: uid,
                email,
                display_name,
                role,
                device_id,
                device_kind,
                private_from_ms,
                host_id,
                is_runner: false,
                groups,
                admin_groups,
                agent: None,
                by: None,
            })
        }
        "runner" => {
            let rid = host_id.ok_or_else(|| {
                ApiError::unauthorized("invalid_token", "runner token missing runner id")
            })?;
            let runner_row: Option<(String, String)> = conn
                .query_row(
                    "SELECT name, groups_json FROM runners
                     WHERE id = ?1 AND enrolled = 1 AND revoked = 0",
                    params![rid],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            let Some((name, groups_json)) = runner_row else {
                return Err(ApiError::unauthorized(
                    "runner_not_found",
                    "runner not found or not enrolled",
                ));
            };
            let groups: Vec<String> = serde_json::from_str(&groups_json).unwrap_or_default();
            Ok(Principal {
                user_id: format!("runner:{rid}"),
                email: format!("{rid}@runner.local"),
                display_name: name,
                role: Role::Member,
                device_id: None,
                device_kind: DeviceKind::Unknown,
                private_from_ms: None,
                host_id: Some(rid),
                is_runner: true,
                groups,
                admin_groups: Vec::new(),
                agent: None,
                by: None,
            })
        }
        _ => Err(ApiError::unauthorized(
            "invalid_token_kind",
            "token cannot be used for API authentication",
        )),
    }
}

impl FromRequestParts<AppState> for Principal {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let session = Session::from_request_parts(parts, state).await?;
        state.db.with_conn(|conn| session.principal(conn))
    }
}

// Authenticate inside the transaction, after receiving the entire request.
// A principal captured before a slow body arrives can already be demoted,
// disabled or have had its device revoked when the write begins.
#[derive(Clone)]
pub struct Session {
    token: String,
    /// The agent that makes this request in the place of whoever the session is of.
    by: Option<ByAgent>,
}

impl FromRequestParts<AppState> for Session {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, _: &AppState) -> Result<Self, ApiError> {
        let token = extract_bearer_token(parts)?;
        let mut by = ByAgent::of(&parts.headers)?;
        if let (Some(by), Some(ThisRequest(this))) = (&mut by, parts.extensions.get()) {
            by.request = Some(this.clone());
        }
        Ok(Self { token, by })
    }
}

impl Session {
    /// Recheck the credential after taking the writer and before any mutation.
    pub fn write<T>(
        &self,
        db: &Db,
        write: impl FnOnce(&Connection, Principal) -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        db.write(|conn| write(conn, self.principal(conn)?))
    }

    /// Read authority and protected data from the same SQLite snapshot.
    pub fn read<T>(
        &self,
        db: &Db,
        read: impl FnOnce(&Connection, Principal) -> Result<T, ApiError>,
    ) -> Result<T, ApiError> {
        db.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let result = read(&tx, self.principal(&tx)?)?;
            tx.commit()?;
            Ok(result)
        })
    }

    pub fn fingerprint(&self) -> String {
        sha256_hex(self.token.as_bytes())
    }

    pub fn principal(&self, conn: &Connection) -> Result<Principal, ApiError> {
        let mut who = authenticate_token(conn, &self.token)?;
        who.by = self.by.clone().map(|by| ByAgent {
            host_id: who.host_id.clone(),
            ..by
        });
        Ok(who)
    }

    // These two Managed Host resources distinguish a suspended account from an
    // ordinary sign-in failure. Never turn a stale grant back into authority.
    pub fn managed_principal(&self, conn: &Connection) -> Result<Principal, ApiError> {
        match self.principal(conn) {
            Err(err) if err.status == axum::http::StatusCode::UNAUTHORIZED => {
                let suspended: bool = conn.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM tokens t JOIN users u ON u.id=t.user_id
                        WHERE t.token_hash=?1 AND t.kind IN ('access','host')
                          AND t.expires_at>?2 AND u.active=0)",
                    (self.fingerprint(), now_ms()),
                    |row| row.get(0),
                )?;
                if suspended {
                    return Err(ApiError::forbidden("user_inactive", "Account is inactive"));
                }
                Err(err)
            }
            other => other,
        }
    }

    pub fn human(&self, conn: &Connection) -> Result<Principal, ApiError> {
        Self::require_device(self.principal(conn)?)
    }

    pub fn require_device(p: Principal) -> Result<Principal, ApiError> {
        if !p.is_human() {
            return Err(not_in_person());
        }
        Ok(p)
    }

    /// The member themselves, in an app of theirs that may read their direct messages. Neither a
    /// Host nor a device that somebody else let in stands for a person.
    pub fn person(&self, conn: &Connection) -> Result<Principal, ApiError> {
        Self::require_person(self.principal(conn)?)
    }

    pub fn require_person(p: Principal) -> Result<Principal, ApiError> {
        let p = Self::require_app(p)?;
        if p.private_from_ms.is_none() {
            return Err(device_not_approved());
        }
        Ok(p)
    }

    /// An app that the member holds, whether or not they have allowed it anything yet.
    pub fn require_app(p: Principal) -> Result<Principal, ApiError> {
        match p.device_kind {
            DeviceKind::App => Ok(p),
            DeviceKind::Unknown if p.is_human() => Err(app_update_required()),
            _ => Err(ApiError::forbidden(
                "person_required",
                "only a person's own app can do this",
            )),
        }
    }

    /// The member themselves, or an agent of theirs on a Host that works for them.
    pub fn themselves(&self, conn: &Connection) -> Result<Principal, ApiError> {
        acts::themselves(conn, self.principal(conn)?)
    }

    /// The same where any device will do that is signed in as the member.
    pub fn in_person(&self, conn: &Connection) -> Result<Principal, ApiError> {
        acts::in_person(conn, self.principal(conn)?)?.ok_or_else(not_in_person)
    }

    /// Whoever runs the organization, for a change: in an app, or an agent of theirs on a Host that
    /// works for them.
    pub fn admin(&self, conn: &Connection) -> Result<Principal, ApiError> {
        self.runs(conn, Principal::is_org_admin)
    }

    /// The same for reading.
    pub fn admin_reads(&self, conn: &Connection) -> Result<Principal, ApiError> {
        self.reads(conn, Principal::is_org_admin)
    }

    /// Whoever runs this, for a change.
    pub fn runs(
        &self,
        conn: &Connection,
        this: impl FnOnce(&Principal) -> bool,
    ) -> Result<Principal, ApiError> {
        let who = self.administrator(conn, this)?;
        acts::in_person(conn, who)?.ok_or_else(not_in_person)
    }

    /// Whoever runs this, for reading.
    pub fn reads(
        &self,
        conn: &Connection,
        this: impl FnOnce(&Principal) -> bool,
    ) -> Result<Principal, ApiError> {
        let who = self.administrator(conn, this)?;
        acts::reads_in_person(conn, who)
    }

    /// An agent does not ask its owner about what they may not do themselves.
    fn administrator(
        &self,
        conn: &Connection,
        of: impl FnOnce(&Principal) -> bool,
    ) -> Result<Principal, ApiError> {
        Some(self.principal(conn)?)
            .filter(of)
            .ok_or_else(|| ApiError::forbidden("forbidden", "only an administrator can do this"))
    }
}

fn not_in_person() -> ApiError {
    ApiError::forbidden("forbidden", "a signed-in user is required")
}

/// The member is not wrong about who they are. The device has to say what it is, or somebody has to
/// speak for it, so both are told apart from having no right.
pub fn app_update_required() -> ApiError {
    ApiError::forbidden("app_update_required", "update the app to do this")
}

/// Said as a sentence: an app that has no words of its own for the code shows these.
pub fn device_not_approved() -> ApiError {
    ApiError::forbidden(
        "device_not_approved",
        "Allow this device on one that you already use, then try again.",
    )
}

/// The first tokens of a device that signs in.
pub fn issue_device_tokens(
    conn: &Connection,
    user_id: &str,
    device_id: &str,
) -> Result<(String, String), ApiError> {
    issue_tokens(conn, user_id, device_id, None)
}

/// `follows` is the refresh token that they are given for.
pub(crate) fn issue_tokens(
    conn: &Connection,
    user_id: &str,
    device_id: &str,
    follows: Option<&str>,
) -> Result<(String, String), ApiError> {
    let now = now_ms();
    let tokens = (
        format!("pod_at_{}", random_token_hex(24)),
        format!("pod_rt_{}", random_token_hex(32)),
    );
    for (token, kind, ttl) in [
        (&tokens.0, "access", ACCESS_TOKEN_TTL_MS),
        (&tokens.1, "refresh", REFRESH_TOKEN_TTL_MS),
    ] {
        conn.execute(
            "INSERT INTO tokens (token_hash, kind, user_id, device_id, expires_at, created_at, follows)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                sha256_hex(token.as_bytes()),
                kind,
                user_id,
                device_id,
                now + ttl,
                now,
                follows
            ],
        )?;
    }
    Ok(tokens)
}

pub fn create_test_user_and_token(
    state: &AppState,
    email: &str,
    display_name: &str,
    role: Role,
    groups: &[&str],
    admin_groups: &[&str],
) -> Result<(String, String), ApiError> {
    state.db.with_conn(|conn| {
        let now = now_ms();
        let user_id = format!("usr_{}", uuid::Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO users (id, email, display_name, role, active, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            params![user_id, email, display_name, role.as_str(), now],
        )?;

        for &slug in groups.iter().chain(admin_groups.iter()) {
            let group_id: String = match conn
                .query_row(
                    "SELECT id FROM groups WHERE slug = ?1",
                    params![slug],
                    |row| row.get(0),
                )
                .optional()?
            {
                Some(id) => id,
                None => {
                    let id = format!("grp_{}", uuid::Uuid::new_v4().simple());
                    conn.execute(
                        "INSERT INTO groups (id, slug, name, data_classification, policy_json, created_at)
                         VALUES (?1, ?2, ?3, 'internal', '{}', ?4)",
                        params![id, slug, slug, now],
                    )?;
                    id
                }
            };
            let is_admin = i64::from(admin_groups.contains(&slug));
            conn.execute(
                "INSERT INTO group_members (group_id, user_id, is_group_admin)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(group_id, user_id) DO UPDATE SET is_group_admin = MAX(is_group_admin, excluded.is_group_admin)",
                params![group_id, user_id, is_admin],
            )?;
        }

        let device_id = format!("dev_{}", uuid::Uuid::new_v4().simple());
        conn.execute(
            "INSERT INTO devices (id, user_id, name, revoked, created_at, kind)
             VALUES (?1, ?2, 'test-device', 0, ?3, 'app')",
            params![device_id, user_id, now],
        )?;
        let (access_token, _) = issue_device_tokens(conn, &user_id, &device_id)?;
        Ok((user_id, access_token))
    })
}
