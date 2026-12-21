//! Microsoft Confidential ACI SKR sidecar client and MAA release policy.

use std::io::Read;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use ring::digest::{SHA256, digest};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use zeroize::Zeroizing;

use crate::{Error, Result, vault::Kek};

const MAX_RESPONSE: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
pub struct SnpClaims {
    #[serde(rename = "x-ms-attestation-type")]
    kind: String,
    #[serde(rename = "x-ms-sevsnpvm-is-debuggable")]
    debuggable: bool,
    #[serde(rename = "x-ms-sevsnpvm-hostdata")]
    hostdata: String,
}

/// CCE policy digest in canonical lowercase hex, as emitted by Azure C-ACI MAA.
#[derive(Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Policy(String);

impl TryFrom<String> for Policy {
    type Error = Error;

    fn try_from(value: String) -> Result<Self> {
        if value.len() != 64
            || !value
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || value.bytes().all(|c| c == b'0')
        {
            return Err(Error::Policy);
        }
        Ok(Self(value))
    }
}

impl Policy {
    /// Use on already verified claims. Deserialization requires all three claims with exact types.
    pub fn verify(&self, claims: &SnpClaims) -> Result<()> {
        if claims.kind == "sevsnpvm" && !claims.debuggable && claims.hostdata == self.0 {
            Ok(())
        } else {
            Err(Error::Policy)
        }
    }

    /// Configure this as the immutable release policy of the versioned HSM-backed key.
    pub fn release_policy(&self, issuer: &str) -> serde_json::Value {
        json!({
            "anyOf": [{
                "authority": issuer_without_slash(issuer),
                "allOf": [
                    {"claim": "x-ms-attestation-type", "equals": "sevsnpvm"},
                    {"claim": "x-ms-sevsnpvm-is-debuggable", "equals": false},
                    {"claim": "x-ms-sevsnpvm-hostdata", "equals": &self.0}
                ]
            }]
        })
    }
}

/// Operator-pinned MAA RSA signing key. JWT-provided key URLs and certificates are ignored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaaKey {
    pub kid: String,
    pub n: String,
    pub e: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub sidecar: SocketAddr,
    pub maa_endpoint: String,
    pub issuer: String,
    pub akv_endpoint: String,
    pub kid: String,
    pub policy: Policy,
    pub maa_key: MaaKey,
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    kid: String,
    crit: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    exp: u64,
    nbf: u64,
    #[serde(flatten)]
    snp: SnpClaims,
    #[serde(rename = "x-ms-sevsnpvm-reportdata")]
    reportdata: String,
}

impl Config {
    pub fn key_id(&self) -> String {
        format!("https://{}/keys/{}", self.akv_endpoint, self.kid)
    }

    /// The sidecar initiates a second, fresh attestation bound to its own RSA release key.
    /// The vault must enforce the same policy on that attestation independently.
    pub fn release(&self) -> Result<Kek> {
        self.validate()?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(TIMEOUT))
            .build()
            .into();
        let challenge = URL_SAFE_NO_PAD.encode(crate::random::<32>()?);
        let data = serde_json::to_vec(&json!({"pod_skr_challenge": &challenge}))
            .map_err(|_| Error::Format)?;
        let token: Attested = self.post(
            &agent,
            "attest/maa",
            &AttestRequest {
                maa_endpoint: &self.maa_endpoint,
                runtime_data: STANDARD.encode(&data),
            },
        )?;
        self.maa_key
            .verify_token(&self.issuer, &self.policy, &token.token, &data)?;
        let released: Released = self.post(
            &agent,
            "key/release",
            &ReleaseRequest {
                maa_endpoint: &self.maa_endpoint,
                akv_endpoint: &self.akv_endpoint,
                kid: &self.kid,
            },
        )?;
        let jwk: Jwk = serde_json::from_str(&released.key.0).map_err(|_| Error::Sidecar)?;
        jwk.kek(&self.akv_endpoint, &self.kid)
    }

    fn validate(&self) -> Result<()> {
        let Some(version) = self.kid.split('/').next_back() else {
            return Err(Error::Policy);
        };
        let mut components = self.kid.split('/');
        let versioned = components.next().is_some_and(|name| {
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }) && components.next() == Some(version)
            && components.next().is_none()
            && version.len() == 32
            && version.bytes().all(|b| b.is_ascii_hexdigit());
        if !self.sidecar.ip().is_loopback()
            || !versioned
            || !hostname(&self.maa_endpoint, ".attest.azure.net")
            || !(hostname(&self.akv_endpoint, ".vault.azure.net")
                || hostname(&self.akv_endpoint, ".managedhsm.azure.net"))
        {
            return Err(Error::Policy);
        }
        let issuer = url::Url::parse(&self.issuer).map_err(|_| Error::Policy)?;
        if issuer.scheme() != "https"
            || issuer.host_str() != Some(&self.maa_endpoint)
            || issuer.port().is_some()
            || !issuer.username().is_empty()
            || issuer.password().is_some()
            || issuer.path() != "/"
            || issuer.query().is_some()
            || issuer.fragment().is_some()
            || issuer_without_slash(&self.issuer).strip_prefix("https://")
                != Some(self.maa_endpoint.as_str())
        {
            return Err(Error::Policy);
        }
        Ok(())
    }

    fn post<T: DeserializeOwned>(
        &self,
        agent: &ureq::Agent,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T> {
        let mut response = match agent
            .post(format!("http://{}/{path}", self.sidecar))
            .send_json(body)
        {
            Ok(response) if response.status().is_success() => response,
            Err(ureq::Error::StatusCode(403)) => return Err(Error::ReleaseDenied),
            _ => return Err(Error::Sidecar),
        };
        let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_RESPONSE as usize + 1));
        response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE)
            .reader()
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Sidecar)?;
        serde_json::from_slice(&bytes).map_err(|_| Error::Sidecar)
    }
}

