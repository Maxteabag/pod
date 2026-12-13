use super::{fix::Fix, observations::Observations, profile::Profile};
use crate::usage::evidence::safe_label;
use org_core::{sha256_hex, verify_audit_chain, ApiError};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};

pub(super) type Reference<'a> = (&'static str, &'a str);

#[derive(Serialize)]
pub(super) struct Finding {
    #[serde(flatten)]
    guidance: Option<&'static super::guidance::Guidance>,
    pub setting_key: String,
    pub status: &'static str,
    control_type: &'static str,
    evidence_source: &'static str,
    current_value: Value,
    required_value: Value,
    clauses: Vec<String>,
    framework_ids: Vec<&'static str>,
    violated_frameworks: Vec<String>,
    severity: &'static str,
    remediation_hint: &'static str,
    remediation_action: Option<Value>,
    #[serde(skip)]
    pub fix: Option<Fix>,
}

impl Finding {
    pub fn technical(
        key: impl Into<String>,
        current: Value,
        required: Value,
        passes: Option<bool>,
        refs: &[Reference<'_>],
        hint: &'static str,
    ) -> Self {
        let clauses: Vec<_> = refs.iter().map(|(_, c)| c.to_string()).collect();
        let framework_ids = refs.iter().map(|(id, _)| *id).collect();
        let key = key.into();
        let (status, severity) = match passes {
            Some(true) => ("compliant", "info"),
            Some(false) => ("non_compliant", "high"),
            None => ("warning", "medium"),
        };
        Self {
            guidance: super::guidance::lookup(&key),
            setting_key: key,
            status,
            severity,
            control_type: "technical",
            evidence_source: "org",
            current_value: current,
            required_value: required,
            violated_frameworks: if passes != Some(false) {
                vec![]
            } else {
                clauses.clone()
            },
            clauses,
            framework_ids,
            remediation_hint: hint,
            remediation_action: None,
            fix: None,
        }
    }

    pub fn protect_identifier(&mut self, keys: Option<&[String]>) {
        let dynamic = self.setting_key.starts_with("groups.")
            || self.setting_key.starts_with("connectors.")
            || self.setting_key.starts_with("mcps.")
            || self.setting_key.starts_with("managed_hosts.")
            || self.setting_key.starts_with("skills.")
            || self.setting_key.starts_with("artifact_types.")
            || self.setting_key.starts_with("front_desks.");
        let hidden_id = dynamic && !safe_label(&self.setting_key, keys);
        let hidden_group = self.current_value["group_slug"]
            .as_str()
            .is_some_and(|slug| !safe_label(slug, keys));
        if hidden_id {
            self.setting_key = format!("redacted.{}", sha256_hex(self.setting_key.as_bytes()));
        }
        if hidden_group {
            self.current_value["group_slug"] = Value::Null;
        }
        if hidden_id || hidden_group {
            self.guidance = None;
            self.remediation_action = None;
            self.fix = None;
            self.remediation_hint = "Review this identifier privately. Gateway credentials are unavailable or match the identifier.";
        }
    }

    pub fn with_fix(mut self, fix: Fix) -> Self {
        if self.status == "non_compliant" {
            self.remediation_action = Some(json!({"method":"POST",
                "path":"/v1/org/compliance/remediate","body":{"setting_key":self.setting_key}}));
            self.fix = Some(fix);
        }
        self
    }
}

pub(super) fn clauses<'a>(p: &Profile, pairs: &[Reference<'a>]) -> Vec<Reference<'a>> {
    pairs
        .iter()
        .copied()
        .filter(|(pack, _)| p.has(pack))
        .collect()
}

fn attestations(
    conn: &Connection,
    p: &Profile,
    now: i64,
    out: &mut Vec<Finding>,
) -> Result<(), ApiError> {
    let mut stmt = conn.prepare(
        "SELECT owner,reviewed_at_ms,expires_at_ms,recorded_by,recorded_at_ms
         FROM compliance_attestations WHERE setting_key=?1 AND clause=?2",
    )?;
    for (key, (pack, clause)) in p.gates() {
        let record = stmt
            .query_row((&key, clause), |r| {
                Ok(json!({
                    "owner":r.get::<_,String>(0)?, "reviewed_at_ms":r.get::<_,i64>(1)?,
                    "expires_at_ms":r.get::<_,i64>(2)?, "recorded_by":r.get::<_,String>(3)?,
                    "recorded_at_ms":r.get::<_,i64>(4)?
                }))
            })
            .optional()?
            .unwrap_or(Value::Null);
        let valid = record["expires_at_ms"].as_i64().is_some_and(|t| t > now)
            && record["reviewed_at_ms"].as_i64().is_some_and(|t| t <= now);
        out.push(Finding {
            guidance: super::guidance::lookup(&key),
            setting_key: key,
            control_type: "organizational",
            evidence_source: "owner_review",
            current_value: record,
            required_value: json!("current owner review"),
            clauses: vec![clause.into()],
            framework_ids: vec![pack],
            violated_frameworks: vec![],
            status: if valid {
                "compliant"
            } else {
                "attestation_required"
            },
            severity: if valid { "info" } else { "medium" },
            remediation_hint:
                "Record the responsible owner's completed review, review date and expiry.",
            remediation_action: None,
            fix: None,
        });
    }
    Ok(())
}

