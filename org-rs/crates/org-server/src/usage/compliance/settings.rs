//! Read from the same database snapshot as the caller's authorization and profile.
//! Report the property under review, never credentials, endpoints, tool names or content.
use super::{
    evaluate::{clauses, Finding, Reference},
    fix::Fix,
    profile::Profile,
};
use crate::routing::{load_group_routing_conn, load_org_routing_conn};
use org_core::{
    get_meta_conn, max_classification, merge_routing_policies, sha256_hex, ApiError, GroupPolicy,
    OrgPolicy, RoutingPolicy,
};
use rusqlite::Connection;
use serde_json::json;

pub(super) fn inspect(
    conn: &Connection,
    p: &Profile,
    now: i64,
    out: &mut Vec<Finding>,
) -> Result<(), ApiError> {
    let access = clauses(
        p,
        &[
            ("gdpr", "GDPR Art. 32"),
            ("iso_27001", "ISO 27001 A.5.18"),
            ("soc2", "SOC 2 CC6.2/CC6.3"),
        ],
    );
    if !access.is_empty() {
        identities(conn, now, &access, out)?;
    }
    let routing = clauses(
        p,
        &[
            ("gdpr", "GDPR Art. 5/28/44"),
            ("iso_27001", "ISO 27001 A.8.3"),
            ("iso_42001", "ISO 42001 A.9.2"),
            ("soc2", "SOC 2 CC6.1"),
        ],
    );
    if !routing.is_empty() || p.custom_rules.require_local_stt == Some(true) {
        policies(
            conn,
            &routing,
            p.custom_rules.require_local_stt == Some(true),
            out,
        )?;
    }
    tools(conn, p, now, out)?;
    budgets(conn, p, now, out)?;
    Ok(())
}