impl MaaKey {
    pub(crate) fn verify_token(
        &self,
        issuer: &str,
        policy: &Policy,
        token: &str,
        runtime_data: &[u8],
    ) -> Result<()> {
        let (signed, signature) = token.rsplit_once('.').ok_or(Error::Authentication)?;
        let (header, payload) = signed.split_once('.').ok_or(Error::Authentication)?;
        let header: Header =
            serde_json::from_slice(&decode(header)?).map_err(|_| Error::Authentication)?;
        if header.alg != "RS256" || header.kid != self.kid || header.crit.is_some() {
            return Err(Error::Authentication);
        }
        let key = RsaPublicKeyComponents {
            n: decode(&self.n)?,
            e: decode(&self.e)?,
        };
        key.verify(
            &RSA_PKCS1_2048_8192_SHA256,
            signed.as_bytes(),
            &decode(signature)?,
        )
        .map_err(|_| Error::Authentication)?;
        let claims: Claims =
            serde_json::from_slice(&decode(payload)?).map_err(|_| Error::Policy)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Policy)?
            .as_secs();
        policy.verify_claims(issuer, &claims, now, runtime_data)
    }
}

impl Policy {
    fn verify_claims(
        &self,
        issuer: &str,
        claims: &Claims,
        now: u64,
        runtime_data: &[u8],
    ) -> Result<()> {
        let mut reportdata = String::with_capacity(128);
        for byte in digest(&SHA256, runtime_data)
            .as_ref()
            .iter()
            .copied()
            .chain([0; 32])
        {
            use std::fmt::Write;
            write!(reportdata, "{byte:02x}").map_err(|_| Error::Policy)?;
        }
        if issuer_without_slash(&claims.iss) != issuer_without_slash(issuer)
            || claims.nbf > now
            || now >= claims.exp
            || !claims.reportdata.eq_ignore_ascii_case(&reportdata)
        {
            return Err(Error::Policy);
        }
        self.verify(&claims.snp)
    }
}

fn hostname(value: &str, suffix: &str) -> bool {
    value.len() <= 253
        && value.strip_suffix(suffix).is_some_and(|prefix| {
            prefix.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
        })
}

fn issuer_without_slash(issuer: &str) -> &str {
    issuer.strip_suffix('/').unwrap_or(issuer)
}

fn decode(text: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| Error::Authentication)
}

#[derive(Serialize)]
struct AttestRequest<'a> {
    maa_endpoint: &'a str,
    runtime_data: String,
}

#[derive(Deserialize)]
struct Attested {
    token: String,
}

#[derive(Serialize)]
struct ReleaseRequest<'a> {
    maa_endpoint: &'a str,
    akv_endpoint: &'a str,
    kid: &'a str,
}

#[derive(Deserialize)]
struct Released {
    key: SecretString,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    n: Option<String>,
    e: Option<String>,
    k: Option<SecretString>,
    d: Option<SecretString>,
    p: Option<SecretString>,
    q: Option<SecretString>,
    // CRT parameters are unused and discarded by deserialization.
}

