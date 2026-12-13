//! Server-evaluated organization controls. Only the server determines the
//! applicable requirements and whether a technical change is available.
use super::{OrgApiBuilder, OrgApiRequest};
use serde_json::{Value, json};
use std::collections::HashSet;

pub const FRAMEWORKS: &[(&str, &str)] = &[
    ("eu_ai_act", "EU AI Act"),
    ("gdpr", "GDPR"),
    ("iso_27001", "ISO 27001"),
    ("iso_42001", "ISO 42001"),
    ("iso_9001", "ISO 9001"),
    ("iso_14001", "ISO 14001"),
    ("soc2", "SOC 2"),
];

const REMEDIATE: &str = "/v1/org/compliance/remediate";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Compliant,
    Warning,
    NonCompliant,
    AttestationRequired,
}

#[derive(Debug)]
pub struct Diagnostic {
    pub setting_key: String,
    pub status: Status,
    pub organizational: bool,
    pub current_value: Value,
    pub required_value: Value,
    /// Exact failed references on current servers. Older fixtures sent pack IDs.
    pub violated_frameworks: Vec<String>,
    /// Unique pack IDs associated with this control, including passing checks.
    pub framework_ids: Vec<String>,
    pub clauses: Vec<String>,
    pub severity: String,
    pub remediation_hint: Option<String>,
    pub where_to_change: Option<String>,
    pub action_steps: Option<String>,
    pub example_risk: Option<String>,
    pub example_compliant: Option<String>,
    pub target_tab: Option<String>,
    pub can_remediate: bool,
}

#[derive(Debug)]
pub struct Posture {
    pub org_id: String,
    pub as_of_ms: i64,
    pub frameworks: Vec<String>,
    pub custom_rules: Value,
    /// Raw Org choice, independent of effective group or classification policy.
    pub configured_local_stt: Option<bool>,
    pub diagnostics: Vec<Diagnostic>,
    etag: String,
}

/// Prepared against the exact revision that was displayed, including while
/// the user considers a confirmation. Never take a URL from a diagnostic.
#[derive(Clone, Debug)]
pub struct Write {
    org_id: String,
    etag: String,
    method: &'static str,
    path: &'static str,
    body: Value,
}

impl Write {
    pub fn remediation_key(&self) -> Option<&str> {
        if self.path == REMEDIATE {
            self.body["setting_key"].as_str()
        } else {
            None
        }
    }

    pub fn removes_reviews(&self, before: &Posture) -> bool {
        if self.path != "/v1/org/compliance/frameworks" {
            return false;
        }
        let Some(next) = self.body["frameworks"].as_array() else {
            return false;
        };
        before.diagnostics.iter().any(|d| {
            d.organizational
                && !d.current_value.is_null()
                && d.framework_ids.iter().any(|pack| {
                    before.frameworks.contains(pack) && !next.iter().any(|id| id == pack)
                })
        })
    }

    /// A successful status alone cannot confirm a write. Match the receipt
    /// to the fresh Org snapshot and verify the requested effect.
    pub fn confirmed(&self, receipt: &Value, after: &Posture) -> bool {
        if receipt["ok"] != true
            || receipt["org_id"] != self.org_id
            || after.org_id != self.org_id
            || receipt["etag"] != after.etag
        {
            return false;
        }
        if self.path == "/v1/org/compliance/frameworks" {
            return self.body["frameworks"] == json!(after.frameworks);
        }
        let Some(row) = after
            .diagnostics
            .iter()
            .find(|row| self.body["setting_key"] == row.setting_key)
        else {
            return false;
        };
        if row.status != Status::Compliant {
            return false;
        }
        match self.path {
            REMEDIATE => !row.organizational,
            "/v1/org/compliance/attestations" => {
                row.organizational
                    && ["owner", "reviewed_at_ms", "expires_at_ms"]
                        .iter()
                        .all(|&field| row.current_value[field] == self.body[field])
            }
            _ => false,
        }
    }
}

