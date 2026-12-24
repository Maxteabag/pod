//! Human-readable summaries only. Actions always use the original setting key.
use chrono::DateTime;
use clarp_core::{
    i18n::{current as language, format},
    org_client::compliance::Diagnostic,
    tr,
};
use serde_json::Value;

pub(super) fn title(key: &str) -> String {
    match key {
        // i18n: Organization settings, name of the routing.managed_mode control
        "routing.managed_mode" => tr!("Managed model routing"),
        // i18n: Organization settings, name of the routing.allow_raw_models control
        "routing.allow_raw_models" => tr!("Allow direct model selection"),
        // i18n: Organization settings, name of the routing.gateway_url control
        "routing.gateway_url" => tr!("Model gateway URL"),
        // i18n: Organization settings, name of the routing.raw_model_grants control
        "routing.raw_model_grants" => tr!("Direct model access grants"),
        // i18n: Organization settings, name of the routing.dlp_fallback_profile control
        "routing.dlp_fallback_profile" => tr!("Fallback profile for sensitive data"),
        // i18n: Organization settings, name of the routing.profiles.default control
        "routing.profiles.default" => tr!("Default routing profiles"),
        // i18n: Organization settings, name of the policies.require_local_stt control
        "policies.require_local_stt" => tr!("Require local speech transcription"),
        // i18n: Organization settings, name of the policies.data_classification control
        "policies.data_classification" => tr!("Data classification"),
        // i18n: Organization settings, name of the budgets.atomic control
        "budgets.atomic" => tr!("Reserve budget before use"),
        // i18n: Organization settings, name of the members.offboarding_sla_ms control
        "members.offboarding_sla_ms" => tr!("Time to revoke access (ms)"),
        // i18n: Organization settings, name of the infrastructure.log_retention_days control
        "infrastructure.log_retention_days" => tr!("Log retention (days)"),
        // i18n: Organization settings, name of the infrastructure.eu_residency control
        "infrastructure.eu_residency" => tr!("EU data residency"),
        // i18n: Organization settings, name of the infrastructure.ai_marking control
        "infrastructure.ai_marking" => tr!("Mark AI-generated content"),
        // i18n: Organization settings, name of the infrastructure.immutable_digests control
        "infrastructure.immutable_digests" => tr!("Immutable deployment digests"),
        // i18n: Organization settings, name of the audit.chain_valid control
        "audit.chain_valid" => tr!("Audit log integrity"),
        // i18n: Organization settings, name of the gateway.credential_matches control
        "gateway.credential_matches" => tr!("Exposed gateway credentials"),
        // i18n: Organization settings, name of the members.pending_host_stops control
        "members.pending_host_stops" => tr!("Pending computer shutdowns"),
        // i18n: Organization settings, name of the members.active_owners control
        "members.active_owners" => tr!("Active organization owners"),
        // i18n: Organization settings, name of the invites.inactive_issuers control
        "invites.inactive_issuers" => tr!("Invitations from inactive members"),
        // i18n: Organization settings, name of the mcps.unapproved_servers control
        "mcps.unapproved_servers" => tr!("Unapproved MCP servers"),
        // i18n: Organization settings, name of the budgets.members_without_hard_reservation control
        "budgets.members_without_hard_reservation" => tr!("Members without a hard spending limit"),
        // i18n: Organization settings, name of the auth.oidc.owner_mappings control
        "auth.oidc.owner_mappings" => tr!("OIDC groups granting ownership"),
        // i18n: Organization settings, name of the auth.scim.active_issuer control
        "auth.scim.active_issuer" => tr!("Active SCIM credential issuer"),
        // i18n: Organization settings, name of the attestations.ai_literacy control
        "attestations.ai_literacy" => tr!("AI literacy"),
        // i18n: Organization settings, name of the attestations.ai_disclosure control
        "attestations.ai_disclosure" => tr!("AI disclosure"),
        // i18n: Organization settings, name of the attestations.biometric_notice_applicability control
        "attestations.biometric_notice_applicability" => tr!("Biometric notice applicability"),
        // i18n: Organization settings, name of the attestations.dpia control
        "attestations.dpia" => tr!("Data protection impact assessment"),
        // i18n: Organization settings, name of the attestations.subprocessor_register control
        "attestations.subprocessor_register" => tr!("Subprocessor register"),
        // i18n: Organization settings, name of the attestations.retention_schedule control
        "attestations.retention_schedule" => tr!("Data retention schedule"),
        // i18n: Organization settings, name of the attestations.soa control
        "attestations.soa" => tr!("Statement of Applicability"),
        // i18n: Organization settings, name of the attestations.ai_impact_assessment control
        "attestations.ai_impact_assessment" => tr!("AI impact assessment"),
        // i18n: Organization settings, name of the attestations.quality_management_review control
        "attestations.quality_management_review" => tr!("Quality management review"),
        // i18n: Organization settings, name of the attestations.environmental_aspects control
        "attestations.environmental_aspects" => tr!("Environmental aspects"),
        // i18n: Organization settings, name of the attestations.access_review control
        "attestations.access_review" => tr!("Access review"),
        _ => scoped_title(key),
    }
}

