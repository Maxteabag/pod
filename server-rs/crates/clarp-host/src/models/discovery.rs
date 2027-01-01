//! Live provider model discovery and 6-hour disk caching (`model-discovery-cache.json`)
//! for Anthropic (`GET /v1/models`) and Antigravity (`agy acp` `session/new` `availableModels`).
//!
//! All HTTP calls use direct `ureq::Agent` with bounded timeouts and never log credentials
//! or raw error bodies. All subprocesses go through `crate::child::asynchronous`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clarp_backend::catalogue;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

/// Disk cache filename stored under `<data_dir>`.
pub const DISCOVERY_CACHE_FILE: &str = "model-discovery-cache.json";
/// 6-hour TTL for live provider discovery disk caches.
pub const DISCOVERY_TTL_MS: i64 = 6 * 60 * 60 * 1_000;
const DISCOVERY_SCHEMA: u32 = 1;
const HTTP_TIMEOUT: Duration = Duration::from_secs(5);
const HTTP_BODY_LIMIT: u64 = 512 * 1024;
const ACP_LINE_LIMIT: u64 = 2 * 1024 * 1024;
/// Bounded timeout for `agy models` fast CLI path before falling back to `agy acp`.
const AGY_MODELS_TIMEOUT: Duration = Duration::from_secs(8);
/// Realistic bounded timeout for cold `agy acp` (`initialize` + `session/new`).
const AGY_ACP_TIMEOUT: Duration = Duration::from_secs(25);
const CA_BUNDLES: [&str; 3] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/cert.pem",
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DiscoveryCache {
    schema_version: u32,
    #[serde(default)]
    anthropic: Option<CachedProbe>,
    #[serde(default)]
    agy_acp: Option<CachedProbe>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedProbe {
    digest: String,
    fetched_at_ms: i64,
    #[serde(default)]
    source_kind: String,
    #[serde(default)]
    source_detail: String,
    models: Vec<Value>,
}

/// Live probe output for one provider: normalized model rows + provider source descriptor.
#[derive(Debug, Clone, Default)]
pub(crate) struct LiveProbe {
    pub models: Vec<Value>,
    pub source_kind: &'static str,
    pub source_detail: &'static str,
}

impl LiveProbe {
    pub(crate) fn source(&self) -> Option<(&str, &str)> {
        (!self.models.is_empty() && !self.source_kind.is_empty())
            .then_some((self.source_kind, self.source_detail))
    }
}

struct ProcessGroup(i32);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(self.0),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

fn cache_path(data_dir: &Path) -> Option<PathBuf> {
    (!data_dir.as_os_str().is_empty() && data_dir.is_dir())
        .then(|| data_dir.join(DISCOVERY_CACHE_FILE))
}

fn read_cache(path: &Path) -> DiscoveryCache {
    let Ok(bytes) = std::fs::read(path) else {
        return DiscoveryCache {
            schema_version: DISCOVERY_SCHEMA,
            ..Default::default()
        };
    };
    let Ok(cache) = serde_json::from_slice::<DiscoveryCache>(&bytes) else {
        return DiscoveryCache {
            schema_version: DISCOVERY_SCHEMA,
            ..Default::default()
        };
    };
    if cache.schema_version != DISCOVERY_SCHEMA {
        return DiscoveryCache {
            schema_version: DISCOVERY_SCHEMA,
            ..Default::default()
        };
    }
    cache
}

fn write_cache(path: &Path, cache: &DiscoveryCache) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let Some(parent) = path.parent() else {
        return;
    };
    let Ok(payload) = serde_json::to_vec(cache) else {
        return;
    };
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".model-discovery-cache.{}.{seq}.tmp",
        std::process::id()
    ));
    if std::fs::write(&tmp, payload).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn is_fresh(entry: &CachedProbe, digest: &str, now_ms: i64) -> bool {
    entry.digest == digest
        && !entry.models.is_empty()
        && now_ms >= entry.fetched_at_ms
        && now_ms - entry.fetched_at_ms < DISCOVERY_TTL_MS
}

fn restamp_observed(models: &[Value], observed_at: &str) -> Vec<Value> {
    models
        .iter()
        .cloned()
        .map(|mut item| {
            if let Some(src) = item.get_mut("source").and_then(Value::as_object_mut) {
                src.insert("observed_at".into(), json!(observed_at));
            }
            item
        })
        .collect()
}

fn hex_digest(bytes: &[u8]) -> String {
    let sum = Sha256::digest(bytes);
    let mut out = [0u8; 16];
    out.copy_from_slice(&sum[..16]);
    crate::tagged::hex16(&out)
}

fn claude_config_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude"))
}

enum AnthropicAuth {
    ApiKey(String),
    OAuthBearer(String),
}

