//! What the policies of the organization and its groups come to for one caller: the catalog and
//! the signed bundle.
use super::skill_catalog::resolve_effective_skills_conn;
use crate::members::Session;
use crate::routing::resolve_effective_routing_conn;
use axum::extract::State;
use axum::http::header::{ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use org_core::{
    canonical_json_bytes, current_policy_revision_conn, get_meta_conn, governance_policy_rank,
    is_policy_locked, max_classification, now_ms, sha256_hex, ApiError, AppState, GroupPolicy,
    GroupPolicyRule, McpServerPublic, OrgPolicy, Principal, RoutingPolicy, SkillSummary,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/effective-catalog", get(get_effective_catalog))
        .route("/v1/bundle", get(get_bundle))
        .route("/v1/policy/bundle", get(get_bundle))
}

pub(crate) fn scope_applies_to_principal(principal: &Principal, scope: &str) -> bool {
    if principal.is_external_guest() {
        return false;
    }
    if scope == "org" {
        return true;
    }
    scope
        .strip_prefix("group:")
        .is_some_and(|slug| !slug.is_empty() && principal.is_member_of(slug))
}

fn pick_strictest_mcp(candidates: Vec<McpServerPublic>) -> Option<McpServerPublic> {
    candidates
        .into_iter()
        .max_by_key(|s| governance_policy_rank(&s.policy))
}

fn resolve_effective_mcp_servers_conn(
    conn: &Connection,
    principal: &Principal,
) -> Result<Vec<McpServerPublic>, ApiError> {
    // Strictly excluding upstream_headers_json!
    let mut stmt = conn.prepare(
        "SELECT id, name, description, transport, url, command, args_json, scope, policy,
                auth_mode, enabled, allowed_tools_json, requires_approval_tools_json
         FROM mcp_servers
         WHERE enabled != 0
         ORDER BY scope ASC, name ASC, created_at ASC, id ASC",
    )?;
    let mut rows = stmt.query([])?;
    let mut grouped: BTreeMap<String, (Vec<McpServerPublic>, Vec<McpServerPublic>)> =
        BTreeMap::new();

    while let Some(row) = rows.next()? {
        let scope: String = row.get(7)?;
        if !scope_applies_to_principal(principal, &scope) {
            continue;
        }
        let args_json: String = row.get(6)?;
        let policy: String = row.get(8)?;
        let allowed_tools_json: String = row.get(11)?;
        let req_app_json: String = row.get(12)?;
        let server = McpServerPublic {
            id: row.get(0)?,
            name: row.get(1)?,
            description: row.get(2)?,
            transport: row.get(3)?,
            url: row.get(4)?,
            command: row.get(5)?,
            args: serde_json::from_str(&args_json).unwrap_or_default(),
            scope: scope.clone(),
            policy: policy.clone(),
            locked: is_policy_locked(&policy),
            auth_mode: row.get(9)?,
            enabled: true,
            allowed_tools: serde_json::from_str(&allowed_tools_json).unwrap_or_default(),
            requires_approval_tools: serde_json::from_str(&req_app_json).unwrap_or_default(),
        };
        let key = server.name.to_ascii_lowercase();
        let entry = grouped.entry(key).or_default();
        if scope == "org" {
            entry.0.push(server);
        } else {
            entry.1.push(server);
        }
    }

    let mut resolved = Vec::with_capacity(grouped.len());
    for (_key, (org_list, group_list)) in grouped {
        let best_org = pick_strictest_mcp(org_list);
        let best_group = pick_strictest_mcp(group_list);
        let chosen = match (best_org, best_group) {
            (Some(mut org_m), Some(mut grp_m)) => {
                if org_m.policy == "denied" || org_m.policy == "required" {
                    org_m.locked = true;
                    org_m
                } else if grp_m.policy == "denied" || grp_m.policy == "required" {
                    grp_m.locked = true;
                    grp_m
                } else {
                    org_m.locked = false;
                    org_m
                }
            }
            (Some(mut org_m), None) => {
                org_m.locked = is_policy_locked(&org_m.policy);
                org_m
            }
            (None, Some(mut grp_m)) => {
                grp_m.locked = is_policy_locked(&grp_m.policy);
                grp_m
            }
            (None, None) => continue,
        };
        resolved.push(chosen);
    }

    Ok(resolved)
}

async fn get_effective_catalog(
    State(state): State<AppState>,
    session: Session,
) -> Result<Json<Value>, ApiError> {
    let (principal, revision, routing, skills, mcp_servers) = state.db.with_conn(|db| {
        let tx = db.unchecked_transaction()?;
        let conn = &tx;
        let principal = session.principal(conn)?;
        if principal.is_external_guest() {
            return Err(ApiError::forbidden(
                "forbidden",
                "external guests cannot fetch the effective organization catalog",
            ));
        }
        let revision = current_policy_revision_conn(conn)?;
        let routing = resolve_effective_routing_conn(conn, &principal)?;
        let skills = resolve_effective_skills_conn(conn, &principal)?;
        let mcp_servers = resolve_effective_mcp_servers_conn(conn, &principal)?;
        Ok((principal, revision, routing, skills, mcp_servers))
    })?;

    Ok(Json(json!({
        "org_id": state.org_id,
        "org_name": state.org_name,
        "user_id": principal.user_id,
        "groups": principal.groups,
        "revision": revision,
        "managed_mode": routing.managed_mode,
        "routing": routing,
        "skills": skills,
        "mcp_servers": mcp_servers,
    })))
}

fn normalize_etag(s: &str) -> &str {
    let s = s.trim();
    let s = s.strip_prefix("W/").unwrap_or(s);
    s.trim_matches('"')
}

pub(crate) fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let target = normalize_etag(etag);
    if_none_match
        .split(',')
        .any(|part| part.trim() == "*" || normalize_etag(part) == target)
}

