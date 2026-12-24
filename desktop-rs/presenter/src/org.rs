//! Pure headless presenter for the Organization surface (governance, policy
//! bundles, MCP servers, approvals, and audit log rows).

use std::collections::BTreeMap;

use chrono::{Local, TimeZone};
use clarp_core::i18n::{self, format};
use clarp_core::org_client::{OrgApprovalCard, OrgAuditEntry, OrgSignedBundle};
use clarp_core::tr;

use crate::org_governance::Directory;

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

/// One event of the activity log: what happened, who did it, how it went when
/// it did not simply work, and when. The rest is for the opened row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgAuditRowVm {
    pub seq: i64,
    pub title: String,
    pub member: String,
    pub outcome: String,
    /// "danger", "warn" or "muted".
    pub tone: &'static str,
    pub time_label: String,
    /// The event's name as the server stores it.
    pub action: String,
    pub resource: String,
    pub exact_time: String,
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

/// When something happened, as people write it: "20 Dec, 20:53".
pub fn day_and_time(ts_ms: i64) -> String {
    clarp_core::time_format::day_and_time(ts_ms, &Local::now())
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
                tr!("{} (requires approval)", text)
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
            created_label: day_and_time(a.created_at),
        })
        .collect()
}

/// The log newest first, narrowed to `filter` ("problem", "waiting" or
/// everything) and to the events that contain `query`.
pub fn project_audit_rows(
    entries: &[OrgAuditEntry],
    names: &Directory,
    filter: &str,
    query: &str,
    clock: format::Clock,
) -> Vec<OrgAuditRowVm> {
    let wanted = match filter {
        "problem" => Some("danger"),
        "waiting" => Some("warn"),
        _ => None,
    };
    let needle = query.trim().to_lowercase();
    entries
        .iter()
        .rev()
        .map(|e| {
            let (outcome, tone) = activity_outcome(&e.outcome);
            OrgAuditRowVm {
                seq: e.seq,
                title: activity_title(&e.action),
                member: if e.actor_user_id.is_empty() {
                    // i18n: Activity log, actor when no individual member was recorded.
                    tr!("org.activity" => "System")
                } else {
                    names.person(&e.actor_user_id).to_owned()
                },
                outcome,
                tone,
                time_label: event_moment(e.ts_ms, clock),
                action: e.action.clone(),
                resource: e.resource.clone(),
                exact_time: event_time(e.ts_ms).unwrap_or_default(),
                hash_short: short_hash(&e.entry_hash),
            }
        })
        .filter(|row| wanted.is_none_or(|tone| row.tone == tone))
        .filter(|row| {
            [
                &row.title,
                &row.member,
                &row.outcome,
                &row.action,
                &row.resource,
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(&needle))
        })
        .collect()
}

/// Day and time without seconds, as the member's language writes them.
fn event_moment(ts_ms: i64, clock: format::Clock) -> String {
    let Some(at) = (ts_ms > 0)
        .then(|| Local.timestamp_millis_opt(ts_ms).single())
        .flatten()
    else {
        return String::new();
    };
    format::moment(
        i18n::current(),
        at.naive_local(),
        Local::now().date_naive(),
        clock,
    )
}

/// "schedule.export" reads "Schedule exported". The log's names are a subject
/// and a verb; one without a known verb keeps its own words.
pub fn activity_title(action: &str) -> String {
    match action {
        // i18n: Activity event, the organization's computer started.
        "boot" => return tr!("org.activity" => "Computer started"),
        // i18n: Activity event, the first owner set the organization up.
        "auth.bootstrap" => return tr!("org.activity" => "Organization set up"),
        // i18n: Activity event, a member signed in.
        "auth.login" => return tr!("org.activity" => "Signed in"),
        // i18n: Activity event, a member signed out.
        "auth.logout" => return tr!("org.activity" => "Signed out"),
        _ => {}
    }
    let words: Vec<&str> = action
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let Some((verb, subject)) = words.split_last() else {
        return action.to_owned();
    };
    let whole = clarp_core::text::sentence_case(&words.join(" "));
    if subject.is_empty() {
        return whole;
    }
    let subject = clarp_core::text::sentence_case(&subject.join(" "));
    match *verb {
        // i18n: Activity event; {} is what was made, such as "Group".
        "create" | "created" | "add" => tr!("org.activity" => "{} added", subject),
        // i18n: Activity event; {} is what was changed, such as "Policy".
        "update" | "updated" | "set" | "put" | "change" => {
            tr!("org.activity" => "{} changed", subject)
        }
        // i18n: Activity event; {} is what was deleted, such as "Skill".
        "delete" | "deleted" | "remove" => tr!("org.activity" => "{} deleted", subject),
        // i18n: Activity event; {} is what was read, such as "Document".
        "read" | "get" | "open" => tr!("org.activity" => "{} opened", subject),
        // i18n: Activity event; {} is what was published, such as "Artifact".
        "publish" => tr!("org.activity" => "{} published", subject),
        // i18n: Activity event; {} is what was exported, such as "Schedule".
        "export" => tr!("org.activity" => "{} exported", subject),
        // i18n: Activity event; {} is what was brought up to date, such as "Directory".
        "sync" => tr!("org.activity" => "{} synced", subject),
        // i18n: Activity event; {} is what was withdrawn, such as "Invite".
        "revoke" => tr!("org.activity" => "{} withdrawn", subject),
        // i18n: Activity event; {} is what was allowed, such as "Tool call".
        "approve" => tr!("org.activity" => "{} approved", subject),
        // i18n: Activity event; {} is what was sent, such as "Message".
        "send" | "post" => tr!("org.activity" => "{} sent", subject),
        _ => whole,
    }
}

