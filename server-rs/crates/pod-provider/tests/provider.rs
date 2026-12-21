#![allow(clippy::unwrap_used)]
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use clarp_e2e::{PodProviderManifest, hosting::*};
use pod_provider::{
    billing::*, docker::DockerRuntime, gateway::Gateway, ledger::CreditLedger,
    vault::FileVaultStore, *,
};
use ring::{
    hmac,
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;

const ADMIN: &str = "admin-bearer-independent-test-only";
const MASTER: &str = "test-master-never-forward";
const PROMPT: &str = "unique-test-prompt";
fn member(i: usize) -> String {
    format!("member-test-bearer-long-unique-value-{i}")
}
fn now() -> u64 {
    time::OffsetDateTime::now_utc().unix_timestamp() as u64
}
#[derive(Default)]
struct Sim(Mutex<HashMap<String, (PodStatus, String)>>);
impl PodRuntime for Sim {
    fn provision(&self, spec: &PodSpec) -> std::result::Result<(), RuntimeError> {
        self.0
            .lock()
            .unwrap()
            .insert(spec.pod_id.clone(), (PodStatus::Sleeping, String::new()));
        Ok(())
    }
    fn wake(&self, id: &str) -> std::result::Result<(), RuntimeError> {
        self.0.lock().unwrap().get_mut(id).unwrap().0 = PodStatus::Running;
        Ok(())
    }
    fn sleep(&self, id: &str) -> std::result::Result<(), RuntimeError> {
        self.0.lock().unwrap().get_mut(id).unwrap().0 = PodStatus::Sleeping;
        Ok(())
    }
    fn status(&self, id: &str) -> std::result::Result<PodStatus, RuntimeError> {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .map(|x| x.0)
            .ok_or(RuntimeError::Missing)
    }
    fn destroy(&self, id: &str) -> std::result::Result<(), RuntimeError> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}
impl ManagedRuntime for Sim {
    fn install_token(&self, id: &str, token: &str) -> std::result::Result<(), RuntimeError> {
        self.0.lock().unwrap().get_mut(id).unwrap().1 = token.into();
        Ok(())
    }
}

fn manifest(mode: &str) -> Value {
    json!({"version":1,"provider_id":"opaque","display_name":"Test","control_plane_url":"https://example.org","auth":{"methods":["passkey"]},"billing":mode,"attestation":{"mode":"amd_sev_snp"}})
}
fn routes() -> Gateway {
    let mut routes = HashMap::new();
    for path in gateway::PATHS {
        let counts = match path {
            "messages" | "chat/completions" => json!({"input_tokens":1,"output_tokens":1}),
            "audio/speech" => json!({"tts_chars":2}),
            "audio/transcriptions" => json!({"stt_seconds":2}),
            _ => json!({"realtime_seconds":2}),
        };
        routes.insert(path.into(),serde_json::from_value(json!({"driver":"loopback","rates":{"input_tokens":5,"output_tokens":5,"tts_chars":5,"stt_seconds":5,"realtime_seconds":5},"margin_bps":1000,"budget_micros":11,"limits":counts,"fixture":counts})).unwrap());
    }
    Gateway::new(routes).unwrap()
}
struct TestApp {
    dir: PathBuf,
    router: Router,
    sim: Arc<Sim>,
    ids: Vec<String>,
    live: bool,
    jws: String,
}
impl Drop for TestApp {
    fn drop(&mut self) {
        if self.live {
            for id in &self.ids {
                let name = format!("podprov-{id}");
                for args in [["rm", "-fv", &name], ["network", "rm", &name]] {
                    let _ = Command::new("docker").args(args).output();
                }
            }
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl TestApp {
    fn new(managed: bool, amount: i64, live: bool) -> Self {
        let prefix = format!(
            "e2e-{}-{}",
            std::process::id(),
            time::OffsetDateTime::now_utc().unix_timestamp_nanos()
        );
        let dir = std::env::temp_dir().join(&prefix);
        fs::create_dir(&dir).unwrap();
        let sim = Arc::new(Sim::default());
        let mut image_digest = [0; 32];
        let runtime: Arc<dyn ManagedRuntime> = if live {
            let image = Command::new("docker")
                .args(["image", "inspect", "--format", "{{.Id}}", "alpine:3.22"])
                .output()
                .unwrap();
            assert!(image.status.success());
            let hex = String::from_utf8(image.stdout).unwrap();
            for (i, b) in image_digest.iter_mut().enumerate() {
                *b = u8::from_str_radix(&hex[7 + i * 2..9 + i * 2], 16).unwrap();
            }
            Arc::new(
                DockerRuntime::new(
                    dir.join("pods"),
                    Arc::new(FileVaultStore::open(dir.join("vault")).unwrap()),
                    vec!["sleep".into(), "3600".into()],
                    vec!["printf".into(), r"PODVAULT\001fixture".into()],
                )
                .unwrap(),
            )
        } else {
            sim.clone()
        };
        let ledger = CreditLedger::open(dir.join("journal")).unwrap();
        let mut members = vec![];
        let mut ids = vec![];
        for i in 0..5 {
            let pod = format!("{prefix}-{i}");
            ids.push(pod.clone());
            let m = Member {
                pod,
                user: format!("user{i}"),
                org: managed.then(|| "org".into()),
                bearer: member(i),
                monthly_micros: amount,
            };
            if !managed && amount > 0 {
                ledger
                    .credit(&m.account(), &format!("seed{i}"), amount)
                    .unwrap();
            }
            members.push(m)
        }
        let (store, jws) = purchase();
        let mut payments: HashMap<String, Box<dyn BillingAdapter>> = HashMap::new();
        payments.insert("storekit2/verify".into(), Box::new(store));
        payments.insert(
            "stripe/webhook".into(),
            Box::new(Stripe {
                secret: MASTER.as_bytes().to_vec(),
                live: false,
            }),
        );
        let p = Provider {
            manifest: serde_json::from_value(manifest(if managed {
                "org_managed_seat"
            } else {
                "user_payg"
            }))
            .unwrap(),
            catalog: toml::from_str(
                "prune=false\n[[connectors]]\nid='fixture'\nurl='https://example.org/mcp'",
            )
            .unwrap(),
            ledger,
            gateway: routes(),
            runtime,
            image_digest,
            signing_key: vec![8; 32],
            admin: ADMIN.into(),
            members,
            payments,
        };
        Self {
            dir,
            router: p.router().unwrap(),
            sim,
            ids,
            live,
            jws,
        }
    }
    fn token(&self, i: usize) -> String {
        if self.live {
            fs::read_to_string(self.dir.join("pods").join(&self.ids[i]).join("stage/token"))
                .unwrap()
        } else {
            self.sim.0.lock().unwrap()[&self.ids[i]].1.clone()
        }
    }
    async fn call(
        &self,
        i: usize,
        path: &str,
        auth: &str,
        body: &str,
        sig: &str,
    ) -> (StatusCode, Value) {
        let method = if path.ends_with("status")
            || path.ends_with("balance")
            || path.ends_with("catalog")
            || path.ends_with(".json")
        {
            "GET"
        } else if path.ends_with(&self.ids[i]) {
            "DELETE"
        } else {
            "POST"
        };
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {auth}"))
            .header("x-pod-id", &self.ids[i])
            .header("stripe-signature", sig)
            .body(Body::from(body.to_owned()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        (
            response.status(),
            serde_json::from_slice(&to_bytes(response.into_body(), 100000).await.unwrap())
                .unwrap_or(Value::Null),
        )
    }
    async fn control(&self, i: usize, action: &str) -> Value {
        let path = match action {
            "provision" => "/v1/pods".into(),
            "destroy" => format!("/v1/pods/{}", self.ids[i]),
            "balance" => "/v1/billing/balance".into(),
            _ => format!("/v1/pods/{}/{action}", self.ids[i]),
        };
        let (status, v) = self.call(i, &path, &member(i), "", "").await;
        assert_eq!(status, 200, "{action}");
        v
    }
    async fn gateway(&self, i: usize, route: usize, token: &str) -> StatusCode {
        let path = format!("/v1/gateway/{}", gateway::PATHS[route % 5]);
        if self.live {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut socket = tokio::net::UnixStream::connect(
                self.dir
                    .join("pods")
                    .join(&self.ids[i])
                    .join("stage/gateway.sock"),
            )
            .await
            .unwrap();
            let request = format!(
                "POST {path} HTTP/1.1\r\nHost: gateway\r\nAuthorization: Bearer {token}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{PROMPT}",
                PROMPT.len()
            );
            socket.write_all(request.as_bytes()).await.unwrap();
            let mut reply = String::new();
            socket.read_to_string(&mut reply).await.unwrap();
            return reply.split_whitespace().nth(1).unwrap().parse().unwrap();
        }
        self.call(i, &path, token, PROMPT, "").await.0
    }
}
fn purchase() -> (StoreKit, String) {
    let rng = SystemRandom::new();
    let alg = &ECDSA_P256_SHA256_FIXED_SIGNING;
    let key = EcdsaKeyPair::from_pkcs8(
        alg,
        EcdsaKeyPair::generate_pkcs8(alg, &rng).unwrap().as_ref(),
        &rng,
    )
    .unwrap();
    let payload = json!({"bundleId":"example","environment":"Sandbox","transactionId":"111","originalTransactionId":"110","productId":"pack","appAccountToken":"user0"});
    let input = format!(
        "{}.{}",
        B64.encode(r#"{"alg":"ES256"}"#),
        B64.encode(payload.to_string())
    );
    let sig = key.sign(&rng, input.as_bytes()).unwrap();
    (
        StoreKit {
            bundle_id: "example".into(),
            signing_key: B64.encode(key.public_key()),
            apple_root: None,
            products: HashMap::from([("pack".into(), 123)]),
        },
        format!("{input}.{}", B64.encode(sig)),
    )
}
fn signature(body: &str, ts: u64) -> String {
    let sig = hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, MASTER.as_bytes()),
        format!("{ts}.{body}").as_bytes(),
    );
    format!(
        "t={ts},v1={}",
        sig.as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}
#[tokio::test]
async fn payments_are_atomic() {
    let app = Arc::new(TestApp::new(false, 0, false));
    let body=json!({"type":"payment_intent.succeeded","livemode":false,"data":{"object":{"currency":"usd","status":"succeeded","id":"pi_1","amount_received":3,"metadata":{"user_id":"user0"}}}}).to_string();
    let stripe = "/v1/billing/stripe/webhook";
    let store = "/v1/billing/storekit2/verify";
    assert_eq!(
        app.call(0, stripe, "", &body, &signature(&body, now() - 400))
            .await
            .0,
        401
    );
    assert_eq!(
        app.call(0, stripe, "", "{}", &signature(&body, now()))
            .await
            .0,
        401
    );
    assert_eq!(app.call(1, store, &member(1), &app.jws, "").await.0, 403);
    let mut jobs = vec![];
    for _ in 0..10 {
        let app = app.clone();
        let body = body.clone();
        jobs.push(tokio::spawn(async move {
            let user = member(0);
            let sig = signature(&body, now());
            let (a, b) = tokio::join!(
                app.call(0, store, &user, &app.jws, ""),
                app.call(0, stripe, "", &body, &sig)
            );
            assert_eq!(a.0, 200);
            assert_eq!(b.0, 200);
            (a.1["credited"] == true, b.1["credited"] == true)
        }));
    }
    let mut counts = (0, 0);
    for j in jobs {
        let (a, b) = j.await.unwrap();
        counts.0 += a as usize;
        counts.1 += b as usize;
    }
    assert_eq!(counts, (1, 1));
    assert_eq!(app.control(0, "balance").await["balance_micros"], 30123);
}
#[tokio::test]
async fn discovery_and_concurrent_budget() {
    let app = Arc::new(TestApp::new(false, 110, false));
    let (_, mut manifest) = app
        .call(0, "/.well-known/pod-provider.json", "", "", "")
        .await;
    assert_eq!(manifest["billing"], "user_payg");
    manifest["attestation"]["roots"] = json!(["other"]);
    assert!(serde_json::from_value::<PodProviderManifest>(manifest).is_err());
    let catalog = app.call(0, "/v1/connectors/catalog", "", "", "").await.1;
    assert_eq!(
        catalog["connectors"][0]["require_approval_for_writes"],
        true
    );
    app.control(0, "provision").await;
    app.control(0, "wake").await;
    let token = app.token(0);
    assert!(!token.contains(MASTER));
    assert_eq!(app.gateway(1, 0, &token).await, 403);
    assert_eq!(app.gateway(0, 0, "invalid").await, 401);
    let mut jobs = vec![];
    for i in 0..50 {
        let app = app.clone();
        let token = token.clone();
        jobs.push(tokio::spawn(async move { app.gateway(0, i, &token).await }));
    }
    let mut paid = 0;
    for j in jobs {
        match j.await.unwrap().as_u16() {
            200 => paid += 1,
            402 => {}
            s => panic!("{s}"),
        }
    }
    assert_eq!(paid, 10);
    let balance = app.control(0, "balance").await;
    assert_eq!(balance["balance_micros"], 0);
    assert_eq!(balance["recent"].as_array().unwrap().len(), 10);
    let records = fs::read(app.dir.join("journal")).unwrap();
    for marker in [PROMPT, "loopback-response", MASTER, token.as_str()] {
        assert!(
            !records
                .windows(marker.len())
                .any(|w| w == marker.as_bytes())
        );
    }
    app.control(0, "sleep").await;
    assert_eq!(app.gateway(0, 0, &token).await, 403);
}

async fn stress(live: bool) {
    let mut pods = vec![];
    for managed in [false, true] {
        let app = Arc::new(TestApp::new(managed, 220, live));
        for i in 0..5 {
            if managed {
                let body = json!({"user_id":format!("user{i}")}).to_string();
                for expected in [true, false] {
                    let (s, v) = app
                        .call(i, "/v1/billing/org-seat/allocate", ADMIN, &body, "")
                        .await;
                    assert_eq!(s, 200);
                    assert_eq!(v["credited"], expected);
                }
            }
            pods.push((app.clone(), i));
        }
    }
    let mut transitions = vec![];
    for (app, i) in pods.clone() {
        transitions.push(tokio::spawn(async move {
            app.control(i, "provision").await;
            for _ in 0..3 {
                app.control(i, "wake").await;
                assert_eq!(app.control(i, "status").await["status"], "running");
                app.control(i, "sleep").await;
                assert_eq!(app.control(i, "status").await["status"], "sleeping");
            }
            app.control(i, "wake").await;
        }));
    }
    for t in transitions {
        t.await.unwrap();
    }
    if live {
        let (app, i) = &pods[0];
        assert_eq!(app.gateway(*i, 0, &app.token(1)).await, 403);
        let name = format!("podprov-{}", app.ids[*i]);
        let cmd = Command::new("docker")
            .args(["exec", &name, "test", "-S", "/run/pod/gateway.sock"])
            .status()
            .unwrap();
        assert!(cmd.success());
    }
    let mut jobs = vec![];
    for (app, i) in &pods {
        for route in 0..10 {
            let app = app.clone();
            let i = *i;
            jobs.push(tokio::spawn(async move {
                assert_eq!(app.gateway(i, route, &app.token(i)).await, 200)
            }));
        }
    }
    for j in jobs {
        j.await.unwrap();
    }
    for (app, i) in pods {
        let balance = app.control(i, "balance").await;
        assert_eq!(balance["balance_micros"], 110);
        assert_eq!(balance["recent"].as_array().unwrap().len(), 10);
        app.control(i, "destroy").await;
    }
}
#[tokio::test]
async fn mixed_providers() {
    stress(false).await
}
#[tokio::test]
#[ignore = "requires Docker and alpine:3.22"]
async fn live_mixed_providers() {
    stress(true).await
}