fn scoped_title(key: &str) -> String {
    // IDs can contain dots. Match only the fixed prefix and suffix.
    let id = |prefix: &str, suffix: &str| {
        key.strip_prefix(prefix)?
            .strip_suffix(suffix)
            .filter(|s| !s.is_empty())
    };
    if let Some(target) = id("mcps.", ".requires_approval_tools") {
        // i18n: Organization settings, name of the mcps.*.requires_approval_tools control with its target ID
        return tr!("MCP tool approvals: {}", target);
    }
    if let Some(target) = id("mcps.", ".https") {
        // i18n: Organization settings, name of the mcps.*.https control with its target ID
        return tr!("MCP server HTTPS: {}", target);
    }
    if let Some(target) = id("budgets.user.", ".enforcement") {
        // i18n: Organization settings, name of the budgets.user.*.enforcement control with its target ID
        return tr!("Member budget enforcement: {}", target);
    }
    if let Some(target) = id("budgets.group.", ".enforcement") {
        // i18n: Organization settings, name of the budgets.group.*.enforcement control with its target ID
        return tr!("Group budget enforcement: {}", target);
    }
    if let Some(target) = id("budgets.user.", ".coverage") {
        // i18n: Organization settings, name of the budgets.user.*.coverage control with its target ID
        return tr!("Member budget coverage: {}", target);
    }
    if let Some(target) = id("managed_hosts.", ".https") {
        // i18n: Organization settings, name of the managed_hosts.*.https control with its target ID
        return tr!("Managed computer HTTPS: {}", target);
    }
    if let Some(target) = id("members.", ".remaining_access") {
        // i18n: Organization settings, name of the members.*.remaining_access control with its target ID
        return tr!("Remaining member access: {}", target);
    }
    if let Some(target) = id("connectors.", ".require_approval_for_writes") {
        // i18n: Organization settings, approval for connector writes
        return tr!("Connector write approval: {}", target);
    }
    if let Some(target) = id("connectors.", ".https") {
        // i18n: Organization settings, security of connector and issuer URLs
        return tr!("Connector HTTPS: {}", target);
    }
    if let Some(target) = id("skills.", ".digest_matches") {
        // i18n: Organization settings, name of the skills.*.digest_matches control with its target ID
        return tr!("Skill content integrity: {}", target);
    }
    if let Some(target) = id("artifact_types.", ".digest_matches") {
        // i18n: Organization settings, template digest compared with the last recorded publication
        return tr!("Shared template integrity: {}", target);
    }
    if let Some(target) = id("front_desks.", ".owner") {
        // i18n: Organization settings, name of the front_desks.*.owner control with its target ID
        return tr!("Front desk ownership: {}", target);
    }
    if let Some(target) = id("groups.", ".data_classification") {
        // i18n: Organization settings, name of the groups.*.data_classification control with its target ID
        return tr!("Group data classification: {}", target);
    }
    if let Some((group, field)) = key
        .strip_prefix("groups.")
        .and_then(|k| k.rsplit_once(".routing."))
    {
        // i18n: Organization settings, the group ID followed by its routing control name
        return tr!("Group {0}: {1}", group, title(&format!("routing.{field}")));
    }
    if let Some(custom) = key.strip_prefix("attestations.custom.") {
        // i18n: Organization settings, a custom attestation identified by a user-defined ID
        return tr!("Custom review: {}", words(custom));
    }
    if key.starts_with("redacted.") {
        // i18n: Organization settings, the server has withheld the target identifier
        return tr!("Protected identifier");
    }
    words(key.strip_prefix("attestations.").unwrap_or(key))
}

fn words(key: &str) -> String {
    let mut words = key
        .split(['.', '_', '-'])
        .filter(|word| !word.is_empty())
        .map(|word| match word {
            "ai" => "AI",
            "scim" => "SCIM",
            "oidc" => "OIDC",
            "url" => "URL",
            "jwks" => "JWKS",
            "uri" => "URI",
            "https" => "HTTPS",
            _ => word,
        })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(first) = words.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if words.is_empty() {
        key.to_owned()
    } else {
        words
    }
}

pub(super) fn severity(s: &str) -> String {
    match s {
        // i18n: Organization settings, high severity for a technical failure
        "high" => tr!("High"),
        // i18n: Organization settings, medium severity for a warning or pending review
        "medium" => tr!("Medium"),
        // i18n: Organization settings, informational severity for an observed control
        "info" => tr!("Informational"),
        _ => words(s),
    }
}

