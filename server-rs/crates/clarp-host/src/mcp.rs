//! The Host user's MCP catalog and the private subset handed to a Claude turn.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use clarp_actor::ShimOrder;
use serde_json::{Map, Value, json};

use crate::fleet::Told;
use crate::owner::FileStamp;

const CATALOG_CACHE_MAX: usize = 8;

type CatalogCache = HashMap<PathBuf, (FileStamp, Arc<Map<String, Value>>)>;

fn catalog_cache() -> &'static Mutex<CatalogCache> {
    static CACHE: OnceLock<Mutex<CatalogCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn empty_catalog() -> Arc<Map<String, Value>> {
    static EMPTY: OnceLock<Arc<Map<String, Value>>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::new(Map::new())))
}

fn catalog() -> Arc<Map<String, Value>> {
    let file = crate::config::home().join(".claude.json");
    let stamp = FileStamp::cacheable(&file);
    if let Some(stamp) = stamp {
        let cache = catalog_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((kept, servers)) = cache.get(&file)
            && *kept == stamp
        {
            return Arc::clone(servers);
        }
    }
    let Some(Value::Object(mut settings)) = fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    else {
        return empty_catalog();
    };
    let servers = match settings.remove("mcpServers") {
        Some(Value::Object(servers)) => Arc::new(servers),
        _ => empty_catalog(),
    };
    if let Some(stamp) = stamp
        && FileStamp::cacheable(&file) == Some(stamp)
    {
        let mut cache = catalog_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= CATALOG_CACHE_MAX && !cache.contains_key(&file) {
            cache.clear();
        }
        cache.insert(file, (stamp, Arc::clone(&servers)));
    }
    servers
}

/// Safe, redacted metadata for a personal MCP server configured on this Host.
/// Never includes secret headers, environment variable values, URLs, commands, or args.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PersonalMcpMeta {
    pub id: String,
    pub transport: String,
    pub auth_mode: String,
}

/// Reads safe metadata for local personal MCP servers from `<home>/.claude.json` without
/// exposing any secret headers, tokens, env vars, URLs, or local filesystem paths.
pub(crate) fn loaded_personal_metadata(home: &Path) -> Vec<PersonalMcpMeta> {
    let file = home.join(".claude.json");
    let Some(Value::Object(mut settings)) = fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    else {
        return Vec::new();
    };
    let Some(Value::Object(servers)) = settings.remove("mcpServers") else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(servers.len());
    for (id, entry) in servers {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let raw_type = obj
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let transport = match raw_type.as_str() {
            "sse" => "sse".to_string(),
            "http" | "streamable_http" | "streamable-http" => "streamable_http".to_string(),
            "stdio" => "stdio".to_string(),
            _ if obj.get("url").and_then(Value::as_str).is_some() => "streamable_http".to_string(),
            _ => "stdio".to_string(),
        };
        let headers_obj = obj.get("headers").and_then(Value::as_object);
        let has_bearer =
            headers_obj.is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")));
        let has_headers = headers_obj.is_some_and(|h| !h.is_empty());
        let has_env = obj
            .get("env")
            .and_then(Value::as_object)
            .is_some_and(|e| !e.is_empty());
        let auth_mode = if has_bearer {
            "bearer"
        } else if has_headers {
            "headers"
        } else if has_env {
            "env"
        } else {
            "none"
        }
        .to_string();
        out.push(PersonalMcpMeta {
            id,
            transport,
            auth_mode,
        });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

pub(crate) fn available() -> Vec<String> {
    names(&catalog())
}

fn names(catalog: &Map<String, Value>) -> Vec<String> {
    let mut names: Vec<_> = catalog.keys().cloned().collect();
    names.sort_unstable();
    names
}

pub(crate) fn edit(requested: &[Value]) -> (Vec<String>, Vec<String>) {
    let catalog = catalog();
    (
        clarp_kernel::mcp::edited_selection(requested, &catalog),
        names(&catalog),
    )
}

pub(crate) fn check(backend: &str, names: Option<&[String]>) -> Result<(), Told> {
    let Some(names) = names.filter(|names| !names.is_empty()) else {
        return Ok(());
    };
    let declared = clarp_backend::catalogue::declared(backend);
    let shown = &declared["shown"];
    let supports = shown["supports_mcp"].as_bool().unwrap_or_default();
    let label = shown["label"].as_str().unwrap_or(backend);
    clarp_kernel::mcp::check(names, supports, label, &catalog())
        .map_err(|(code, detail)| Told::new(400, code, detail))
}

/// This file can hold credentials from the catalog. Its path is passed to Claude, and
/// the launch thread holds it for the lifetime of the attempt.
pub(crate) struct ScopedConfig(PathBuf);

impl ScopedConfig {
    /// The file is no longer removed with this: whoever takes it removes it (a lane, when it
    /// leaves).
    pub(crate) fn keep(self) -> PathBuf {
        let this = std::mem::ManuallyDrop::new(self);
        this.0.clone()
    }
}

impl Drop for ScopedConfig {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("scopedMcpRemoveFail: {error}");
        }
    }
}

