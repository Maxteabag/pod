//! An identity provider that vouches for whatever the test says.
#![allow(dead_code)]
use super::org::{signed_in, text, Org, Person, Reply};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};

pub struct Idp {
    url: String,
    claims: Arc<Mutex<Value>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Idp {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Idp {
    /// Signs people in to this organization from now on.
    pub async fn of(org: &Org, owner: &Person) -> Self {
        let rng = SystemRandom::new();
        let alg = &ECDSA_P256_SHA256_FIXED_SIGNING;
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap();
        let key = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng).unwrap();
        let point = key.public_key().as_ref();
        let keys = json!({"keys":[{"kty":"EC","crv":"P-256",
            "x":B64.encode(&point[1..33]),"y":B64.encode(&point[33..])}]});
        let claims = Arc::new(Mutex::new(Value::Null));
        let vouched = claims.clone();
        let sign = move || {
            let header = B64.encode(br#"{"alg":"ES256"}"#);
            let claims = vouched.lock().unwrap().to_string();
            let data = format!("{header}.{}", B64.encode(claims));
            let signature = key.sign(&SystemRandom::new(), data.as_bytes()).unwrap();
            Json(json!({"id_token":format!("{data}.{}", B64.encode(signature.as_ref()))}))
        };
        let sign = Arc::new(sign);
        let router = Router::new()
            .route("/keys", get(move || async move { Json(keys) }))
            .route("/token", post(move || async move { sign() }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let config = json!({"enabled":true,"issuer_url":url,"client_id":"org-client",
            "jwks_uri":format!("{url}/keys"),"authorization_endpoint":format!("{url}/auth"),
            "token_endpoint":format!("{url}/token")});
        let put = org.ask("PUT", "/v1/auth/oidc/config", owner);
        put.json(config).await.is(200);
        Self { url, claims, task }
    }

    /// Signs in as the subject `<name>-at-idp`, whose verified address is that of `name`.
    pub async fn sign_in(&self, org: &Org, name: &str, more: Value) -> Reply {
        self.sign_in_saying(org, name, more, json!({})).await
    }

    /// The same, where the app also says this.
    pub async fn sign_in_saying(&self, org: &Org, name: &str, more: Value, said: Value) -> Reply {
        let mut claims = json!({"iss":self.url,"aud":"org-client","sub":format!("{name}-at-idp"),
            "email":format!("{name}@example.test"),"email_verified":true,"name":name,"groups":[],
            "exp":org_core::now_ms()/1000+3600});
        super::org::merge(&mut claims, more);
        *self.claims.lock().unwrap() = claims;
        let nobody = Person::nobody();
        let challenge = B64.encode(Sha256::digest(b"test-verifier"));
        let start = json!({"code_challenge":challenge,"redirect_uri":"pod://callback"});
        let start = org
            .post("/v1/auth/oidc/start", &nobody, start)
            .await
            .is(200);
        let mut callback = json!({"state":text(&start["state"]),"code":"test",
            "code_verifier":"test-verifier","device_kind":"app"});
        super::org::merge(&mut callback, said);
        org.post("/v1/auth/oidc/callback", &nobody, callback).await
    }

    pub async fn person(&self, org: &Org, name: &str, more: Value) -> Person {
        signed_in(&self.sign_in(org, name, more).await.is(200))
    }
}
