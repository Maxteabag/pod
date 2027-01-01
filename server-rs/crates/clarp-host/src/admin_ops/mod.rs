//! Operational `pod-admin` verbs on the Rust Host (issue 911):
//! `doctor`, `backup create|verify|restore`, `skills repair-links`, `update`, and `rollback`.

mod backup;
mod history;
pub(crate) mod readiness;
mod restore;
mod unchanged;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::VERSION;
use crate::artifact_tool::parse;
use crate::direct::Direct;
use crate::edge::{App, HOST_CONTRACT};
use crate::owner::OwnerFile;
use crate::tools::ToolAnswer;

pub use restore::{HOST_LOCK_FILE, HostDataLock, acquire_host_lock, offline_restore_cli};

/// The installer can snapshot the live SQLite stores with the incoming binary,
/// without starting that binary as a Host or asking the outgoing Host to work.
pub fn pre_upgrade_backup_cli(args: &[String]) -> Result<(), String> {
    let [data, dest, previous] = args else {
        return Err("usage: clarp-host pre-upgrade-backup DATA_DIR DEST PREVIOUS_VERSION".into());
    };
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|why| why.to_string())?
        .as_millis()
        .try_into()
        .map_err(|why: std::num::TryFromIntError| why.to_string())?;
    backup::pre_upgrade_backup(Path::new(data), Path::new(dest), now_ms, previous)
}

/// What `pod-admin version` prints: Pod's version, the build installed and the contract.
pub(crate) fn version(app: &App) -> String {
    let deployed = match app.config.deployed_version.as_str() {
        "" => String::new(),
        build => format!(" ({build})"),
    };
    format!("Pod {VERSION}{deployed}, contract {HOST_CONTRACT}")
}