// A field owns its zeroizing string even if deserialization of another field fails.
#[derive(Deserialize)]
#[serde(from = "String")]
struct SecretString(Zeroizing<String>);

impl From<String> for SecretString {
    fn from(component: String) -> Self {
        Self(Zeroizing::new(component))
    }
}

impl SecretString {
    fn decode(&self, min_len: usize) -> Result<Zeroizing<Vec<u8>>> {
        let mut bytes = Zeroizing::new(vec![0; base64::decoded_len_estimate(self.0.len())]);
        let len = URL_SAFE_NO_PAD
            .decode_slice(self.0.as_bytes(), &mut bytes)
            .map_err(|_| Error::Policy)?;
        bytes.truncate(len);
        if bytes.len() < min_len || bytes.first() == Some(&0) {
            return Err(Error::Policy);
        }
        Ok(bytes)
    }
}

impl Jwk {
    fn kek(&self, endpoint: &str, kid: &str) -> Result<Kek> {
        match self.kty.as_str() {
            "oct" => self.oct_kek(),
            "RSA" => self.derive_rsa_kek(endpoint, kid).map(Kek::from_bytes),
            _ => Err(Error::Policy),
        }
    }

    fn oct_kek(&self) -> Result<Kek> {
        let mut key = Zeroizing::new([0; 32]);
        let k = self.k.as_ref().ok_or(Error::Policy)?;
        let len = URL_SAFE_NO_PAD
            .decode_slice(k.0.as_bytes(), key.as_mut())
            .map_err(|_| Error::Policy)?;
        if len != key.len() {
            return Err(Error::Policy);
        }
        Ok(Kek::from_bytes(key))
    }

