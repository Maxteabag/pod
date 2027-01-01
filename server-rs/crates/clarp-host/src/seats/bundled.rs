//! The installer's private Hotseat is dormant until a service has several
//! saved profiles. Discovery uses directory entries and file metadata only.
use super::*;
use crate::edge::{ApiError, Principal};
use axum::extract::State as HostState;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

pub(super) const MAC_READ_ONLY: &str =
    "Account switching is unavailable on this Mac. Claude supports only one Keychain sign-in.";

pub(crate) const SELECT: &str = "hotseat.switching";

pub(super) fn executable(tool: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    clarp_child::which(tool)
        .and_then(|p| p.metadata().ok())
        .is_some_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub(super) fn root(variable: &str, default: &str) -> PathBuf {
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
        let selected = !cfg!(target_os = "macos")
            && !config.seats_read_only
            && config.accounts != Accounts::Follow
            && ((!config.bundled_seats && config.accounts == Accounts::Select)
                || (!config.seats_tool.is_empty()
                    && fleet.directory().setting(SELECT) == Some("select")));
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

    pub(crate) fn available(&self) -> bool {
        self.told()
            && executable(&self.tool)
            && !self.conflict()
            && !self.failed.load(Ordering::Acquire)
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

pub(crate) fn reason(app: &App) -> Option<&'static str> {
    if cfg!(target_os = "macos") {
        Some(MAC_READ_ONLY)
    } else if app.config.accounts == Accounts::Follow || app.config.seats_read_only {
        Some("Another Host manages sign-ins on this computer.")
    } else if app.seats.tool.is_empty() || turned_off(app) {
        Some("Hotseat is not configured on this Host.")
    } else if !app.seats.told() {
        Some("Switching needs two saved accounts for the same service.")
    } else if app.seats.conflict() {
        Some("A separate Hotseat is now installed. Update Pod to use that copy.")
    } else if !app.seats.available() {
        Some("Hotseat could not read your accounts. Check the installation and refresh Accounts.")
    } else if !app.seats.selected() {
        Some("Turn on switching in Accounts to use the Hotseat switcher.")
    } else {
        None
    }
}

pub(crate) fn details(app: &App) -> Value {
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
    json!({
        "saved": counts,
        "enabled": allowed && app.seats.selected(),
        "can_enable": allowed && !app.seats.selected() && !counts.is_empty(),
        "message": reason(app),
    })
}

pub(crate) async fn enable(
    HostState(app): HostState<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if !principal.connector_owner(&app) || principal.is_agent_request(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the owner can turn on switching.",
        ));
    }
    if turned_off(&app) {
        return Err(ApiError::plain(StatusCode::NOT_FOUND, "not found"));
    }
    if body["enabled"] != true {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "Confirm switching in Accounts.",
        ));
    }
    let now = details(&app);
    if now["enabled"] == true {
        return Ok(Json(now));
    }
    if now["can_enable"] != true {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            reason(&app).unwrap_or("Switching is unavailable."),
        ));
    }
    app.fleet
        .set(vec![(SELECT.to_owned(), "select".to_owned())])
        .await?;
    app.seats.renews.store(true, Ordering::Release);
    app.seats.wake();
    crate::janitors::changed(&app);
    Ok(Json(details(&app)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_independent_saved_profile_files_count() {
        let root = std::env::temp_dir().join(format!("hotseat-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["first", ".staging", "second"] {
            let profile = root.join("profiles").join(name);
            std::fs::create_dir_all(&profile).unwrap();
            std::fs::write(profile.join("auth.json"), b"synthetic").unwrap();
        }
        std::os::unix::fs::symlink("first", root.join("profiles/link")).unwrap();
        assert_eq!(count(&root, "auth.json"), 2);
        assert_eq!(count(&root, "credentials.json"), 0);
        std::fs::remove_file(root.join("profiles/second/auth.json")).unwrap();
        assert_eq!(count(&root, "auth.json"), 1);
        std::fs::remove_dir_all(root).unwrap();
    }
}