/// `pod-admin doctor [--json] [--fix]`: health read covering version, data folder and free disk,
/// open file descriptors, push configuration, connection relays, live lanes, broken agents,
/// and whether agents can work: each agent CLI (installed, supported, signed in) and, on a
/// Linux systemd Host, whether it keeps running after its user logs out. It is not OK while
/// no CLI is ready or an agent's CLI is not. Lingering that is off is a warning: agents work, as
/// long as the user stays logged in. It ends with the one thing to do next; `--fix` first turns
/// lingering on where the system lets the user do so.
pub(crate) async fn doctor(app: &App, args: &[String]) -> ToolAnswer {
    let parsed = match parse(args, &[], &["--json", "--fix"], &[]) {
        Ok(parsed) => parsed,
        Err(why) => {
            return ToolAnswer::said(
                2,
                format!(
                    "usage: pod-admin doctor [-h] [--json] [--fix]\npod-admin doctor: error: {why}"
                ),
            );
        }
    };
    let as_json = parsed.flags.contains("--json");
    let data_dir = app.config.data_dir.clone();
    let mut disk = disk_status(&data_dir);
    let history = history::status(app).await;
    disk["artifact_history"] = json!(history);
    let open_fds = crate::process::open_fd_count();
    let soft_nofile = crate::process::nofile_soft_limit();
    let fd_high = match (open_fds, soft_nofile) {
        (Some(open), Some(limit)) if limit > 0 => {
            open.saturating_mul(100) >= limit.saturating_mul(80)
        }
        _ => false,
    };

    let pictures = contact_pictures_status(
        app.config.contact_pictures,
        app.config.contact_pictures && app.ears.key("openai").is_some(),
    );
    let push = apns_doctor(app);
    let android_push = app.android.doctor_status();
    let relay = app.connector.status();

    let run_dir = app.config.run_dir.clone();
    let deadline = tokio::time::Instant::now() + crate::lane::HELD_LOOK;
    let lanes = tokio::task::spawn_blocking(move || crate::lane::lanes_in(&run_dir))
        .await
        .unwrap_or_default();
    let holding = crate::lane::held(lanes, deadline).await;
    let live_lanes: usize = holding.tools.iter().map(|tool| tool.lanes).sum();
    let busy_lanes: usize = holding.tools.iter().map(|tool| tool.busy).sum();
    let lane_bytes: u64 = holding.tools.iter().map(|tool| tool.bytes).sum();

    let backends = readiness::backends(&crate::config::home()).await;
    let ready_backends = backends.iter().filter(|backend| backend.usable()).count();
    let launcher = app.config.launcher.clone();
    let fix = parsed.flags.contains("--fix");
    let lingers = tokio::task::spawn_blocking(move || match readiness::lingers(&launcher) {
        Some(false) if fix && readiness::linger_on() => readiness::lingers(&launcher),
        found => found,
    })
    .await
    .unwrap_or(None);

    let directory = app.fleet.directory();
    let janitors = directory.janitors.len();
    // The agents whose CLI is not ready: their next turn would fail.
    let mut stranded = Vec::new();
    for member in &directory.members {
        if member.record.archived_at_ms.is_some() {
            continue;
        }
        let id = clarp_backend::canonical_id(&member.record.backend);
        if let Some(backend) = backends.iter().find(|backend| backend.id == id)
            && !backend.usable()
            && backend.state != "unverified"
        {
            stranded.push(json!({
                "session": member.record.session,
                "backend": backend.id,
                "name": backend.name,
                "state": backend.state,
            }));
        }
    }
    let mut total_agents = 0usize;
    let mut active_agents = 0usize;
    let mut archived_agents = 0usize;
    let mut opening_agents = 0usize;
    let mut broken_agents = Vec::new();
    // The built-in janitors are counted apart: a new Host has them and no agent of its own.
    let own = directory.members.iter().map(|member| (member, true));
    let built_in = directory.janitors.iter().map(|member| (member, false));
    for (member, counted) in own.chain(built_in) {
        if counted {
            total_agents += 1;
            if member.record.archived_at_ms.is_some() {
                archived_agents += 1;
            } else {
                active_agents += 1;
            }
        }
        let view = member.agent.view();
        if let Some(error) = view.broken.as_deref() {
            if error == crate::agent::OPENING {
                opening_agents += 1;
            } else {
                broken_agents.push(json!({
                    "session": member.record.session,
                    "agent_id": member.record.agent_id,
                    "error": error,
                }));
            }
        }
    }

    let push_ok = push["ok"].as_bool().unwrap_or(true);
    let android_ok = android_push["ok"].as_bool().unwrap_or(true);
    let relay_state = relay["state"].as_str().unwrap_or("disabled");
    let relay_ok = relay_state != "invalid";
    let ok = push_ok
        && android_ok
        && relay_ok
        && broken_agents.is_empty()
        && readiness::some_can_work(&backends)
        && stranded.is_empty();

    let report = json!({
        "ok": ok,
        "version": VERSION,
        "deployed_version": app.config.deployed_version,
        "contract": HOST_CONTRACT,
        "server_id": app.server_id,
        "data_dir": data_dir.display().to_string(),
        "disk": disk,
        "open_files": {
            "open": open_fds,
            "soft_limit": soft_nofile,
            "pressure_80pct": fd_high,
        },
        "push": push,
        "android_push": android_push,
        "contact_pictures": pictures,
        "relay": relay,
        "lanes": {
            "live": live_lanes,
            "busy": busy_lanes,
            "idle": live_lanes.saturating_sub(busy_lanes),
            "memory_mb": lane_bytes / (1024 * 1024),
            "unanswered": holding.unanswered,
        },
        "agents": {
            "total": total_agents,
            "active": active_agents,
            "archived": archived_agents,
            "opening": opening_agents,
            "broken": broken_agents,
            "janitors": janitors,
            "backend_not_ready": stranded,
        },
        "backends": backends.iter().map(readiness::Backend::json).collect::<Vec<_>>(),
        "backends_ready": ready_backends,
        "linger": match lingers {
            Some(on) => json!({ "on": on, "fix": if on { "" } else { readiness::LINGER_FIX } }),
            None => Value::Null,
        },
    });

    if as_json {
        let pretty = serde_json::to_string_pretty(&report).unwrap_or_else(|_| report.to_string());
        return ToolAnswer::printed(if ok { 0 } else { 1 }, pretty);
    }

    let mut lines = Vec::new();
    lines.push(format!(
        "OK    Host: {}, server {}",
        version(app),
        app.server_id
    ));
    if let (Some(avail), Some(total)) = (
        report["disk"]["available_bytes"].as_u64(),
        report["disk"]["total_bytes"].as_u64(),
    ) {
        let avail_gb = avail as f64 / (1024.0 * 1024.0 * 1024.0);
        let total_gb = total as f64 / (1024.0 * 1024.0 * 1024.0);
        lines.push(format!(
            "OK    Data: {} ({avail_gb:.1} GiB free of {total_gb:.1} GiB)",
            data_dir.display()
        ));
    } else {
        lines.push(format!("OK    Data: {}", data_dir.display()));
    }
    lines.push(history.line());
    match (open_fds, soft_nofile) {
        (Some(open), Some(limit)) => {
            let level = if fd_high { "WARN " } else { "OK   " };
            lines.push(format!(
                "{level} Open files: {open}/{limit} (RLIMIT_NOFILE soft limit)"
            ));
        }
        (Some(open), None) => {
            lines.push(format!("OK    Open files: {open} (soft limit unlimited)"));
        }
        _ => {}
    }
    if let Some(warning) = report["contact_pictures"]["warning"].as_str() {
        lines.push(format!("WARN  {warning}"));
    }
    if let Some(line) = report["push"]["line"].as_str() {
        lines.push(line.to_string());
    }
    if let Some(line) = report["android_push"]["line"].as_str() {
        lines.push(line.to_string());
    }
    let relay_level = if relay_ok { "OK   " } else { "FAIL " };
    lines.push(format!("{relay_level} Relay: {relay_state}"));
    lines.push(format!(
        "OK    Lanes: {live_lanes} live ({busy_lanes} busy, {} idle, {} MiB, {} unanswered)",
        live_lanes.saturating_sub(busy_lanes),
        lane_bytes / (1024 * 1024),
        holding.unanswered
    ));
    match lingers {
        Some(true) => lines.push("OK    Linger: on (agents keep working after you log out)".into()),
        Some(false) => lines.push(readiness::linger_off(fix)),
        None => {}
    }
    for backend in &backends {
        lines.push(backend.line());
    }
    if !readiness::some_can_work(&backends) {
        lines.push(
            "FAIL  Agent CLIs: none is ready. Install and sign in to one of the CLIs above; Pod \
             finds it without a restart."
                .to_string(),
        );
    }
    for agent in &stranded {
        lines.push(format!(
            "FAIL  Agent {} uses {}, which is {}",
            agent["session"].as_str().unwrap_or("?"),
            agent["name"].as_str().unwrap_or("?"),
            match agent["state"].as_str() {
                Some("not_installed") => "not installed",
                Some("signed_out") => "not signed in",
                Some("unsupported") => "a version Pod cannot run",
                _ => "not ready",
            }
        ));
    }
    let janitors_said = if janitors > 0 {
        format!(", plus {janitors} built-in janitors")
    } else {
        String::new()
    };
    if let Some(broken) = report["agents"]["broken"].as_array() {
        if broken.is_empty() {
            lines.push(format!(
                "OK    Agents: {total_agents} ({active_agents} active, {archived_agents} archived, 0 broken{janitors_said})"
            ));
        } else {
            lines.push(format!(
                "FAIL  Agents: {} broken of {total_agents} ({active_agents} active, {archived_agents} archived{janitors_said})",
                broken.len()
            ));
            for entry in broken {
                let session = entry["session"].as_str().unwrap_or("?");
                let error = entry["error"].as_str().unwrap_or("unopened");
                lines.push(format!("      - {session}: {error}"));
            }
        }
    }
    lines.extend(readiness::next_step(&backends, active_agents));
    lines.push(if ok && lingers == Some(false) {
        "Ready: open Pod and talk to an agent. Agents stop when you log out (WARN above).".into()
    } else if ok {
        "Ready: open Pod and talk to an agent.".to_string()
    } else {
        "Not ready: fix the lines marked FAIL above.".to_string()
    });
    ToolAnswer::printed(if ok { 0 } else { 1 }, lines.join("\n"))
}