fn text(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    (!s.trim().is_empty()).then(|| s.to_owned())
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(text).collect()
}

fn unique(mut items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    items.retain(|s| seen.insert(s.clone()));
    items
}

impl Diagnostic {
    fn parse(v: &Value) -> Option<Self> {
        let setting_key = text(&v["setting_key"])?;
        let status = match v["status"].as_str()? {
            "compliant" => Status::Compliant,
            "warning" => Status::Warning,
            "non_compliant" => Status::NonCompliant,
            "attestation_required" => Status::AttestationRequired,
            _ => return None,
        };
        let organizational = match v["control_type"].as_str()? {
            "technical" => false,
            "organizational" => true,
            _ => return None,
        };
        let clauses = unique(strings(&v["clauses"])?);
        let violated_frameworks = strings(&v["violated_frameworks"])?;
        // Only old fixtures lack framework_ids. Do not present a clause
        // as a framework when the server returned an explicit empty list.
        let framework_ids = match v.get("framework_ids") {
            Some(ids) => strings(ids)?,
            None => violated_frameworks
                .iter()
                .filter(|id| {
                    id.as_str() == "custom" || FRAMEWORKS.iter().any(|(key, _)| *key == id.as_str())
                })
                .cloned()
                .collect(),
        };
        let can_remediate = !organizational
            && matches!(status, Status::Warning | Status::NonCompliant)
            && v["remediation_action"]
                == json!({
                    "method":"POST", "path":REMEDIATE, "body":{"setting_key":setting_key}
                });
        Some(Self {
            setting_key,
            status,
            organizational,
            current_value: v.get("current_value")?.clone(),
            required_value: v.get("required_value")?.clone(),
            violated_frameworks,
            framework_ids: unique(framework_ids),
            clauses,
            severity: text(&v["severity"])?,
            remediation_hint: text(&v["remediation_hint"]),
            where_to_change: text(&v["where_to_change"]),
            action_steps: text(&v["action_steps"]),
            example_risk: text(&v["example_risk"]),
            example_compliant: text(&v["example_compliant"]),
            target_tab: text(&v["target_tab"]).filter(|tab| {
                matches!(
                    tab.as_str(),
                    "routing"
                        | "policies"
                        | "mcp"
                        | "connectors"
                        | "budgets"
                        | "members"
                        | "skills"
                        | "artifacts"
                        | "compliance"
                        | "settings"
                )
            }),
            can_remediate,
        })
    }
}

impl Posture {
    /// The literal configuration revision to send with an editor's If-Match.
    pub fn etag(&self) -> &str {
        &self.etag
    }

    pub fn parse(v: &Value, expected_org: &str) -> Option<Self> {
        let org_id = text(&v["org_id"])?;
        let etag = text(&v["etag"])?;
        if expected_org.trim().is_empty()
            || org_id != expected_org
            || etag.trim() != etag
            || etag == "*"
            || etag.contains(['\r', '\n'])
        {
            return None;
        }
        let profile = &v["profile"];
        let custom_rules = profile.get("custom_rules")?;
        let mut seen = HashSet::new();
        let diagnostics = v["diagnostics"]
            .as_array()?
            .iter()
            .map(|entry| {
                let row = Diagnostic::parse(entry)?;
                seen.insert(row.setting_key.clone()).then_some(row)
            })
            .collect::<Option<Vec<_>>>()?;
        if !custom_rules.is_object() {
            return None;
        }
        Some(Self {
            org_id,
            etag,
            as_of_ms: v["as_of_ms"].as_i64()?,
            frameworks: strings(&profile["frameworks"])?,
            custom_rules: custom_rules.clone(),
            configured_local_stt: v["org_policy"]["require_local_stt"].as_bool(),
            diagnostics,
        })
    }

    fn write(&self, method: &'static str, path: &'static str, body: Value) -> Write {
        Write {
            org_id: self.org_id.clone(),
            etag: self.etag.clone(),
            method,
            path,
            body,
        }
    }

