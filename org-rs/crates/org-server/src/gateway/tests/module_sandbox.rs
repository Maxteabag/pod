//! Real Host child process, two HTTP hops, signed Org bundle, and isolated on-disk stores.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use axum::middleware::{from_fn, Next};
use axum::routing::post;
use reqwest::{Client, Method};
use rusqlite::params;
use tokio::time::sleep;

use super::*;
mod provider;

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("pod-module-e2e-{}", Uuid::new_v4()));
        fs::DirBuilder::new().recursive(true).create(&root).unwrap();
        Self(root)
    }

    fn path(&self, leaf: &str) -> PathBuf {
        self.0.join(leaf)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Host {
    process: Child,
    url: String,
    token: String,
    log: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

impl Host {
    async fn start(
        sandbox: &Sandbox,
        root: &Path,
        org: &str,
        public_key: &str,
        host_token: &str,
        id: &str,
    ) -> Self {
        let folder = sandbox.path(id);
        fs::create_dir_all(&folder).unwrap();
        let config = folder.join("config");
        fs::create_dir_all(&config).unwrap();
        fs::write(
            config.join("config.toml"),
            format!(
            "[gateway]\nenabled=true\nmanaged_mode=true\nbase_url={org:?}\napi_key={host_token:?}\n"
        ),
        )
        .unwrap();
        let token = org_core::random_token_hex(24);
        let log = folder.join("host.log");
        let log_file = File::create(&log).unwrap();
        let process = Command::new(root.join("server-rs/target/debug/clarp-host"))
            .current_dir(&folder)
            .env_clear()
            .env("HOME", &folder)
            .env("PATH", "/usr/bin:/bin")
            .env("POD_ORG_URL", org)
            .env("POD_ORG_PUBLIC_KEY", public_key)
            .env("POD_ORG_TOKEN", host_token)
            .env("POD_ORG_GATEWAY_URL", org)
            .env("POD_ORG_GATEWAY_TOKEN", host_token)
            .env("CLARP_HOST_TOKEN", &token)
            .env("CLARP_HEARTBEATS_DISABLED", "1")
            .args(["--listen", "127.0.0.1:0", "--launcher", "direct"])
            .arg("--shim")
            .arg(root.join("server-rs/target/debug/clarp-shim"))
            .arg("--skills")
            .arg(root.join("skills"))
            .arg("--config")
            .arg(config)
            .arg("--data")
            .arg(folder.join("data"))
            .arg("--run")
            .arg(folder.join("run"))
            .arg("--cwd")
            .arg(&folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log_file)
            .spawn()
            .unwrap();
        let mut host = Self {
            process,
            url: String::new(),
            token,
            log,
        };
        let address = timeout(Duration::from_secs(25), async {
            loop {
                let log = fs::read_to_string(&host.log).unwrap();
                if let Some(address) = log
                    .lines()
                    .find_map(|line| line.strip_prefix("clarp-host listens on "))
                {
                    break address.to_owned();
                }
                assert!(host.process.try_wait().unwrap().is_none(), "{log}");
                sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("Host startup");
        host.url = format!("http://{address}");
        assert_eq!(host.get("/peers").await, json!([]));
        host
    }

    async fn request(&self, method: Method, path: &str, body: Value, status: u16) -> Value {
        let client = Client::new();
        let mut request = client
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(&self.token);
        if !body.is_null() {
            request = request.json(&body);
        }
        checked(request, status).await
    }

    async fn get(&self, path: &str) -> Value {
        self.request(Method::GET, path, Value::Null, 200).await
    }

    async fn patch(&self, id: &str, patch: Value) -> Value {
        self.request(
            Method::PATCH,
            &format!("/modules/intentions/janitors/{id}"),
            patch,
            200,
        )
        .await
    }

    async fn send(&self, session: &str, text: &str) {
        self.request(
            Method::POST,
            "/send",
            json!({
                "session": session,"text": text,"client_msg_id": Uuid::new_v4().to_string(),
            }),
            200,
        )
        .await;
    }

    async fn agent(&self, name: &str, model: &str) -> String {
        self.request(
            Method::POST,
            "/agents",
            json!({
                "name":name, "model":model,
            }),
            200,
        )
        .await["session"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn wait(&self, path: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(18);
        loop {
            let result = self.get(path).await;
            if done(&result) {
                return result;
            }
            assert!(
                Instant::now() < deadline,
                "{path} timed out: {result}\n{}",
                fs::read_to_string(&self.log).unwrap()
            );
            sleep(Duration::from_millis(80)).await;
        }
    }

    fn ram_kib(&self, field: &str) -> u64 {
        fs::read_to_string(format!("/proc/{}/status", self.process.id()))
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix(field))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap()
    }
}

async fn checked(req: RequestBuilder, status: u16) -> Value {
    let response = req.timeout(Duration::from_secs(25)).send().await.unwrap();
    let actual = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(actual, status, "{body}");
    serde_json::from_str(&body).unwrap_or(Value::Null)
}

fn capture(manifest: &Value) -> &Value {
    &manifest["janitors"][0]
}

fn ran(manifest: &Value, reason: &str) -> bool {
    capture(manifest)["run_log"]
        .as_array()
        .unwrap()
        .iter()
        .any(|run| run["reason"] == reason && run["tokens_used"] == 0)
}

const MODULE: &str = "/modules/intentions";
const ITEMS: &str = "/intentions?include_uncaptured=false";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires the sandbox Host and shim binaries"]
async fn real_process_modules_and_intentions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let space = Sandbox::new();
    let arrivals = Arc::new(Mutex::new(Vec::new()));
    let (local_origin, local) = provider::start(arrivals.clone(), "engine-local").await;
    let (eu_origin, eu) = provider::start(arrivals.clone(), "engine-europe").await;
    let (global_origin, global) = provider::start(arrivals.clone(), "engine-global").await;
    let adapter_key = space.path("adapter-credential");
    writeln!(
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&adapter_key)
            .unwrap(),
        "{SECRET}"
    )
    .unwrap();
    let adapter = |id, residency, local_only, provider_origin: &str| {
        json!({
            "profile":id, "model":format!("engine-{id}"), "local_only":local_only, "residency":residency,
            "base_url":provider_origin,"token_file":adapter_key,
            "usd":{"input":2000000,"output":4000000,"cached":500000},
            "nok":{"input":20000000,"output":40000000,"cached":5000000},
        })
    };
    let config = json!({"mock_loopback":true,"llm":[
        adapter("local","local",true,&local_origin),
        adapter("europe","eu",false,&eu_origin),
        adapter("global","global",false,&global_origin),
    ]});
    let org_dir = space.path("organization");
    fs::create_dir(&org_dir).unwrap();
    let state = AppState::open(&org_dir, Some("Module sandbox"), None)
        .unwrap()
        .0
        .with_test_loopback_outbound();
    let (_, owner) = create_test_user_and_token(
        &state,
        "owner@example.invalid",
        "Owner",
        Role::OrgOwner,
        &[],
        &[],
    )
    .unwrap();
    let (user, _) = create_test_user_and_token(
        &state,
        "member@example.invalid",
        "Member",
        Role::Member,
        &["sandbox"],
        &[],
    )
    .unwrap();
    let grant = format!("pod_ht_{}", org_core::random_token_hex(24));
    state
        .db
        .write(|db| {
            let now = org_core::now_ms();
            db.execute(
                "INSERT INTO tokens(token_hash,kind,user_id,host_id,expires_at,created_at)
            VALUES (?1,'host',?2,'fixture-host',?3,?4)",
                params![
                    org_core::sha256_hex(grant.as_bytes()),
                    user,
                    now + 600000,
                    now
                ],
            )?;
            Ok(())
        })
        .unwrap();
    let auth = grant.clone();
    let tags = Arc::new(Mutex::new(Vec::new()));
    let seen = tags.clone();
    let gateway = super::super::test_routes(&config.to_string()).layer(from_fn(
        move |req: Request, next: Next| {
            let auth = auth.clone();
            let seen = seen.clone();
            async move {
                if req.headers().contains_key("x-pod-module-id") {
                    assert_eq!(
                        req.headers()[header::AUTHORIZATION],
                        format!("Bearer {auth}")
                    );
                    assert_eq!(req.headers()["x-pod-module-id"], "intentions");
                    assert_eq!(req.headers()["x-pod-janitor-id"], "capture");
                    seen.lock().unwrap().push((
                        req.headers()["x-pod-janitor-tier"]
                            .to_str()
                            .unwrap()
                            .to_owned(),
                        req.headers()["x-pod-janitor-ceiling"]
                            .to_str()
                            .unwrap()
                            .to_owned(),
                    ));
                }
                next.run(req).await
            }
        },
    ));
    let (org, org_task) = serve(
        Router::new()
            .merge(gateway)
            .merge(crate::policy::router())
            .merge(crate::routing::router())
            .with_state(state.clone()),
    )
    .await;
    let client = Client::new();
    checked(client.put(format!("{org}/v1/routing/org")).bearer_auth(&owner).json(&json!({
        "managed_mode":true,"gateway_url":org,"allow_raw_models":false,"profiles":[
            {"id":"local","label":"Local","local_only":true,"residency":"local","upstream_model":"engine-local"},
            {"id":"europe","label":"Europe","residency":"eu","upstream_model":"engine-europe","default":true},
            {"id":"global","label":"Global","residency":"global","upstream_model":"engine-global"}
        ],
    })), 200).await;
    checked(
        client
            .post(format!("{org}/v1/chat/completions"))
            .bearer_auth(&grant)
            .header("x-pod-module-id", "intentions")
            .header("x-pod-janitor-id", "capture")
            .header("x-pod-janitor-tier", "local")
            .header("x-pod-janitor-ceiling", "local")
            .json(&chat("global", false)),
        403,
    )
    .await;
    assert!(arrivals.lock().unwrap().is_empty());
    let key = state.signing_key.public_key_b64();
    let start = |id| Host::start(&space, root, &org, &key, &grant, id);
    let host = start("member").await;
    assert_eq!(host.get(MODULE).await["enabled"], false);
    host.request(Method::GET, "/intentions", Value::Null, 404)
        .await;
    let manifest = host.get("/modules").await;
    for id in [
        "intentions",
        "goals",
        "stories",
        "dashboards",
        "janitors",
        "voice",
        "calls",
        "meetings",
        "oracle",
    ] {
        let module = manifest["modules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert!(!module["ui_surfaces"].as_array().unwrap().is_empty());
        assert!(module["janitors"].is_array());
        for file in module["instructions"]["files"].as_array().unwrap() {
            let source =
                fs::read_to_string(root.join("skills").join(file["path"].as_str().unwrap()))
                    .unwrap();
            let actual = tiktoken_rs::cl100k_base()
                .unwrap()
                .encode_ordinary(&source)
                .len();
            assert_eq!(file["tokens"], actual);
        }
    }
    assert_eq!(host.get(MODULE).await["instructions"]["tokens_per_turn"], 0);
    let enabled = host
        .request(Method::POST, "/modules/intentions/enable", Value::Null, 200)
        .await;
    assert_eq!(enabled["restart_required"], true);
    drop(host);
    let host = start("member").await;
    assert_eq!(host.get(MODULE).await["enabled"], true);
    assert_eq!(
        capture(&host.get(MODULE).await)["default_config"]["debounce_seconds"],
        4
    );
    let idle_ram = host.ram_kib("VmRSS:");
    let alpha = host.agent("Alpha", "local").await;
    let beta = host.agent("Beta", "europe").await;
    let start_burst = Instant::now();
    host.send(&alpha, "Alpha investigate the sandbox regression.")
        .await;
    host.send(&alpha, "Alpha collect the trace too.").await;
    host.send(&alpha, "Alpha include the exact failure.").await;
    host.send(&beta, "Beta investigate the second sandbox.")
        .await;
    let captured = host
        .wait(ITEMS, |value| value["items"].as_array().unwrap().len() == 2)
        .await;
    let combined_ms = start_burst.elapsed().as_millis();
    let history = arrivals.lock().unwrap().clone();
    let alpha_call = history
        .iter()
        .find(|a| a.chatter.contains("Alpha"))
        .unwrap();
    let beta_call = history.iter().find(|a| a.chatter.contains("Beta")).unwrap();
    assert_eq!(alpha_call.user_messages, 3);
    assert_eq!(alpha_call.model, "engine-local");
    assert_eq!(beta_call.model, "engine-europe");
    assert!(
        alpha_call.began < beta_call.ended && beta_call.began < alpha_call.ended,
        "independent chats overlap on the gateway"
    );
    assert_eq!(history.len(), 2, "one call per initial chat burst");
    let alpha_id = captured["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["owner_session"] == alpha)
        .unwrap()["id"]
        .clone();
    host.send(&alpha, "ok").await;
    host.wait(MODULE, |m| ran(m, "trivial_user_message")).await;
    host.send(&alpha, "Alpha refine this request to include desktop.")
        .await;
    let refined = host
        .wait(ITEMS, |v| {
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|i| i["id"] == alpha_id && i["summary"] == "Include the desktop trace.")
        })
        .await;
    assert_eq!(refined["items"].as_array().unwrap().len(), 2);
    host.send(&alpha, "Alpha verify completion without a receipt.")
        .await;
    host.wait(MODULE, |m| {
        capture(m)["run_log"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["outcome"] == "ignored")
    })
    .await;
    assert!(host.get(ITEMS).await["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["id"] == alpha_id && i["status"] != "verified_done"));
    host.send(&alpha, "Alpha verify with evidence please.")
        .await;
    host.wait(ITEMS, |v| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == alpha_id && i["status"] == "verified_done")
    })
    .await;
    host.patch(
        "idle",
        json!({"interval_seconds":1,"idle_threshold_seconds":1}),
    )
    .await;
    // The timer looks and uses no tokens. What it finds is for the hygiene janitor to judge.
    host.wait(MODULE, |m| {
        m["janitors"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|j| j["id"] == "idle")
            .flat_map(|j| j["run_log"].as_array().unwrap())
            .any(|r| r["tokens_used"] == 0)
    })
    .await;
    assert!(host.get(ITEMS).await["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["owner_session"] != beta || i["status"] != "possibly_dropped"));
    host.patch(
        "capture",
        json!({"hook":"on_turn_finished","debounce_seconds":0}),
    )
    .await;
    let empty = host.agent("Empty", "europe").await;
    host.send(&empty, "A settled turn in a chat with no intentions.")
        .await;
    host.wait(MODULE, |m| ran(m, "no_open_intentions")).await;
    host.patch(
        "capture",
        json!({"hook":"on_user_message","debounce_seconds":0}),
    )
    .await;
    let serial = host.agent("Serial", "europe").await;
    let already_seen = tags.lock().unwrap().len();
    host.send(&serial, "Serial first request.").await;
    timeout(Duration::from_secs(8), async {
        loop {
            if tags.lock().unwrap().len() > already_seen {
                break;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    host.send(&serial, "Serial second request.").await;
    let accepted = Instant::now();
    timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = arrivals.lock().unwrap().clone();
            if let (Some(first), Some(second)) = (
                snapshot.iter().find(|a| a.chatter.contains("Serial first")),
                snapshot
                    .iter()
                    .find(|a| a.chatter.contains("Serial second")),
            ) {
                assert!(
                    accepted < first.ended,
                    "the second message arrived while the first evaluation was active"
                );
                assert!(
                    first.ended <= second.began,
                    "same chat evaluations were serialized"
                );
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    host.wait(ITEMS, |v| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["owner_session"] == serial && i["status"] == "active")
    })
    .await;
    let edited = host
        .patch(
            "capture",
            json!({"hook":"on_user_message","debounce_seconds":1,
        "model":"europe","prompt":"Classify the chat and return a JSON intention action."}),
        )
        .await;
    assert_eq!(capture(&edited)["customized"], true);
    let before_refusal = arrivals.lock().unwrap().len();
    host.send(&alpha, "Alpha has no eligible local janitor model.")
        .await;
    host.wait(MODULE, |m| ran(m, "no_eligible_tier_model"))
        .await;
    assert_eq!(arrivals.lock().unwrap().len(), before_refusal);
    let rss_peak = host.ram_kib("VmHWM:");
    drop(host);
    let host = start("member").await;
    assert_eq!(
        capture(&host.get(MODULE).await)["current_config"],
        capture(&edited)["current_config"]
    );
    let reset = host
        .request(
            Method::POST,
            "/modules/intentions/janitors/capture/reset",
            Value::Null,
            200,
        )
        .await;
    assert_eq!(capture(&reset)["customized"], false);
    assert_eq!(
        capture(&reset)["current_config"],
        capture(&reset)["default_config"]
    );
    let usage: (u64, u64) = state.db.with_conn(|db| Ok(db.query_row(
        "SELECT COUNT(*), SUM(input_units+output_units) FROM usage_ledger JOIN usage_janitor_tags USING(event_id)
          WHERE module_id='intentions' AND janitor_id='capture'", [],
        |r| Ok((r.get(0)?,r.get(1)?)),
    )?)).unwrap();
    assert_eq!(usage.0 as usize, arrivals.lock().unwrap().len());
    assert_eq!(
        usage.1,
        arrivals
            .lock()
            .unwrap()
            .iter()
            .map(|a| a.total)
            .sum::<u64>()
    );
    assert!(tags
        .lock()
        .unwrap()
        .iter()
        .all(|(tier, ceiling)| tier == ceiling && tier != "global"));
    let disable = host
        .request(
            Method::POST,
            "/modules/intentions/disable",
            Value::Null,
            200,
        )
        .await;
    assert_eq!(disable["restart_required"], true);
    drop(host);
    let host = start("member").await;
    assert_eq!(host.get(MODULE).await["enabled"], false);
    host.request(Method::GET, "/intentions", Value::Null, 404)
        .await;
    drop(host);
    let default = capture(&reset)["default_config"].clone();
    let mut org_default = default.clone();
    org_default["debounce_seconds"] = json!(2);
    checked(client.put(format!("{org}/v1/groups/sandbox/policy")).bearer_auth(&owner).json(&json!({
        "modules":{"intentions":{"management":"org_required","locked_fields":["prompt"],"janitor_defaults":{"capture":org_default}},
            "stories":{"management":"org_blocked","reason":"organization policy fixture"}}
    })), 200).await;
    let host = start("member").await;
    assert_eq!(host.get(MODULE).await["enabled"], true);
    host.request(
        Method::POST,
        "/modules/intentions/disable",
        Value::Null,
        403,
    )
    .await;
    host.request(Method::POST, "/modules/stories/enable", Value::Null, 403)
        .await;
    host.request(
        Method::PATCH,
        "/modules/intentions/janitors/capture",
        json!({"prompt":"replace"}),
        403,
    )
    .await;
    host.patch("capture", json!({"debounce_seconds":5})).await;
    let reset = host
        .request(
            Method::POST,
            "/modules/intentions/janitors/capture/reset",
            Value::Null,
            200,
        )
        .await;
    assert_eq!(capture(&reset)["current_config"], org_default);
    assert_eq!(capture(&reset)["customized"], false);
    let latencies = arrivals
        .lock()
        .unwrap()
        .iter()
        .map(|a| a.ended.duration_since(a.began).as_millis())
        .collect::<Vec<_>>();
    println!(
        "MODULE_SANDBOX burst_to_persist_ms={combined_ms} host_idle_rss_kib={idle_ram} host_peak_rss_kib={rss_peak} calls={} tokens={} upstream_latency_ms={latencies:?}",
        usage.0, usage.1
    );
    local.abort();
    eu.abort();
    global.abort();
    org_task.abort();
}
