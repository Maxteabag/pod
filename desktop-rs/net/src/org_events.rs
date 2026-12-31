//! The organization's own event stream (`GET /v1/events`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use clarp_core::org_client::{self, OrgApiRequest, OrgEvent};
use clarp_core::sse::SseParser;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use crate::org::OrgHttpClient;
use crate::sse::should_reset_backoff;

const FIRST_WAIT: Duration = Duration::from_millis(500);
const LONGEST_WAIT: Duration = Duration::from_secs(10);
/// The server says something at least every 15 seconds. A computer that was
/// asleep finds its old connection silent, and only this ends it.
const SILENCE: Duration = Duration::from_secs(50);

#[derive(Debug, Clone, PartialEq, Eq)]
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
                match client.open(client.api.org_events(&from)).await {
                    Ok(stream) => match stream.status().as_u16() {
                        200..300 => {
                            sink(OrgEventSignal::Connected(true));
                            let since = Instant::now();
                            let heard = listen(stream, &org_id, &place, &sink).await;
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
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(LONGEST_WAIT);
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
            builder.send().await.map_err(|error| error.without_url().to_string())
        };
        self.with_access(request, start, |response| response.status() == 401).await
    }
}

/// Delivers what arrives until the stream breaks. True when an event did.
async fn listen(
    mut stream: reqwest::Response,
    org_id: &str,
    place: &Mutex<String>,
    sink: &impl Fn(OrgEventSignal),
) -> bool {
    let mut parser = SseParser::default();
    let mut heard = false;
    while let Ok(Ok(Some(bytes))) = tokio::time::timeout(SILENCE, stream.chunk()).await {
        let Ok(messages) = parser.try_feed(&bytes) else { break };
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
