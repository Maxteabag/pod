//! Immutable sibling toolchain staging (`<share_dir>/toolchains/<tool>-<version>/`),
//! `--version` smoke testing, and atomic `<config_dir>/install.conf` updates.
//!
//! Never mutates an active toolchain directory in place: every new version is installed into a
//! hidden staging sibling, wrapped with `bin/<tool>` using the Host's existing bundled Node
//! binary, verified via `<new_bin> --version`, and atomically renamed into place before updating
//! `install.conf`.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::ManagedTool;
use super::semver::{SemVer, is_safe_version_label};

const INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const SMOKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Result of staging one managed CLI tool version.
#[derive(Debug, Clone)]
pub(super) struct StagedResult {
    pub version: String,
    pub bin_path: PathBuf,
    pub reused_existing: bool,
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && (meta.permissions().mode() & 0o111) != 0)
}

/// Locates the Host's bundled Node `bin/` directory under `<share_dir>/toolchains/`
/// (matching `<share_dir>/toolchains/<id>/node/<ver>/bin/{node,npm}` or
/// `<share_dir>/toolchains/node/<ver>/bin/{node,npm}`).
pub fn locate_bundled_node_bin(share_dir: &Path) -> Option<PathBuf> {
    let toolchains = share_dir.join("toolchains");
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(&toolchains) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            if name == "node" {
                roots.push(path);
            } else {
                let nested = path.join("node");
                if nested.is_dir() {
                    roots.push(nested);
                }
            }
        }
    }
    roots.sort();
    let mut candidates = Vec::new();
    for node_root in roots {
        let Ok(versions) = fs::read_dir(&node_root) else {
            continue;
        };
        for ver in versions.flatten() {
            let bin = ver.path().join("bin");
            if is_executable(&bin.join("node")) && is_executable(&bin.join("npm")) {
                candidates.push(bin);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

/// Computes the wrapper expression for `node_bin`: relative to `$root/..` when inside
/// `<share_dir>/toolchains/`, matching `install-host`'s relocatable wrapper layout.
fn wrapper_node_expr(toolchains_dir: &Path, node_bin: &Path) -> String {
    match node_bin.strip_prefix(toolchains_dir) {
        Ok(rel) => format!("$root/../{}", rel.display()),
        Err(_) => node_bin.display().to_string(),
    }
}

fn wrapper_script(
    tool: ManagedTool,
    toolchains_dir: &Path,
    node_bin: &Path,
    root: &Path,
) -> String {
    let node_expr = wrapper_node_expr(toolchains_dir, node_bin);
    match tool {
        ManagedTool::Claude => format!(
            "#!/usr/bin/env bash\n\
             set -euo pipefail\n\
             root=\"$(dirname \"$(dirname \"$(realpath \"$0\")\")\")\"\n\
             node_bin=\"{node_expr}\"\n\
             export PATH=\"$node_bin:$PATH\"\n\
             export DISABLE_AUTOUPDATER=1\n\
             export DISABLE_UPDATES=1\n\
             exec \"$root/node_modules/.bin/claude\" \"$@\"\n"
        ),
        ManagedTool::Codex => {
            let codex_js = root.join("node_modules/@openai/codex/bin/codex.js");
            if codex_js.is_file() {
                format!(
                    "#!/usr/bin/env bash\n\
                     set -euo pipefail\n\
                     root=\"$(dirname \"$(dirname \"$(realpath \"$0\")\")\")\"\n\
                     node_bin=\"{node_expr}\"\n\
                     export PATH=\"$node_bin:$PATH\"\n\
                     exec \"$node_bin/node\" \"$root/node_modules/@openai/codex/bin/codex.js\" \"$@\"\n"
                )
            } else {
                format!(
                    "#!/usr/bin/env bash\n\
                     set -euo pipefail\n\
                     root=\"$(dirname \"$(dirname \"$(realpath \"$0\")\")\")\"\n\
                     node_bin=\"{node_expr}\"\n\
                     export PATH=\"$node_bin:$PATH\"\n\
                     exec \"$root/node_modules/.bin/codex\" \"$@\"\n"
                )
            }
        }
    }
}

fn run_bounded(mut cmd: std::process::Command, timeout: Duration) -> Result<(i32, String), String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn subprocess: {err}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|err| format!("failed to read subprocess output: {err}"))?;
                let code = output.status.code().unwrap_or(-1);
                let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let combined = if stdout.trim().is_empty() {
                    stderr
                } else {
                    stdout
                };
                return Ok((code, combined));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("subprocess timed out".to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed waiting on subprocess: {err}"));
            }
        }
    }
}