/// How an event went. An event that worked, and one that says nothing, need
/// no word. An unfamiliar result keeps the server's own.
pub fn activity_outcome(raw: &str) -> (String, &'static str) {
    match raw.trim() {
        "" | "ok" | "success" | "succeeded" => (String::new(), "muted"),
        // i18n: Activity event blocked by policy.
        "denied" => (tr!("org.activity" => "Denied"), "danger"),
        // i18n: Activity event explicitly rejected.
        "rejected" => (tr!("org.activity" => "Rejected"), "danger"),
        // i18n: Activity event that ended in an error.
        "failed" | "error" => (tr!("org.activity" => "Failed"), "danger"),
        // i18n: Activity event awaiting permission.
        "approval_required" => (tr!("org.activity" => "Needs approval"), "warn"),
        // i18n: Activity event without a final decision yet.
        "pending" => (tr!("org.activity" => "Not finished"), "warn"),
        // i18n: Activity event that someone must look at.
        "awaiting_review" => (tr!("org.activity" => "Waiting for review"), "warn"),
        other => (
            clarp_core::text::sentence_case(&other.replace('_', " ")),
            "muted",
        ),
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

    fn rows(entries: &[OrgAuditEntry], filter: &str, query: &str) -> Vec<OrgAuditRowVm> {
        project_audit_rows(
            entries,
            &Directory::default(),
            filter,
            query,
            format::Clock::H24,
        )
    }

    #[test]
    fn activity_preserves_full_sequence_and_newest_first_order() {
        let entries: Vec<_> = [1, i64::from(i32::MAX) + 1, i64::MAX]
            .into_iter()
            .map(|seq| OrgAuditEntry {
                seq,
                ..Default::default()
            })
            .collect();
        assert_eq!(
            rows(&entries, "", "")
                .iter()
                .map(|r| r.seq)
                .collect::<Vec<_>>(),
            [i64::MAX, 2_147_483_648, 1]
        );
    }

    #[test]
    fn activity_says_what_happened_and_who_by_name() {
        for (action, title) in [
            ("schedule.export", "Schedule exported"),
            (
                "passenger-information.publish",
                "Passenger information published",
            ),
            ("boot", "Computer started"),
            ("trip.reconcile", "Trip reconcile"),
            ("???", "???"),
        ] {
            assert_eq!(activity_title(action), title);
        }
        let event = OrgAuditEntry {
            actor_user_id: "u-1".into(),
            action: "route.update".into(),
            ..Default::default()
        };
        let names = Directory {
            people: BTreeMap::from([("u-1".into(), "Robin".into())]),
            ..Default::default()
        };
        let named = project_audit_rows(
            &[event.clone(), OrgAuditEntry::default()],
            &names,
            "",
            "robin",
            format::Clock::H24,
        );
        assert_eq!(named.len(), 1);
        assert_eq!(
            (named[0].member.as_str(), named[0].action.as_str()),
            ("Robin", "route.update")
        );
        assert_eq!(
            rows(&[OrgAuditEntry::default()], "", "")[0].member,
            "System"
        );
    }

    #[test]
    fn activity_omits_invalid_times_and_keeps_seconds_for_the_opened_row() {
        let entries: Vec<_> = [0, i64::MAX, 1_797_800_000_000]
            .into_iter()
            .map(|ts_ms| OrgAuditEntry { ts_ms, ..Default::default() })
            .collect();
        let rows = rows(&entries, "", "");
        assert_eq!(rows[0].exact_time, format_ts_ms(1_797_800_000_000));
        assert!(!rows[0].time_label.is_empty() && !rows[0].time_label.contains(":20"));
        assert!(rows[1].time_label.is_empty() && rows[2].exact_time.is_empty());
    }

    #[test]
    fn activity_names_only_what_did_not_simply_work() {
        for code in ["denied", "rejected", "failed", "error"] {
            assert_eq!(activity_outcome(code).1, "danger");
        }
        for code in ["pending", "approval_required", "awaiting_review"] {
            assert_eq!(activity_outcome(code).1, "warn");
        }
        for code in ["", "ok", "succeeded"] {
            assert_eq!(activity_outcome(code), (String::new(), "muted"));
        }
        assert_eq!(
            activity_outcome("rolled_back"),
            ("Rolled back".to_owned(), "muted")
        );
        let log: Vec<_> = ["ok", "failed", "pending"]
            .into_iter()
            .map(|outcome| OrgAuditEntry {
                outcome: outcome.into(),
                ..Default::default()
            })
            .collect();
        assert_eq!(rows(&log, "problem", "").len(), 1);
        assert_eq!(rows(&log, "waiting", "")[0].outcome, "Not finished");
    }
}
