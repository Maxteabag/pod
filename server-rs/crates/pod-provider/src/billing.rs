use crate::{Error, Result, valid_id};
use axum::http::HeaderMap;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD as B64},
};
use ring::{hmac, signature};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

pub struct Grant {
    pub user: String,
    pub transaction: String,
    pub micros: i64,
}
pub trait BillingAdapter: Send + Sync {
    fn verify(&self, headers: &HeaderMap, body: &[u8], now: u64) -> Result<Grant>;
}

pub struct Stripe {
    pub secret: Vec<u8>,
    pub live: bool,
}
impl BillingAdapter for Stripe {
    fn verify(&self, headers: &HeaderMap, body: &[u8], now: u64) -> Result<Grant> {
        let header = headers
            .get("stripe-signature")
            .and_then(|v| v.to_str().ok())
            .ok_or(Error::Unauthorized)?;
        let fields = header.split(',').map(str::trim);
        let ts = fields
            .clone()
            .find_map(|s| s.strip_prefix("t="))
            .ok_or(Error::Unauthorized)?;
        if now.abs_diff(ts.parse().map_err(|_| Error::Unauthorized)?) > 300
            || self.secret.is_empty()
        {
            return Err(Error::Unauthorized);
        }
        let message = [ts.as_bytes(), b".", body].concat();
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.secret);
        if !fields.filter_map(|s| s.strip_prefix("v1=")).any(|hex| {
            if hex.len() != 64 || !hex.is_ascii() {
                return false;
            }
            let bytes: std::result::Result<Vec<_>, _> = (0..64)
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
                .collect();
            bytes.is_ok_and(|sig| hmac::verify(&key, &message, &sig).is_ok())
        }) {
            return Err(Error::Unauthorized);
        }
        let event: Value = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
        let obj = &event["data"]["object"];
        if event["type"] != "payment_intent.succeeded"
            || event["livemode"] != self.live
            || obj["currency"] != "usd"
            || obj["status"] != "succeeded"
        {
            return Err(Error::Denied);
        }
        let id = obj["id"]
            .as_str()
            .filter(|id| valid_id(id))
            .ok_or(Error::Invalid)?;
        let user = obj["metadata"]["user_id"].as_str().ok_or(Error::Invalid)?;
        let micros = obj["amount_received"]
            .as_i64()
            .and_then(|c| c.checked_mul(10000))
            .ok_or(Error::Invalid)?;
        Ok(Grant {
            user: user.into(),
            transaction: format!("stripe:{id}"),
            micros,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoreKit {
    pub bundle_id: String,
    /// Uncompressed SEC1 public key of the independently enrolled signing leaf.
    pub signing_key: String,
    /// Standard base64 DER. Without this only sandbox transactions are accepted.
    pub apple_root: Option<String>,
    pub products: HashMap<String, i64>,
}

impl StoreKit {
    fn check_chain(&self, root: &str, header: &Value, key: &[u8]) -> Result<()> {
        use rustls_pki_types::{CertificateDer, UnixTime};
        use webpki::{EndEntityCert, KeyUsage, anchor_from_trusted_cert};
        let chain = header["x5c"]
            .as_array()
            .filter(|a| a.len() == 3)
            .ok_or(Error::Denied)?;
        let cert = |s: &str| {
            STANDARD
                .decode(s)
                .map(CertificateDer::from)
                .map_err(|_| Error::Denied)
        };
        let root = cert(root)?;
        let leaf = cert(chain[0].as_str().ok_or(Error::Denied)?)?;
        let intermediate = cert(chain[1].as_str().ok_or(Error::Denied)?)?;
        if cert(chain[2].as_str().ok_or(Error::Denied)?)? != root {
            return Err(Error::Denied);
        }
        let ee = EndEntityCert::try_from(&leaf).map_err(|_| Error::Denied)?;
        ee.verify_for_usage(
            webpki::ALL_VERIFICATION_ALGS,
            &[anchor_from_trusted_cert(&root).map_err(|_| Error::Denied)?],
            &[intermediate],
            UnixTime::now(),
            KeyUsage::server_auth(),
            None,
            None,
        )
        .map_err(|_| Error::Denied)?;
        let spki = ee.subject_public_key_info();
        // Exact P-256 SPKI encoding plus the independently pinned StoreKit key.
        let prefix=b"\x30\x59\x30\x13\x06\x07\x2a\x86\x48\xce\x3d\x02\x01\x06\x08\x2a\x86\x48\xce\x3d\x03\x01\x07\x03\x42\x00";
        if spki.as_ref() != [prefix.as_slice(), key].concat() {
            return Err(Error::Denied);
        }
        Ok(())
    }
}
impl BillingAdapter for StoreKit {
    fn verify(&self, _: &HeaderMap, body: &[u8], _: u64) -> Result<Grant> {
        let raw = std::str::from_utf8(body).map_err(|_| Error::Invalid)?;
        let (input, sig) = raw.rsplit_once('.').ok_or(Error::Invalid)?;
        let (head, data) = input.split_once('.').ok_or(Error::Invalid)?;
        let decode = |s: &str| B64.decode(s).map_err(|_| Error::Invalid);
        let header: Value = serde_json::from_slice(&decode(head)?).map_err(|_| Error::Invalid)?;
        if header["alg"] != "ES256" || header.get("crit").is_some() {
            return Err(Error::Denied);
        }
        let key = decode(&self.signing_key)?;
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &key)
            .verify(input.as_bytes(), &decode(sig)?)
            .map_err(|_| Error::Unauthorized)?;
        let environment = if let Some(root) = &self.apple_root {
            self.check_chain(root, &header, &key)?;
            "Production"
        } else {
            "Sandbox"
        };
        let p: Value = serde_json::from_slice(&decode(data)?).map_err(|_| Error::Invalid)?;
        if p["bundleId"] != self.bundle_id
            || p["environment"] != environment
            || !p["revocationDate"].is_null()
            || p.get("quantity").is_some_and(|v| *v != 1)
        {
            return Err(Error::Denied);
        }
        let user = p["appAccountToken"].as_str().ok_or(Error::Invalid)?;
        let micros = *self
            .products
            .get(p["productId"].as_str().ok_or(Error::Invalid)?)
            .ok_or(Error::Denied)?;
        // Renewals share an original ID but each paid transaction is unique.
        let id = p["transactionId"]
            .as_str()
            .or_else(|| p["originalTransactionId"].as_str())
            .filter(|id| valid_id(id))
            .ok_or(Error::Invalid)?;
        Ok(Grant {
            user: user.into(),
            transaction: format!("iap:{id}"),
            micros,
        })
    }
}