impl AnthropicAuth {
    fn digest(&self) -> String {
        let mut h = Sha256::new();
        match self {
            Self::ApiKey(key) => {
                h.update(b"api-key:");
                h.update(key.as_bytes());
            }
            Self::OAuthBearer(token) => {
                h.update(b"oauth:");
                h.update(token.as_bytes());
            }
        }
        let sum = h.finalize();
        let mut out = [0u8; 16];
        out.copy_from_slice(&sum[..16]);
        crate::tagged::hex16(&out)
    }
}

fn resolve_anthropic_auth(home: &Path, now_ms: i64) -> Option<AnthropicAuth> {
    if let Ok(key) = std::env::var("ANTHROPIC_API_KEY") {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            return Some(AnthropicAuth::ApiKey(trimmed.to_owned()));
        }
    }
    let cred_path = claude_config_dir(home).join(".credentials.json");
    let bytes = std::fs::read(cred_path).ok()?;
    let cred: Value = serde_json::from_slice(&bytes).ok()?;
    let oauth = &cred["claudeAiOauth"];
    let expiry = match &oauth["expiresAt"] {
        v if !clarp_kernel::python::truthy(v) => 0,
        Value::Number(n) => n.as_i64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    if expiry != 0 && expiry <= now_ms {
        return None;
    }
    let token = oauth["accessToken"].as_str()?.trim();
    (!token.is_empty()).then(|| AnthropicAuth::OAuthBearer(token.to_owned()))
}

fn anthropic_models_url() -> Option<(String, bool)> {
    match std::env::var("POD_ANTHROPIC_MODELS_BASE_URL") {
        Ok(raw) if !raw.trim().is_empty() => {
            let parsed = url::Url::parse(raw.trim()).ok()?;
            if parsed.scheme() != "http" || parsed.host_str() != Some("127.0.0.1") {
                return None;
            }
            let base = raw.trim().trim_end_matches('/');
            Some((format!("{base}/v1/models?limit=100"), true))
        }
        _ => {
            if std::env::var_os("CLARP_SEALED").is_some_and(|v| !v.is_empty()) {
                return None;
            }
            Some((
                "https://api.anthropic.com/v1/models?limit=100".to_owned(),
                false,
            ))
        }
    }
}

fn fetch_anthropic_models_sync(
    auth: &AnthropicAuth,
    efforts: &Value,
    observed_at: &str,
) -> Option<Vec<Value>> {
    let (url, local) = anthropic_models_url()?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!local)
        .max_redirects(0)
        .proxy(None)
        .timeout_global(Some(HTTP_TIMEOUT))
        .build()
        .into();
    let mut req = agent
        .get(url.as_str())
        .header("Accept", "application/json")
        .header("anthropic-version", "2023-06-01");
    req = match auth {
        AnthropicAuth::ApiKey(key) => {
            let mut val = axum::http::HeaderValue::from_str(key).ok()?;
            val.set_sensitive(true);
            req.header("x-api-key", val)
        }
        AnthropicAuth::OAuthBearer(token) => {
            let mut val = axum::http::HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
            val.set_sensitive(true);
            req.header("Authorization", val)
                .header("anthropic-beta", "oauth-2025-04-20")
        }
    };
    let mut response = req.call().ok()?;
    if !response.status().is_success() {
        return None;
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(HTTP_BODY_LIMIT)
        .read_to_string()
        .ok()?;
    let models = catalogue::anthropic_api_models(&body, efforts, observed_at);
    (!models.is_empty()).then_some(models)
}

/// Discovers live Claude models from Anthropic's `GET /v1/models`, using the 6-hour disk
/// cache under `<data_dir>/model-discovery-cache.json` invalidated on login change.
pub(crate) async fn discover_anthropic(
    home: PathBuf,
    data_dir: PathBuf,
    observed_at: String,
    now_ms: i64,
) -> LiveProbe {
    let efforts = catalogue::declared("claude")["efforts"].clone();
    tokio::task::spawn_blocking(move || {
        let Some(auth) = resolve_anthropic_auth(&home, now_ms) else {
            return LiveProbe::default();
        };
        let digest = auth.digest();
        let disk = cache_path(&data_dir);
        if let Some(path) = &disk {
            let cache = read_cache(path);
            if let Some(entry) = &cache.anthropic
                && is_fresh(entry, &digest, now_ms)
            {
                return LiveProbe {
                    models: restamp_observed(&entry.models, &observed_at),
                    source_kind: "api_probe",
                    source_detail: "anthropic /v1/models",
                };
            }
        }
        let Some(models) = fetch_anthropic_models_sync(&auth, &efforts, &observed_at) else {
            return LiveProbe::default();
        };
        if let Some(path) = &disk {
            let mut cache = read_cache(path);
            cache.schema_version = DISCOVERY_SCHEMA;
            cache.anthropic = Some(CachedProbe {
                digest,
                fetched_at_ms: now_ms,
                source_kind: "api_probe".into(),
                source_detail: "anthropic /v1/models".into(),
                models: models.clone(),
            });
            write_cache(path, &cache);
        }
        LiveProbe {
            models,
            source_kind: "api_probe",
            source_detail: "anthropic /v1/models",
        }
    })
    .await
    .unwrap_or_default()
}