fn disk_status(path: &Path) -> Value {
    let mut value = json!({});
    if let Ok(stat) = nix::sys::statvfs::statvfs(path) {
        #[allow(clippy::useless_conversion)]
        let size = u64::from(stat.fragment_size());
        #[allow(clippy::useless_conversion)]
        if let (Some(available), Some(total)) = (
            u64::from(stat.blocks_available()).checked_mul(size),
            u64::from(stat.blocks()).checked_mul(size),
        ) {
            value["available_bytes"] = json!(available);
            value["total_bytes"] = json!(total);
        }
    }
    value
}

fn contact_pictures_status(enabled: bool, has_key: bool) -> Value {
    let warning = (enabled && !has_key).then_some(
        "Contact pictures are enabled but no OpenAI key is configured. Configure one or turn off contact pictures."
    );
    json!({"enabled": enabled, "configured": enabled && has_key, "warning": warning})
}

fn apns_doctor(app: &App) -> Value {
    let direct = Direct::new(
        OwnerFile::new(app.config.push_keys.clone()),
        &app.config.apns_endpoint,
        app.clock.clone(),
    );
    let (mode, key) = direct.alert_settings();
    let has_key = key.is_some();
    let relay_url = app.config.push_relay.trim();
    let relay_https = relay_url.starts_with("https://");
    let has_cred = !app.config.push_credential.trim().is_empty();
    apns_doctor_summary(&mode, has_key, relay_url, relay_https, has_cred)
}

