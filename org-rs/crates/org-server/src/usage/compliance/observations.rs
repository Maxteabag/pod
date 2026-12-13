//! A collector outside the Org API can report infrastructure the database cannot see.
//! Only the operator configures the trust root. No rule or user attestation supplies facts.
use org_core::{canonical_json_bytes, OrgSigningKey};
use serde::{Deserialize, Serialize};
use std::{env, fs, io::Read};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: Observations,
    signature: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observations {
    schema: String,
    org_id: String,
    pub observed_at_ms: i64,
    pub expires_at_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_retention_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eu_residency: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ai_marking: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub immutable_digests: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atomic_budget: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offboarding_sla_ms: Option<i64>,
}

impl Observations {
    pub fn load(org: &str, now: i64) -> Option<Self> {
        let path = env::var_os("POD_ORG_COMPLIANCE_EVIDENCE_FILE")?;
        let key = env::var("POD_ORG_COMPLIANCE_COLLECTOR_KEY").ok()?;
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > 65536 {
            return None;
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(65537)
            .read_to_end(&mut bytes)
            .ok()?;
        Self::verify(&bytes, &key, org, now)
    }

    fn verify(bytes: &[u8], key: &str, org: &str, now: i64) -> Option<Self> {
        let Envelope { payload, signature } = serde_json::from_slice(bytes).ok()?;
        let message = canonical_json_bytes(&serde_json::to_value(&payload).ok()?);
        (payload.schema == "pod.infrastructure/1"
            && payload.org_id == org
            && payload.observed_at_ms > 0
            && payload.observed_at_ms <= now
            && now < payload.expires_at_ms
            && payload.log_retention_days.is_none_or(|n| n >= 0)
            && payload.offboarding_sla_ms.is_none_or(|n| n >= 0)
            && OrgSigningKey::verify_b64(key, &message, &signature))
        .then_some(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn collector_must_be_trusted_fresh_and_bound_to_the_organization() {
        let signer = OrgSigningKey::generate_ephemeral().unwrap();
        let key = signer.public_key_b64();
        let data = json!({"schema":"pod.infrastructure/1","org_id":"one",
            "observed_at_ms":100,"expires_at_ms":200,"log_retention_days":30});
        let mut envelope =
            json!({"payload":data,"signature":signer.sign_b64(&canonical_json_bytes(&data))});
        let raw = serde_json::to_vec(&envelope).unwrap();
        let verify = |org, now| Observations::verify(&raw, &key, org, now);
        assert_eq!(verify("one", 100).unwrap().log_retention_days, Some(30));
        assert!(verify("two", 150).is_none());
        assert!(verify("one", 99).is_none());
        assert!(verify("one", 200).is_none());
        assert!(Observations::verify(&raw, "other", "one", 150).is_none());
        envelope["payload"]["log_retention_days"] = json!(365);
        assert!(
            Observations::verify(&serde_json::to_vec(&envelope).unwrap(), &key, "one", 150)
                .is_none()
        );
    }
}