fn external(p: &Profile, o: &Observations, out: &mut Vec<Finding>) {
    let r = &p.custom_rules;
    if let Some(min) = r.min_log_retention_days {
        let mut refs = clauses(p, &[("iso_27001", "ISO 27001 A.8.15/A.8.16")]);
        refs.push((
            "custom",
            r.retention_clause
                .as_deref()
                .unwrap_or("custom.min_log_retention_days"),
        ));
        out.push(Finding::technical("infrastructure.log_retention_days",
            json!(o.log_retention_days), json!(min), o.log_retention_days.map(|v| v >= min),
            &refs, "Set the log store retention to at least the organization minimum and refresh collector evidence."));
    }
    if let Some(max) = r.require_offboarding_sla_ms {
        let mut refs = clauses(
            p,
            &[("iso_27001", "ISO 27001 A.5.18"), ("soc2", "SOC 2 CC6.2")],
        );
        refs.push(("custom", "custom.require_offboarding_sla_ms"));
        out.push(Finding::technical(
            "members.offboarding_sla_ms",
            json!(o.offboarding_sla_ms),
            json!(max),
            o.offboarding_sla_ms.map(|v| v <= max),
            &refs,
            "Measure the longest end-to-end revocation delay, including downstream systems.",
        ));
    }
    let mut marking = clauses(p, &[("eu_ai_act", "EU AI Act Art. 50(2) (EU 2026/1744)")]);
    if r.require_ai_marking == Some(true) {
        marking.push(("custom", "custom.require_ai_marking"));
    }
    if !marking.is_empty() {
        out.push(Finding::technical(
            "infrastructure.ai_marking",
            json!(o.ai_marking),
            json!(true),
            o.ai_marking,
            &marking,
            "Review applicability and verify machine-readable marking on generated outputs.",
        ));
    }
    for (selected, key, observed, rule, hint) in [
        (
            r.require_eu_residency,
            "infrastructure.eu_residency",
            o.eu_residency,
            "custom.require_eu_residency",
            "Verify storage, processing and egress locations with the deployment collector.",
        ),
        (
            r.require_immutable_digests,
            "infrastructure.immutable_digests",
            o.immutable_digests,
            "custom.require_immutable_digests",
            "Pin deployed images by immutable digest and refresh collector evidence.",
        ),
        (
            r.require_atomic_budget,
            "budgets.atomic",
            o.atomic_budget,
            "custom.require_atomic_budget",
            "Verify atomic reservation before upstream work across all metered services.",
        ),
    ] {
        if selected == Some(true) {
            out.push(Finding::technical(
                key,
                json!(observed),
                json!(true),
                observed,
                &[("custom", rule)],
                hint,
            ));
        }
    }
}

pub(super) struct Assessment {
    pub findings: Vec<Finding>,
    pub audit_chain: Value,
    pub collector: Value,
    pub credential_scan: Option<Value>,
}

pub(super) fn assess(
    conn: &Connection,
    p: &Profile,
    observations: Option<&Observations>,
    credentials: Option<&[String]>,
    now: i64,
) -> Result<Assessment, ApiError> {
    let mut findings = Vec::new();
    let (ok, checked) = verify_audit_chain(conn)?;
    let head: Option<String> = conn.query_row(
        "SELECT (SELECT entry_hash FROM audit_log ORDER BY seq DESC LIMIT 1)",
        [],
        |r| r.get(0),
    )?;
    let refs = clauses(
        p,
        &[
            ("iso_27001", "ISO 27001 A.8.15/A.8.16"),
            ("iso_42001", "ISO 42001 A.6.2.8"),
            ("soc2", "SOC 2 CC7.2"),
            ("gdpr", "GDPR Art. 32"),
        ],
    );
    if !refs.is_empty() {
        findings.push(Finding::technical(
            "audit.chain_valid",
            json!(ok),
            json!(true),
            (checked != 0 || !ok).then_some(ok),
            &refs,
            "Investigate the broken chain against an independently retained audit head.",
        ));
    }
    let credential_refs = clauses(
        p,
        &[
            ("iso_27001", "ISO 27001 A.5.17"),
            ("gdpr", "GDPR Art. 32"),
            ("soc2", "SOC 2 CC6.1"),
        ],
    );
    let mut credential_scan = None;
    if !credential_refs.is_empty() {
        let report = crate::usage::evidence::exposure(conn, credentials)?;
        let checked = report["credentials_checked"].as_u64().unwrap_or(0);
        let matches = report["matches"].as_u64().filter(|_| checked > 0);
        credential_scan = Some(report);
        findings.push(Finding::technical(
            "gateway.credential_matches", json!(matches), json!(0),matches.map(|n|n==0),
            &credential_refs,"Verify gateway credentials are loaded, rotate any exposed values and remove matches from member-visible configuration."
        ));
    }
    super::settings::inspect(conn, p, now, &mut findings)?;
    super::settings::integrity(conn, p, ok, &mut findings)?;
    let first_external = findings.len();
    external(
        p,
        observations.unwrap_or(&Observations::default()),
        &mut findings,
    );
    for row in &mut findings[first_external..] {
        row.evidence_source = if row.current_value.is_null() {
            "unverified"
        } else {
            "signed_collector"
        };
    }
    attestations(conn, p, now, &mut findings)?;
    for row in &mut findings {
        row.protect_identifier(credentials);
    }
    Ok(Assessment {
        findings,
        credential_scan,
        audit_chain: json!({"ok":ok,"checked":checked,"head":head}),
        collector: match observations {
            Some(o) => {
                json!({"verified":true,"observed_at_ms":o.observed_at_ms,"expires_at_ms":o.expires_at_ms})
            }
            None => json!({"verified":false}),
        },
    })
}
