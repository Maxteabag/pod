//! The organization's own event stream (`GET /v1/events`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use clarp_core::org_client::{self, OrgApiRequest, OrgEvent};
use clarp_core::sse::SseParser;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use crate::org::OrgHttpClient;
use crate::org_line::Watch;
use crate::sse::should_reset_backoff;

const FIRST_WAIT: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum OrgEventSignal {
    Connected(bool),
    Event(OrgEvent),
    /// The access ran out, and there is no more of it. The stream has ended.
    SignedOut,
    /// The server is older, or the member may not listen. The stream has ended.
    Unsupported,
}

impl OrgHttpClient {
    /// Listens to the organization `org_id` until the task is aborted or the
    /// session ends. `place` is where the stream is: a later one that gets it
    /// goes on from there, and so does this one after a break.
    pub fn spawn_events_stream(
        &self,
        runtime: &Handle,
        org_id: String,
        place: Arc<Mutex<String>>,
        sink: impl Fn(OrgEventSignal) + Send + Sync + 'static,
    ) -> JoinHandle<()> {
        let client = self.clone();
        runtime.spawn(async move {
            let mut wait = FIRST_WAIT;
            loop {
                let from = place.lock().unwrap_or_else(PoisonError::into_inner).clone();
                let here = client.watch.here();
                match client.open(client.api.org_events(&from)).await {
                    Ok(stream) => match stream.status().as_u16() {
                        200..300 => {
                            sink(OrgEventSignal::Connected(true));
                            let since = Instant::now();
                            let heard = listen(stream, (&client.watch, &here), &org_id, &place, &sink).await;
                            sink(OrgEventSignal::Connected(false));
                            if should_reset_backoff(since.elapsed(), heard) {
                                wait = FIRST_WAIT;
                            }
                        }
                        401 => return sink(OrgEventSignal::SignedOut),
                        403..=405 => return sink(OrgEventSignal::Unsupported),
                        status => eprintln!("Organization: the event stream was refused with status {status}"),
                    },
                    Err(error) => eprintln!("Organization: no event stream: {error}"),
                }
                let moved = client.watch.rest(wait, &here).await;
                wait = if moved { FIRST_WAIT } else { (wait * 2).min(LONGEST_WAIT) };
            }
        })
    }

    /// Starts a request that may take longer than an ordinary one.
    pub(crate) async fn open(&self, request: OrgApiRequest) -> Result<reqwest::Response, String> {
        let start = |request: OrgApiRequest| async move {
            let mut builder = self.stream_http.get(&request.url);
            for (name, value) in &request.headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            // A line that is dead already takes the request and never answers.
            match tokio::time::timeout(self.watch.silence, builder.send()).await {
                Ok(answer) => answer.map_err(|error| error.without_url().to_string()),
                Err(_) => Err("no answer".to_owned()),
            }
        };
        self.with_access(request, start, |response| response.status() == 401).await
    }
}

/// Delivers what arrives until the stream breaks. True when an event did.
async fn listen(
    mut stream: reqwest::Response,
    (watch, here): (&Watch, &str),
    org_id: &str,
    place: &Mutex<String>,
    sink: &impl Fn(OrgEventSignal),
) -> bool {
    let mut parser = SseParser::default();
    let mut heard = false;
    while let Ok(Some(bytes)) = watch.next(&mut stream, here).await {
        let Ok(messages) = parser.try_feed(bytes.as_ref()) else { break };
        for message in messages {
            heard = true;
            if let Some(event) = org_client::parse_org_event(&message, org_id) {
                sink(OrgEventSignal::Event(event));
            }
        }
        if !parser.last_id().is_empty() {
            parser.last_id().clone_into(&mut place.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }
    heard
}
