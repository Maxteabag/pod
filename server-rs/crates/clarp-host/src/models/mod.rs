//! The models an app's picker offers: the tools this Host runs, asked what they have.
//!
//! `GET /agent-model-options` answers with a row for each tool: how it is shown, whether
//! it is on this machine and in which version, and the models it can run. The rows are
//! made by [`clarp_backend::catalogue`] with 3-tier layering:
//! 1. Live CLI/API probes (Anthropic `GET /v1/models`, `agy acp` `availableModels` / `agy models`,
//!    `codex debug models`, `opencode models`, Claude's account cache), backed by a 6h disk cache.
//! 2. Validated cached remote `catalogue.json` (6h background refresh).
//! 3. Compiled-in bundled `catalogue.json` (`static_fallback`).

pub(crate) mod discovery;
pub(crate) mod remote_catalogue;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use clarp_backend::catalogue::{self, Discovery, Found, Said};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::edge::App;
use discovery::LiveProbe;
use remote_catalogue::{LoadedCatalogue, RemoteCatalogue};

/// The tools this Host runs, in the order an app lists them.
pub(crate) const TOOLS: [&str; 7] = [
    "claude", "codex", "agy-acp", "grok", "opencode", "deepseek", "muse",
];
/// How long a tool has to answer one question about itself, where nothing else is declared
/// of the question.
const WITHIN: Duration = Duration::from_millis(2_500);
/// How long what was found is told again without asking.
const KEPT_FOR: Duration = Duration::from_secs(300);
/// The efforts Antigravity ends a model's name in, which it offers over ACP as a thinking
/// level apart from the model.
const ACP_EFFORTS: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];

/// Whether a tool that lists these `ids` runs this `model`. Antigravity's lists name a model
/// with its effort or without it, by where they were read, and a turn takes either.
pub(crate) fn model_is_offered(tool: &str, model: &str, ids: &[&str]) -> bool {
    let model = model.trim();
    let has_effort = |id: &str| {
        id.rsplit_once('-')
            .is_some_and(|(_, effort)| ACP_EFFORTS.contains(&effort))
    };
    let with_effort = |base: &str, whole: &str| {
        whole
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|effort| ACP_EFFORTS.contains(&effort))
    };
    ids.contains(&model)
        || (tool == clarp_backend::agy_acp::ID
            && ids
                .iter()
                .any(|id| with_effort(model, id) || (!has_effort(id) && with_effort(id, model))))
}

/// Capabilities declared in the catalogue that this Host does not advertise yet.
const NOT_YET: [(&str, &[&str]); 4] = [
    (
        "claude",
        &["supports_steer", "supports_auth", "supports_usage"],
    ),
    (
        "codex",
        &[
            "supports_fork",
            "supports_steer",
            "supports_compact",
            "supports_mcp",
            "supports_auth",
            "supports_usage",
        ],
    ),
    ("agy-acp", &["supports_compact", "supports_steer"]),
    ("grok", &["supports_compact", "supports_auth"]),
];

/// What was found, with when, and under which logins.
struct Kept {
    at: Instant,
    logins: [u8; 32],
    told: Value,
}

/// What was last found of the tools, kept for a while.
#[derive(Default)]
pub struct Shelf {
    data_dir: PathBuf,
    remote: Arc<RemoteCatalogue>,
    kept: Arc<std::sync::Mutex<Option<Kept>>>,
    reading: tokio::sync::Mutex<()>,
    generation: Arc<AtomicU64>,
}

/// Where a tool's program is: a path that is a file, or the first of that name on the
/// path. `None`: it is not on this machine.
fn located(name: &str) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return path.is_file().then_some(path);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// The file in which Claude Code keeps what its account may run.
fn claude_file(home: &Path) -> PathBuf {
    let named = std::env::var_os("CLAUDE_CONFIG_FILE").filter(|named| !named.is_empty());
    named.map_or_else(|| home.join(".claude.json"), PathBuf::from)
}