/// The push relay as `doctor` names it: Pod's own by that name, any other by its address.
fn relay_named(relay_url: &str) -> String {
    if relay_url.trim_end_matches('/') == "https://clarp-audio-central.peter-w-adams96.workers.dev"
    {
        "Pod's push relay".to_string()
    } else {
        relay_url.to_string()
    }
}

fn apns_doctor_summary(
    mode: &str,
    has_key: bool,
    relay_url: &str,
    relay_https: bool,
    has_cred: bool,
) -> Value {
    match mode {
        "off" => json!({
            "ok": true,
            "mode": "off",
            "line": "OK    push: off",
        }),
        "direct" => {
            if has_key {
                json!({
                    "ok": true,
                    "mode": "direct",
                    "line": "OK    push: direct (local APNs key)",
                })
            } else {
                json!({
                    "ok": false,
                    "mode": "direct",
                    "line": "FAIL  push: direct mode selected but no local APNs key is configured",
                })
            }
        }
        "relay" => {
            if !relay_https {
                json!({
                    "ok": false,
                    "mode": "relay",
                    "line": format!("FAIL  push: relay mode requires an https push relay URL (got {relay_url:?})"),
                })
            } else if has_cred {
                json!({
                    "ok": true,
                    "mode": "relay",
                    "line": format!("OK    push: through {}", relay_named(relay_url)),
                })
            } else {
                json!({
                    "ok": true,
                    "mode": "relay",
                    "line": format!("OK    push: through {} for phones that allowed it", relay_named(relay_url)),
                })
            }
        }
        _ => {
            if !relay_url.is_empty() && has_cred {
                let fallback = if has_key {
                    " (local APNs key kept as fallback)"
                } else {
                    ""
                };
                json!({
                    "ok": true,
                    "mode": mode,
                    "line": format!("OK    push: through {}{fallback}", relay_named(relay_url)),
                })
            } else if has_key {
                json!({
                    "ok": true,
                    "mode": mode,
                    "line": "OK    push: direct (local APNs key)",
                })
            } else if !relay_url.is_empty() {
                json!({
                    "ok": true,
                    "mode": mode,
                    "line": format!("OK    push: through {} for phones that allowed it", relay_named(relay_url)),
                })
            } else {
                json!({
                    "ok": true,
                    "mode": mode,
                    "line": "OK    push: unconfigured (no push relay or local APNs key)",
                })
            }
        }
    }
}

