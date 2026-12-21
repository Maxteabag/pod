//! Evidence travels with the proof. Trust anchors, challenge and key come from the verifier.
mod snp;
mod vcek;

use crate::{Error, Result, skr};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};

pub use snp::SnpReport;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttestationProvider {
    AmdSevSnp,
    AzureMaa,
}

/// Enroll one provider per workload. Never select a policy from untrusted evidence.
pub enum AttestationPolicy {
    AmdSevSnp {
        ark_sha256: [u8; 32],
        measurement: [u8; 48],
        min_guest_svn: u32,
        /// Milan/Genoa ABI byte order, compared component by component.
        min_tcb: [u8; 8],
    },
    AzureMaa {
        issuer: String,
        key: skr::MaaKey,
        policy: skr::Policy,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttestationProofBundle {
    pub version: u8,
    pub challenge_nonce: [u8; 32],
    pub tunnel_pubkey: [u8; 32],
    pub evidence: Evidence,
}

/// SNP binary fields are base64url without padding. Certificates use DER.
#[derive(Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "snake_case", deny_unknown_fields)]
pub enum Evidence {
    AmdSevSnp {
        report: String,
        vcek: String,
        ask: String,
        ark: String,
    },
    AzureMaa {
        jwt: String,
    },
}

pub struct VerifiedAttestation {
    report: Option<SnpReport>,
    tunnel_pubkey: [u8; 32],
}

impl VerifiedAttestation {
    pub fn provider(&self) -> AttestationProvider {
        match self.report {
            Some(_) => AttestationProvider::AmdSevSnp,
            None => AttestationProvider::AzureMaa,
        }
    }

    pub fn report(&self) -> Option<&SnpReport> {
        self.report.as_ref()
    }

    pub fn tunnel_pubkey(&self) -> &[u8; 32] {
        &self.tunnel_pubkey
    }
}

/// Exact runtime_data bytes for the ACI attestation sidecar (before standard Base64).
pub fn maa_runtime_data(nonce: &[u8; 32], public: &[u8; 32]) -> Vec<u8> {
    format!(
        r#"{{"pod_tunnel_v1":"{}{}"}}"#,
        URL_SAFE_NO_PAD.encode(nonce),
        URL_SAFE_NO_PAD.encode(public)
    )
    .into_bytes()
}

impl AttestationPolicy {
    pub fn verify(
        &self,
        proof: &AttestationProofBundle,
        nonce: &[u8; 32],
        public: &[u8; 32],
    ) -> Result<VerifiedAttestation> {
        if proof.version != 1
            || nonce == &[0; 32]
            || public == &[0; 32]
            || proof.challenge_nonce != *nonce
            || proof.tunnel_pubkey != *public
        {
            return Err(Error::Policy);
        }
        let mut binding = [0; 64];
        binding[..32].copy_from_slice(nonce);
        binding[32..].copy_from_slice(public);
        let report = match (self, &proof.evidence) {
            (
                Self::AmdSevSnp {
                    ark_sha256,
                    measurement,
                    min_guest_svn,
                    min_tcb,
                },
                Evidence::AmdSevSnp {
                    report,
                    vcek,
                    ask,
                    ark,
                },
            ) => {
                let bytes = decode(report)?;
                let parsed = SnpReport::parse(&bytes)?;
                vcek::authenticate(
                    &bytes,
                    &parsed,
                    &decode(vcek)?,
                    &decode(ask)?,
                    &decode(ark)?,
                    ark_sha256,
                )?;
                parsed.check(&binding, measurement, *min_guest_svn, min_tcb)?;
                Some(parsed)
            }
            (
                Self::AzureMaa {
                    issuer,
                    key,
                    policy,
                },
                Evidence::AzureMaa { jwt },
            ) => {
                if jwt.len() > 65536 || key.kid.is_empty() || !issuer.starts_with("https://") {
                    return Err(Error::Policy);
                }
                key.verify_token(issuer, policy, jwt, &maa_runtime_data(nonce, public))?;
                None
            }
            _ => return Err(Error::Policy),
        };
        Ok(VerifiedAttestation {
            report,
            tunnel_pubkey: *public,
        })
    }
}

fn decode(value: &str) -> Result<Vec<u8>> {
    if value.len() > 65536 {
        return Err(Error::Limit);
    }
    URL_SAFE_NO_PAD.decode(value).map_err(|_| Error::Format)
}

#[cfg(test)]
mod tests;