fn identities(
    conn: &Connection,
    now: i64,
    refs: &[Reference<'_>],
    out: &mut Vec<Finding>,
) -> Result<(), ApiError> {
    if let Some(raw) = get_meta_conn(conn, "oidc_config")? {
        let config: crate::oidc::OidcConfig = serde_json::from_str(&raw)?;
        if config.enabled {
            for (field, endpoint) in [
                ("issuer_url", config.issuer_url),
                ("authorization_endpoint", config.authorization_endpoint),
                ("token_endpoint", config.token_endpoint),
                ("jwks_uri", config.jwks_uri),
            ] {
                let https = secure(&endpoint);
                out.push(Finding::technical(
                    format!("auth.oidc.{field}"),
                    json!(https),
                    json!(true),
                    Some(https),
                    refs,
                    "Use a trusted HTTPS identity endpoint without embedded credentials.",
                ));
            }
            let owners = config
                .group_role_map
                .values()
                .filter(|v| *v == "org_owner")
                .count();
            out.push(Finding::technical(
                "auth.oidc.owner_mappings",
                json!(owners),
                json!(0),
                Some(owners == 0),
                refs,
                "Remove identity group mappings that grant organization ownership.",
            ));
        }
    }
    if get_meta_conn(conn, "scim_token_hash")?.is_some() {
        let active:bool=conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM users WHERE id=(SELECT value FROM org_meta WHERE key='scim_issuer')
             AND active=1 AND role='org_owner')", [], |r|r.get(0))?;
        out.push(Finding::technical(
            "auth.scim.active_issuer",
            json!(active),
            json!(true),
            Some(active),
            refs,
            "Revoke the provisioning credential and reissue from an active owner.",
        ));
    }
    // Report only administrative registration properties. Keep questions,
    // publications, personal subscriptions and drafts out of the assessment.
    let mut desks = conn.prepare(
        "SELECT d.id,d.accepted,u.active=1 AND u.role!='external_guest'
             AND EXISTS(SELECT 1 FROM group_members m
                        WHERE m.group_id=d.group_id AND m.user_id=d.owner_user_id)
         FROM front_desks d JOIN users u ON d.owner_user_id=u.id ORDER BY d.id",
    )?;
    let mut rows = desks.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let accepted: bool = row.get(1)?;
        let eligible: bool = row.get(2)?;
        out.push(Finding::technical(
            format!("front_desks.{id}.owner"),
            json!({"active_member":eligible,"accepted":accepted}),
            json!({"active_member":true,"accepted":true}),
            if eligible {
                accepted.then_some(true)
            } else {
                Some(false)
            },
            refs,
            "Confirm the desk owner is an active team member and has accepted responsibility.",
        ));
    }
    let mut stmt = conn.prepare(
        "SELECT u.id,
         (SELECT count(*) FROM devices WHERE user_id=u.id AND revoked=0) +
         (SELECT count(*) FROM tokens WHERE user_id=u.id AND revoked=0 AND expires_at>?1) +
         (SELECT count(*) FROM raw_model_grants WHERE user_id=u.id) +
         (SELECT count(*) FROM managed_hosts WHERE user_id=u.id AND disabled=0
          AND org_id=(SELECT value FROM org_meta WHERE key='org_id'))
         FROM users u WHERE u.active=0 ORDER BY u.id",
    )?;
    let mut rows = stmt.query([now])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let count: i64 = row.get(1)?;
        out.push(Finding::technical(
            format!("members.{id}.remaining_access"),
            json!(count),
            json!(0),
            Some(count == 0),
            refs,
            "Revoke remaining credentials and disable any active Host assignments for this member.",
        ));
    }
    let pending: i64 = conn.query_row(
        "SELECT count(*) FROM host_jobs WHERE phase='stopping'
         AND org_id=(SELECT value FROM org_meta WHERE key='org_id')",
        [],
        |r| r.get(0),
    )?;
    out.push(Finding::technical(
        "members.pending_host_stops",
        json!(pending),
        json!(0),
        (pending == 0).then_some(true),
        refs,
        "Confirm the downstream Host stops have completed.",
    ));
    let owners: i64 = conn.query_row(
        "SELECT count(*) FROM users WHERE role='org_owner' AND active=1",
        [],
        |r| r.get(0),
    )?;
    out.push(Finding::technical(
        "members.active_owners",
        json!(owners),
        json!("at least one"),
        Some(owners > 0),
        refs,
        "Restore an authorized organization owner.",
    ));
    let invites: i64 = conn.query_row(
        "SELECT count(*) FROM invites i LEFT JOIN users u ON i.created_by=u.id
         WHERE i.used=0 AND i.revoked=0 AND i.expires_at>?1 AND coalesce(u.active,0)=0",
        [now],
        |r| r.get(0),
    )?;
    out.push(Finding::technical(
        "invites.inactive_issuers",
        json!(invites),
        json!(0),
        Some(invites == 0),
        refs,
        "Revoke pending invitations from inactive issuers.",
    ));
    Ok(())
}

fn secure(raw: &str) -> bool {
    reqwest::Url::parse(raw).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
    })
}