/// Verifies a staged CLI wrapper by running `<bin> --version` and requiring exit 0 plus a
/// parseable version output.
pub fn smoke_test_binary(bin_path: &Path) -> Result<String, String> {
    if !is_executable(bin_path) {
        return Err(format!("{} is not executable", bin_path.display()));
    }
    let mut cmd = crate::child::command(bin_path);
    cmd.arg("--version");
    let (code, output) = run_bounded(cmd, SMOKE_TIMEOUT)?;
    if code != 0 {
        return Err(format!(
            "smoke test exited with status {code}: {}",
            output.lines().next().unwrap_or_default()
        ));
    }
    let first_line = output.lines().next().unwrap_or_default().trim();
    if first_line.is_empty() {
        return Err("smoke test returned empty --version output".to_string());
    }
    Ok(SemVer::extract_from_output(first_line)
        .map(|v| v.canonical())
        .unwrap_or_else(|| first_line.to_string()))
}

struct StagingCleanup(Option<PathBuf>);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

/// Stages `<tool>@<version>` into an immutable sibling directory
/// `<share_dir>/toolchains/<tool>-<version>/`, writes its `bin/<tool>` wrapper using the
/// Host's bundled Node binary, smoke-tests `<new_bin> --version`, and moves it atomically
/// into place.
pub(super) fn stage_tool(
    share_dir: &Path,
    tool: ManagedTool,
    version: &str,
    registry_override: Option<&str>,
    path_env: &str,
) -> Result<StagedResult, String> {
    if !is_safe_version_label(version) {
        return Err(format!("invalid version string: {version}"));
    }
    let toolchains_dir = share_dir.join("toolchains");
    fs::create_dir_all(&toolchains_dir)
        .map_err(|err| format!("could not create toolchains directory: {err}"))?;

    let target_dir = toolchains_dir.join(format!("{}-{version}", tool.id()));
    let target_bin = target_dir.join("bin").join(tool.id());
    if target_dir.exists() {
        let verified = smoke_test_binary(&target_bin)?;
        return Ok(StagedResult {
            version: verified,
            bin_path: target_bin,
            reused_existing: true,
        });
    }

    let node_bin = locate_bundled_node_bin(share_dir).ok_or_else(|| {
        "no bundled Node/npm runtime found under share_dir/toolchains".to_string()
    })?;
    let npm = node_bin.join("npm");

    let staging_name = format!(".{}-{version}.staging-{}", tool.id(), crate::ids::hex(6));
    let staging_dir = toolchains_dir.join(staging_name);
    fs::create_dir_all(&staging_dir)
        .map_err(|err| format!("could not create staging directory: {err}"))?;
    let mut cleanup = StagingCleanup(Some(staging_dir.clone()));

    fs::write(staging_dir.join("package.json"), "{\"private\":true}\n")
        .map_err(|err| format!("could not write staging package.json: {err}"))?;

    let mut npm_cmd = crate::child::command(&npm);
    npm_cmd
        .current_dir(&staging_dir)
        .args([
            "install",
            "--no-audit",
            "--no-fund",
            "--omit=dev",
            "--prefix",
        ])
        .arg(&staging_dir);
    if let Some(reg) = registry_override {
        npm_cmd.args(["--registry", reg]);
    }
    npm_cmd.arg(format!("{}@{version}", tool.package()));
    let merged_path = if path_env.is_empty() {
        node_bin.display().to_string()
    } else {
        format!("{}:{path_env}", node_bin.display())
    };
    npm_cmd.env("PATH", merged_path);
    npm_cmd.env("NPM_CONFIG_UPDATE_NOTIFIER", "false");

    let (code, output) = run_bounded(npm_cmd, INSTALL_TIMEOUT)?;
    if code != 0 {
        return Err(format!(
            "npm install failed (exit {code}): {}",
            output.lines().take(4).collect::<Vec<_>>().join(" | ")
        ));
    }

    let bin_dir = staging_dir.join("bin");
    fs::create_dir_all(&bin_dir)
        .map_err(|err| format!("could not create staging bin directory: {err}"))?;
    let staged_bin = bin_dir.join(tool.id());
    let script = wrapper_script(tool, &toolchains_dir, &node_bin, &staging_dir);
    fs::write(&staged_bin, script)
        .map_err(|err| format!("could not write wrapper script: {err}"))?;
    fs::set_permissions(&staged_bin, fs::Permissions::from_mode(0o755))
        .map_err(|err| format!("could not mark wrapper executable: {err}"))?;

    let verified = smoke_test_binary(&staged_bin)?;

    match fs::rename(&staging_dir, &target_dir) {
        Ok(()) => {
            cleanup.0 = None;
            Ok(StagedResult {
                version: verified,
                bin_path: target_bin,
                reused_existing: false,
            })
        }
        Err(err) => {
            // Another concurrent process may have raced us to create the immutable dir.
            if target_dir.is_dir() && smoke_test_binary(&target_bin).is_ok() {
                return Ok(StagedResult {
                    version: verified,
                    bin_path: target_bin,
                    reused_existing: true,
                });
            }
            Err(format!(
                "could not finalize staged toolchain directory: {err}"
            ))
        }
    }
}

