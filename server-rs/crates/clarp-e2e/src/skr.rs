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

    /// Configure this as the immutable release policy of the versioned Managed HSM key.
    pub fn release_policy(&self, issuer: &str) -> serde_json::Value {
        json!({
            "anyOf": [{
                "authority": issuer,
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
    /// Managed HSM must enforce the same policy on that attestation independently.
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
        self.verify_token(&token.token, &data)?;
        let released: Released = self.post(
            &agent,
            "key/release",
            &ReleaseRequest {
                maa_endpoint: &self.maa_endpoint,
                akv_endpoint: &self.akv_endpoint,
                kid: &self.kid,
            },
        )?;
        let jwk: Jwk = serde_json::from_str(&released.key).map_err(|_| Error::Sidecar)?;
        jwk.kek()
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
            || !hostname(&self.akv_endpoint, ".managedhsm.azure.net")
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
        {
            return Err(Error::Policy);
        }
        Ok(())
    }

    fn verify_token(&self, token: &str, runtime_data: &[u8]) -> Result<()> {
        let (signed, signature) = token.rsplit_once('.').ok_or(Error::Authentication)?;
        let (header, payload) = signed.split_once('.').ok_or(Error::Authentication)?;
        let header: Header =
            serde_json::from_slice(&decode(header)?).map_err(|_| Error::Authentication)?;
        if header.alg != "RS256" || header.kid != self.maa_key.kid || header.crit.is_some() {
            return Err(Error::Authentication);
        }
        let key = RsaPublicKeyComponents {
            n: decode(&self.maa_key.n)?,
            e: decode(&self.maa_key.e)?,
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
        if claims.iss != self.issuer
            || claims.nbf > now
            || now >= claims.exp
            || claims.reportdata != reportdata
        {
            return Err(Error::Policy);
        }
        self.policy.verify(&claims.snp)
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
    key: String,
}

impl Drop for Released {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.key.zeroize();
    }
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    k: String,
}

impl Jwk {
    fn kek(&self) -> Result<Kek> {
        if self.kty != "oct" {
            return Err(Error::Policy);
        }
        let mut key = Zeroizing::new([0; 32]);
        let len = URL_SAFE_NO_PAD
            .decode_slice(&self.k, key.as_mut())
            .map_err(|_| Error::Policy)?;
        if len != key.len() {
            return Err(Error::Policy);
        }
        Ok(Kek::from_bytes(key))
    }
}

impl Drop for Jwk {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.k.zeroize();
    }
}
