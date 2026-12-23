//! Pure headless presenter for the Organization surface (governance, policy
//! bundles, MCP servers, approvals, and audit log rows).

use std::collections::BTreeMap;

use chrono::{Local, TimeZone};
use clarp_core::org_client::{
    OrgApprovalCard, OrgAuditEntry, OrgSignedBundle};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgBundleVm {
    pub revision: String,
    pub classification: String,
    pub local_stt: bool,
    pub tools: String,
    pub domains: String,
    pub rules: Vec<String>,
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
    let rules = bundle
        .org_rules
        .iter()
        .chain(&bundle.group_rules)
        .map(|rule| {
            let text = if rule.text.trim().is_empty() {
                rule.id.clone()
            } else {
                rule.text.trim().to_owned()
            };
            if rule.enforcement == "approval_required" {
                // i18n: Organization > Policies, a written rule that also needs an administrator's approval; {} is the rule
                clarp_core::tr!("{} (requires approval)", text)
            } else {
                text
            }
        })
        .collect();
    OrgBundleVm {
        revision: bundle.revision.to_string(),
        classification: bundle.effective_classification.clone(),
        local_stt: bundle.require_local_stt,
        tools: bundle.denied_tools.join(", "),
            domains: bundle.denied_domains.join(", "),
        rules,
    }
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
        _ => (clarp_core::text::sentence_case(&raw.trim().replace('_', " ")), "muted"),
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
        assert_eq!(view.tools, "publish-announcement, share-document");
        assert_eq!(view.domains, "preview.invalid");
        assert!(!view.local_stt && view.rules.is_empty());
        }

    #[test]
    fn policy_rules_read_as_their_text_and_name_the_ones_that_need_approval() {
        let rule =
            |id: &str, text: &str, enforcement: &str| clarp_core::org_client::OrgPolicyRule {
                id: id.into(),
                text: text.into(),
                enforcement: enforcement.into(),
                group_slug: None,
            };
        let view = project_bundle(&OrgSignedBundle {
            org_rules: vec![
                rule("a", " Cite the timetable. ", "instruction"),
                rule("no-text", "", "deny"),
            ],
            group_rules: vec![rule("b", "Publish notices.", "approval_required")],
            ..Default::default()
        });
        assert_eq!(
            view.rules,
            [
                "Cite the timetable.",
                "no-text",
                "Publish notices. (requires approval)"
            ]
        );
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
        assert_eq!(activity_outcome("awaiting_review"), ("Awaiting review".to_owned(), "muted"));
        assert_eq!(activity_outcome("").1, "muted");
        assert!(!activity_outcome("").0.is_empty());
    }
}
