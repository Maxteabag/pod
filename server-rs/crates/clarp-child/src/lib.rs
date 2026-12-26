//! Construct commands with the Host's child environment before the caller
//! supplies its own arguments, I/O and environment overrides.
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;
use std::sync::{LazyLock, RwLock};

pub const SESSION_ENV: &str = "CLAUDE_PWA_SESSION";
pub const TURN_ENV: &str = "CLARP_PROVIDER_TURN";
pub const MANAGED_CLAUDE_ENV: &str = "CLARP_RUST_MANAGED_TURN";
pub const MANAGED_AGY_ENV: &str = "CLARP_AGY_MANAGED_TURN";

/// What in the Host's environment is the Host's alone. Nothing the Host starts is given these:
/// a turn's environment is read by every command an agent runs, and what an agent prints is in
/// its conversation.
pub const OWN_SECRETS: &[&str] = &[
    "CLARP_HOST_TOKEN",
    "CLARP_HOST_TOKEN_FILE",
    "CLARP_HOST_TOKEN_ALIASES",
    "POD_HOST_TOKEN",
    // A launch order can supply the tool credentials scoped to this Host.
    "CLARP_TOOL_TOKEN",
    "POD_TOOL_TOKEN",
    "CLARP_AUTH_TOKEN",
    "CLARP_PUSH_CREDENTIAL",
    "CLARP_SOURCE_TOKEN",
    "CLARP_PEER_TOKEN",
    "POD_ORG_TOKEN",
    "POD_ORG_HOST_TOKEN",
    "CLARP_ORG_TOKEN",
    "POD_GATEWAY_TOKEN",
    "POD_GATEWAY_TOKEN_FILE",
];

static PREPEND_PATHS: LazyLock<RwLock<Vec<PathBuf>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Registers a directory (such as `~/.pod/bin` in Managed Mode) to be prepended to `PATH`
/// for all child processes launched through this crate, without mutating process-global env.
pub fn register_prepend_path(dir: PathBuf) {
    if let Ok(mut guard) = PREPEND_PATHS.write()
        && !guard.contains(&dir)
    {
        guard.insert(0, dir);
    }
}

/// Computes `PATH` with `extra` directories prepended ahead of `existing`, deduplicating entries.
pub fn merge_prepend_paths(extra: &[PathBuf], existing: Option<&OsStr>) -> Option<OsString> {
    if extra.is_empty() {
        return existing.map(OsStr::to_os_string);
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in extra {
        if !dir.as_os_str().is_empty() && !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    if let Some(existing) = existing {
        for dir in std::env::split_paths(existing) {
            if !dir.as_os_str().is_empty() && !dirs.contains(&dir) {
                dirs.push(dir);
            }
        }
    }
    std::env::join_paths(dirs).ok()
}

/// Where a person's own installers put the agent CLIs, below their home: the official
/// installers of Claude Code (`~/.local/bin`) and OpenCode (`~/.opencode/bin`), Bun, an npm
/// prefix of the user's own, Volta, Cargo and Deno. Looked at on every launch, so a CLI
/// installed after the Host started is found at once, without installing the Host again.
const HOME_TOOL_DIRS: &[&str] = &[
    ".local/bin",
    ".opencode/bin",
    ".bun/bin",
    ".npm-global/bin",
    ".npm-packages/bin",
    ".volta/bin",
    ".cargo/bin",
    ".deno/bin",
    "bin",
];

/// The machine-wide places a package manager puts the CLIs: `/usr/local/bin` (npm run with
/// sudo, many installers), Homebrew on Apple silicon, and Homebrew on Linux.
const SYSTEM_TOOL_DIRS: &[&str] = &[
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];

/// Where a program is looked for when `PATH` is not set, as the system itself does.
const SYSTEM_PATH: &str = "/usr/bin:/bin";

/// The folders that hold the agent CLIs a person installed, as they are now: those of
/// [`HOME_TOOL_DIRS`] and [`SYSTEM_TOOL_DIRS`] that exist, and the `bin` of every Node that
/// nvm or fnm installed (newest first, so `npm install -g` under the newest Node wins).
pub fn tool_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|home| !home.is_empty()) {
        let home = PathBuf::from(home);
        dirs.extend(HOME_TOOL_DIRS.iter().map(|dir| home.join(dir)));
        dirs.extend(node_bins(&home.join(".nvm/versions/node")));
        dirs.extend(
            node_bins(&home.join(".local/share/fnm/node-versions"))
                .into_iter()
                .map(|bin| match bin.parent() {
                    // fnm keeps a Node as `<version>/installation/bin`.
                    Some(version) => version.join("installation/bin"),
                    None => bin,
                }),
        );
    }
    dirs.extend(SYSTEM_TOOL_DIRS.iter().map(PathBuf::from));
    dirs.retain(|dir| dir.is_dir());
    dirs
}