fn agy_cache_digest(home: &Path, version_text: &str) -> String {
    let mut h = Sha256::new();
    h.update(version_text.trim().as_bytes());
    h.update(b"\0");
    let profile = clarp_backend::agy_acp::profile();
    if let Some(dir) = &profile {
        h.update(dir.to_string_lossy().as_bytes());
    }
    h.update(b"\0");
    let root = profile.unwrap_or_else(|| home.join(".gemini"));
    // The same list also feeds proactive checks. A seat switch in the
    // native CLI need not update any of the legacy credential files.
    if let Some(account) = super::check_account::agy(&root) {
        h.update(account);
    }
    for rel in [
        "antigravity-cli/oauth_creds.json",
        "antigravity-cli/google_accounts.json",
        "oauth_creds.json",
    ] {
        if let Ok(meta) = std::fs::metadata(root.join(rel)) {
            h.update(rel.as_bytes());
            h.update(meta.len().to_le_bytes());
            if let Ok(modified) = meta.modified()
                && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
            {
                h.update(dur.as_secs().to_le_bytes());
            }
        }
    }
    hex_digest(&h.finalize())
}

fn agy_child_env() -> clarp_backend::agy_acp::ChildEnv {
    let bundle = std::env::var_os("SSL_CERT_FILE")
        .is_none()
        .then(|| CA_BUNDLES.iter().find(|path| Path::new(path).is_file()))
        .flatten()
        .copied();
    let over_ssh = std::env::var_os("SSH_CONNECTION").is_some();
    clarp_backend::agy_acp::child_env(
        clarp_backend::agy_acp::profile().as_deref(),
        bundle,
        over_ssh,
    )
}

async fn probe_agy_cli_models(program: &Path, observed_at: &str) -> Vec<Value> {
    // `agy models` does not accept `--gemini-dir`; when a custom profile is configured, skip
    // directly to the ACP probe which honours `--gemini-dir`.
    if clarp_backend::agy_acp::profile().is_some() {
        return Vec::new();
    }
    let env = agy_child_env();
    let mut cmd = crate::child::asynchronous(program);
    cmd.arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    for var in env.removed {
        cmd.env_remove(var);
    }
    for (var, val) in env.set {
        cmd.env(var, val);
    }
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let Some(pid) = child.id() else {
        return Vec::new();
    };
    let _group = ProcessGroup(pid as i32);
    let Some(stdout) = child.stdout.take() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut reader = stdout.take(ACP_LINE_LIMIT + 1);
    let done = tokio::time::timeout(AGY_MODELS_TIMEOUT, async {
        reader.read_to_end(&mut out).await.ok()?;
        let status = child.wait().await.ok()?;
        status.success().then_some(())
    })
    .await;
    if !matches!(done, Ok(Some(()))) || out.len() as u64 > ACP_LINE_LIMIT {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out);
    catalogue::agy_models(&text, observed_at)
}

async fn probe_agy_acp_session_new(program: &Path, cwd: &Path, observed_at: &str) -> Vec<Value> {
    let env = agy_child_env();
    let mut cmd = crate::child::asynchronous(program);
    cmd.args(["acp", "--sandbox", "--include-default-customizations=false"])
        .args(&env.args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    for var in env.removed {
        cmd.env_remove(var);
    }
    for (var, val) in env.set {
        cmd.env(var, val);
    }
    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };
    let Some(pid) = child.id() else {
        return Vec::new();
    };
    let _group = ProcessGroup(pid as i32);
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Vec::new();
    };
    let cwd_str = cwd.display().to_string();
    let probe = async {
        let mut lines = BufReader::new(stdout.take(ACP_LINE_LIMIT)).lines();
        let init = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": {"name": "clarp-model-probe", "version": "1"}
            }
        });
        stdin.write_all(format!("{init}\n").as_bytes()).await.ok()?;
        stdin.flush().await.ok()?;

        loop {
            let line = lines.next_line().await.ok()??;
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if msg["id"] == 1 {
                if msg.get("error").is_some_and(|e| !e.is_null()) {
                    return None;
                }
                break;
            }
        }

        let new_session = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": {"cwd": cwd_str, "mcpServers": []}
        });
        stdin
            .write_all(format!("{new_session}\n").as_bytes())
            .await
            .ok()?;
        stdin.flush().await.ok()?;

        loop {
            let line = lines.next_line().await.ok()??;
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if msg["id"] == 2 {
                if msg.get("error").is_some_and(|e| !e.is_null()) {
                    return None;
                }
                let models = catalogue::agy_acp_models(&msg["result"], observed_at);
                return (!models.is_empty()).then_some(models);
            }
        }
    };
    let result = tokio::time::timeout(AGY_ACP_TIMEOUT, probe)
        .await
        .ok()
        .flatten();
    drop(stdin);
    let _ = child.kill().await;
    result.unwrap_or_default()
}

