//! What the operator has set up for calls. No client has a say in it.
use crate::livekit::{asked_at, LiveKit};
use org_core::calls::{Calls, Key, Recorder};
use org_core::crypto::private_file;
use org_core::ApiError;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The media server and this one trust each other by this secret alone.
const SECRET_CHARS: usize = 32;

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    /// Of the operator's own, or in its cloud. Only the addresses and the key differ.
    LiveKit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(rename = "provider")]
    _provider: Provider,
    /// Where the apps connect to.
    url: String,
    /// Where this server asks. Left out, it is the same place.
    api_url: Option<String>,
    key_file: PathBuf,
    /// What the recorder signs in with. Left out, no call is recorded.
    scribe_key_file: Option<PathBuf>,
}

fn wrong(setting: &str, what: impl std::fmt::Display) -> ApiError {
    ApiError::internal(format!("{setting}: {what}"))
}

fn text(path: &Path) -> Result<String, ApiError> {
    let secret = String::from_utf8(private_file(path)?);
    secret.map_err(|_| ApiError::internal(format!("{} is not text", path.display())))
}

/// A line `name: secret`, as the media server itself reads it.
fn key(path: &Path) -> Result<Key, ApiError> {
    let text = text(path)?;
    let mut lines = text.lines().map(str::trim);
    let line = lines.find(|line| !line.is_empty() && !line.starts_with('#'));
    let (id, secret) = line
        .and_then(|line| line.split_once(':'))
        .unwrap_or_default();
    let bare = |part: &str| part.trim().trim_matches(['"', '\'']).to_string();
    let key = Key {
        id: bare(id),
        secret: bare(secret),
    };
    if key.id.is_empty() || key.secret.len() < SECRET_CHARS {
        return Err(ApiError::internal(format!(
            "{} has one line `name: secret`, and a secret of at least {SECRET_CHARS} characters",
            path.display()
        )));
    }
    Ok(key)
}

/// What `POD_ORG_CALLS` says. `None` where it is not set, and then nobody calls anybody. `setting`
/// is what the operator has set for a name.
pub fn configured(setting: impl Fn(&str) -> Option<String>) -> Result<Option<Calls>, ApiError> {
    const CALLS: &str = "POD_ORG_CALLS";
    let Some(raw) = setting(CALLS) else {
        return Ok(None);
    };
    let settings: Settings = serde_json::from_str(&raw).map_err(|err| wrong(CALLS, err))?;
    let said = |err: ApiError| wrong(CALLS, err.message);
    let of = |name: &'static str| move |err: ApiError| said(wrong(name, err.message));
    let place = asked_at(&settings.url).map_err(of("url"))?;
    let api = settings.api_url.as_deref().unwrap_or(place.as_str());
    let key = key(&settings.key_file).map_err(of("key_file"))?;
    let server = LiveKit::new(api, key.clone()).map_err(of("api_url"))?;
    let recorder = settings.scribe_key_file.as_deref();
    let recorder = recorder.map(|path| Recorder::new(&text(path)?));
    let recorder = recorder.transpose().map_err(of("scribe_key_file"))?;
    Ok(Some(Calls {
        url: settings.url.trim().trim_end_matches('/').to_string(),
        key,
        server: Arc::new(server),
        recorder,
    }))
}