    fn derive_rsa_kek(&self, endpoint: &str, kid: &str) -> Result<crate::Secret> {
        let public = |component: Option<&str>| {
            URL_SAFE_NO_PAD
                .decode(component.ok_or(Error::Policy)?)
                .map_err(|_| Error::Policy)
        };
        let n = public(self.n.as_deref())?;
        let e = public(self.e.as_deref())?;
        if n.len() < 256
            || n[0] == 0
            || (n.len() == 256 && n[0] < 0x80)
            || e.is_empty()
            || e[0] == 0
            || e[e.len() - 1] & 1 == 0
            || e == [1]
        {
            return Err(Error::Policy);
        }
        let d = self.d.as_ref().ok_or(Error::Policy)?.decode(256)?;
        let p = self.p.as_ref().ok_or(Error::Policy)?.decode(128)?;
        let q = self.q.as_ref().ok_or(Error::Policy)?.decode(128)?;
        let mut material = Zeroizing::new(Vec::with_capacity(12 + d.len() + p.len() + q.len()));
        for component in [d, p, q] {
            let len = u32::try_from(component.len()).map_err(|_| Error::Policy)?;
            material.extend_from_slice(&len.to_be_bytes());
            material.extend_from_slice(&component);
        }
        crate::derive(
            b"clarp-e2e-skr-rsa-v1",
            &material,
            &[b"kek", endpoint.as_bytes(), kid.as_bytes()],
        )
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const MAA: &str = "sharedweu.weu.attest.azure.net";
    const ISSUER: &str = "https://sharedweu.weu.attest.azure.net";
    const VAULT: &str = "privacy.vault.azure.net";
    const KID: &str = "pod-test/58e134f16bc6343d34f6d134ad165c59";
    const RSA: &str = include_str!("../tests/fixtures/skr-rsa2048.json");

    fn config() -> Config {
        Config {
            sidecar: "127.0.0.1:8080".parse().unwrap(),
            maa_endpoint: MAA.into(),
            issuer: format!("{ISSUER}/"),
            akv_endpoint: VAULT.into(),
            kid: KID.into(),
            policy: Policy::try_from("ab".repeat(32)).unwrap(),
            maa_key: MaaKey {
                kid: String::new(),
                n: String::new(),
                e: String::new(),
            },
        }
    }

    #[test]
    fn accepts_only_azure_vault_hosts_and_pinned_maa_origin() {
        let mut config = config();
        config.validate().unwrap();
        config.akv_endpoint = "privacy.managedhsm.azure.net".into();
        config.validate().unwrap();
        for endpoint in [
            "vault.azure.net",
            "privacy.vault.azure.net.example.org",
            "example.org",
            "https://privacy.vault.azure.net",
            "privacy.vault.azure.net:443",
        ] {
            config.akv_endpoint = endpoint.into();
            assert!(matches!(config.validate(), Err(Error::Policy)));
        }
        config.akv_endpoint = VAULT.into();
        for issuer in [
            "http://sharedweu.weu.attest.azure.net",
            "https://another.weu.attest.azure.net",
            "https://sharedweu.weu.attest.azure.net/other",
        ] {
            config.issuer = issuer.into();
            assert!(matches!(config.validate(), Err(Error::Policy)));
        }
        config.issuer = ISSUER.into();
        config.sidecar = "192.0.2.1:8080".parse().unwrap();
        assert!(matches!(config.validate(), Err(Error::Policy)));
        config.sidecar = "127.0.0.1:8080".parse().unwrap();
        config.kid = "pod-test".into();
        assert!(matches!(config.validate(), Err(Error::Policy)));
    }

    #[test]
    fn rsa_kek_matches_hkdf_vector_and_is_bound_to_vault_and_key_version() {
        // Generated test-only 2048-bit key. Compare to an independently computed HKDF.
        let jwk: Jwk = serde_json::from_str(RSA).unwrap();
        let key = jwk.derive_rsa_kek(VAULT, KID).unwrap();
        let expected = [
            0x0d, 0x3e, 0xe8, 0xf7, 0xff, 0x2d, 0x86, 0x1e, 0x82, 0x29, 0xf5, 0x03, 0x41, 0x38,
            0xbe, 0x84, 0xfd, 0x5f, 0x51, 0xf5, 0x42, 0x4e, 0x09, 0xb0, 0x8d, 0xc6, 0xb8, 0xc0,
            0xe3, 0xac, 0xb9, 0x68,
        ];
        assert_eq!(*key, expected);
        assert_ne!(
            *jwk.derive_rsa_kek("other.vault.azure.net", KID).unwrap(),
            expected
        );
        assert_ne!(
            *jwk.derive_rsa_kek(VAULT, "pod-test/68e134f16bc6343d34f6d134ad165c59")
                .unwrap(),
            expected
        );
    }

    #[test]
    fn rejects_public_only_rsa_and_each_short_component() {
        let mut public: Jwk = serde_json::from_str(RSA).unwrap();
        public.d = None;
        public.p = None;
        public.q = None;
        assert!(matches!(public.kek(VAULT, KID), Err(Error::Policy)));

        for (name, length) in [("n", 255), ("d", 255), ("p", 127), ("q", 127)] {
            let mut fixture: serde_json::Value = serde_json::from_str(RSA).unwrap();
            fixture[name] = json!(URL_SAFE_NO_PAD.encode(vec![0x80; length]));
            let jwk: Jwk = serde_json::from_value(fixture).unwrap();
            assert!(matches!(jwk.kek(VAULT, KID), Err(Error::Policy)));
        }
    }

    #[test]
    fn accepts_existing_octet_jwk_format() {
        let fixture = json!({"kty": "oct", "k": URL_SAFE_NO_PAD.encode([42; 32])});
        let jwk: Jwk = serde_json::from_value(fixture).unwrap();
        assert!(jwk.kek("privacy.managedhsm.azure.net", KID).is_ok());
    }

    #[test]
    fn accepts_maa_claims_and_rejects_mismatched_evidence() {
        let config = config();
        let valid = json!({
            "iss": ISSUER, "nbf": 99, "exp": 101,
            "x-ms-attestation-type": "sevsnpvm",
            "x-ms-compliance-status": "azure-compliant-uvm",
            "x-ms-sevsnpvm-is-debuggable": false,
            "x-ms-sevsnpvm-hostdata": "ab".repeat(32),
            "x-ms-sevsnpvm-reportdata": format!(
                "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD{}",
                "00".repeat(32)
            )
        });
        let verify = |value| {
            let claims = serde_json::from_value(value).unwrap();
            config
                .policy
                .verify_claims(&config.issuer, &claims, 100, b"abc")
        };
        verify(valid.clone()).unwrap();
        for (name, invalid) in [
            ("iss", json!("https://another.weu.attest.azure.net")),
            ("nbf", json!(101)),
            ("exp", json!(100)),
            ("x-ms-sevsnpvm-is-debuggable", json!(true)),
            ("x-ms-sevsnpvm-hostdata", json!("ac".repeat(32))),
            ("x-ms-sevsnpvm-reportdata", json!("00".repeat(64))),
        ] {
            let mut claims = valid.clone();
            claims[name] = invalid;
            assert!(matches!(verify(claims), Err(Error::Policy)), "{name}");
        }
    }
}
