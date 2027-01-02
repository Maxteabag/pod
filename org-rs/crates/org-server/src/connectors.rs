//! Recheck the bearer inside each writer transaction, including after
//! discovery, code exchange, refresh and upstream execution.
use crate::members::Session;
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use org_core::{record_audit, ApiError, AppState, GroupPolicy, OrgPolicy, PolicyRule, Principal};
use pod_oauth::{Access, Error, Identity, Policy, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// What an administrator does about a connector for everybody. All else is for the caller alone.
#[derive(Clone, Copy)]
enum Task {
    Read,
    /// As the log calls it.
    Change(&'static str),
}

impl Task {
    fn of(method: &Method, id: &str, action: &str) -> Option<Self> {
        Some(match (method.as_str(), id, action) {
            ("GET", _, "approvals") => Self::Read,
            ("PUT", _, "") => Self::Change("connector.update"),
            ("DELETE", _, "") => Self::Change("connector.delete"),
            ("POST", "apply", "") => Self::Change("connector.apply"),
            ("POST", _, "policy") => Self::Change("connector.policy"),
            _ => return None,
        })
    }
}

struct Caller {
    session: Session,
    headers: HeaderMap,
    task: Option<Task>,
    /// The connector that it is about.
    id: String,
    is_logged: AtomicBool,
}
impl Caller {
    /// The administrator for whom a Host of theirs does this. One that uses a connector says for
    /// which agent, and this one does not.
    fn administrator(&self, db: &Connection) -> std::result::Result<Option<Principal>, ApiError> {
        let (Some(task), Ok(who)) = (self.task, self.session.principal(db)) else {
            return Ok(None);
        };
        if who.host_id.is_none() || self.headers.contains_key("x-pod-connector-user") {
            return Ok(None);
        }
        let who = match task {
            Task::Read => self.session.admin_reads(db),
            Task::Change(_) => self.session.admin(db),
        };
        who.map(Some)
    }

    /// A request asks more than once who it is from. The first time is where the change is made, and
    /// if that fails the line in the log goes with it.
    fn log(&self, db: &Connection, who: &Principal) -> Result<()> {
        let Some(Task::Change(action)) = self.task else {
            return Ok(());
        };
        if self.is_logged.swap(true, Relaxed) {
            return Ok(());
        }
        let resource = format!("connector:{}", self.id);
        let said = who.noting(json!({}));
        let actor = Some(who.user_id.as_str());
        record_audit(db, actor, action, &resource, "success", &said).map_err(|_| Error::Store)?;
        Ok(())
    }

    fn principal(&self, db: &Connection) -> Result<Principal> {
        let user = self
            .session
            .principal(db)
            .map_err(|_| Error::Unauthorized)?;
        if user.is_external_guest() || user.is_runner {
            return Err(Error::Forbidden);
        }
        Ok(user)
    }

    fn field(&self, key: &str) -> Result<&str> {
        self.headers
            .get(key)
            .and_then(|h| h.to_str().ok())
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 256
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            })
            .ok_or(Error::Forbidden)
    }
}
impl Access for Caller {
    fn identify(&self, db: &Connection) -> Result<Identity> {
        let user = self.principal(db)?;
        if let Some(who) = self.administrator(db).map_err(|_| Error::Forbidden)? {
            self.log(db, &who)?;
            return Ok(Identity {
                origin: format!("host:{}", user.host_id.unwrap_or_default()),
                user: who.user_id,
                manage: true,
                agent: None,
                org: true,
            });
        }
        let manage = user.is_org_admin() && user.device_id.is_some() && user.host_id.is_none();
        if manage {
            self.log(db, &user)?;
        }
        let (origin, agent) = match (&user.host_id, &user.device_id) {
            (Some(host), _) => {
                // A group or default Host has a shared bearer. It cannot
                // represent one particular member's consent.
                if self.field("x-pod-connector-user")? != user.user_id
                    || db.query_row(
                        "SELECT EXISTS(SELECT 1 FROM managed_hosts m WHERE m.id=?1 AND
                    (m.user_id IS NOT ?2 OR m.group_slug IS NOT NULL OR m.disabled!=0
                     OR EXISTS(SELECT 1 FROM managed_hosts other WHERE other.id!=m.id
                     AND other.host_url=m.host_url AND other.disabled=0)))",
                        (host, &user.user_id),
                        |row| row.get::<_, bool>(0),
                    )?
                {
                    return Err(Error::Forbidden);
                }
                let agent = self.field("x-pod-connector-agent")?;
                let session = self.field("x-pod-connector-session")?;
                (format!("host:{host}:{agent}"), Some(session.to_string()))
            }
            (None, Some(device)) => {
                if self.headers.contains_key("x-pod-connector-agent")
                    || self.headers.contains_key("x-pod-connector-user")
                    || self.headers.contains_key("x-pod-connector-session")
                {
                    return Err(Error::Forbidden);
                }
                (format!("device:{device}"), None)
            }
            _ => return Err(Error::Forbidden),
        };
        Ok(Identity {
            origin,
            user: user.user_id,
            manage,
            agent,
            org: true,
        })
    }

    fn policy(&self, db: &Connection, id: &str, url: &str) -> Result<Policy> {
        let user = self.principal(db)?;
        let org: OrgPolicy = org_core::get_meta_conn(db, "org_policy")
            .map_err(|_| Error::Store)?
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default();
        let mut out = Policy {
            revision: org_core::current_policy_revision_conn(db).map_err(|_| Error::Store)?,
            denied: org.denied_tools,
            denied_domains: org.denied_domains,
            ..Policy::default()
        };
        add_rules(&mut out, org.rules);
        for slug in &user.groups {
            let row: String =
                db.query_row("SELECT policy_json FROM groups WHERE slug=?", [slug], |r| {
                    r.get(0)
                })?;
            let group: GroupPolicy = serde_json::from_str(&row)?;
            out.denied.extend(group.denied_tools);
            out.denied_domains.extend(group.denied_domains);
            add_rules(&mut out, group.rules);
        }
        // Apply every matching registry restriction, even under a different
        // catalog id. An explicit denial wins over approvals or a local read.
        let resource = reqwest::Url::parse(url).map_err(|_| Error::Invalid)?;
        let mut stmt=db.prepare(
            "SELECT id,url,scope,policy,enabled,allowed_tools_json,requires_approval_tools_json,name
             FROM mcp_servers ORDER BY id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            // Match the signed policy bundle. An administrator may view a
            // group without belonging to it or inheriting its restrictions.
            let scope: String = row.get(2)?;
            if !crate::policy::scope_applies_to_principal(&user, &scope) {
                continue;
            }
            let server: String = row.get(0)?;
            let target: Option<String> = row.get(1)?;
            let same = target
                .as_deref()
                .and_then(|s| reqwest::Url::parse(s).ok())
                .as_ref()
                == Some(&resource);
            if !same && !server.eq_ignore_ascii_case(id) {
                continue;
            }
            let policy: String = row.get(3)?;
            let enabled: bool = row.get(4)?;
            if !same || !enabled || !matches!(policy.as_str(), "required" | "approved") {
                return Err(Error::Forbidden);
            }
            let denied: Option<i64> = db
                .query_row(
                    "SELECT 1 FROM mcp_servers WHERE scope='org' AND policy='denied'
                 AND enabled!=0 AND lower(name)=lower(?) LIMIT 1",
                    [row.get::<_, String>(7)?],
                    |r| r.get(0),
                )
                .optional()?;
            if denied.is_some() {
                return Err(Error::Forbidden);
            }
            out.allow_lists
                .push(serde_json::from_str(&row.get::<_, String>(5)?)?);
            out.guarded.extend(serde_json::from_str::<Vec<String>>(
                &row.get::<_, String>(6)?,
            )?);
        }
        Ok(out)
    }
}

