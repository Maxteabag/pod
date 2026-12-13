//! Read the publication marker, falling back to older release notes. The
//! rolling tag's original target_commitish can be years behind its assets.
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Default)]
pub(super) struct Releases(Mutex<Option<(Instant, Option<String>)>>);

fn setting(primary: &str, legacy: &str, default: &str) -> String {
    [primary, legacy]
        .into_iter()
        .find_map(|name| std::env::var(name).ok().filter(|s| !s.is_empty()))
        .unwrap_or_else(|| default.to_owned())
}

pub(super) fn repository() -> String {
    setting("POD_RELEASE_REPO", "CLARP_RELEASE_REPO", "Maxteabag/pod")
}

pub(super) fn tag() -> String {
    setting("POD_RELEASE", "CLARP_RELEASE", "host-builds")
}

impl Releases {
    pub(super) async fn latest(&self, force: bool) -> Option<String> {
        let started = Instant::now();
        let mut cache = self.0.lock().await;
        if let Some((at, result)) = &*cache
            && (*at >= started
                || (!force && result.is_some() && at.elapsed() < Duration::from_secs(300)))
        {
            return result.clone();
        }
        let result =
            tokio::time::timeout(Duration::from_secs(8), tokio::task::spawn_blocking(fetch))
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
        *cache = Some((Instant::now(), result.clone()));
        result
    }
}

fn commit(text: &str) -> Option<String> {
    let sha = text.trim();
    (sha.len() == 40 && sha.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| sha.to_ascii_lowercase())
}

fn fetch() -> Option<String> {
    let repo = repository();
    let tag = tag();
    // Loopback overrides affect metadata only. Never use this URL for executable downloads.
    let (base, api, local) = match std::env::var("POD_RELEASE_CHECK_BASE_URL") {
        Ok(raw) => {
            let url = url::Url::parse(&raw).ok()?;
            if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") {
                return None;
            }
            let base = raw.trim_end_matches('/').to_owned();
            (base.clone(), base, true)
        }
        Err(_) => (
            "https://github.com".into(),
            "https://api.github.com".into(),
            false,
        ),
    };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(!local)
        .max_redirects(if local { 0 } else { 5 })
        .proxy(None)
        .timeout_global(Some(Duration::from_secs(4)))
        .build()
        .into();
    let get = |url: String| {
        agent
            .get(url.as_str())
            .header("User-Agent", "Pod-Host")
            .call()
    };
    match get(format!("{base}/{repo}/releases/download/{tag}/COMMIT")) {
        Ok(mut reply) => commit(
            &reply
                .body_mut()
                .with_config()
                .limit(128)
                .read_to_string()
                .ok()?,
        ),
        Err(ureq::Error::StatusCode(404)) => {
            let mut reply = get(format!("{api}/repos/{repo}/releases/tags/{tag}")).ok()?;
            let release: serde_json::Value = reply
                .body_mut()
                .with_config()
                .limit(262144)
                .read_json()
                .ok()?;
            let note = release["body"].as_str()?.split_once("built from ")?.1;
            commit(note.get(..40)?)
        }
        Err(_) => None,
    }
}
