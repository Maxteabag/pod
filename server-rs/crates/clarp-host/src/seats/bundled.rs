//! The installer's private Hotseat is dormant until a service has several
//! saved profiles. Discovery uses directory entries and file metadata only.
use super::*;
use crate::edge::{ApiError, Principal};
use axum::extract::State as HostState;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

pub(super) const MAC_READ_ONLY: &str = "On a Mac, Pod can’t switch accounts yet.";

pub(crate) const SELECT: &str = "hotseat.switching";

fn executable(tool: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    clarp_child::which(tool)
        .and_then(|p| p.metadata().ok())
        .is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn root(variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .filter(|p| !p.is_empty())
        .map_or_else(|| crate::config::home().join(default), PathBuf::from)
}

fn count(root: &Path, file: &str) -> usize {
    let Ok(entries) = root.join("profiles").read_dir() else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| {
            !entry.file_name().as_encoded_bytes().starts_with(b".")
                && entry.file_type().is_ok_and(|t| t.is_dir())
                && entry
                    .path()
                    .join(file)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() > 0)
        })
        .count()
}

pub(super) fn multiple() -> BTreeMap<&'static str, usize> {
    let mut found = BTreeMap::new();
    if cfg!(target_os = "linux") {
        let n = count(&root("CLAUDE_CONFIG_DIR", ".claude"), "credentials.json");
        if n >= 2 {
            found.insert("claude", n);
        }
    }
    let n = count(&root("CODEX_HOME", ".codex"), "auth.json");
    if n >= 2 {
        found.insert("codex", n);
    }
    found
}

impl Desk {
    pub fn configured(config: &crate::config::Config, fleet: &crate::fleet::FleetHandle) -> Self {
        let choice = fleet.directory().setting(SELECT).map(str::to_owned);
        let selected = !cfg!(target_os = "macos")
            && choice.as_deref() != Some("off")
            && !config.seats_read_only
            && config.accounts != Accounts::Follow
            && ((!config.bundled_seats && config.accounts == Accounts::Select)
                || (!config.seats_tool.is_empty() && choice.as_deref() == Some("select")));
        let mut desk = Self::new(&config.seats_tool, selected);
        desk.bundled = config.bundled_seats;
        desk.discover();
        desk
    }

    pub(crate) fn discover(&self) {
        if self.bundled {
            self.multi.store(!multiple().is_empty(), Ordering::Release);
        }
    }

    pub(crate) fn supports(&self, provider: &str) -> bool {
        !self.bundled || multiple().contains_key(provider)
    }

    pub(super) fn record_read(&self, provider: &str, failed: bool) {
        if self.bundled {
            self.failed[usize::from(provider == "codex")].store(failed, Ordering::Release);
        }
    }

    pub(crate) fn read_failed(&self, provider: &str) -> bool {
        self.bundled && self.failed[usize::from(provider == "codex")].load(Ordering::Acquire)
    }

    pub(crate) fn available(&self) -> bool {
        self.told()
            && executable(&self.tool)
            && !self.conflict()
            && (!self.bundled
                || multiple()
                    .keys()
                    .any(|provider| !self.read_failed(provider)))
    }

    // A personal copy installed since the last Host update may write the same
    // files. Never alternate implementations in a running Host.
    pub(super) fn conflict(&self) -> bool {
        self.bundled && executable("hotseat")
    }

    pub(crate) fn selected(&self) -> bool {
        self.renews.load(Ordering::Acquire)
    }
}