/// The `bin` folder of every Node version below `root`, newest version first.
fn node_bins(root: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut versions: Vec<(Vec<u64>, PathBuf)> = entries
        .filter_map(Result::ok)
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let numbers = name
                .trim_start_matches('v')
                .split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect();
            (numbers, entry.path().join("bin"))
        })
        .collect();
    versions.sort_by(|a, b| b.0.cmp(&a.0));
    versions.into_iter().map(|(_, bin)| bin).collect()
}

/// Computes `PATH` with `extra` directories appended after `existing`, deduplicating entries:
/// what the Host was started with keeps its order and wins.
pub fn merge_append_paths(existing: Option<&OsStr>, extra: &[PathBuf]) -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = existing
        .map(|existing| std::env::split_paths(existing).collect())
        .unwrap_or_default();
    dirs.retain(|dir| !dir.as_os_str().is_empty());
    for dir in extra {
        if !dir.as_os_str().is_empty() && !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    std::env::join_paths(dirs).ok()
}

/// The `PATH` a child of the Host is given and a tool is looked for on, as it is now: the
/// directories registered to come first, the Host's own `PATH`, then [`tool_dirs`]. A Host
/// started without a `PATH` stands on [`SYSTEM_PATH`]: the tool folders alone would hide the
/// system's own programs from every child.
pub fn child_path() -> Option<OsString> {
    let current = std::env::var_os("PATH").filter(|path| !path.is_empty());
    let current = current.unwrap_or_else(|| SYSTEM_PATH.into());
    let found = merge_append_paths(Some(&current), &tool_dirs());
    match PREPEND_PATHS.read() {
        Ok(extra) if !extra.is_empty() => merge_prepend_paths(&extra, found.as_deref()),
        _ => found,
    }
}

/// Where a program is: a path that is a file as it is, or a name found on [`child_path`].
/// `None` while it is on neither. Asked again on every call, never kept.
pub fn which(program: &str) -> Option<PathBuf> {
    if program.trim().is_empty() {
        return None;
    }
    if program.contains('/') {
        let path = PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    std::env::split_paths(&child_path()?)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// The common part of the launch order, captured when the Host starts. A
/// missing value explicitly removes the name. A turn then adds its own identity.
pub fn child_environment() -> &'static [(&'static str, Option<std::ffi::OsString>)] {
    use ChildVariable::{Clear, FromHost};
    use std::sync::LazyLock;

    enum ChildVariable {
        Clear,
        FromHost,
    }
    const NAMES: &[(&str, ChildVariable)] = &[
        (SESSION_ENV, Clear),                // Agent named to provider hooks and skills.
        ("CLARP_SESSION", Clear),            // Agent calling a Clarp tool.
        (TURN_ENV, Clear),                   // Host-issued identity of the calling turn.
        ("CLARP_PROVIDER_TURN_FILE", Clear), // Where a Codex lane keeps that identity.
        ("CLARP_BACKGROUND_ORIGIN", Clear),  // Originating native Bash invocation.
        (MANAGED_CLAUDE_ENV, Clear),         // Rust-managed Claude process.
        (MANAGED_AGY_ENV, Clear),            // Managed Antigravity stream owns its callbacks.
        ("CLARP_BACKGROUND_WORKER_PID", Clear), // Worker speaking for a registered job.
        ("CLAUDE_CODE_SESSION_ID", Clear),   // Native Claude session used by adopt and status-fork.
        ("CLARP_CODE_ROOT", Clear),          // Python code a Clarp tool would import.
        ("CLAUDE_PWA_DB", Clear),            // Python Host database.
        ("CLAUDE_PWA_LOG_DIR", Clear),       // Python Host logs.
        ("CLARP_CACHE_DIR", Clear),          // Python Host cache.
        ("CLARP_DATA_DIR", Clear),           // Python Host data.
        ("CLAUDE_PWA_CONFIG", FromHost),     // Config file used by a tool to locate this Host.
        ("CLARP_CONFIG_DIR", FromHost),      // Config directory used if no file was named.
        ("CLARP_SHARE_DIR", FromHost),       // Installation whose wrappers serve this Host.
    ];

    static ORDER: LazyLock<Vec<(&str, Option<OsString>)>> = LazyLock::new(|| {
        NAMES
            .iter()
            .map(|&(name, ref rule)| {
                let value = match rule {
                    Clear => None,
                    FromHost => std::env::var_os(name),
                };
                (name, value)
            })
            .collect()
    });
    &ORDER
}