struct BundleData {
    modules: std::collections::BTreeMap<String, org_core::models::ModulePolicy>,
    revision: u64,
    effective_classification: String,
    require_local_stt: bool,
    contact_details: &'static str,
    personal_agent_read: &'static str,
    org_rules: Vec<org_core::PolicyRule>,
    group_rules: Vec<GroupPolicyRule>,
    denied_tools: Vec<String>,
    denied_domains: Vec<String>,
    routing: RoutingPolicy,
    skills: Vec<SkillSummary>,
    mcp_servers: Vec<McpServerPublic>,
}

async fn get_bundle(
    State(state): State<AppState>,
    session: Session,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (
        principal,
        BundleData {
            modules,
            revision,
            effective_classification,
            require_local_stt,
            contact_details,
            personal_agent_read,
            org_rules,
            group_rules,
            denied_tools,
            denied_domains,
            routing,
            skills,
            mcp_servers,
        },
    ) = state.db.with_conn(|db| {
        let tx = db.unchecked_transaction()?;
        let conn = &tx;
        let principal = session.managed_principal(conn)?;
        if principal.is_external_guest() {
            return Err(ApiError::forbidden(
                "forbidden",
                "external guests cannot fetch organization policy bundles",
            ));
        }
        let revision = current_policy_revision_conn(conn)?;
        let org_policy: OrgPolicy = get_meta_conn(conn, "org_policy")?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let contact_details = org_policy.contact_details();
        let personal_agent_read = org_policy.personal_agent_read();
        let modules = resolve_modules(conn, &principal, &state.org_name)?;
        let mut effective_class = org_policy.data_classification.clone();
        let mut require_local_stt = org_policy.require_local_stt;
        let mut group_rules: Vec<GroupPolicyRule> = Vec::new();
        let mut denied_tools: BTreeSet<String> = org_policy.denied_tools.into_iter().collect();
        let mut denied_domains: BTreeSet<String> = org_policy.denied_domains.into_iter().collect();

        for slug in &principal.groups {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT data_classification, policy_json FROM groups WHERE slug = ?1",
                    params![slug],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((g_class, policy_json)) = row {
                effective_class = max_classification(&effective_class, &g_class);
                let g_policy: GroupPolicy = serde_json::from_str(&policy_json).unwrap_or_default();
                if let Some(ref pc) = g_policy.data_classification {
                    effective_class = max_classification(&effective_class, pc);
                }
                if g_policy.require_local_stt == Some(true) {
                    require_local_stt = true;
                }
                for rule in g_policy.rules {
                    group_rules.push(GroupPolicyRule {
                        group_slug: slug.clone(),
                        id: rule.id,
                        text: rule.text,
                        enforcement: rule.enforcement,
                    });
                }
                denied_tools.extend(g_policy.denied_tools);
                denied_domains.extend(g_policy.denied_domains);
            }
        }

        if effective_class == "confidential_local" {
            require_local_stt = true;
        }

        let routing = resolve_effective_routing_conn(conn, &principal)?;
        let skills = resolve_effective_skills_conn(conn, &principal)?;
        let mcp_servers = resolve_effective_mcp_servers_conn(conn, &principal)?;

        Ok((
            principal,
            BundleData {
                modules,
                revision,
                effective_classification: effective_class,
                require_local_stt,
                contact_details,
                personal_agent_read,
                org_rules: org_policy.rules,
                group_rules,
                denied_tools: denied_tools.into_iter().collect(),
                denied_domains: denied_domains.into_iter().collect(),
                routing,
                skills,
                mcp_servers,
            },
        ))
    })?;

    // Compute deterministic ETag over the stable bundle content (excluding issued_at).
    let mut stable_for_etag = json!({
        "org_id": state.org_id,
        "revision": revision,
        "user_id": principal.user_id,
        "groups": principal.groups,
        "effective_classification": effective_classification,
        "require_local_stt": require_local_stt,
        "contact_details": contact_details,
        "personal_agent_read": personal_agent_read,
        "managed_mode": routing.managed_mode,
        "routing": routing,
        "org_rules": org_rules,
        "group_rules": group_rules,
        "denied_tools": denied_tools,
        "denied_domains": denied_domains,
        "skills": skills,
        "mcp_servers": mcp_servers,
    });
    if !modules.is_empty() {
        stable_for_etag["modules"] = json!(modules);
    }
    let etag_hash = sha256_hex(&canonical_json_bytes(&stable_for_etag));
    let etag_value = format!("\"{}\"", &etag_hash[..24]);

    if let Some(inm) = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if etag_matches(inm, &etag_value) {
            let mut resp = StatusCode::NOT_MODIFIED.into_response();
            if let Ok(hv) = HeaderValue::from_str(&etag_value) {
                resp.headers_mut().insert(ETAG, hv);
            }
            return Ok(resp);
        }
    }

    let mut payload = stable_for_etag;
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("issued_at".to_string(), json!(now_ms()));
    }
    let canonical = canonical_json_bytes(&payload);
    let signature = state.signing_key.sign_b64(&canonical);
    if let Some(obj) = payload.as_object_mut() {
        obj.insert("signature".to_string(), json!(signature));
    }

    let mut resp = (StatusCode::OK, Json(payload)).into_response();
    if let Ok(hv) = HeaderValue::from_str(&etag_value) {
        resp.headers_mut().insert(ETAG, hv);
    }
    Ok(resp)
}