fn scoped(input: &Path, names: &[String]) -> std::io::Result<Option<ScopedConfig>> {
    // The file is read afresh when changed: a server removed from the catalog can no longer be granted.
    let catalog = catalog();
    let chosen: Map<_, _> = names
        .iter()
        .filter_map(|name| {
            catalog
                .get(name)
                .map(|server| (name.clone(), server.clone()))
        })
        .collect();
    if chosen.is_empty() {
        return Ok(None);
    }
    let path = input.with_extension(format!("mcp-{}.json", crate::ids::hex(6)));
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    let kept = ScopedConfig(path);
    serde_json::to_writer(file, &json!({ "mcpServers": chosen }))?;
    Ok(Some(kept))
}

/// What the MCP servers a Claude turn is given are, as the catalog defines them now: for an
/// agent held to its choice, the definitions of the servers it chose (none chosen: none);
/// otherwise the whole catalog, which Claude Code reads itself. An edited server reads as
/// another, whatever its name.
pub(crate) fn definitions(strict: bool, names: Option<&[String]>) -> Value {
    let catalog = catalog();
    if !strict {
        return Value::Object((*catalog).clone());
    }
    let Some(names) = names.filter(|names| !names.is_empty()) else {
        return Value::Null;
    };
    Value::Object(
        names
            .iter()
            .filter_map(|name| {
                catalog
                    .get(name)
                    .map(|server| (name.clone(), server.clone()))
            })
            .collect(),
    )
}

/// Effective Claude Code MCP configuration mode for a Host or agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpMode {
    /// `--strict-mcp-config` is unconditionally enforced by an active Org policy / managed Host.
    OrgPolicy,
    /// `--strict-mcp-config` is active (default on personal Hosts); only explicitly selected
    /// servers (if any) are passed via `--mcp-config`.
    Strict,
    /// `--strict-mcp-config` is omitted on a non-Org personal Host so Claude Code loads
    /// `~/.claude.json`, `.mcp.json`, and `claude.ai` connectors.
    UserConfig,
}

impl McpMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::OrgPolicy => "org_policy",
            Self::Strict => "strict",
            Self::UserConfig => "user_config",
        }
    }

    pub(crate) fn is_strict(self) -> bool {
        !matches!(self, Self::UserConfig)
    }
}

/// Computes the effective MCP mode.
///
/// Precedence:
/// 1. Active Org policy / managed Host ALWAYS enforces `OrgPolicy` (strict).
/// 2. Janitors ALWAYS stay `Strict` so background maintenance never waits on user MCP servers.
/// 3. Per-agent override (`claude_allow_user_mcp`) if explicitly set.
/// 4. Host config (`claude_allow_user_mcp` / `[mcp] strict`), defaulting to `Strict`.
pub(crate) fn effective_mode(
    host_strict: bool,
    agent_allow_user_mcp: Option<bool>,
    org_active: bool,
    is_janitor: bool,
) -> McpMode {
    if org_active {
        return McpMode::OrgPolicy;
    }
    if is_janitor {
        return McpMode::Strict;
    }
    match agent_allow_user_mcp {
        Some(true) => McpMode::UserConfig,
        Some(false) => McpMode::Strict,
        None if !host_strict => McpMode::UserConfig,
        None => McpMode::Strict,
    }
}

/// The servers a turn is given of those its agent chose: all but the ones the org's policy
/// denies by name. A server the org says nothing of is the user's own, and stays.
pub(crate) fn allowed(
    chosen: Option<&[String]>,
    bundle: Option<&clarp_org::PolicyBundle>,
) -> Option<Vec<String>> {
    let denied = |name: &String| {
        bundle.is_some_and(|bundle| {
            bundle.mcp_servers.iter().any(|server| {
                server.policy.eq_ignore_ascii_case("denied") && server.id.eq_ignore_ascii_case(name)
            })
        })
    };
    chosen.map(|names| names.iter().filter(|name| !denied(name)).cloned().collect())
}

pub(crate) fn configure(
    order: &mut ShimOrder,
    strict: bool,
    names: Option<&[String]>,
) -> Option<ScopedConfig> {
    if !strict {
        order.args.retain(|arg| arg != "--strict-mcp-config");
        return None;
    }
    chosen(&mut order.args, &order.stdin_file, names)
}

