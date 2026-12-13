//! The desired profile contains no observations or attestation results.
use org_core::ApiError;
use rusqlite::{Connection, OptionalExtension};
use serde::de::{value::MapAccessDeserializer, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::{fmt, marker::PhantomData};

// Serde also accepts positional arrays for named structs. For a replacement
// operation, accepting [] as an empty object could silently erase every rule.
#[derive(Clone, Serialize, PartialEq)]
#[serde(transparent)]
pub(super) struct Object<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Named<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Named<T> {
            type Value = Object<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object with named fields")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(Named(PhantomData))
    }
}

pub(super) const PACKS: &[&str] = &[
    "eu_ai_act",
    "gdpr",
    "iso_27001",
    "iso_42001",
    "iso_9001",
    "iso_14001",
    "soc2",
];

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub frameworks: Vec<String>,
    pub custom_rules: Rules,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    frameworks: Vec<String>,
    #[serde(default, deserialize_with = "present")]
    custom_rules: Option<Object<Rules>>,
}

// Explicit null is an error. Omission leaves the selected organization's rules alone.
fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub(super) struct Rules {
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub min_log_retention_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub retention_clause: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_offboarding_sla_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_eu_residency: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_local_stt: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_ai_marking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_tool_write_approval: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_atomic_budget: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub require_immutable_digests: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attestations: Vec<Object<Gate>>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Gate {
    pub id: String,
    pub clause: String,
}

pub(super) fn label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && s.trim() == s && !s.chars().any(char::is_control)
}

fn invalid() -> ApiError {
    ApiError::bad_request(
        "invalid_profile",
        "check frameworks, thresholds and attestation definitions",
    )
}

impl Profile {
    pub fn read(conn: &Connection) -> Result<Self, ApiError> {
        let raw: Option<String> = conn
            .query_row(
                "SELECT profile_json FROM compliance_profile WHERE singleton=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else {
            return Ok(Self::default());
        };
        let p: Self = serde_json::from_str(&raw)?;
        p.validate()?;
        Ok(p)
    }

    pub fn updated(&self, update: Update) -> Result<Self, ApiError> {
        let next = Self {
            frameworks: update.frameworks,
            custom_rules: update
                .custom_rules
                .map(|o| o.0)
                .unwrap_or_else(|| self.custom_rules.clone()),
        };
        next.validate()?;
        Ok(next)
    }

    fn validate(&self) -> Result<(), ApiError> {
        let mut names = HashSet::new();
        let r = &self.custom_rules;
        if self
            .frameworks
            .iter()
            .any(|name| !PACKS.contains(&name.as_str()) || !names.insert(name))
            || r.min_log_retention_days.is_some_and(|days| days <= 0)
            || r.require_offboarding_sla_ms.is_some_and(|ms| ms <= 0)
            || r.retention_clause
                .as_deref()
                .is_some_and(|s| !label(s) || r.min_log_retention_days.is_none())
        {
            return Err(invalid());
        }
        let mut ids = HashSet::new();
        for Object(gate) in &r.attestations {
            if gate.id.is_empty()
                || gate.id.len() > 64
                || !gate.id.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                })
                || !ids.insert(&gate.id)
                || !label(&gate.clause)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub fn has(&self, pack: &str) -> bool {
        self.frameworks.iter().any(|p| p == pack)
    }

    pub fn gates(&self) -> BTreeMap<String, super::evaluate::Reference<'_>> {
        let mut gates = BTreeMap::new();
        for (pack, key, clause) in [
            (
                "eu_ai_act",
                "ai_literacy",
                "EU AI Act Art. 4 (EU 2026/1744)",
            ),
            (
                "eu_ai_act",
                "ai_disclosure",
                "EU AI Act Art. 50(1), (4), (5)",
            ),
            (
                "eu_ai_act",
                "biometric_notice_applicability",
                "EU AI Act Art. 50(3), (5)",
            ),
            ("gdpr", "dpia", "GDPR Art. 35"),
            ("gdpr", "subprocessor_register", "GDPR Art. 5/28/44"),
            ("gdpr", "retention_schedule", "GDPR Art. 5(1)(e)"),
            ("iso_27001", "soa", "ISO 27001 6.1.3(d)"),
            ("iso_42001", "ai_impact_assessment", "ISO 42001 6.1.4"),
            ("iso_9001", "quality_management_review", "ISO 9001 9.3"),
            ("iso_14001", "environmental_aspects", "ISO 14001 6.1.2"),
            ("soc2", "access_review", "SOC 2 CC6.2/CC6.3"),
        ] {
            if self.has(pack) {
                gates.insert(format!("attestations.{key}"), (pack, clause));
            }
        }
        for Object(gate) in &self.custom_rules.attestations {
            gates.insert(
                format!("attestations.custom.{}", gate.id),
                ("custom", gate.clause.as_str()),
            );
        }
        gates
    }
}