    /// Preserve unrecognized active frameworks from newer servers, and
    /// deliberately omit custom_rules so a checkbox never changes them.
    pub fn set_frameworks(&self, selected: &[&str]) -> Option<Write> {
        let known = |id: &str| FRAMEWORKS.iter().any(|(key, _)| *key == id);
        if selected.iter().any(|id| !known(id)) {
            return None;
        }
        let mut frameworks: Vec<_> = FRAMEWORKS
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| selected.contains(id))
            .collect();
        frameworks.extend(
            self.frameworks
                .iter()
                .map(String::as_str)
                .filter(|id| !known(id)),
        );
        Some(self.write(
            "PUT",
            "/v1/org/compliance/frameworks",
            json!({"frameworks":frameworks}),
        ))
    }

    pub fn remediate(&self, key: &str) -> Option<Write> {
        self.diagnostics
            .iter()
            .find(|d| d.setting_key == key && d.can_remediate)?;
        Some(self.write("POST", REMEDIATE, json!({"setting_key":key})))
    }

    pub fn attest(
        &self,
        key: &str,
        owner: &str,
        reviewed_at_ms: i64,
        expires_at_ms: i64,
    ) -> Option<Write> {
        self.diagnostics
            .iter()
            .find(|d| d.setting_key == key && d.organizational)?;
        let owner = owner.trim();
        if owner.is_empty() || reviewed_at_ms <= 0 || expires_at_ms <= reviewed_at_ms {
            return None;
        }
        Some(self.write("POST", "/v1/org/compliance/attestations", json!({
            "setting_key":key, "owner":owner, "reviewed_at_ms":reviewed_at_ms, "expires_at_ms":expires_at_ms
        })))
    }
}

impl OrgApiBuilder {
    pub fn compliance_posture(&self) -> Option<OrgApiRequest> {
        self.console_request("GET", "/v1/org/compliance/posture", None, None)
    }

