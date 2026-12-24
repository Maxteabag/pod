//! Read the rolling Desktop release and retain its last successful ETag.
use std::error::Error;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use reqwest::blocking::Client;
use reqwest::header::{ETAG, HeaderMap, HeaderValue, IF_NONE_MATCH, RETRY_AFTER};
use reqwest::{StatusCode, Url};
use serde::Deserialize;

pub(super) type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const RELEASE_API: &str = "https://api.github.com/repos/Maxteabag/pod/releases/tags/desktop-builds";
const DOWNLOAD_BASE: &str = "https://github.com/Maxteabag/pod/releases/download/desktop-builds/";

#[derive(Clone, Copy)]
pub(super) enum Package {
    Mac,
    Windows,
}

impl Package {
    fn sha(self, name: &str) -> Option<&str> {
        let (prefix, suffix) = match self {
            Self::Mac => ("clarp-slint-", "-aarch64-macos.zip"),
            Self::Windows => ("pod-desktop-", "-x86_64-windows.zip"),
        };
        let sha = name.strip_prefix(prefix)?.strip_suffix(suffix)?;
        (sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(sha)
    }
}

#[derive(Deserialize)]
struct Release {
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    state: String,
    #[serde(deserialize_with = "github_timestamp")]
    created_at: DateTime<Utc>,
}

fn github_timestamp<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<DateTime<Utc>, D::Error> {
    String::deserialize(input)?
        .parse()
        .map_err(serde::de::Error::custom)
}

impl Asset {
    fn order(&self) -> (DateTime<Utc>, u64) {
        (self.created_at, self.id)
    }
}

#[derive(Clone, Debug)]
pub(super) struct Candidate {
    pub(super) sha: String,
    pub(super) filename: String,
    pub(super) released_at_ms: i64,
}

fn newest(release: &Release, package: Package, current: &str) -> Option<Candidate> {
    let assets: Vec<_> = release
        .assets
        .iter()
        .filter(|asset| asset.state == "uploaded")
        .collect();
    let current_order = assets
        .iter()
        .filter(|asset| {
            package
                .sha(&asset.name)
                .is_some_and(|sha| sha.eq_ignore_ascii_case(current))
        })
        .map(|asset| asset.order())
        .max();
    let zip = assets
        .iter()
        .filter(|asset| package.sha(&asset.name).is_some())
        .filter(|asset| {
            let companion = format!("{}.sha256", asset.name);
            assets.iter().any(|other| other.name == companion)
        })
        .max_by_key(|asset| asset.order())?;
    let sha = package.sha(&zip.name)?;
    if sha.eq_ignore_ascii_case(current) || current_order.is_some_and(|order| zip.order() <= order)
    {
        return None;
    }
    Some(Candidate {
        sha: sha.to_ascii_lowercase(),
        filename: zip.name.clone(),
        released_at_ms: zip.created_at.timestamp_millis(),
    })
}

pub(super) struct Checker {
    pub(super) client: Client,
    release_url: Url,
    download_base: Url,
    package: Package,
    current: String,
    etag: Option<HeaderValue>,
    retry_at: Option<Instant>,
    candidate: Option<Candidate>,
}

impl Checker {
    pub(super) fn github(package: Package, current: &str) -> Result<Self> {
        Self::new(package, current, RELEASE_API, DOWNLOAD_BASE)
    }

    pub(super) fn new(
        package: Package,
        current: &str,
        release: &str,
        downloads: &str,
    ) -> Result<Self> {
        let client = Client::builder()
            .user_agent(format!("pod-desktop/{current}"))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                let host = attempt.url().host_str().unwrap_or_default();
                if attempt.previous().len() >= 5
                    || attempt.url().scheme() != "https"
                    || !matches!(
                        host,
                        "github.com"
                            | "api.github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                {
                    return attempt.error("untrusted redirect in Desktop update");
                }
                attempt.follow()
            }))
            .build()?;
        Ok(Self {
            client,
            release_url: Url::parse(release)?,
            download_base: Url::parse(downloads)?,
            package,
            current: current.to_owned(),
            etag: None,
            retry_at: None,
            candidate: None,
        })
    }

    pub(super) fn check(&mut self) -> Result<Option<Candidate>> {
        use std::io::Read;

        if self
            .retry_at
            .is_some_and(|retry_at| Instant::now() < retry_at)
        {
            return Err("Desktop release check is waiting for the server rate limit".into());
        }
        let mut request = self
            .client
            .get(self.release_url.clone())
            .timeout(Duration::from_secs(25))
            .header("Accept", "application/vnd.github+json");
        if let Some(etag) = &self.etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = request.send()?;
        if matches!(
            response.status(),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
        ) {
            self.retry_at =
                retry_delay(response.headers()).and_then(|delay| Instant::now().checked_add(delay));
        }
        let response = response.error_for_status()?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(self.candidate.clone());
        }
        if response.status() != StatusCode::OK {
            return Err("unexpected Desktop release response".into());
        }
        let etag = response.headers().get(ETAG).cloned();
        let release = serde_json::from_reader(response.take(4 * 1024 * 1024))?;
        self.candidate = newest(&release, self.package, &self.current);
        self.etag = etag;
        Ok(self.candidate.clone())
    }

    pub(super) fn download_url(&self, name: &str) -> Result<Url> {
        Ok(self.download_base.join(name)?)
    }
}

fn retry_delay(headers: &HeaderMap) -> Option<Duration> {
    let seconds = |header: &HeaderValue| header.to_str().ok()?.parse::<u64>().ok();
    if let Some(delay) = headers.get(RETRY_AFTER).and_then(seconds) {
        return Some(Duration::from_secs(delay));
    }
    if headers.get("x-ratelimit-remaining")?.to_str().ok()? != "0" {
        return None;
    }
    let reset = headers.get("x-ratelimit-reset").and_then(seconds)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(Duration::from_secs(reset.saturating_sub(now)))
}