fn merge_module_policy(
    existing: &mut org_core::models::ModulePolicy,
    mut incoming: org_core::models::ModulePolicy,
) {
    use org_core::models::Management;
    let rank = |management| match management {
        Management::UserManaged => 0,
        Management::OrgDefault => 1,
        Management::OrgRequired => 2,
        Management::OrgBlocked => 3,
    };
    let allowed = match (existing.allowed_tiers.take(), incoming.allowed_tiers.take()) {
        (Some(a), Some(b)) => Some(a.intersection(&b).copied().collect()),
        (a, b) => a.or(b),
    };
    if rank(incoming.management) > rank(existing.management) {
        std::mem::swap(existing, &mut incoming);
    }
    existing.allowed_tiers = allowed;
    existing.locked_fields.extend(incoming.locked_fields);
    for (id, config) in incoming.janitor_defaults {
        existing.janitor_defaults.entry(id).or_insert(config);
    }
}

pub(crate) fn resolve_modules(
    conn: &rusqlite::Connection,
    principal: &Principal,
    org: &str,
) -> Result<std::collections::BTreeMap<String, org_core::models::ModulePolicy>, ApiError> {
    let policy: OrgPolicy = get_meta_conn(conn, "org_policy")?
        .map(|raw| serde_json::from_str(&raw))
        .transpose()?
        .unwrap_or_default();
    let mut modules = policy.modules.unwrap_or_default();
    for value in modules.values_mut() {
        value.org_name = Some(org.to_owned());
        value.group_name = None;
    }
    for slug in &principal.groups {
        let group: Option<(String, String)> = conn
            .query_row(
                "SELECT name, policy_json FROM groups WHERE slug = ?1",
                [slug],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((name, raw)) = group {
            let group: GroupPolicy = serde_json::from_str(&raw)?;
            for (id, mut value) in group.modules.unwrap_or_default() {
                value.org_name = Some(org.to_owned());
                value.group_name = Some(name.clone());
                if let Some(existing) = modules.get_mut(&id) {
                    merge_module_policy(existing, value);
                } else {
                    modules.insert(id, value);
                }
            }
        }
    }
    Ok(modules)
}
