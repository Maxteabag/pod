//! Device-only checkpoint KEK custody. Only a sealed request leaves this boundary.
use crate::{
    Error, Result, Secret,
    attestation::{AttestationPolicy, AttestationProofBundle, VerifiedAttestation},
    tunnel::{ClientHandshake, E2eSession, http::Request},
    vault,
};
use serde::{Deserialize, Serialize};

pub struct DeviceRoot(Secret);

impl DeviceRoot {
    /// Supply a dedicated high-entropy key from device storage or a passkey PRF.
    pub fn from_bytes(root: zeroize::Zeroizing<[u8; 32]>) -> Self {
        Self(root)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceWrappedVaultKey {
    version: u8,
    wrapped: Vec<u8>,
}

fn context(host: &str, alias: &str) -> Result<Vec<u8>> {
    if host.is_empty() || host.len() > 64 || alias.is_empty() || alias.len() > 512 {
        return Err(Error::Format);
    }
    let mut aad = b"Pod device checkpoint KEK v1".to_vec();
    aad.push(host.len() as u8);
    aad.extend_from_slice(host.as_bytes());
    aad.extend_from_slice(alias.as_bytes());
    Ok(aad)
}

impl DeviceWrappedVaultKey {
    /// Persist the returned ciphertext before provisioning the first checkpoint.
    pub fn generate(root: &DeviceRoot, host: &str, alias: &str) -> Result<Self> {
        let key = crate::random_secret()?;
        Ok(Self {
            version: 1,
            wrapped: vault::protect(&root.0, &context(host, alias)?, key.as_ref())?,
        })
    }

    /// Encode the paired request inside the very session verified by finish_attested.
    /// A Host adapter must implement this request before device unlock can be enabled.
    pub fn seal_release(
        &self,
        root: &DeviceRoot,
        alias: &str,
        bearer: &str,
        tunnel: &mut AttestedTunnel,
    ) -> Result<Vec<u8>> {
        if self.version != 1 || self.wrapped.len() != 32 + 32 + 16 || bearer.is_empty() {
            return Err(Error::Format);
        }
        let key = vault::unprotect(&root.0, &context(&tunnel.host_id, alias)?, &self.wrapped)?;
        let request = Request {
            method: "POST",
            path: "/e2e/device-key",
            bearer,
            content_type: Some("application/octet-stream"),
            upload_session: None,
            upload_name: None,
            upload_id: None,
        };
        tunnel.session.seal(&request.encode(&key)?)
    }
}

pub struct AttestedTunnel {
    host_id: String,
    session: E2eSession,
    verified: VerifiedAttestation,
}

impl AttestedTunnel {
    pub fn attestation(&self) -> &VerifiedAttestation {
        &self.verified
    }

    pub fn into_session(self) -> E2eSession {
        self.session
    }
}

impl ClientHandshake {
    /// The fresh client X25519 public key at the end of hello is the challenge.
    /// Consume the handshake so exported proofs cannot be used as release capabilities.
    pub fn finish_attested(
        self,
        reply: &[u8],
        policy: &AttestationPolicy,
        proof: &AttestationProofBundle,
    ) -> Result<AttestedTunnel> {
        let (host, nonce) = self.attestation_context()?;
        let host_id = host.to_owned();
        let (public, _) = reply.split_first_chunk::<32>().ok_or(Error::Format)?;
        let verified = policy.verify(proof, nonce, public)?;
        let session = self.finish(reply)?;
        Ok(AttestedTunnel {
            host_id,
            session,
            verified,
        })
    }
}
