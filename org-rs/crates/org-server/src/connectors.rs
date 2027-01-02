//! Recheck the bearer inside each writer transaction, including after
//! discovery, code exchange, refresh and upstream execution.
use crate::members::Session;
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use org_core::act_cards;
use org_core::acts::{self, ByAgent, Turn};
use org_core::settings::DECIDE;
use org_core::{record_audit, ApiError, AppState, GroupPolicy, OrgPolicy, PolicyRule, Principal};
use pod_oauth::{Access, Error, Identity, Policy, Result};
use rusqlite::{Connection, OptionalExtension};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

mod opened;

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
    body: Bytes,
    has_begun: AtomicBool,
}
impl Caller {
    /// Whoever administers the connectors: an administrator on a device of theirs, or an agent of
    /// theirs on a Host that works for them.
    fn manager(&self, db: &Connection) -> std::result::Result<Option<Principal>, ApiError> {
        if let Some(who) = self.administrator(db)? {
            return Ok(Some(who));
        }
        let who = self.session.principal(db).ok();
        Ok(who.filter(|who| who.is_org_admin() && who.is_human()))
    }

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

    /// What an agent is refused because its owner has not asked for it, or has not said yes.
    fn asked_for(&self, db: &Connection) -> std::result::Result<(), ApiError> {
        match (self.task, self.manager(db)?) {
            (Some(Task::Change(_)), Some(who)) if !self.has_a_yes(db, &who)? => {
                acts::only_if_asked(db, &who, &DECIDE)
            }
            _ => Ok(()),
        }
    }

    /// Whether the owner of an agent has said yes to this. What it opens for everybody's agents takes
    /// that, from a Host in an app of theirs.
    fn has_a_yes(&self, db: &Connection, who: &Principal) -> std::result::Result<bool, ApiError> {
        let Some(by) = &who.by else {
            return Ok(true);
        };
        let is_policy = matches!(self.task, Some(Task::Change("connector.policy")));
        let policy_of = is_policy.then_some(self.id.as_str());
        let opened = opened::opened(db, policy_of, &self.body, by.host_id.is_some())?;
        let Some((question, about)) = opened else {
            return Ok(by.turn == Turn::Owner);
        };
        act_cards::only_with_a_yes(db, who, question, about)?;
        Ok(true)
    }

    /// The line in the log, which goes away again with a change that fails.
    fn log(&self, db: &Connection, who: &Principal, action: &str) -> Result<()> {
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
        let manager = self.manager(db).map_err(|_| Error::Forbidden)?;
        let (origin, mut agent) = match (&user.host_id, &user.device_id) {
            (Some(host), _) if manager.is_some() => (format!("host:{host}"), None),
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
        if let (Some(who), Some(Task::Change(action))) = (&manager, self.task) {
            let by_itself = |by: &&ByAgent| by.turn != Turn::Owner;
            let mut by = who.by.as_ref().filter(by_itself);
            // A request asks more than once who it is from. The first time is where the change is made.
            if !self.has_begun.swap(true, Relaxed) {
                let has_a_yes = self.has_a_yes(db, who).map_err(|_| Error::Forbidden)?;
                by = by.filter(|_| !has_a_yes);
                self.log(db, who, action)?;
            }
            // The broker looks at that once more. Whoever has a name here did it by itself.
            agent = by.map(|by| by.name.clone());
        }
        Ok(Identity {
            origin,
            user: user.user_id,
            manage: manager.is_some(),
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
        body: body.clone(),
        has_begun: AtomicBool::new(false),
    };
    // What its owner does not leave to it, an agent hears in the words that it knows.
    if let Err(refusal) = state.db.with_conn(|conn| caller.administrator(conn)) {
        return refusal.into_response();
    }
    let answer = state
        .connectors
        .respond(&caller, method.as_str(), path, &body);
    let answer = answer.await;
    if answer.status() == StatusCode::FORBIDDEN {
        // It only looks for the reason. Nothing that it finds is used up by that.
        let why = state.db.with_conn(|conn| {
            let looking = conn.unchecked_transaction()?;
            caller.asked_for(&looking)
        });
        if let Err(refusal) = why {
            return refusal.into_response();
        }
    }
    answer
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
