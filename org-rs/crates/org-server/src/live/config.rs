use super::meter::Prices;
use http::HeaderValue;
use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

const LIVE_PATH: &str = "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent";
const DEFAULT_MODEL: &str = "gemini-4-live";
// Preserve the previous region for organizations without an explicit pin.
const DEFAULT_LOCATION: &str = "europe-west4";
const MAX_REGION_LEN: usize = 63 - "-aiplatform".len();
static MODEL_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^gemini-[a-z0-9]+(?:[.-][a-z0-9]+)*$").unwrap());
static REGION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]+-[a-z]+[0-9]+$").unwrap());

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    project: String,
    token_file: PathBuf,
    max_seconds: u32,
    pub prices: Prices,
    #[serde(skip)]
    location: String,
    #[serde(skip)]
    model: String,
    #[cfg(test)]
    #[serde(skip)]
    pub mock: Option<std::net::SocketAddr>,
}

impl Config {
    pub fn from_env() -> Option<Self> {
        Self::parse_with_env(&std::env::var("POD_ORG_LIVE_GEMINI").ok()?, |key| {
            std::env::var_os(key)
        })
    }

    #[cfg(test)]
    pub fn parse(raw: &str) -> Option<Self> {
        Self::parse_with_env(raw, |_| None)
    }

    pub(super) fn parse_with_env(
        raw: &str,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Option<Self> {
        let mut config: Self = serde_json::from_str(raw).ok()?;
        // Only an absent setting may fall back. Never reinterpret a malformed pin.
        let setting = |key, alternate, default: &str| {
            env(key)
                .or_else(|| env(alternate))
                .unwrap_or_else(|| default.into())
                .into_string()
                .ok()
        };
        config.model = setting("POD_LIVE_GEMINI_MODEL", "VERTEX_LIVE_MODEL", DEFAULT_MODEL)?;
        config.location = setting(
            "POD_LIVE_VERTEX_LOCATION",
            "VERTEX_LOCATION",
            DEFAULT_LOCATION,
        )?;
        if !MODEL_ID.is_match(&config.model)
            || !(matches!(config.location.as_str(), "global" | "eu" | "us")
                || (config.location.len() <= MAX_REGION_LEN && REGION.is_match(&config.location)))
        {
            return None;
        }
        let id = config.project.as_bytes();
        ((6..=30).contains(&id.len())
            && id[0].is_ascii_lowercase()
            && !id.ends_with(b"-")
            && id
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
            && config.token_file.is_absolute()
            && config.max_seconds > 0
            && config.prices.valid())
        .then_some(config)
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs(self.max_seconds.into())
    }

    pub fn endpoint(&self) -> String {
        #[cfg(test)]
        if let Some(addr) = self.mock {
            assert!(addr.ip().is_loopback());
            return format!("ws://{addr}{LIVE_PATH}");
        }
        let host = match self.location.as_str() {
            "global" => "aiplatform.googleapis.com".to_owned(),
            location @ ("eu" | "us") => format!("aiplatform.{location}.rep.googleapis.com"),
            region => format!("{region}-aiplatform.googleapis.com"),
        };
        format!("wss://{host}{LIVE_PATH}")
    }

    /// The public model ID comes from the same configuration used for the
    /// upstream session. Never send the project path or endpoint to the Host.
    pub fn model_header(&self) -> Option<HeaderValue> {
        HeaderValue::from_str(&self.model).ok()
    }

    pub fn setup(&self) -> Value {
        let model = format!(
            "projects/{}/locations/{}/publishers/google/models/{}",
            self.project, self.location, self.model
        );
        json!({"setup": {
            "model": model,
            "generationConfig": {"responseModalities":["AUDIO"]},
            "contextWindowCompression":{"triggerTokens":"16384","slidingWindow":{"targetTokens":"8192"}}
        }})
    }

    pub fn authorization(&self) -> Option<HeaderValue> {
        // Reject predictable non-regular paths (especially FIFOs) before open.
        if !self.token_file.is_file() {
            return None;
        }
        let file = File::open(&self.token_file).ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return None;
            }
        }
        let mut data = String::new();
        file.take(8193).read_to_string(&mut data).ok()?;
        let token = data.trim_end_matches(['\r', '\n']);
        if data.len() > 8192
            || token.is_empty()
            || !token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
        {
            return None;
        }
        let mut auth = HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
        auth.set_sensitive(true);
        Some(auth)
    }
}

pub(crate) fn credentials() -> Option<Vec<String>> {
    if std::env::var_os("POD_ORG_LIVE_GEMINI").is_none() {
        return Some(Vec::new());
    }
    let auth = Config::from_env()?.authorization()?;
    Some(vec![auth
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")?
        .to_owned()])
}