/// A setting's value in a sentence: "off", "on", "30".
pub(super) fn state(v: &Value) -> String {
    match v {
        // i18n: Organization settings, value of a check nothing is known about, in "Now: not known." (lowercase)
        Value::Null => tr!("not known"),
        // i18n: Organization settings, value of a setting that is switched on, in "Now: on." (lowercase)
        Value::Bool(true) => tr!("setting" => "on"),
        // i18n: Organization settings, value of a setting that is switched off, in "Now: off." (lowercase)
        Value::Bool(false) => tr!("setting" => "off"),
        _ => value(v),
    }
}

pub(super) fn value(v: &Value) -> String {
    match v {
        // i18n: Organization settings, no measurement is available for this control
        Value::Null => tr!("No data"),
        // i18n: Organization settings, a control has a positive boolean value
        Value::Bool(true) => tr!("answer" => "Yes"),
        // i18n: Organization settings, a control has a negative boolean value
        Value::Bool(false) => tr!("answer" => "No"),
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Object(_) if v["enforcement"].is_string() => value(&v["enforcement"]),
        // i18n: Organization settings, tool server with no explicit allowlist
        Value::Object(_) if v["unrestricted"] == true => tr!("Unrestricted"),
        Value::Object(_) if v["missing_approvals"].is_number() => {
            // i18n: Organization settings, count of tools lacking approval
            tr!("Missing approvals: {}", value(&v["missing_approvals"]))
        }
        Value::Object(_) if v["active_member"].is_boolean() => {
            // i18n: Organization settings, desk ownership and acceptance
            tr!(
                "Active: {0}. Accepted: {1}",
                value(&v["active_member"]),
                value(&v["accepted"])
            )
        }
        // i18n: Organization settings, unknown structured observation
        Value::Object(_) | Value::Array(_) => tr!("No data"),
        _ => v.to_string(),
    }
}

/// The recorded day. The server keeps it as the start of that day in UTC.
fn recorded_day(v: &Value) -> Option<String> {
    let at = DateTime::from_timestamp_millis(v.as_i64()?)?;
    Some(format::date(language(), at.date_naive()))
}

pub(super) fn current(d: &Diagnostic) -> String {
    let v = &d.current_value;
    if d.organizational {
        if v.is_null() {
            // i18n: Organization settings, the server has no record for this review
            return tr!("No attestation recorded");
        }
        if let (Some(owner), Some(reviewed), Some(expires)) = (
            v["owner"].as_str(),
            recorded_day(&v["reviewed_at_ms"]),
            recorded_day(&v["expires_at_ms"]),
        ) {
            // i18n: Organization settings, a recorded review; {0} is a person, {1} and {2} are dates
            return tr!(
                "Responsible: {0}. Reviewed {1}. Expires {2}.",
                owner,
                reviewed,
                expires
            );
        }
    }
    value(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_keep_exact_ids_and_unknown_controls_are_readable() {
        for (key, label) in [
            ("routing.managed_mode", "Managed model routing"),
            ("routing.allow_raw_models", "Allow direct model selection"),
            ("routing.gateway_url", "Model gateway URL"),
            ("routing.raw_model_grants", "Direct model access grants"),
            (
                "connectors.docs.v2.require_approval_for_writes",
                "Connector write approval: docs.v2",
            ),
            ("connectors.docs.v2.https", "Connector HTTPS: docs.v2"),
            (
                "artifact_types.report.digest_matches",
                "Shared template integrity: report",
            ),
            (
                "policies.require_local_stt",
                "Require local speech transcription",
            ),
            ("policies.data_classification", "Data classification"),
            (
                "mcps.api.v2.requires_approval_tools",
                "MCP tool approvals: api.v2",
            ),
            (
                "budgets.user.aa_bb.example.enforcement",
                "Member budget enforcement: aa_bb.example",
            ),
            (
                "budgets.group.area.1.enforcement",
                "Group budget enforcement: area.1",
            ),
            ("budgets.atomic", "Reserve budget before use"),
            ("members.offboarding_sla_ms", "Time to revoke access (ms)"),
            ("infrastructure.log_retention_days", "Log retention (days)"),
            ("infrastructure.eu_residency", "EU data residency"),
            ("infrastructure.ai_marking", "Mark AI-generated content"),
            (
                "infrastructure.immutable_digests",
                "Immutable deployment digests",
            ),
            (
                "groups.a.b.routing.gateway_url",
                "Group a.b: Model gateway URL",
            ),
            ("attestations.dpia", "Data protection impact assessment"),
            (
                "attestations.custom.supplier_review",
                "Custom review: Supplier review",
            ),
            ("attestations.internal_review", "Internal review"),
            ("extra.new_control", "Extra new control"),
        ] {
            assert_eq!(title(key), label);
        }
    }
}
