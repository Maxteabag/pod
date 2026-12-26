use super::scope_applies_to_principal;
use crate::members::Session;
use axum::extract::{Query, State};
use axum::Json;
use org_core::{
    governance_policy_rank, is_policy_locked, ApiError, AppState, Principal, SkillSummary,
};
use rusqlite::{params, Connection};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct ListSkillsQuery {
    scope: Option<String>,
}

pub(super) async fn list_skills(
    State(state): State<AppState>,
    session: Session,
    Query(query): Query<ListSkillsQuery>,
) -> Result<Json<Value>, ApiError> {
    state.db.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let p = session.principal(&tx)?;
        if p.is_external_guest() {
            return Err(ApiError::forbidden(
                "forbidden",
                "external guests cannot list organization skills",
            ));
        }
        let scope = query
            .scope
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(filter) = scope {
            if filter != "personal" && !super::skills::valid_scope(filter) {
                return Err(ApiError::bad_request(
                    "invalid_scope",
                    "invalid skill scope",
                ));
            }
            if filter != "personal" && !p.can_read_scope(filter) {
                return Err(ApiError::forbidden(
                    "forbidden_scope",
                    "insufficient permissions for this scope",
                ));
            }
        }
        Ok(Json(json!({"skills":visible(&tx, &p, scope, false)?})))
    })
}

// The effective catalog and the signed bundle must agree. Admin discovery
// on the management endpoint never implies consent to install on a Host.
fn visible(
    conn: &Connection,
    p: &Principal,
    filter: Option<&str>,
    effective: bool,
) -> Result<Vec<SkillSummary>, ApiError> {
    let order = if effective {
        "s.scope,s.name,s.version DESC,s.created_at DESC,s.id"
    } else {
        "s.scope,s.name,s.version"
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT s.id,s.name,s.version,s.scope,s.description,s.policy,s.enabled,s.tags_json,
                s.content,s.sha256,q.id IS NOT NULL,sub.user_id IS NOT NULL
         FROM skills s
         LEFT JOIN skill_proposals q ON q.skill_id=s.id
         LEFT JOIN skill_subscriptions sub ON sub.scope=s.scope AND sub.user_id=?1
         WHERE (NOT ?2 OR s.enabled<>0)
           AND (s.scope NOT LIKE 'personal:%' OR s.scope='personal:'||?1)
         ORDER BY {order}"
    ))?;
    let mut rows = stmt.query(params![p.user_id, effective])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut scope: String = row.get(3)?;
        let promoted: bool = row.get(10)?;
        let subscribed: bool = row.get(11)?;
        if scope.starts_with("personal:") {
            if p.is_runner || !promoted {
                continue;
            }
            scope = "personal".into();
        } else {
            let managing = !effective && (!promoted || p.is_human()) && p.can_manage_scope(&scope);
            if !managing && (!scope_applies_to_principal(p, &scope) || (promoted && !subscribed)) {
                continue;
            }
        }
        if filter.is_some_and(|f| f != scope) {
            continue;
        }
        let policy: String = row.get(5)?;
        let tags: String = row.get(7)?;
        out.push(SkillSummary {
            id: row.get(0)?,
            name: row.get(1)?,
            version: row.get(2)?,
            scope,
            description: row.get(4)?,
            locked: is_policy_locked(&policy),
            policy,
            enabled: row.get(6)?,
            tags: serde_json::from_str(&tags).unwrap_or_default(),
            content: row.get(8)?,
            sha256: row.get(9)?,
        });
    }
    Ok(out)
}

/// The numbers of a version, and whether it is a release: text puts 1.9.0 above 1.10.0.
fn version_order(version: &str) -> (Vec<u64>, bool) {
    let version = version.trim().trim_start_matches(['v', 'V']);
    let numbers = version.split(['-', '+']).next().unwrap_or(version);
    let release = !version[numbers.len()..].starts_with('-');
    let numbers = numbers.split('.').map(|n| n.parse().unwrap_or(0));
    (numbers.collect(), release)
}

/// The strictest policy decides, then the newest version. Of equals the first is kept, as listed.
fn pick_strictest_skill(candidates: Vec<SkillSummary>) -> Option<SkillSummary> {
    candidates
        .into_iter()
        .rev()
        .max_by_key(|s| (governance_policy_rank(&s.policy), version_order(&s.version)))
}

pub(super) fn resolve_effective_skills_conn(
    conn: &Connection,
    principal: &Principal,
) -> Result<Vec<SkillSummary>, ApiError> {
    let mut grouped: BTreeMap<String, (Vec<SkillSummary>, Vec<SkillSummary>)> = BTreeMap::new();
    for skill in visible(conn, principal, None, true)? {
        let key = skill.name.to_ascii_lowercase();
        let entry = grouped.entry(key).or_default();
        if skill.scope == "org" {
            entry.0.push(skill);
        } else {
            entry.1.push(skill);
        }
    }

    let mut resolved = Vec::with_capacity(grouped.len());
    for (_key, (org_list, group_list)) in grouped {
        let best_org = pick_strictest_skill(org_list);
        let best_group = pick_strictest_skill(group_list);
        let chosen = match (best_org, best_group) {
            (Some(mut org_s), Some(mut grp_s)) => {
                if org_s.policy == "denied" || org_s.policy == "required" {
                    org_s.locked = true;
                    org_s
                } else if grp_s.policy == "denied" || grp_s.policy == "required" {
                    grp_s.locked = true;
                    grp_s
                } else {
                    org_s.locked = false;
                    org_s
                }
            }
            (Some(mut org_s), None) => {
                org_s.locked = is_policy_locked(&org_s.policy);
                org_s
            }
            (None, Some(mut grp_s)) => {
                grp_s.locked = is_policy_locked(&grp_s.policy);
                grp_s
            }
            (None, None) => continue,
        };
        resolved.push(chosen);
    }

    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(id: &str, version: &str, policy: &str) -> SkillSummary {
        SkillSummary {
            id: id.into(),
            name: "release".into(),
            version: version.into(),
            scope: "org".into(),
            description: String::new(),
            policy: policy.into(),
            locked: false,
            enabled: true,
            tags: Vec::new(),
            content: String::new(),
            sha256: String::new(),
        }
    }

    fn picked(skills: &[(&str, &str, &str)]) -> String {
        let skills = skills.iter().map(|(id, v, p)| skill(id, v, p)).collect();
        pick_strictest_skill(skills).unwrap().id
    }

    #[test]
    fn the_newest_version_of_the_strictest_policy_is_shipped() {
        let approved = "approved";
        assert_eq!(
            picked(&[("new", "2.0.0", approved), ("old", "1.0.0", approved)]),
            "new"
        );
        // As the catalogue lists them, by text.
        assert_eq!(
            picked(&[("nine", "1.9.0", approved), ("ten", "1.10.0", approved)]),
            "ten"
        );
        assert_eq!(
            picked(&[
                ("draft", "1.0.0-rc.1", approved),
                ("out", "1.0.0", approved)
            ]),
            "out"
        );
        assert_eq!(
            picked(&[("first", "same", approved), ("second", "same", approved)]),
            "first"
        );
        assert_eq!(
            picked(&[("new", "2.0.0", approved), ("must", "1.0.0", "required")]),
            "must"
        );
    }
}