/// Reads the configured binary path for `key` (`claude` or `codex`) from `<config_dir>/install.conf`.
pub fn read_install_conf_tool(config_dir: &Path, key: &str) -> Option<PathBuf> {
    let text = fs::read_to_string(config_dir.join("install.conf")).ok()?;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once('=')
            && k.trim() == key
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(PathBuf::from(val));
            }
        }
    }
    None
}

/// Atomically updates `<key>=<bin_path>` inside `<config_dir>/install.conf`, preserving all
/// other keys and line ordering.
pub fn update_install_conf(config_dir: &Path, key: &str, bin_path: &Path) -> io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(config_dir)?;
    let conf_path = config_dir.join("install.conf");
    let existing = match fs::read_to_string(&conf_path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(err),
    };
    let replacement = format!("{key}={}", bin_path.display());
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    for line in existing.lines() {
        if line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
            if !replaced {
                lines.push(replacement.clone());
                replaced = true;
            }
        } else {
            lines.push(line.to_string());
        }
    }
    if !replaced {
        lines.push(replacement);
    }
    let mut body = lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = config_dir.join(format!(".install.conf.{}.{seq}.tmp", std::process::id()));
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &conf_path)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn install_conf_update_is_atomic_and_preserves_other_entries() {
        let dir = std::env::temp_dir().join(format!("clarp-install-conf-{}", crate::ids::hex(6)));
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("install.conf"),
            "accounts=select\nclaude=/old/claude\nrelay=on\n",
        )
        .unwrap();

        update_install_conf(
            &dir,
            "claude",
            Path::new("/share/toolchains/claude-2.1.356/bin/claude"),
        )
        .unwrap();
        update_install_conf(
            &dir,
            "codex",
            Path::new("/share/toolchains/codex-0.178.0/bin/codex"),
        )
        .unwrap();

        let text = fs::read_to_string(dir.join("install.conf")).unwrap();
        assert_eq!(
            text,
            "accounts=select\nclaude=/share/toolchains/claude-2.1.356/bin/claude\nrelay=on\ncodex=/share/toolchains/codex-0.178.0/bin/codex\n"
        );
        assert_eq!(
            read_install_conf_tool(&dir, "claude").unwrap(),
            PathBuf::from("/share/toolchains/claude-2.1.356/bin/claude")
        );
        assert_eq!(
            read_install_conf_tool(&dir, "codex").unwrap(),
            PathBuf::from("/share/toolchains/codex-0.178.0/bin/codex")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn locates_bundled_node_under_toolchains() {
        let dir = std::env::temp_dir().join(format!("clarp-node-loc-{}", crate::ids::hex(6)));
        let node_bin = dir.join("toolchains/82829ea8676594504349/node/22.23.4-linux-x64/bin");
        fs::create_dir_all(&node_bin).unwrap();
        for name in ["node", "npm"] {
            let p = node_bin.join(name);
            fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(locate_bundled_node_bin(&dir).unwrap(), node_bin);
        let _ = fs::remove_dir_all(&dir);
    }
}
