//! What the transcriber asks of the organization server, and what it hears from it.
use crate::clock::Clock;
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
    /// The server does not know this credential.
    NotKnown,
    /// Everything else. It may be another time.
    Other(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::JobLost => to.write_str("this run does not have the job any more"),
            Self::NotKnown => to.write_str("the server does not know this credential"),
            Self::Other(why) => to.write_str(why),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Capture,
    Transcribe,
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EngineAt {
    pub url: String,
    pub model: String,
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
    pub engine: Option<EngineAt>,
}

/// What the server gives somebody who wants to see whether everything works.
#[derive(Clone, Deserialize)]
pub struct Probe {
    pub join: [Join; 2],
    pub engine: EngineAt,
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

/// What somebody said, by the server's clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub speaker: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub language: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Span {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// A time in which nothing came from somebody whose microphone was on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Away {
    pub speaker: String,
    #[serde(flatten)]
    pub time: Span,
}

/// What became of a recording.
#[derive(Debug, Default, Serialize)]
pub struct Heard {
    pub segments: Vec<Segment>,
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
            StatusCode::CONFLICT => Err(Failure::JobLost),
            StatusCode::UNAUTHORIZED => Err(Failure::NotKnown),
            other => Err(Failure::Other(format!("the server answers {other}"))),
        }
    }

    /// The next thing to do. `None`: there was nothing for a while.
    pub async fn next(&self) -> Result<Option<Job>, Failure> {
        let body = json!({"wait_ms": WAIT.as_millis() as u64});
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

    /// Hands in what was said. The answer is what became of it.
    pub async fn transcript(&self, job: &Job, heard: &Heard) -> Result<String, Failure> {
        let mut body = json!(heard);
        body["run"] = json!(job.run);
        let path = format!("jobs/{}/transcript", job.call_id);
        let answer: Value = self.ask(&path, &body, PATIENCE).await?;
        Ok(answer["state"].as_str().unwrap_or_default().to_string())
    }

    /// There is no text now. The server says when to try again, or gives it up.
    pub async fn failed(&self, job: &Job, reason: &str) -> Result<(), Failure> {
        let path = format!("jobs/{}/failed", job.call_id);
        let body = json!({"run": job.run, "reason": reason});
        let _: Value = self.ask(&path, &body, Duration::ZERO).await?;
        Ok(())
    }

    /// Two ways into a room that is no call, and the engine that calls are given to.
    pub async fn probe(&self) -> Result<Probe, Failure> {
        self.ask("doctor", &json!({}), PATIENCE).await
    }
}