/// Gives a Claude Code held to its choice the servers chosen for it, in a file beside `input`.
pub(crate) fn chosen(
    args: &mut Vec<String>,
    input: &Path,
    names: Option<&[String]>,
) -> Option<ScopedConfig> {
    let names = names.filter(|names| !names.is_empty())?;
    match scoped(input, names) {
        Ok(Some(kept)) => {
            args.extend(["--mcp-config".into(), kept.0.to_string_lossy().into_owned()]);
            Some(kept)
        }
        Ok(None) => None,
        Err(error) => {
            eprintln!("scopedMcpWriteFail: {error}");
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_order() -> ShimOrder {
        ShimOrder {
            before_stop: None,
            opening: None,
            turn: clarp_kernel::turn::TurnId(1),
            attempt: 1,
            spool: PathBuf::from("/tmp/test.spool"),
            socket: PathBuf::from("/tmp/test.sock"),
            stdin_file: PathBuf::from("/tmp/test.stdin"),
            prompt_as_file: false,
            streams_input: false,
            named_session: None,
            model: None,
            effort: None,
            cwd: PathBuf::from("/tmp"),
            program: "claude".into(),
            args: vec![
                "-p".into(),
                "--settings".into(),
                "/tmp/deny-rules.json".into(),
                "--strict-mcp-config".into(),
            ],
            env: Vec::new(),
        }
    }

    #[test]
    fn effective_mode_enforces_default_strict_opt_in_user_config_org_policy_and_janitors() {
        // Default on personal Host is strict.
        assert_eq!(effective_mode(true, None, false, false), McpMode::Strict);
        assert!(effective_mode(true, None, false, false).is_strict());
        assert_eq!(effective_mode(true, None, false, false).as_str(), "strict");

        // Host config opt-in (`claude_allow_user_mcp = true` -> host_strict = false).
        assert_eq!(
            effective_mode(false, None, false, false),
            McpMode::UserConfig
        );
        assert!(!effective_mode(false, None, false, false).is_strict());
        assert_eq!(
            effective_mode(false, None, false, false).as_str(),
            "user_config"
        );

        // Per-agent overrides on non-Org personal Host.
        assert_eq!(
            effective_mode(true, Some(true), false, false),
            McpMode::UserConfig
        );
        assert_eq!(
            effective_mode(false, Some(false), false, false),
            McpMode::Strict
        );

        // Org policy ALWAYS takes precedence over Host opt-in and per-agent override.
        assert_eq!(
            effective_mode(false, Some(true), true, false),
            McpMode::OrgPolicy
        );
        assert!(effective_mode(false, Some(true), true, false).is_strict());
        assert_eq!(
            effective_mode(false, Some(true), true, false).as_str(),
            "org_policy"
        );

        // Janitors ALWAYS remain strict even when Host opts in.
        assert_eq!(
            effective_mode(false, Some(true), false, true),
            McpMode::Strict
        );
        assert_eq!(effective_mode(false, None, false, true), McpMode::Strict);
    }

    #[test]
    fn configure_omits_strict_flag_only_in_user_config_mode_and_preserves_settings() {
        let mut strict_order = sample_order();
        let _ = configure(&mut strict_order, McpMode::Strict.is_strict(), None);
        assert!(strict_order.args.iter().any(|a| a == "--strict-mcp-config"));
        assert!(strict_order.args.iter().any(|a| a == "--settings"));

        let mut org_order = sample_order();
        let _ = configure(&mut org_order, McpMode::OrgPolicy.is_strict(), None);
        assert!(org_order.args.iter().any(|a| a == "--strict-mcp-config"));

        let mut user_order = sample_order();
        let _ = configure(&mut user_order, McpMode::UserConfig.is_strict(), None);
        assert!(!user_order.args.iter().any(|a| a == "--strict-mcp-config"));
        assert!(user_order.args.iter().any(|a| a == "--settings"));
        assert!(user_order.args.iter().any(|a| a == "/tmp/deny-rules.json"));
    }

    #[test]
    fn router_one_shot_turns_always_keep_strict_mcp_config() {
        use clarp_backend::{Backend as _, Question, claude::Claude};
        let launch = Claude::new()
            .once(&Question {
                prompt: "route this".into(),
                model: None,
                effort: None,
            })
            .expect("claude once launch");
        assert!(
            launch.args.iter().any(|a| a == "--strict-mcp-config"),
            "ephemeral one-shot turns must always pass --strict-mcp-config"
        );
    }
}
