//! What the recorder asks of the organization server, and what it hears from it.
use crate::clock::Clock;
use crate::recording::Fault;
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long a question for work stays open.
const WAIT: Duration = Duration::from_secs(25);
/// How much longer than it was to take an answer may take.
const PATIENCE: Duration = Duration::from_secs(10);

/// Why there is no answer to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Another run has the job, or nobody any more.
    JobLost,
    /// The server looks for the files in another place.
    NotThere,
    /// The server does not know this credential.
    NotKnown,
    /// Everything else. It may be another time.
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::JobLost => to.write_str("this run does not have the job any more"),
            Self::NotThere => to.write_str(
                "the server does not find the files: POD_ORG_CALLS_AUDIO has to be the same \
                 directory for both",
            ),
            Self::NotKnown => to.write_str("the server does not know this credential"),
            Self::Other(why) => to.write_str(why),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// To write down what the two say.
    Capture,
    /// To make the files that they get of it.
    Assemble,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Speaker {
    pub user_id: String,
    /// What this person is called at the media server.
    pub identity: String,
}

/// The way into a call. It is for one use, and nothing prints it.
#[derive(Clone, Deserialize)]
pub struct Join {
    pub url: String,
    pub token: String,
}

/// A time in which the call was recorded. One that has no end goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Window {
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

#[derive(Clone, Deserialize)]
pub struct Job {
    pub call_id: String,
    pub run: String,
    pub phase: Phase,
    pub now: i64,
    pub lease_ms: u64,
    pub speakers: Vec<Speaker>,
    pub join: Option<Join>,
    pub windows: Vec<Window>,
    /// From when until when the two were connected, once the call is over.
    pub span: Option<Span>,
}

/// What the server gives somebody who wants to see whether everything works: two ways into a room
/// that is no call.
#[derive(Clone, Deserialize)]
pub struct Probe {
    pub join: [Join; 2],
}

#[derive(Deserialize)]
struct Next {
    job: Option<Job>,
}

/// How a call is.
#[derive(Debug, Clone, Deserialize)]
pub struct Told {
    pub now: i64,
    pub revision: i64,
    /// Whether to write down what is said.
    pub recording: bool,
    /// Whether this run is still to be there.
    pub go_on: bool,
}

/// From when until when, by the server's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start_ms: i64,
    pub end_ms: i64,
}

impl Span {
    /// What is in both of them, if anything is.
    pub fn and(self, other: Self) -> Option<Self> {
        let both = Self {
            start_ms: self.start_ms.max(other.start_ms),
            end_ms: self.end_ms.min(other.end_ms),
        };
        (both.start_ms < both.end_ms).then_some(both)
    }
}

/// A time in which nothing came from somebody whose microphone was on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Away {
    pub speaker: String,
    #[serde(flatten)]
    pub time: Span,
}

/// What is missing in a recording.
#[derive(Debug, Default, Serialize)]
pub struct Missing {
    /// The times that were to be recorded and of which there is nothing, or nothing to be read.
    pub lost: Vec<Span>,
    pub away: Vec<Away>,
}

pub struct Server {
    client: Client,
    base: Url,
    credential: String,
    clock: Mutex<Clock>,
    /// How often it has said that a run is still there. The server goes by the last one, and they
    /// may arrive in another order.
    beats: AtomicI64,
}

impl Server {
    pub fn new(base: &str, credential: &str) -> Result<Self, String> {
        let mut base = Url::parse(base).map_err(|err| format!("{base}: {err}"))?;
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let client = Client::builder()
            .connect_timeout(PATIENCE)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self {
            client,
            base,
            credential: credential.to_string(),
            clock: Mutex::default(),
            beats: AtomicI64::default(),
        })
    }

    async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &Value,
        wait: Duration,
    ) -> Result<T, Failure> {
        let failed = |err: reqwest::Error| Failure::Other(err.without_url().to_string());
        let url = self.base.join(&format!("v1/scribe/{path}"));
        let url = url.map_err(|err| Failure::Other(err.to_string()))?;
        let request = self.client.post(url).bearer_auth(&self.credential);
        let request = request.timeout(wait + PATIENCE).json(body);
        let answer = request.send().await.map_err(failed)?;
        match answer.status() {
            StatusCode::OK => answer.json().await.map_err(failed),
            StatusCode::CONFLICT => {
                let said: Value = answer.json().await.unwrap_or_default();
                Err(match said["error"].as_str() {
                    Some("recording_not_there") => Failure::NotThere,
                    _ => Failure::JobLost,
                })
            }
            StatusCode::UNAUTHORIZED => Err(Failure::NotKnown),
            other => Err(Failure::Other(format!("the server answers {other}"))),
        }
    }

    /// The next thing to do. `None`: there was nothing for a while. With a fault nothing is
    /// recorded, and the calls go on without it.
    pub async fn next(&self, fault: Option<Fault>) -> Result<Option<Job>, Failure> {
        let body = json!({"wait_ms": WAIT.as_millis() as u64, "fault": fault});
        let next: Next = self.ask("jobs", &body, WAIT).await?;
        Ok(next.job)
    }

    /// Says that this run is still at it, and hears how the call is: at once, or as soon as it is
    /// something else than at `revision`. It has the job for as long as the lease is from when it
    /// asks, so two answers in a row come well within that time.
    pub async fn heartbeat(
        &self,
        job: &Job,
        ready: bool,
        revision: Option<i64>,
    ) -> Result<Told, Failure> {
        let wait = Duration::from_millis(if revision.is_some() {
            job.lease_ms / 4
        } else {
            0
        });
        let body = json!({
            "run": job.run,
            "beat": self.beats.fetch_add(1, Ordering::Relaxed) + 1,
            "ready": ready,
            "revision": revision,
            "wait_ms": wait.as_millis() as u64,
        });
        let asked = Instant::now();
        let path = format!("jobs/{}/heartbeat", job.call_id);
        let told: Told = self.ask(&path, &body, wait).await?;
        let mut clock = self.clock.lock().expect("nobody panics with the clock");
        clock.heard(told.now, asked, Instant::now());
        Ok(told)
    }

    /// The server's time at this moment, as far as it is known.
    pub fn time_at(&self, moment: Instant) -> Option<i64> {
        let clock = self.clock.lock().expect("nobody panics with the clock");
        clock.at(moment)
    }

    /// All that this run recorded is written down.
    pub async fn captured(&self, job: &Job) -> Result<(), Failure> {
        let path = format!("jobs/{}/captured", job.call_id);
        let _: Value = self
            .ask(&path, &json!({"run": job.run}), Duration::ZERO)
            .await?;
        Ok(())
    }

    /// The files of the call are where the server finds them, and this is missing in them. `None`:
    /// nothing of the call could be saved.
    pub async fn recorded(&self, job: &Job, missing: Option<&Missing>) -> Result<(), Failure> {
        let mut body = json!(missing.unwrap_or(&Missing::default()));
        body["run"] = json!(job.run);
        body["saved"] = json!(missing.is_some());
        let path = format!("jobs/{}/recorded", job.call_id);
        let _: Value = self.ask(&path, &body, PATIENCE).await?;
        Ok(())
    }

    pub async fn probe(&self) -> Result<Probe, Failure> {
        self.ask("doctor", &json!({}), PATIENCE).await
    }
}