/// A file's text, whatever bytes it holds. `None`: there is none to read.
fn text_of(file: &Path) -> Option<String> {
    let bytes = std::fs::read(file).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// What stands for the logins under which the tools were asked: Claude's account/model cache
/// plus credentials/API key presence, and Codex's auth file. Only a digest, in memory.
fn logins(home: &Path) -> [u8; 32] {
    let mut all = Sha256::new();
    let kept = text_of(&claude_file(home)).unwrap_or_default();
    let kept: Value = serde_json::from_str(&kept).unwrap_or_default();
    let of_models = json!([
        kept["oauthAccount"]["accountUuid"],
        kept["oauthAccount"]["organizationUuid"],
        kept["modelAccessCache"],
        kept["additionalModelOptionsCache"],
    ]);
    all.update(of_models.to_string().as_bytes());
    let claude_creds = crate::logins::files(home)
        .remove("claude")
        .and_then(|file| std::fs::read(file).ok());
    all.update(Sha256::digest(claude_creds.unwrap_or_default()));
    let api_key = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
    all.update(Sha256::digest(api_key.as_bytes()));
    let codex = crate::logins::files(home).remove("codex");
    let codex = codex.and_then(|file| std::fs::read(file).ok());
    all.update(Sha256::digest(codex.unwrap_or_default()));
    all.finalize().into()
}

/// Starts a tool for one answer about itself: how it ended and what it printed. What it
/// writes aside is not read. `None`: it could not be started, or did not answer in time.
pub(crate) async fn asked(
    program: &Path,
    args: &[String],
    within: Duration,
) -> Option<(i32, String)> {
    let mut command = crate::child::asynchronous(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let child = command.spawn().ok()?;
    let done = tokio::time::timeout(within, child.wait_with_output()).await;
    let done = done.ok()?.ok()?;
    let printed = String::from_utf8_lossy(&done.stdout).into_owned();
    Some((done.status.code().unwrap_or(-1), printed))
}

/// A tool's row, from what the tool says of itself now plus cached remote fallback.
async fn row_of(
    tool: &str,
    home: &Path,
    data_dir: &Path,
    observed_at: &str,
    now_ms: i64,
    remote: Option<&LoadedCatalogue>,
    listing: &tokio::sync::OnceCell<Option<String>>,
) -> Value {
    let program = clarp_backend::program(tool).and_then(|name| located(&name));
    let how = catalogue::declared(tool)["asked"].clone();
    let for_its_version = ["--version".to_string()];
    let (version, models, live) = match &program {
        None => (None, None, LiveProbe::default()),
        Some(program) => {
            let version_fut = asked(program, &for_its_version, WITHIN);
            let declared = how["within_s"].as_f64().filter(|seconds| *seconds > 0.0);
            let within = declared.map_or(WITHIN, Duration::from_secs_f64);
            if tool == clarp_backend::agy_acp::ID {
                let version = version_fut.await;
                let ver_text = version
                    .as_ref()
                    .filter(|(exit, _)| *exit == 0)
                    .map(|(_, out)| out.clone())
                    .unwrap_or_default();
                let live = discovery::discover_agy_acp(
                    program.clone(),
                    home.to_owned(),
                    data_dir.to_owned(),
                    ver_text,
                    observed_at.to_owned(),
                    now_ms,
                )
                .await;
                (version, None, live)
            } else {
                let models_fut = async {
                    match how["how"].as_str() {
                        Some("listing") => listing
                            .get_or_init(|| async {
                                let args = ["models".to_string(), "--verbose".to_string()];
                                asked(program, &args, WITHIN)
                                    .await
                                    .filter(|(code, _)| *code == 0)
                                    .map(|(_, text)| text)
                            })
                            .await
                            .clone(),
                        Some("command") => {
                            let with: Vec<String> = how["with"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|word| word.as_str().map(str::to_string))
                                .collect();
                            let said = asked(program, &with, within).await;
                            said.filter(|(exit, _)| *exit == 0).map(|(_, out)| out)
                        }
                        Some("directory") if tool == "muse" => {
                            let root = clarp_backend::past::native_home(
                                clarp_kernel::grok_muse::Tool::Muse,
                                home,
                            );
                            tokio::task::spawn_blocking(move || {
                                let mut paths: Vec<_> =
                                    std::fs::read_dir(root.join("model-catalog"))
                                        .ok()?
                                        .flatten()
                                        .map(|e| e.path())
                                        .filter(|p| p.extension().is_some_and(|e| e == "json"))
                                        .collect();
                                paths.sort();
                                let mut rows = Vec::new();
                                for path in paths {
                                    let Some(raw) = text_of(&path) else { break };
                                    let data: Value =
                                        serde_json::from_str(&raw).unwrap_or_default();
                                    rows.extend(
                                        data["rows"].as_array().into_iter().flatten().cloned(),
                                    );
                                }
                                Some(json!({"rows":rows}).to_string())
                            })
                            .await
                            .ok()
                            .flatten()
                        }
                        Some("file") => {
                            let file = claude_file(home);
                            let read = tokio::task::spawn_blocking(move || text_of(&file));
                            read.await.ok().flatten()
                        }
                        _ => None,
                    }
                };
                let live_fut = async {
                    if tool == "claude" {
                        discovery::discover_anthropic(
                            home.to_owned(),
                            data_dir.to_owned(),
                            observed_at.to_owned(),
                            now_ms,
                        )
                        .await
                    } else {
                        LiveProbe::default()
                    }
                };
                tokio::join!(version_fut, models_fut, live_fut)
            }
        }
    };
    let program = program.map(|path| path.display().to_string());
    let found = Found {
        program: program.as_deref(),
        version: version.as_ref().map(|(exit, out)| Said {
            exit: *exit,
            out,
            err: "",
        }),
        models: models.as_deref(),
    };
    let discovery = Discovery {
        live_models: &live.models,
        live_source: live.source(),
        remote_catalogue: remote.map(|loaded| &loaded.value),
        remote_freshness: remote.map_or("", |loaded| loaded.freshness),
    };
    let mut row = catalogue::row_with_discovery(tool, &found, &discovery, observed_at);
    let not_yet = NOT_YET.iter().find(|(name, _)| *name == tool);
    for flag in not_yet.map_or(&[][..], |(_, flags)| *flags) {
        row[*flag] = json!(false);
    }
    if matches!(tool, "opencode" | "deepseek") {
        let home = home.to_owned();
        let deepseek = tool == "deepseek";
        let joined = tokio::task::spawn_blocking(move || {
            crate::logins::opencode::group_models(&home, row, deepseek)
        });
        return joined.await.unwrap_or_default();
    }
    row
}

impl Shelf {
    /// Creates a shelf backed by disk caches under `data_dir`.
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            ..Self::default()
        }
    }

    /// Forgets what was found, so that the next who asks has the tools asked again.
    pub fn forget(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        *self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Use the picker’s last list, or its bundled defaults before discovery. Starting every
    /// provider to probe its capabilities would delay a check and every call waiting on one.
    pub(crate) fn highest_effort(&self, tool: &str, model: &str) -> Option<(String, String)> {
        let model = model.trim();
        if model.is_empty() {
            return None;
        }
        let kept = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bundled;
        let rows = match kept
            .as_ref()
            .and_then(|k| k.told["providers"][tool]["models"].as_array())
        {
            Some(rows) if !rows.is_empty() => rows,
            _ => {
                bundled = catalogue::declared(tool);
                bundled["models"].as_array()?
            }
        };
        let levels = clarp_backend::efforts(tool);
        if tool == clarp_backend::agy_acp::ID {
            // ACP gives a level folded into the model id precedence over a separate effort.
            // Some lists advertise more levels for a given model than the generic flag takes.
            let base = model
                .rsplit_once('-')
                .filter(|(_, level)| ACP_EFFORTS.contains(level))
                .map_or(model, |(base, _)| base);
            let ids = rows
                .iter()
                .filter_map(|row| row["id"].as_str())
                .collect::<Vec<_>>();
            for level in ACP_EFFORTS.iter().rev() {
                let folded = format!("{base}-{level}");
                if ids.contains(&folded.as_str()) {
                    return Some((folded, (*level).to_owned()));
                }
            }
            let highest = levels.last()?;
            return ids
                .contains(&base)
                .then(|| (base.to_owned(), (*highest).to_owned()));
        }
        let row = rows.iter().find(|row| row["id"] == model)?;
        let supported = row["supported_efforts"].as_array();
        let highest = levels.iter().rev().find(|level| {
            supported.is_none_or(|list| list.iter().any(|value| value.as_str() == Some(**level)))
        })?;
        Some((model.to_owned(), (*highest).to_owned()))
    }

    /// Why a tool has no model of this name, checked against its observed list.
    pub fn policy_model_error(&self, tool: &str, model: &str) -> Option<String> {
        let tool = clarp_backend::canonical_id(tool);
        if !matches!(tool, "codex" | "agy-acp") {
            return None;
        }
        let kept = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let row = kept
            .as_ref()
            .map(|k| &k.told["providers"][tool])
            .filter(|r| r["source"]["kind"] == "cli_probe")?;
        let mut ids: Vec<_> = row["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["id"].as_str())
            .collect();
        let model = model.trim();
        if model_is_offered(tool, model, &ids) || (ids.is_empty() && tool == "codex") {
            return None;
        }
        let reason = "Invalid provider model identifier";
        ids.sort_unstable();
        Some(format!(
            "{reason}: {tool} has no model '{model}'; it offers {}",
            ids.join(", ")
        ))
    }

    pub async fn model_error(&self, tool: &str, model: &str, now_ms: i64) -> Option<String> {
        self.policy_model_error(tool, model)?;
        self.told(now_ms).await;
        self.policy_model_error(tool, model)
    }

    pub async fn found_once(&self, now_ms: i64) {
        let found = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if !found {
            self.told(now_ms).await;
        }
    }

    /// The catalogue: what was found within the last five minutes under the logins that
    /// are there now, or what the tools say when they are asked now.
    pub async fn told(&self, now_ms: i64) -> Value {
        let home = crate::config::home();
        let of = home.clone();
        let logins = tokio::task::spawn_blocking(move || logins(&of)).await;
        let logins = logins.unwrap_or_default();
        let _reader = self.reading.lock().await;
        if let Some(kept) = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            && kept.at.elapsed() <= KEPT_FOR
            && kept.logins == logins
        {
            return kept.told.clone();
        }
        let observed_at = crate::wire::to_the_second(now_ms);
        let kept_ref = Arc::clone(&self.kept);
        let gen_ref = Arc::clone(&self.generation);
        let remote = self
            .remote
            .load_or_refresh(&self.data_dir, now_ms, move || {
                gen_ref.fetch_add(1, Ordering::Release);
                *kept_ref
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            })
            .await;
        let listing = tokio::sync::OnceCell::new();
        let asked = TOOLS.map(|tool| {
            row_of(
                tool,
                &home,
                &self.data_dir,
                &observed_at,
                now_ms,
                remote.as_ref(),
                &listing,
            )
        });
        let found = futures_util::future::join_all(asked).await;
        let named = TOOLS.iter().map(|tool| (*tool).to_string());
        let rows: Vec<(String, Value)> = named.zip(found).collect();
        let told = catalogue::whole(rows, &observed_at);
        *self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Kept {
            at: Instant::now(),
            logins,
            told: told.clone(),
        });
        told
    }
}

/// The configured model for a backend when the agent has selected none.
pub(crate) async fn default_for(app: &App, backend: &str) -> Option<String> {
    if let Some(model) = crate::telling::configured_model(&app.mouth.owners(), backend) {
        return Some(model);
    }
    if !matches!(backend, "claude" | "codex") {
        return None;
    }
    let backend = backend.to_owned();
    tokio::task::spawn_blocking(move || {
        let home = crate::config::home();
        match backend.as_str() {
            "claude" => {
                let config = std::env::var_os("CLAUDE_CONFIG_DIR")
                    .filter(|directory| !directory.is_empty())
                    .map_or_else(|| home.join(".claude"), PathBuf::from);
                std::env::var("ANTHROPIC_MODEL")
                    .ok()
                    .filter(|model| !model.is_empty())
                    .or_else(|| {
                        let settings =
                            std::fs::read_to_string(config.join("settings.json")).ok()?;
                        let settings: Value = serde_json::from_str(&settings).ok()?;
                        settings["model"].as_str().map(str::to_owned)
                    })
            }
            "codex" => {
                let config = crate::past::codex_home(&home).join("config.toml");
                let config = std::fs::read_to_string(config).ok()?;
                let config: toml::Table = config.parse().ok()?;
                let profile = crate::owner::text_at(&config, &["profile"]);
                profile
                    .as_deref()
                    .and_then(|profile| {
                        crate::owner::text_at(&config, &["profiles", profile, "model"])
                    })
                    .or_else(|| crate::owner::text_at(&config, &["model"]))
            }
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

fn finish_told(
    app: &App,
    mut told: Value,
    auth: Result<Value, crate::edge::ApiError>,
    used_up: &crate::quota::UsedUp,
    claude_default: Option<&str>,
    codex_default: Option<&str>,
) -> Value {
    if let Ok(auth) = auth {
        for status in auth["backends"].as_array().into_iter().flatten() {
            let Some(row) = status["id"]
                .as_str()
                .and_then(|id| told["providers"].get_mut(id))
            else {
                continue;
            };
            let authenticated = if status["logged_in"] == true {
                Some(true)
            } else if status["installed"] == false
                || matches!(status["state"].as_str(), Some("signed_out" | "expired"))
            {
                Some(false)
            } else {
                None
            };
            row["authenticated"] = json!(authenticated);
            row["authentication_source"]["detail"] = json!("backend-auth");
            if authenticated.is_some() {
                row["authentication_source"]["kind"] = json!("backend_auth");
            }
        }
    }
    crate::agent_transit::annotate_with(app, &mut told, used_up, claude_default, codex_default);
    if let Some(providers) = told["providers"].as_object_mut() {
        for (tool, row) in providers {
            let harness = clarp_backend::by_id(tool).and_then(|backend| backend.runs_through());
            row["runs_through"] = json!(harness);
            if tool == clarp_backend::agy_acp::ID {
                row["past_sessions_backend"] = json!(clarp_backend::agy_acp::ID);
            }
        }
    }
    if crate::logins::sign_in::keeps(app) {
        for tool in clarp_kernel::sign_in::TOOLS {
            if let Some(row) = told["providers"].get_mut(tool) {
                row["supports_auth"] = json!(true);
            }
        }
    }
    let effective = crate::config::EffectiveGateway::for_app(app);
    if effective.enabled {
        let observed_at = told["observed_at"].as_str().unwrap_or_default().to_string();
        let row = effective.provider_row(&observed_at);
        if effective.profiles_only() {
            let mut only = serde_json::Map::new();
            only.insert(clarp_backend::gateway::ID.to_string(), row);
            told["providers"] = Value::Object(only);
        } else if let Some(providers) = told["providers"].as_object_mut() {
            providers.insert(clarp_backend::gateway::ID.to_string(), row);
        }
    }
    told
}

/// A profile-only account has no reason to probe local tools or their logins.
pub(crate) fn managed_catalogue(app: &App) -> Option<Value> {
    let effective = crate::config::EffectiveGateway::for_app(app);
    if !effective.profiles_only() {
        return None;
    }
    let at = crate::wire::to_the_second(app.clock.now_ms());
    let row = effective.provider_row(&at);
    Some(catalogue::whole(
        vec![(clarp_backend::gateway::ID.into(), row)],
        &at,
    ))
}

/// Builds a baseline `/agent-model-options` payload using only local files, disk discovery
/// caches, cached remote catalogue, and the bundled catalogue (zero external subprocesses).
pub(crate) async fn told_fast_fallback(app: &App) -> Value {
    if let Some(catalogue) = managed_catalogue(app) {
        return catalogue;
    }
    let now_ms = app.clock.now_ms();
    let observed_at = crate::wire::to_the_second(now_ms);
    let home = crate::config::home();
    let data_dir = app.config.data_dir.clone();
    let remote_store = Arc::clone(&app.models.remote);
    let base_fut = crate::packed::run_heavy(move || {
        let remote = remote_store.cached_sync(&data_dir, now_ms);
        let (cached_anthropic, cached_agy) =
            discovery::cached_probes_sync(&home, &data_dir, &observed_at, now_ms);
        let mut rows = Vec::with_capacity(TOOLS.len());
        for tool in TOOLS {
            let program = clarp_backend::program(tool).and_then(|name| located(&name));
            let how = catalogue::declared(tool)["asked"].clone();
            let models = match &program {
                None => None,
                Some(_) => match how["how"].as_str() {
                    Some("file") => text_of(&claude_file(&home)),
                    Some("directory") if tool == "muse" => {
                        let root = clarp_backend::past::native_home(
                            clarp_kernel::grok_muse::Tool::Muse,
                            &home,
                        );
                        std::fs::read_dir(root.join("model-catalog"))
                            .ok()
                            .map(|entries| {
                                let mut paths: Vec<_> = entries
                                    .flatten()
                                    .map(|e| e.path())
                                    .filter(|p| p.extension().is_some_and(|e| e == "json"))
                                    .collect();
                                paths.sort();
                                let mut items = Vec::new();
                                for path in paths {
                                    let Some(raw) = text_of(&path) else { break };
                                    let data: Value =
                                        serde_json::from_str(&raw).unwrap_or_default();
                                    items.extend(
                                        data["rows"].as_array().into_iter().flatten().cloned(),
                                    );
                                }
                                json!({"rows": items}).to_string()
                            })
                    }
                    _ => None,
                },
            };
            let program_str = program.map(|path| path.display().to_string());
            let found = Found {
                program: program_str.as_deref(),
                version: None,
                models: models.as_deref(),
            };
            let live = match tool {
                "claude" => &cached_anthropic,
                t if t == clarp_backend::agy_acp::ID => &cached_agy,
                _ => &LiveProbe::default(),
            };
            let discovery = Discovery {
                live_models: &live.models,
                live_source: live.source(),
                remote_catalogue: remote.as_ref().map(|loaded| &loaded.value),
                remote_freshness: remote.as_ref().map_or("", |loaded| loaded.freshness),
            };
            let mut row = catalogue::row_with_discovery(tool, &found, &discovery, &observed_at);
            let not_yet = NOT_YET.iter().find(|(name, _)| *name == tool);
            for flag in not_yet.map_or(&[][..], |(_, flags)| *flags) {
                row[*flag] = json!(false);
            }
            if matches!(tool, "opencode" | "deepseek") {
                row = crate::logins::opencode::group_models(&home, row, tool == "deepseek");
            }
            rows.push((tool.to_string(), row));
        }
        catalogue::whole(rows, &observed_at)
    });
    let (base, auth, quota, claude_default, codex_default) = tokio::join!(
        base_fut,
        crate::logins::sign_in::rows_local(app, true),
        crate::quota::rows(app),
        default_for(app, "claude"),
        default_for(app, "codex"),
    );
    let told =
        base.unwrap_or_else(|| catalogue::whole(Vec::new(), &crate::wire::to_the_second(now_ms)));
    let used_up = quota.used_up();
    finish_told(
        app,
        told,
        auth,
        &used_up,
        claude_default.as_deref(),
        codex_default.as_deref(),
    )
}

async fn told(State(app): State<App>) -> Json<Value> {
    if let Some(catalogue) = managed_catalogue(&app) {
        return Json(catalogue);
    }
    let (told, auth, quota, claude_default, codex_default) = tokio::join!(
        app.models.told(app.clock.now_ms()),
        crate::logins::sign_in::rows(&app, true, true),
        crate::quota::rows(&app),
        default_for(&app, "claude"),
        default_for(&app, "codex"),
    );
    let used_up = quota.used_up();
    Json(finish_told(
        &app,
        told,
        auth,
        &used_up,
        claude_default.as_deref(),
        codex_default.as_deref(),
    ))
}

pub fn routes() -> Router<App> {
    Router::new().route("/agent-model-options", get(told))
}

#[cfg(test)]
mod tests;