fn check_route(
    prefix: &str,
    route: &RoutingPolicy,
    can_enable: bool,
    refs: &[Reference<'_>],
    out: &mut Vec<Finding>,
) {
    let transport = secure(&route.gateway_url);
    let mut managed = Finding::technical(
        format!("{prefix}.managed_mode"),
        json!(route.managed_mode),
        json!(true),
        Some(route.managed_mode),
        refs,
        "Review raw-model grants, configure an HTTPS gateway and a default tier, then enable managed routing.",
    );
    if can_enable && transport && route.profiles.iter().any(|t| t.default) {
        managed = managed.with_fix(Fix::EnableManagedMode);
    }
    out.push(managed);
    let mut raw = Finding::technical(
        format!("{prefix}.allow_raw_models"),
        json!(route.allow_raw_models),
        json!(false),
        Some(!route.allow_raw_models),
        refs,
        "Disable unrestricted model selection. Review individual grants separately.",
    );
    if prefix == "routing" {
        raw = raw.with_fix(Fix::DisableRawModels);
    }
    out.push(raw);
    out.push(Finding::technical(
        format!("{prefix}.gateway_url"),
        json!(if route.gateway_url.is_empty() {
            "unset"
        } else if transport {
            "https"
        } else {
            "insecure"
        }),
        json!("https"),
        Some(transport),
        refs,
        "Set an approved HTTPS endpoint without embedded credentials.",
    ));
    if route.profiles.iter().any(|t| !t.local_only) {
        let fallback = route
            .dlp_fallback_profile
            .as_ref()
            .is_some_and(|id| !id.trim().is_empty());
        out.push(Finding::technical(
            format!("{prefix}.dlp_fallback_profile"),
            json!(fallback),
            json!(true),
            fallback.then_some(true),
            refs,
            "Review the fallback route for sensitive inputs and verify its destination.",
        ));
    }
    let defaults = route.profiles.iter().filter(|t| t.default).count();
    out.push(Finding::technical(
        format!("{prefix}.profiles.default"),
        json!(defaults),
        json!(1),
        Some(defaults == 1),
        refs,
        "Select one default profile in the governed tiers.",
    ));
}

fn policies(
    conn: &Connection,
    refs: &[Reference<'_>],
    require_local: bool,
    out: &mut Vec<Finding>,
) -> Result<(), ApiError> {
    let policy: OrgPolicy = get_meta_conn(conn, "org_policy")?
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or_default();
    let confidential = policy.data_classification == "confidential_local";
    if require_local || confidential {
        // The signed bundle enforces local transcription for confidential data.
        let effective = policy.require_local_stt || confidential;
        let mut reasons = if confidential {
            refs.to_vec()
        } else {
            Vec::new()
        };
        if require_local {
            reasons.push(("custom", "custom.require_local_stt"));
        }
        out.push(
            Finding::technical(
                "policies.require_local_stt",
                json!(effective),
                json!(true),
                Some(effective),
                &reasons,
                "Require local transcription. This also blocks remote speech synthesis and live voice for the organization.",
            )
            .with_fix(Fix::RequireLocalStt),
        );
    }
    if refs.is_empty() {
        return Ok(());
    }
    let org = load_org_routing_conn(conn)?;
    let grants: i64 = conn.query_row("SELECT count(*) FROM raw_model_grants", [], |r| r.get(0))?;
    // Managed mode also enables dormant owner-issued raw-model exceptions.
    check_route("routing", &org, grants == 0, refs, out);
    out.push(Finding::technical(
        "routing.raw_model_grants",
        json!(grants),
        json!(0),
        (grants == 0).then_some(true),
        refs,
        "Have the owner review and revoke unnecessary per-member raw model exceptions.",
    ));
    let internal = |class: &str| matches!(class, "internal" | "confidential_local");
    out.push(Finding::technical(
        "policies.data_classification",
        json!(policy.data_classification),
        json!("internal or confidential_local"),
        Some(internal(&policy.data_classification)),
        refs,
        "Review whether the organization permits public disclosure by default.",
    ));
    let mut stmt =
        conn.prepare("SELECT slug,data_classification,policy_json FROM groups ORDER BY slug")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let slug: String = row.get(0)?;
        let group: GroupPolicy = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let mut class = max_classification(&policy.data_classification, &row.get::<_, String>(1)?);
        if let Some(c) = group.data_classification {
            class = max_classification(&class, &c);
        }
        out.push(Finding::technical(
            format!("groups.{slug}.data_classification"),
            json!(class),
            json!("internal or confidential_local"),
            Some(internal(&class)),
            refs,
            "Review group classification and tighten the group policy if appropriate.",
        ));
        let route = load_group_routing_conn(conn, &slug)?;
        if route != Default::default() {
            check_route(
                &format!("groups.{slug}.routing"),
                &merge_routing_policies(&org, &[route]),
                false,
                refs,
                out,
            );
        }
    }
    let mut stmt = conn.prepare(
        "SELECT id,host_url FROM managed_hosts WHERE disabled=0
         AND org_id=(SELECT value FROM org_meta WHERE key='org_id') ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let https = secure(&row.get::<_, String>(1)?);
        out.push(Finding::technical(
            format!("managed_hosts.{id}.https"),
            json!(https),
            json!(true),
            Some(https),
            refs,
            "Configure an approved HTTPS Host origin.",
        ));
    }
    Ok(())
}

fn tools(conn: &Connection, p: &Profile, now: i64, out: &mut Vec<Finding>) -> Result<(), ApiError> {
    let mut refs = clauses(
        p,
        &[
            ("iso_27001", "ISO 27001 A.8.3"),
            ("iso_42001", "ISO 42001 A.9.2"),
            ("soc2", "SOC 2 CC6.1"),
        ],
    );
    if p.custom_rules.require_tool_write_approval == Some(true) {
        refs.push(("custom", "custom.require_tool_write_approval"));
    }
    let transport_refs = clauses(
        p,
        &[
            ("gdpr", "GDPR Art. 32"),
            ("iso_27001", "ISO 27001 A.8.24"),
            ("soc2", "SOC 2 CC6.7"),
        ],
    );
    if refs.is_empty() && transport_refs.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT id,transport,allowed_tools_json,requires_approval_tools_json,url FROM mcp_servers s
         WHERE enabled!=0 AND policy!='denied' AND NOT EXISTS (
             SELECT 1 FROM mcp_servers d WHERE d.enabled!=0 AND d.scope='org' AND d.policy='denied'
             AND lower(d.name)=lower(s.name) AND s.scope!='org') ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    let mut active = 0;
    while let Some(row) = rows.next()? {
        active += 1;
        let id: String = row.get(0)?;
        let transport: String = row.get(1)?;
        if !transport_refs.is_empty() && transport == "streamable_http" {
            let protected = row
                .get::<_, Option<String>>(4)?
                .as_deref()
                .is_some_and(secure);
            out.push(Finding::technical(
                format!("mcps.{id}.https"),
                json!(protected),
                json!(true),
                Some(protected),
                &transport_refs,
                "Use a trusted HTTPS endpoint for tool traffic.",
            ));
        }
        if refs.is_empty() {
            continue;
        }
        let allowed: Vec<String> = serde_json::from_str(&row.get::<_, String>(2)?)?;
        let mut approvals: Vec<String> = serde_json::from_str(&row.get::<_, String>(3)?)?;
        let approved: std::collections::HashSet<_> = approvals.iter().collect();
        let missing = allowed
            .iter()
            .filter(|t| !approved.contains(t))
            .cloned()
            .collect::<Vec<_>>();
        // Empty allowlists permit arbitrary tools. Names cannot establish read-only behavior.
        let bounded = !allowed.is_empty();
        let mut finding = Finding::technical(
            format!("mcps.{id}.requires_approval_tools"),
            json!({"unrestricted":!bounded,"allowed_count":allowed.len(),"missing_approvals":missing.len()}),
            json!("explicit allowlist with approval for every allowed tool"),
            Some(bounded && missing.is_empty()),
            &refs,
            "Define an explicit allowlist and require approval for all its tools, including reads.",
        );
        if bounded && transport == "streamable_http" {
            approvals.extend(missing);
            finding = finding.with_fix(Fix::ApproveTools { id, approvals });
        }
        out.push(finding);
    }
    // The catalog is shared configuration. Never export member grants,
    // tokens, requested arguments or sign-in details. A policy save retires
    // pending work, so withdraw the fix until it has settled.
    let mut catalog = conn.prepare(
        "SELECT c.id,c.config,
            EXISTS(SELECT 1 FROM connector_pending WHERE id=c.id AND expires>?1)
            OR EXISTS(SELECT 1 FROM connector_approvals WHERE server_id=c.id
                AND status IN ('pending','approved') AND expires_at>?2)
         FROM connector_catalog c ORDER BY c.id",
    )?;
    let mut connectors = catalog.query((now / 1000, now))?;
    while let Some(row) = connectors.next()? {
        active += 1;
        let id: String = row.get(0)?;
        let config: pod_oauth::ConnectorConfig = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if !transport_refs.is_empty() {
            let https = secure(&config.url) && config.issuer.as_deref().is_none_or(secure);
            out.push(Finding::technical(
                format!("connectors.{id}.https"),
                json!(https),
                json!(true),
                Some(https),
                &transport_refs,
                "Use trusted HTTPS endpoints for the connector and its issuer.",
            ));
        }
        if !refs.is_empty() {
            let required = config.require_approval_for_writes;
            let pending: bool = row.get(2)?;
            let mut finding = Finding::technical(
                format!("connectors.{id}.require_approval_for_writes"),
                json!(required),
                json!(true),
                Some(required),
                &refs,
                if pending {
                    "Finish pending sign-ins and approvals before changing the connector write policy."
                } else {
                    "Require approval before writes. Review the connector's declared read-only tools separately."
                },
            );
            if !pending && config.id == id {
                finding = finding.with_fix(Fix::RequireConnectorApproval(id));
            }
            out.push(finding);
        }
    }
    if active == 0 && p.custom_rules.require_tool_write_approval == Some(true) {
        out.push(Finding::technical(
            "mcps.unapproved_servers",
            json!(0),
            json!(0),
            Some(true),
            &refs,
            "No active Org tool servers. Review any direct or external tool paths separately.",
        ));
    }
    Ok(())
}

fn budgets(
    conn: &Connection,
    p: &Profile,
    now: i64,
    out: &mut Vec<Finding>,
) -> Result<(), ApiError> {
    if p.custom_rules.require_atomic_budget != Some(true) {
        return Ok(());
    }
    let refs = &[("custom", "custom.require_atomic_budget")];
    let accounting_time = crate::usage::receipt_time(conn, now)?;
    let month = crate::usage::budgets::month(conn, accounting_time)?;
    let mut stmt = conn.prepare(
        "SELECT b.user_id,b.group_id,b.enforcement,b.monthly_usd_micros,
                coalesce(s.spent_usd_micros,0),g.slug
         FROM usage_budgets b LEFT JOIN groups g ON g.id=b.group_id
         LEFT JOIN usage_monthly_spend s
         ON s.month=?1 AND s.kind=CASE WHEN b.user_id IS NULL THEN 'group' ELSE 'user' END
         AND s.target_id=coalesce(b.user_id,b.group_id)
         ORDER BY b.user_id,b.group_id",
    )?;
    let mut rows = stmt.query([month])?;
    while let Some(row) = rows.next()? {
        let user: Option<String> = row.get(0)?;
        let group: Option<String> = row.get(1)?;
        let mode: String = row.get(2)?;
        let cap: i64 = row.get(3)?;
        let spent: i64 = row.get(4)?;
        let slug: Option<String> = row.get(5)?;
        let exhausted = spent >= cap;
        let target = if let Some(id) = &user {
            format!("user.{id}")
        } else {
            format!("group.{}", group.as_deref().unwrap_or_default())
        };
        let mut finding = Finding::technical(
            format!("budgets.{target}.enforcement"),
            json!({"enforcement":mode,"monthly_usd_micros":cap,"spent_usd_micros":spent,
                "exhausted":exhausted,"group_slug":slug}),
            json!({"enforcement":"hard"}),
            Some(mode == "hard"),
            refs,
            if exhausted {
                "Review the exhausted cap. Hard enforcement would immediately block new calls."
            } else {
                "Enforce the monthly cap. Shared calls may be serialized and service stops at the limit."
            },
        );
        // Spend does not advance the configuration ETag. Re-evaluation under
        // the writer lock withdraws this offer as soon as the cap is exhausted.
        if !exhausted {
            finding = finding.with_fix(Fix::HardBudget { user, group });
        }
        out.push(finding);
    }
    let uncovered: i64 = conn.query_row(
        "SELECT count(*) FROM users u WHERE active=1 AND role!='external_guest'
         AND NOT EXISTS(SELECT 1 FROM usage_budgets b WHERE b.enforcement='hard'
             AND (b.user_id=u.id OR b.group_id IN
                 (SELECT group_id FROM group_members WHERE user_id=u.id)))",
        [],
        |r| r.get(0),
    )?;
    out.push(Finding::technical(
        "budgets.members_without_hard_reservation",
        json!(uncovered),
        json!(0),
        Some(uncovered == 0),
        refs,
        "Give each active member a hard user or group cap to reserve before provider dispatch.",
    ));
    let mut stmt = conn.prepare(
        "SELECT u.id FROM users u WHERE active=1 AND role!='external_guest'
        AND NOT EXISTS (SELECT 1 FROM usage_budgets b WHERE b.user_id=u.id OR b.group_id IN
        (SELECT group_id FROM group_members WHERE user_id=u.id)) ORDER BY u.id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        out.push(Finding::technical(
            format!("budgets.user.{id}.coverage"),
            json!(false),
            json!(true),
            Some(false),
            refs,
            "Choose a monthly cap for this member or one of their groups.",
        ));
    }
    Ok(())
}

/// Published content has no automatic fix. Only the read path needs to
/// hash it or compare its publication record against the verified audit log.
pub(super) fn integrity(
    conn: &Connection,
    p: &Profile,
    chain_valid: bool,
    out: &mut Vec<Finding>,
) -> Result<(), ApiError> {
    let mut refs = clauses(
        p,
        &[
            ("iso_27001", "ISO 27001 A.8.9"),
            ("iso_42001", "ISO 42001 A.6.2.6"),
            ("soc2", "SOC 2 CC8.1"),
            ("iso_9001", "ISO 9001 7.5.3"),
            ("iso_14001", "ISO 14001 7.5.3"),
        ],
    );
    if p.custom_rules.require_immutable_digests == Some(true) {
        refs.push(("custom", "custom.require_immutable_digests"));
    }
    if refs.is_empty() {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT id,content,sha256 FROM skills
         WHERE enabled=1 AND policy!='denied' AND (scope='org' OR scope LIKE 'group:%')
         ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let matches = sha256_hex(row.get::<_, String>(1)?.as_bytes()) == row.get::<_, String>(2)?;
        out.push(Finding::technical(
            format!("skills.{id}.digest_matches"),
            json!(matches),
            json!(true),
            Some(matches),
            &refs,
            "Compare against a trusted version and restore reviewed skill content.",
        ));
    }
    // Templates are Org settings. Never read individual artifact instances.
    // Resolve each latest publish or delete once, even for a large catalog.
    let mut stmt = conn.prepare(
        "WITH latest AS (
           SELECT resource,max(seq) AS seq FROM audit_log
           WHERE action IN ('artifact_type.publish','artifact_type.delete')
             AND outcome='success' GROUP BY resource
         ), catalog AS (
           SELECT type_id FROM artifact_types
           UNION
           SELECT latest.resource FROM latest JOIN audit_log USING(seq)
           WHERE ?1 AND action='artifact_type.publish'
         )
         SELECT catalog.type_id,t.definition_json,a.action,
                CASE WHEN json_valid(a.metadata_json) THEN
                    CASE WHEN json_type(a.metadata_json,'$.sha256')='text'
                         THEN json_extract(a.metadata_json,'$.sha256') END END
         FROM catalog LEFT JOIN artifact_types t USING(type_id)
         LEFT JOIN latest ON latest.resource=catalog.type_id
         LEFT JOIN audit_log a ON a.seq=latest.seq ORDER BY catalog.type_id",
    )?;
    let mut rows = stmt.query([chain_valid])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let action: Option<String> = row.get(2)?;
        let matches = match (chain_valid, action.as_deref()) {
            (true, Some("artifact_type.publish")) => {
                match row.get::<_, Option<String>>(1)? {
                    Some(raw) => row
                        .get::<_, Option<String>>(3)?
                        .map(|recorded| sha256_hex(raw.as_bytes()) == recorded),
                    // A publication is still current but its definition has disappeared.
                    None => Some(false),
                }
            }
            (true, Some("artifact_type.delete")) => Some(false),
            _ => None,
        };
        out.push(Finding::technical(
            format!("artifact_types.{id}.digest_matches"),
            json!(matches),
            json!(true),
            matches,
            &refs,
            "Verify the audit chain and compare the shared template with its last recorded publication.",
        ));
    }
    Ok(())
}