/// What the child receives before the caller adds its own launch order.
pub fn environment(
    keeps: Option<&[&str]>,
) -> impl Iterator<Item = (&'static str, Option<&'static OsStr>)> {
    OWN_SECRETS
        .iter()
        .map(|&name| (name, None))
        .chain(child_environment().iter().map(move |(name, value)| {
            let allowed = keeps.is_none_or(|permitted| permitted.contains(name));
            (*name, value.as_deref().filter(|_| allowed))
        }))
}

pub fn prepared(program: impl AsRef<OsStr>, keeps: Option<&[&str]>) -> Command {
    let mut command = Command::new(program);
    if let Some(names) = keeps {
        command.env_clear();
        for name in names {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    for (name, value) in environment(keeps) {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    // Every child is given the tool folders as they are now: a CLI installed after the Host
    // started runs without installing the Host again.
    let allow_path = keeps.is_none_or(|permitted| permitted.contains(&"PATH"));
    if allow_path && let Some(path) = child_path() {
        command.env("PATH", path);
    }
    command
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    prepared(program, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_tool_credentials_require_an_explicit_launch_order() {
        let mut child = command("fixture");
        for name in [
            "CLARP_HOST_TOKEN",
            "CLARP_HOST_TOKEN_ALIASES",
            "POD_HOST_TOKEN",
            "CLARP_TOOL_TOKEN",
            "POD_TOOL_TOKEN",
            "CLARP_AUTH_TOKEN",
            "POD_GATEWAY_TOKEN",
            "POD_GATEWAY_TOKEN_FILE",
        ] {
            assert!(
                child
                    .get_envs()
                    .any(|(key, value)| key == name && value.is_none()),
                "missing removal for {name}"
            );
        }
        child.env("CLARP_TOOL_TOKEN", "fixture-only");
        assert!(child.get_envs().any(|(key, value)| {
            key == "CLARP_TOOL_TOKEN" && value == Some(OsStr::new("fixture-only"))
        }));
    }

    #[test]
    fn appended_tool_folders_come_after_the_hosts_own_path_once() {
        let existing = std::env::join_paths([
            PathBuf::from("/usr/bin"),
            PathBuf::from("/home/user/.local/bin"),
        ])
        .unwrap_or_default();
        let merged = merge_append_paths(
            Some(&existing),
            &[
                PathBuf::from("/home/user/.local/bin"),
                PathBuf::from("/home/user/.opencode/bin"),
            ],
        )
        .unwrap_or_default();
        let parts: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(
            parts,
            vec![
                PathBuf::from("/usr/bin"),
                PathBuf::from("/home/user/.local/bin"),
                PathBuf::from("/home/user/.opencode/bin"),
            ]
        );
    }

    #[test]
    fn node_versions_are_listed_newest_first() {
        let root = std::env::temp_dir().join(format!("clarp-child-nvm-{}", std::process::id()));
        for version in ["v18.20.1", "v22.3.0", "v20.11.0"] {
            std::fs::create_dir_all(root.join(version).join("bin")).unwrap_or_default();
        }
        let bins = node_bins(&root);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            bins,
            vec![
                root.join("v22.3.0/bin"),
                root.join("v20.11.0/bin"),
                root.join("v18.20.1/bin"),
            ]
        );
    }

    #[test]
    fn merge_prepend_paths_puts_pod_bin_first_without_duplicates() {
        let pod_bin = PathBuf::from("/home/user/.pod/bin");
        let existing = std::env::join_paths([
            PathBuf::from("/usr/local/bin"),
            pod_bin.clone(),
            PathBuf::from("/usr/bin"),
        ])
        .unwrap_or_default();
        let merged = merge_prepend_paths(std::slice::from_ref(&pod_bin), Some(&existing))
            .unwrap_or_default();
        let parts: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(
            parts,
            vec![
                pod_bin,
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
            ]
        );
    }
}