fn same_directory(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// What a caller is told who is neither the owner nor an agent in its own name. A backup holds
/// every agent's words, so one that may not read them all makes none.
async fn not_allowed(
    app: &App,
    call: &crate::tools::ToolCall,
    owner_token: bool,
    verb: &str,
) -> Option<ToolAnswer> {
    let what = format!("pod-admin {verb}");
    if let Err(why) = crate::controls::owner_or_agent_call(app, call, owner_token, &what).await {
        return Some(ToolAnswer::said(1, format!("{what}: {}", why.message())));
    }
    if owner_token || verb != "backup create" {
        return None;
    }
    let reader = match crate::bound_privacy::caller_of(app, call, owner_token).await {
        Ok(reader) => reader,
        Err(refused) => return Some(refused),
    };
    crate::bound_privacy::withheld_of(app, &reader).map(|_| {
        let why = "a private agent's conversation would be in it; ask the owner to make it";
        ToolAnswer::said(1, format!("{what}: {why}"))
    })
}

/// `pod-admin backup create|verify|restore`: consistent backups, verification, and offline restore.
pub(crate) async fn backup(
    app: &App,
    call: &crate::tools::ToolCall,
    args: &[String],
    owner_token: bool,
) -> ToolAnswer {
    let Some((action, rest)) = args.split_first() else {
        return ToolAnswer::said(
            2,
            "usage: pod-admin backup [-h] {create,verify,restore} ...",
        );
    };
    match action.as_str() {
        "create" => {
            if let Some(refused) = not_allowed(app, call, owner_token, "backup create").await {
                return refused;
            }
            let parsed = match parse(rest, &["--out"], &["--db-only"], &["[path]"]) {
                Ok(parsed) => parsed,
                Err(why) => {
                    return ToolAnswer::said(
                        2,
                        format!(
                            "usage: pod-admin backup create [-h] [--db-only] [path]\n\
                             pod-admin backup create: error: {why}"
                        ),
                    );
                }
            };
            let dest = parsed
                .option("--out")
                .or_else(|| parsed.positional.first().map(String::as_str))
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    app.config
                        .data_dir
                        .join("backups")
                        .join(format!("backup-{}", app.clock.now_ms()))
                });
            let include_files = !parsed.flags.contains("--db-only");
            let data_dir = app.config.data_dir.clone();
            let server_id = app.server_id.clone();
            let now_ms = app.clock.now_ms();
            let created = tokio::task::spawn_blocking(move || {
                backup::create_backup_with_options(
                    &data_dir,
                    &dest,
                    &server_id,
                    now_ms,
                    include_files,
                )
            })
            .await;
            match created {
                Ok(Ok(summary)) => ToolAnswer::printed(
                    0,
                    serde_json::to_string_pretty(&summary).unwrap_or_else(|_| summary.to_string()),
                ),
                Ok(Err(why)) => ToolAnswer::said(1, format!("pod-admin backup create: {why}")),
                Err(why) => ToolAnswer::said(1, format!("pod-admin backup create: {why}")),
            }
        }
        "verify" => {
            if let Some(refused) = not_allowed(app, call, owner_token, "backup verify").await {
                return refused;
            }
            let parsed = match parse(rest, &[], &[], &["path"]) {
                Ok(parsed) => parsed,
                Err(why) => {
                    return ToolAnswer::said(
                        2,
                        format!(
                            "usage: pod-admin backup verify [-h] path\n\
                             pod-admin backup verify: error: {why}"
                        ),
                    );
                }
            };
            let Some(src) = parsed.positional.first().map(PathBuf::from) else {
                return ToolAnswer::said(
                    2,
                    "usage: pod-admin backup verify [-h] path\n\
                     pod-admin backup verify: error: the following arguments are required: path",
                );
            };
            let verified = tokio::task::spawn_blocking(move || backup::verify_backup(&src)).await;
            match verified {
                Ok(Ok(summary)) => {
                    let ok = summary["ok"].as_bool().unwrap_or(false);
                    ToolAnswer::printed(
                        if ok { 0 } else { 1 },
                        serde_json::to_string_pretty(&summary)
                            .unwrap_or_else(|_| summary.to_string()),
                    )
                }
                Ok(Err(why)) => ToolAnswer::said(1, format!("pod-admin backup verify: {why}")),
                Err(why) => ToolAnswer::said(1, format!("pod-admin backup verify: {why}")),
            }
        }
        "restore" => {
            if let Some(refused) = not_allowed(app, call, owner_token, "backup restore").await {
                return refused;
            }
            let parsed = match parse(rest, &["--data"], &["--json"], &["path"]) {
                Ok(parsed) => parsed,
                Err(why) => {
                    return ToolAnswer::said(
                        2,
                        format!(
                            "usage: pod-admin backup restore [-h] [--data DIR] [--json] path\n\
                             pod-admin backup restore: error: {why}"
                        ),
                    );
                }
            };
            let Some(src) = parsed.positional.first().map(PathBuf::from) else {
                return ToolAnswer::said(
                    2,
                    "usage: pod-admin backup restore [-h] [--data DIR] [--json] path\n\
                     pod-admin backup restore: error: the following arguments are required: path",
                );
            };
            let target_dir = parsed
                .option("--data")
                .map(PathBuf::from)
                .unwrap_or_else(|| app.config.data_dir.clone());
            if same_directory(&target_dir, &app.config.data_dir) {
                return ToolAnswer::said(
                    1,
                    format!(
                        "pod-admin backup restore: cannot restore into live data directory {} \
                         while clarp-host is running. Stop clarp-host.service first (e.g. \
                         `systemctl --user stop clarp-host.service`), then run \
                         `pod-admin backup restore {}`.",
                        app.config.data_dir.display(),
                        src.display()
                    ),
                );
            }
            let as_json = parsed.flags.contains("--json");
            let now_ms = app.clock.now_ms();
            let restored = tokio::task::spawn_blocking(move || {
                restore::restore_backup(&src, &target_dir, now_ms)
            })
            .await;
            match restored {
                Ok(Ok(summary)) => {
                    let body = if as_json {
                        serde_json::to_string_pretty(&summary)
                            .unwrap_or_else(|_| summary.to_string())
                    } else {
                        restore::format_restore_summary(&summary)
                    };
                    ToolAnswer::printed(0, body)
                }
                Ok(Err(why)) => ToolAnswer::said(1, format!("pod-admin backup restore: {why}")),
                Err(why) => ToolAnswer::said(1, format!("pod-admin backup restore: {why}")),
            }
        }
        other => ToolAnswer::said(
            2,
            format!(
                "usage: pod-admin backup [-h] {{create,verify,restore}} ...\n\
                 pod-admin backup: error: invalid choice: '{other}'"
            ),
        ),
    }
}

