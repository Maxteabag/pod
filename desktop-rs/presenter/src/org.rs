//! Pure headless presenter for the Organization surface (governance, policy
//! bundles, MCP servers, approvals, and audit log rows).

use std::collections::BTreeMap;

use chrono::{Local, TimeZone};
use clarp_core::org_client::{
    OrgApprovalCard, OrgAuditEntry, OrgMcpServer, OrgSignedBundle, OrgSkill,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgBundleVm {
    pub revision: String,
    pub classification: String,
    pub local_stt_label: String,
    pub signature: String,
    pub etag: String,
    pub summary: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgSkillVm {
    pub name: String,
    pub version: String,
    pub scope: String,
    pub sha_short: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgMcpServerVm {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub endpoint_label: String,
    pub scope: String,
    pub policy: String,
    pub approval_tools: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgApprovalVm {
    pub approval_id: String,
    pub server_id: String,
    pub tool_name: String,
    pub arguments_json: String,
    pub requested_by: String,
    pub status: String,
    pub created_label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgAuditRowVm {
    pub seq: i64,
    pub time_label: String,
    pub member: String,
    pub system_actor: bool,
    pub action: String,
    pub resource: String,
    pub outcome: String,
    pub hash_short: String,
}

pub fn split_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn parse_role_map(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for entry in raw.split(',') {
        if let Some((k, v)) = entry.split_once('=') {
            let k = k.trim();
            let v = v.trim();
            if !k.is_empty() && !v.is_empty() {
                map.insert(k.to_owned(), v.to_owned());
            }
        }
    }
    map
}

pub fn format_role_map(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn short_hash(hash: &str) -> String {
    if hash.len() <= 12 {
        hash.to_owned()
    } else {
        hash[..12].to_owned()
    }
}

fn event_time(ts_ms: i64) -> Option<String> {
    if ts_ms <= 0 {
        return Some(String::new());
    }
    Local.timestamp_millis_opt(ts_ms).single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
}

pub fn format_ts_ms(ts_ms: i64) -> String {
    event_time(ts_ms).unwrap_or_else(|| ts_ms.to_string())
}

pub fn project_bundle(bundle: &OrgSignedBundle) -> OrgBundleVm {
    use clarp_core::tr;
    let list = |items: &[String]| {
        if items.is_empty() {
            // i18n: Policy summary, empty list of blocked tools or domains.
            tr!("org.policy" => "None")
        } else {
            items.join(", ")
        }
    };
    let summary = [
        // i18n: Active policy counts, organization rules followed by group rules.
        tr!("Organization rules · {0}   Group rules · {1}", bundle.org_rules.len(), bundle.group_rules.len()),
        // i18n: Active policy counts, shared skills followed by MCP servers.
        tr!("Skills · {0}   MCP servers · {1}", bundle.skills.len(), bundle.mcp_servers.len()),
        // i18n: Active policy summary, tools denied by the organization.
        tr!("Denied tools: {}", list(&bundle.denied_tools)),
        // i18n: Active policy summary, domain names denied by the organization.
        tr!("Denied domains: {}", list(&bundle.denied_domains)),
    ].join("\n");
    OrgBundleVm {
        revision: bundle.revision.to_string(),
        classification: bundle.effective_classification.clone(),
        local_stt_label: if bundle.require_local_stt {
            // i18n: Active policy requires speech recognition on this device.
            tr!("Local speech recognition required")
        } else {
            // i18n: Active policy permits speech recognition elsewhere.
            tr!("Local speech recognition optional")
        },
        signature: bundle.signature.clone(),
        etag: bundle.etag.clone().unwrap_or_default(),
        summary,
    }
}

pub fn project_skills(skills: Vec<OrgSkill>) -> Vec<OrgSkillVm> {
    skills
        .into_iter()
        .map(|sk| OrgSkillVm {
            name: sk.name,
            version: sk.version,
            scope: sk.scope,
            sha_short: short_hash(&sk.sha256),
        })
        .collect()
}

pub fn project_mcp_servers(servers: Vec<OrgMcpServer>) -> Vec<OrgMcpServerVm> {
    servers
        .into_iter()
        .map(|s| {
            let endpoint = s
                .url
                .or(s.command)
                .unwrap_or_else(|| "configured".to_owned());
            OrgMcpServerVm {
                id: s.id,
                name: s.name,
                transport: s.transport,
                endpoint_label: endpoint,
                scope: s.scope,
                policy: s.policy,
                approval_tools: s.requires_approval_tools.join(", "),
            }
        })
        .collect()
}

pub fn project_approvals(approvals: Vec<OrgApprovalCard>) -> Vec<OrgApprovalVm> {
    approvals
        .into_iter()
        .map(|a| OrgApprovalVm {
            approval_id: a.approval_id,
            server_id: a.server_id,
            tool_name: a.tool_name,
            arguments_json: a.arguments_json,
            requested_by: a.requested_by_user_id,
            status: a.status,
            created_label: format_ts_ms(a.created_at),
        })
        .collect()
}

pub fn project_audit_rows(entries: Vec<OrgAuditEntry>) -> Vec<OrgAuditRowVm> {
    entries
        .into_iter()
        .rev()
        .map(|e| OrgAuditRowVm {
            seq: e.seq,
            system_actor: e.actor_user_id.is_empty(),
            time_label: event_time(e.ts_ms).unwrap_or_default(),
            member: if e.actor_user_id.is_empty() {
                "system".to_owned()
            } else {
                e.actor_user_id
            },
            action: e.action,
            resource: e.resource,
            outcome: e.outcome,
            hash_short: short_hash(&e.entry_hash),
        })
        .collect()
}

// Only explicit successes use the success color. Preserve unfamiliar outcome
// values so an operator can still identify them in the original event.
pub fn activity_outcome(raw: &str) -> (String, &'static str) {
    use clarp_core::tr;
    match raw {
        // i18n: Activity event with a successful result.
        "ok" | "success" | "succeeded" => (tr!("org.activity" => "Succeeded"), "good"),
        // i18n: Activity event blocked by policy.
        "denied" => (tr!("org.activity" => "Denied"), "danger"),
        // i18n: Activity event explicitly rejected.
        "rejected" => (tr!("org.activity" => "Rejected"), "danger"),
        // i18n: Activity event that ended in an error.
        "failed" | "error" => (tr!("org.activity" => "Failed"), "danger"),
        // i18n: Activity event awaiting permission.
        "approval_required" => (tr!("org.activity" => "Approval required"), "warn"),
        // i18n: Activity event without a final decision yet.
        "pending" => (tr!("org.activity" => "Pending"), "warn"),
        // i18n: Activity event with a missing outcome.
        _ if raw.trim().is_empty() => (tr!("org.activity" => "No outcome recorded"), "muted"),
        _ => (raw.to_owned(), "muted"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_summary_preserves_zero_and_full_resource_names() {
        let bundle = OrgSignedBundle {
            effective_classification: "confidential_local".into(),
            denied_tools: vec!["publish-announcement".into(), "share-document".into()],
            denied_domains: vec!["preview.invalid".into()],
            ..Default::default()
        };
        let view = project_bundle(&bundle);
        assert_eq!(view.revision, "0");
        assert_eq!(view.classification, bundle.effective_classification);
        assert_eq!(view.summary.lines().count(), 4);
        for item in bundle.denied_tools.iter().chain(&bundle.denied_domains) {
            assert!(view.summary.contains(item));
        }
        let required = project_bundle(&OrgSignedBundle { require_local_stt: true, ..bundle });
        assert_ne!(view.local_stt_label, required.local_stt_label);
    }

    #[test]
    fn activity_preserves_full_sequence_and_newest_first_order() {
        let entries = [1, i64::from(i32::MAX) + 1, i64::MAX]
            .into_iter()
            .map(|seq| OrgAuditEntry { seq, ..Default::default() })
            .collect();
        let rows = project_audit_rows(entries);
        assert_eq!(rows.iter().map(|r| r.seq).collect::<Vec<_>>(), [i64::MAX, 2_147_483_648, 1]);
    }

    #[test]
    fn activity_does_not_relabel_a_member_named_system() {
        let rows = project_audit_rows(vec![
            OrgAuditEntry::default(),
            OrgAuditEntry { actor_user_id: "system".into(), ..Default::default() },
        ]);
        assert!(!rows[0].system_actor);
        assert_eq!(rows[0].member, "system");
        assert!(rows[1].system_actor);
    }

    #[test]
    fn activity_omits_invalid_times_and_keeps_seconds() {
        let entries = [0, i64::MAX, 1_797_800_000_000]
            .into_iter()
            .map(|ts_ms| OrgAuditEntry { ts_ms, ..Default::default() })
            .collect();
        let rows = project_audit_rows(entries);
        assert_eq!(rows[0].time_label, format_ts_ms(1_797_800_000_000));
        assert!(rows[1].time_label.is_empty() && rows[2].time_label.is_empty());
    }

    #[test]
    fn activity_does_not_color_failures_or_unknown_results_as_success() {
        for code in ["denied", "rejected", "failed", "error"] {
            assert_eq!(activity_outcome(code).1, "danger");
        }
        for code in ["pending", "approval_required"] {
            assert_eq!(activity_outcome(code).1, "warn");
        }
        assert_eq!(activity_outcome("ok").1, "good");
        assert_eq!(activity_outcome("awaiting_review"), ("awaiting_review".to_owned(), "muted"));
        assert_eq!(activity_outcome("").1, "muted");
        assert!(!activity_outcome("").0.is_empty());
    }
}