/// Discovers live Antigravity models via 6-hour disk cache (invalidated on `agy --version`
/// or login change), trying `agy models` first and falling back to an ACP `session/new`
/// `availableModels` probe when `agy models` prints empty or is unavailable.
pub(crate) async fn discover_agy_acp(
    program: PathBuf,
    home: PathBuf,
    data_dir: PathBuf,
    version_text: String,
    observed_at: String,
    now_ms: i64,
) -> LiveProbe {
    let home_for_digest = home.clone();
    let version_for_digest = version_text.clone();
    let data_for_read = data_dir.clone();
    let obs_for_read = observed_at.clone();
    let (digest, cached) = tokio::task::spawn_blocking(move || {
        let digest = agy_cache_digest(&home_for_digest, &version_for_digest);
        let cached = cache_path(&data_for_read).and_then(|path| {
            let cache = read_cache(&path);
            cache
                .agy_acp
                .filter(|entry| is_fresh(entry, &digest, now_ms))
                .map(|entry| {
                    let detail = if entry.source_detail == "agy models" {
                        "agy models"
                    } else {
                        "agy acp availableModels"
                    };
                    LiveProbe {
                        models: restamp_observed(&entry.models, &obs_for_read),
                        source_kind: "cli_probe",
                        source_detail: detail,
                    }
                })
        });
        (digest, cached)
    })
    .await
    .unwrap_or_default();

    if let Some(hit) = cached {
        return hit;
    }

    let cli_models = probe_agy_cli_models(&program, &observed_at).await;
    let (models, detail) = if !cli_models.is_empty() {
        (cli_models, "agy models")
    } else {
        let cwd = if home.is_dir() {
            home.clone()
        } else {
            std::env::temp_dir()
        };
        let acp_models = probe_agy_acp_session_new(&program, &cwd, &observed_at).await;
        (acp_models, "agy acp availableModels")
    };

    if models.is_empty() {
        return LiveProbe::default();
    }

    let models_to_save = models.clone();
    let detail_str = detail.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(path) = cache_path(&data_dir) {
            let mut cache = read_cache(&path);
            cache.schema_version = DISCOVERY_SCHEMA;
            cache.agy_acp = Some(CachedProbe {
                digest,
                fetched_at_ms: now_ms,
                source_kind: "cli_probe".into(),
                source_detail: detail_str,
                models: models_to_save,
            });
            write_cache(&path, &cache);
        }
    })
    .await;

    LiveProbe {
        models,
        source_kind: "cli_probe",
        source_detail: detail,
    }
}

/// Reads any cached live probe entries already on disk without spawning subprocesses or
/// making network requests (used by `told_fast_fallback` on cold boot).
pub(crate) fn cached_probes_sync(
    home: &Path,
    data_dir: &Path,
    observed_at: &str,
    now_ms: i64,
) -> (LiveProbe, LiveProbe) {
    let Some(path) = cache_path(data_dir) else {
        return (LiveProbe::default(), LiveProbe::default());
    };
    let cache = read_cache(&path);
    let anthropic = resolve_anthropic_auth(home, now_ms)
        .map(|auth| auth.digest())
        .and_then(|digest| {
            cache
                .anthropic
                .as_ref()
                .filter(|entry| is_fresh(entry, &digest, now_ms))
                .map(|entry| LiveProbe {
                    models: restamp_observed(&entry.models, observed_at),
                    source_kind: "api_probe",
                    source_detail: "anthropic /v1/models",
                })
        })
        .unwrap_or_default();
    // For fast fallback we don't have `agy --version` yet; serve any unexpired disk entry.
    let agy = cache
        .agy_acp
        .as_ref()
        .filter(|entry| {
            !entry.models.is_empty()
                && now_ms >= entry.fetched_at_ms
                && now_ms - entry.fetched_at_ms < DISCOVERY_TTL_MS
        })
        .map(|entry| LiveProbe {
            models: restamp_observed(&entry.models, observed_at),
            source_kind: "cli_probe",
            source_detail: if entry.source_detail == "agy models" {
                "agy models"
            } else {
                "agy acp availableModels"
            },
        })
        .unwrap_or_default();
    (anthropic, agy)
}