fn add_rules(out: &mut Policy, rules: Vec<PolicyRule>) {
    for rule in rules {
        if rule.enforcement.eq_ignore_ascii_case("deny") {
            out.denied.push(rule.id)
        } else if rule.enforcement.eq_ignore_ascii_case("approval_required") {
            out.guarded.push(rule.id)
        }
    }
}
async fn dispatch(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let path = uri
        .path()
        .strip_prefix("/v1/connectors")
        .unwrap_or("")
        .trim_start_matches('/');
    let (id, action) = path.split_once('/').unwrap_or((path, ""));
    let caller = Caller {
        session,
        headers,
        task: Task::of(&method, id, action),
        id: id.to_string(),
        is_logged: AtomicBool::new(false),
    };
    // What its owner does not leave to it, an agent hears in the words that it knows.
    if let Err(refusal) = state.db.with_conn(|conn| caller.administrator(conn)) {
        return refusal.into_response();
    }
    state
        .connectors
        .respond(&caller, method.as_str(), path, &body)
        .await
}
pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/connectors", get(dispatch))
        .route(
            "/v1/connectors/{id}",
            get(dispatch).put(dispatch).delete(dispatch).post(dispatch),
        )
        .route("/v1/connectors/{id}/{action}", get(dispatch).post(dispatch))
}