/// Read a signed Org skill or reconcile managed release links on this Host.
pub(crate) async fn skills(
    app: &App,
    call: &crate::tools::ToolCall,
    args: &[String],
    owner_token: bool,
) -> ToolAnswer {
    match args.split_first() {
        Some((action, rest)) if action == "show" => {
            let reader = crate::bound_privacy::reader_of_call(app, call, owner_token).await;
            let reader = reader.ok();
            let org_id = reader.as_ref().and_then(|reader| reader.org_id());
            let governing = app.governing(org_id);
            governing.state().show_skill(reader, rest)
        }
        Some((action, rest)) if action == "repair-links" => {
            if let Some(refused) = not_allowed(app, call, owner_token, "skills repair-links").await
            {
                return refused;
            }
            if let Err(why) = parse(rest, &[], &[], &[]) {
                return ToolAnswer::said(
                    2,
                    format!(
                        "usage: pod-admin skills repair-links [-h]\n\
                         pod-admin skills repair-links: error: {why}"
                    ),
                );
            }
            match crate::managed_skills::repair_links(app).await {
                Ok(summary) if !summary.managed => ToolAnswer::printed(
                    0,
                    json!({
                        "ok": true,
                        "managed": false,
                        "message": "this Host was started without --skills; no tool skill links are managed here",
                    })
                    .to_string(),
                ),
                Ok(summary) => {
                    let ok = summary.failed.is_empty();
                    let out = json!({
                        "ok": ok,
                        "managed": true,
                        "linked": summary.linked,
                        "unlinked": summary.unlinked,
                        "releases": summary.releases,
                        "failed": summary.failed,
                    });
                    ToolAnswer::printed(
                        if ok { 0 } else { 1 },
                        serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()),
                    )
                }
                Err(why) => ToolAnswer::said(1, format!("pod-admin skills repair-links: {why}")),
            }
        }
        _ => ToolAnswer::said(
            2,
            "usage: pod-admin skills [-h] {show NAME [--json],repair-links}",
        ),
    }
}

/// `pod-admin update`: use the Host's native, detached release updater.
pub(crate) async fn update(app: &App, args: &[String]) -> ToolAnswer {
    if !args.is_empty() {
        return ToolAnswer::said(2, "usage: pod-admin update");
    }
    match crate::server_update::launch(app).await {
        Ok(body) => ToolAnswer::printed(0, body["message"].as_str().unwrap_or("Pod is updating.")),
        Err(why) if why.status() == axum::http::StatusCode::CONFLICT => ToolAnswer::said(
            crate::tools::NOT_HERE,
            format!("pod-admin update: {}", why.message()),
        ),
        Err(why) => ToolAnswer::said(1, format!("pod-admin update: {}", why.message())),
    }
}

/// `pod-admin rollback`: points callers at `install-host --rollback`.
pub(crate) fn rollback() -> ToolAnswer {
    ToolAnswer::said(
        crate::tools::NOT_HERE,
        "pod-admin rollback: roll back Pod Host with `~/.local/share/clarp-host/libexec/install-host --rollback` \
         (or `server-rs/tools/install-host --rollback` from a source checkout).",
    )
}