    pub fn compliance_write(&self, org_id: &str, change: Write) -> Option<OrgApiRequest> {
        if org_id.trim().is_empty() || change.org_id != org_id {
            return None;
        }
        let mut req = self.console_request(change.method, change.path, None, Some(change.body))?;
        // The posture supplies the complete opaque header value, including
        // any quotes. Never synthesize it from the numeric revision.
        req.headers.push(("If-Match".into(), change.etag));
        Some(req)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot() -> Value {
        json!({
            "org_id":"team","as_of_ms":5000,"etag":"\"v1\"",
            "profile":{"frameworks":["gdpr","additional"],"custom_rules":{"access":{"enabled":true}}},
            "diagnostics":[
                {"setting_key":"access","status":"non_compliant","control_type":"technical",
                 "current_value":false,"required_value":true,"severity":"high",
                 "violated_frameworks":["gdpr"],"clauses":["section 1"],
                 "remediation_action":{"method":"POST","path":REMEDIATE,"body":{"setting_key":"access"}}},
                {"setting_key":"review","status":"attestation_required","control_type":"organizational",
                 "current_value":null,"required_value":{"review":true},"severity":"medium",
                 "violated_frameworks":[],"clauses":[],"remediation_action":null}
            ]
        })
    }

    #[test]
    fn optional_guidance_only_links_known_editors() {
        let mut row = snapshot()["diagnostics"][0].clone();
        assert!(Diagnostic::parse(&row).unwrap().target_tab.is_none());
        row["target_tab"] = json!("unknown");
        assert!(Diagnostic::parse(&row).unwrap().target_tab.is_none());
        row["target_tab"] = json!("policies");
        row["action_steps"] = json!("Set to internal.");
        let parsed = Diagnostic::parse(&row).unwrap();
        assert_eq!(parsed.target_tab.as_deref(), Some("policies"));
        assert_eq!(parsed.action_steps.as_deref(), Some("Set to internal."));
    }

    #[test]
    fn framework_ids_and_clause_references_are_distinct_and_stable() {
        let mut v = snapshot()["diagnostics"][0].clone();
        assert_eq!(Diagnostic::parse(&v).unwrap().framework_ids, ["gdpr"]);
        v["violated_frameworks"] = json!(["GDPR Art. 32", "ISO 27001 A.8.15"]);
        v["clauses"] = json!(["GDPR Art. 32", "ISO 27001 A.8.15", "GDPR Art. 32"]);
        assert!(Diagnostic::parse(&v).unwrap().framework_ids.is_empty());
        v["framework_ids"] = json!(["gdpr", "iso_27001", "gdpr"]);
        let d = Diagnostic::parse(&v).unwrap();
        assert_eq!(d.framework_ids, ["gdpr", "iso_27001"]);
        assert_eq!(d.clauses, ["GDPR Art. 32", "ISO 27001 A.8.15"]);
        v["framework_ids"] = json!([]);
        v["violated_frameworks"] = json!(["gdpr"]);
        assert!(Diagnostic::parse(&v).unwrap().framework_ids.is_empty());
    }

    #[test]
    fn stored_policy_is_independent_of_the_effective_setting_and_pack_selection() {
        let mut v = snapshot();
        assert_eq!(Posture::parse(&v, "team").unwrap().etag(), "\"v1\"");
        assert_eq!(
            Posture::parse(&v, "team").unwrap().configured_local_stt,
            None
        );
        v["diagnostics"] = json!([]);
        for flag in [true, false] {
            v["org_policy"] = json!({"require_local_stt":flag});
            assert_eq!(
                Posture::parse(&v, "team").unwrap().configured_local_stt,
                Some(flag)
            );
        }
    }

    #[test]
    fn disabling_a_pack_with_a_recorded_review_requires_confirmation() {
        let mut v = snapshot();
        let review = &mut v["diagnostics"][1];
        review["current_value"] = json!({"owner":"Review team"});
        review["framework_ids"] = json!(["gdpr"]);
        let p = Posture::parse(&v, "team").unwrap();
        assert!(p.set_frameworks(&[]).unwrap().removes_reviews(&p));
        assert!(
            !p.set_frameworks(&["gdpr", "soc2"])
                .unwrap()
                .removes_reviews(&p)
        );
        assert_eq!(
            p.remediate("access").unwrap().remediation_key(),
            Some("access")
        );
        assert_eq!(p.set_frameworks(&[]).unwrap().remediation_key(), None);
        v["diagnostics"][1]["framework_ids"] = json!(["custom"]);
        let p = Posture::parse(&v, "team").unwrap();
        assert!(!p.set_frameworks(&[]).unwrap().removes_reviews(&p));
    }

    #[test]
    fn preserves_custom_rules_and_additional_frameworks() {
        let p = Posture::parse(&snapshot(), "team").unwrap();
        assert_eq!(p.custom_rules["access"]["enabled"], true);
        assert_eq!(p.diagnostics[1].current_value, Value::Null);
        assert_eq!(p.diagnostics[1].required_value, json!({"review":true}));
        let api = OrgApiBuilder::new("https://org.test/prefix/", "token");
        assert!(
            OrgApiBuilder::new("https://org.test", "")
                .compliance_posture()
                .is_none()
        );
        let req = api
            .compliance_write("team", p.set_frameworks(&["soc2", "soc2"]).unwrap())
            .unwrap();
        assert_eq!(req.body, Some(json!({"frameworks":["soc2","additional"]})));
        assert!(
            api.compliance_write("other", p.set_frameworks(&[]).unwrap())
                .is_none()
        );
        assert!(p.set_frameworks(&["unknown"]).is_none());
        assert_eq!(
            p.set_frameworks(&[]).unwrap().body,
            json!({"frameworks":["additional"]})
        );
    }

    #[test]
    fn carries_manual_hints_and_copies_the_literal_revision_on_every_write() {
        let api = OrgApiBuilder::new("https://org.test", "token");
        let mut v = snapshot();
        v["diagnostics"][1]["remediation_hint"] = json!("Record the completed review.");
        v["diagnostics"][1]["framework_ids"] = json!(["custom"]);
        for etag in ["opaque:v2-B", "\"version:42\""] {
            v["etag"] = json!(etag);
            let p = Posture::parse(&v, "team").unwrap();
            assert_eq!(
                p.diagnostics[1].remediation_hint.as_deref(),
                Some("Record the completed review.")
            );
            assert_eq!(p.diagnostics[1].framework_ids, ["custom"]);
            assert!(p.diagnostics[0].remediation_hint.is_none());
            assert!(!p.diagnostics[1].can_remediate);
            for write in [
                p.set_frameworks(&[]),
                p.remediate("access"),
                p.attest("review", "Lee", 1, 2),
            ] {
                let req = api.compliance_write("team", write.unwrap()).unwrap();
                let matches: Vec<_> = req
                    .headers
                    .iter()
                    .filter(|(name, _)| name == "If-Match")
                    .map(|(_, value)| value.as_str())
                    .collect();
                assert_eq!(matches, [etag]);
            }
        }
    }

    #[test]
    fn rejects_wrong_org_missing_revision_unknown_status_and_ambiguous_keys() {
        assert!(Posture::parse(&snapshot(), "elsewhere").is_none());
        assert!(Posture::parse(&snapshot(), "").is_none());
        let p = Posture::parse(&snapshot(), "team").unwrap();
        let api = OrgApiBuilder::new("https://org.test", "token");
        assert!(
            api.compliance_write("", p.set_frameworks(&[]).unwrap())
                .is_none()
        );
        for tag in ["", "*", "bad\nvalue"] {
            let mut v = snapshot();
            v["etag"] = json!(tag);
            assert!(Posture::parse(&v, "team").is_none());
        }
        let mut v = snapshot();
        v["diagnostics"][0]["status"] = json!("unknown");
        assert!(Posture::parse(&v, "team").is_none());
        let mut v = snapshot();
        v["diagnostics"][0]["setting_key"] = json!("review");
        assert!(Posture::parse(&v, "team").is_none());
    }

    #[test]
    fn only_exact_technical_actions_are_offered() {
        let p = Posture::parse(&snapshot(), "team").unwrap();
        assert!(p.remediate("access").is_some());
        assert!(p.remediate("review").is_none());
        assert!(p.remediate("other").is_none());
        for action in [
            Value::Null,
            json!({"method":"DELETE","path":REMEDIATE,"body":{"setting_key":"access"}}),
            json!({"method":"POST","path":"/other","body":{"setting_key":"access"}}),
            json!({"method":"POST","path":REMEDIATE,"body":{"setting_key":"other"}}),
            json!({"method":"POST","path":REMEDIATE,"body":{"setting_key":"access","extra":true}}),
        ] {
            let mut v = snapshot();
            v["diagnostics"][0]["remediation_action"] = action;
            assert!(
                Posture::parse(&v, "team")
                    .unwrap()
                    .remediate("access")
                    .is_none()
            );
        }
        let mut v = snapshot();
        v["diagnostics"][0]["control_type"] = json!("organizational");
        assert!(
            Posture::parse(&v, "team")
                .unwrap()
                .remediate("access")
                .is_none()
        );
    }

    #[test]
    fn attests_only_organizational_controls_with_an_owner_and_ordered_dates() {
        let p = Posture::parse(&snapshot(), "team").unwrap();
        assert!(p.attest("access", "Lee", 1, 2).is_none());
        assert!(p.attest("review", "   ", 1, 2).is_none());
        assert!(p.attest("review", "Lee", 2, 2).is_none());
        assert!(p.attest("review", "Lee", 2, 1).is_none());
        assert_eq!(
            p.attest("review", " Lee ", 1, 2).unwrap().body,
            json!({
                "setting_key":"review","owner":"Lee","reviewed_at_ms":1,"expires_at_ms":2
            })
        );
    }
}