fn unavailable(app: &App) -> Option<(&'static str, &'static str)> {
    if cfg!(target_os = "macos") {
        Some(("mac", MAC_READ_ONLY))
    } else if app.config.accounts == Accounts::Follow || app.config.seats_read_only {
        Some(("follow", "Another Host manages sign-ins on this computer."))
    } else if app.seats.tool.is_empty() || turned_off(app) {
        Some(("off", "Hotseat is not configured on this Host."))
    } else if !app.seats.told()
        || (!app.seats.selected() && multiple().is_empty() && executable(&app.seats.tool))
    {
        Some((
            "one",
            "Switching needs two saved accounts for the same service.",
        ))
    } else if app.seats.conflict() {
        Some((
            "conflict",
            "A separate Hotseat is installed. Run the Pod installer again to use it.",
        ))
    } else if !executable(&app.seats.tool) {
        Some((
            "missing",
            "Hotseat is missing or cannot run on this computer.",
        ))
    } else if !app.seats.available() {
        Some(("failed", "Couldn’t read your accounts. Try again."))
    } else if !app.seats.selected() {
        Some((
            "disabled",
            "Turn on switching in Accounts to use the account janitor.",
        ))
    } else {
        None
    }
}

pub(crate) fn reason(app: &App) -> Option<&'static str> {
    unavailable(app).map(|(_, s)| s)
}

pub(crate) async fn details(app: &App) -> Value {
    let counts = if app.seats.tool.is_empty() {
        BTreeMap::new()
    } else {
        multiple()
    };
    if app.seats.bundled {
        app.seats.multi.store(!counts.is_empty(), Ordering::Release);
    }
    let available = app.seats.available();
    let allowed = !cfg!(target_os = "macos")
        && available
        && !app.config.seats_read_only
        && app.config.accounts != Accounts::Follow;
    let problem = unavailable(app);
    let can_enable = allowed && !app.seats.selected() && !counts.is_empty();
    let resumes = can_enable && automatic::owner(app).await.is_some();
    let failed = counts
        .keys()
        .filter(|p| app.seats.read_failed(p))
        .collect::<Vec<_>>();
    json!({
        "reason":problem.map(|(code,_)|code),
        "janitor_resumes":resumes,
        "failed_providers":failed,
        "saved": counts,
        "enabled": allowed && app.seats.selected(),
        "can_enable": can_enable,
        "message": problem.map(|(_,s)|s),
    })
}

pub(crate) async fn enable(
    HostState(app): HostState<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if !principal.connector_owner(&app) || principal.is_agent_request(&headers) {
        let Some(reader) = crate::controls::personal_turn(&app, &principal, &headers).await? else {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "A verified personal turn or owner is required.",
            ));
        };
        eprintln!(
            "clarp-host: agent {} requested account switching",
            reader.agent_id().unwrap_or_default()
        );
    }
    let enabled = body["enabled"]
        .as_bool()
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "enabled must be true or false"))?;
    // The save and the live switch complete together even if the client disconnects.
    tokio::spawn(change_switching(app, enabled))
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "Could not save account switching",
            )
        })?
}

async fn change_switching(app: App, enabled: bool) -> Result<Json<Value>, ApiError> {
    let now = details(&app).await;
    let guard = app.seats.credential_command.lock().await;
    if app.seats.selected() == enabled {
        drop(guard);
        return Ok(Json(details(&app).await));
    }
    if enabled && now["can_enable"] != true {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            reason(&app).unwrap_or("Switching is unavailable."),
        ));
    }
    let mode = if enabled { "select" } else { "off" };
    app.fleet
        .set(vec![(SELECT.to_owned(), mode.to_owned())])
        .await?;
    app.seats.renews.store(enabled, Ordering::Release);
    drop(guard);
    app.seats.wake();
    crate::janitors::changed(&app);
    Ok(Json(details(&app).await))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_independent_saved_profile_files_count() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("hotseat-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["first", ".staging", "second"] {
            let profile = root.join("profiles").join(name);
            std::fs::create_dir_all(&profile)?;
            std::fs::write(profile.join("auth.json"), b"synthetic")?;
        }
        std::os::unix::fs::symlink("first", root.join("profiles/link"))?;
        assert_eq!(count(&root, "auth.json"), 2);
        assert_eq!(count(&root, "credentials.json"), 0);
        std::fs::remove_file(root.join("profiles/second/auth.json"))?;
        assert_eq!(count(&root, "auth.json"), 1);
        std::fs::remove_dir_all(root)
    }
}
