//! Per-principal attempt admission, authenticated polling and bounded receipts.
use super::*;
use crate::line::Hearer;
use std::collections::VecDeque;

const RETAIN: Duration = Duration::from_secs(15 * 60);
const MOST_ATTEMPTS: usize = 128;
const MOST_PER_CALLER: usize = 32;
const MOST_EVENTS: usize = 512;
const MOST_EVENT_BYTES: usize = 2 * 1024 * 1024;

type Key = (String, String);

#[derive(Default)]
pub(in crate::oracle::call) struct Attempts(Mutex<HashMap<Key, Arc<Attempt>>>);

pub(super) struct Attempt {
    id: String,
    pub(super) by_a_tool: ByATool,
    fingerprint: [u8; 32],
    state: Mutex<StateData>,
    changed: Notify,
}

#[derive(Default)]
struct StateData {
    heard: Option<Hearer>,
    response: Option<Value>,
    finished_at: Option<Instant>,
    closing: bool,
    error: Option<String>,
    events: VecDeque<(u64, String)>,
    bytes: usize,
    cursor: u64,
    usage: Value,
    work: Vec<Value>,
}

impl Attempts {
    pub(super) fn reserve(
        &self,
        owner: &str,
        id: &str,
        fingerprint: [u8; 32],
    ) -> Result<(Arc<Attempt>, bool), Refusal> {
        let mut list = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.retain(|_, attempt| !attempt.expired());
        let key = (owner.to_owned(), id.to_owned());
        if let Some(previous) = list.get(&key) {
            if previous.fingerprint != fingerprint {
                return Err((
                    StatusCode::CONFLICT,
                    "Oracle attempt ID reused with different parameters",
                ));
            }
            return Ok((Arc::clone(previous), false));
        }
        // A caller that is full gives up its attempt that ended longest ago. The calls that are
        // still under way keep their places.
        if (list.len() >= MOST_ATTEMPTS
            || list.keys().filter(|(caller, _)| caller == owner).count() >= MOST_PER_CALLER)
            && !forget_oldest_of(&mut list, owner)
        {
            return Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Oracle attempt history is full",
            ));
        }
        let attempt = Arc::new(Attempt {
            id: id.to_owned(),
            by_a_tool: ByATool::default(),
            fingerprint,
            state: Mutex::default(),
            changed: Notify::new(),
        });
        list.insert(key, Arc::clone(&attempt));
        Ok((attempt, true))
    }

    pub(super) fn get(&self, owner: &str, id: &str) -> Result<Arc<Attempt>, Refusal> {
        let list = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        list.get(&(owner.to_owned(), id.to_owned()))
            .filter(|attempt| !attempt.expired())
            .cloned()
            .ok_or(STALE)
    }
}

/// Lets go of the caller's attempt that ended longest ago. Answers whether there was one.
fn forget_oldest_of(list: &mut HashMap<Key, Arc<Attempt>>, owner: &str) -> bool {
    let ended = list
        .iter()
        .filter(|((caller, _), _)| caller == owner)
        .filter_map(|(key, attempt)| Some((attempt.state().finished_at?, key.clone())))
        .min();
    ended.is_some_and(|(_, key)| list.remove(&key).is_some())
}

impl Attempt {
    fn state(&self) -> MutexGuard<'_, StateData> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn expired(&self) -> bool {
        self.state()
            .finished_at
            .is_some_and(|ended| ended.elapsed() >= RETAIN)
    }

    pub(super) fn attached_result(&self, fingerprint: [u8; 32]) -> Start {
        if self.fingerprint != fingerprint {
            return Err((
                StatusCode::CONFLICT,
                "Oracle attempt ID reused with different parameters",
            ));
        }
        self.state().response.clone().ok_or((
            StatusCode::CONFLICT,
            "Oracle attachment is still connecting or failed",
        ))
    }

    pub(super) fn closing(&self) -> bool {
        self.state().closing
    }

    pub(super) fn start_result(&self) -> Start {
        let state = self.state();
        if state.finished_at.is_some() || state.closing {
            return Err(STALE);
        }
        state
            .response
            .clone()
            .ok_or((StatusCode::CONFLICT, "Oracle call is still connecting"))
    }

    pub(super) fn connected(&self, heard: Hearer, result: Value, reply: oneshot::Sender<Start>) {
        let mut state = self.state();
        if state.closing {
            let _ = heard.said(Heard::Text(close_command().to_string()));
        }
        state.heard = Some(heard);
        state.response = Some(result.clone());
        let _ = reply.send(if state.closing {
            Err(STALE)
        } else {
            Ok(result)
        });
    }

    pub(super) fn failed(&self, reply: oneshot::Sender<Start>, why: Refusal) {
        self.state().error = Some(why.1.to_owned());
        self.finished();
        let _ = reply.send(Err(why));
    }

    pub(super) fn finished(&self) {
        let mut state = self.state();
        state.heard = None;
        if !state
            .response
            .as_ref()
            .is_some_and(|response| response["attached"] == true)
        {
            state.response = None;
        }
        state.finished_at = Some(Instant::now());
        self.changed.notify_waiters();
    }

    pub(super) fn control(&self, event: Value) -> Result<(), Refusal> {
        let mut state = self.state();
        if state.finished_at.is_some() || state.closing {
            return Err(STALE);
        }
        let heard = state
            .heard
            .as_ref()
            .ok_or((StatusCode::CONFLICT, "Oracle call is still connecting"))?;
        heard
            .said(Heard::Text(event.to_string()))
            .map_err(|why| match why {
                line::NotTaken::TooMuch => (
                    StatusCode::TOO_MANY_REQUESTS,
                    "Oracle control queue is full",
                ),
                line::NotTaken::NobodyHears => STALE,
            })?;
        if event["type"] == "session.close" {
            state.closing = true;
        }
        Ok(())
    }

    pub(super) async fn close(&self) -> Result<Value, Refusal> {
        {
            let mut state = self.state();
            if !state.closing && state.finished_at.is_none() {
                if let Some(heard) = &state.heard {
                    // If the control queue is full, closing input still
                    // wakes the driver and it finalizes the provider.
                    if heard
                        .said(Heard::Text(close_command().to_string()))
                        .is_err()
                    {
                        state.heard = None;
                    }
                }
                state.closing = true;
            }
        }
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                let changed = self.changed.notified();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if self.state().finished_at.is_some() {
                    return self.snapshot(0);
                }
                changed.await;
            }
        })
        .await
        .map_err(|_| {
            (
                StatusCode::GATEWAY_TIMEOUT,
                "Oracle call finalization is still pending",
            )
        })
    }

    pub(super) fn snapshot(&self, after: u64) -> Value {
        let state = self.state();
        if let Some(heard) = &state.heard {
            heard.alive();
        }
        let gap = state
            .events
            .front()
            .is_some_and(|(first, _)| after < first - 1);
        let events: Vec<_> = state
            .events
            .iter()
            .filter(|(cursor, _)| *cursor > after)
            .map(|(cursor, text)| json!({"cursor":cursor,"json":text}))
            .collect();
        json!({
            "attempt_id": self.id, "cursor": state.cursor, "gap": gap, "events": events,
            "closed": state.finished_at.is_some(), "error": state.error,
            "usage": state.usage, "work": state.work,
        })
    }

    pub(super) async fn collect(&self, mut told: mpsc::Receiver<Told>) {
        while let Some(message) = told.recv().await {
            match message {
                Told::Text(text) => self.record(text),
                Told::Close(..) => break,
                Told::Bytes(_) => {}
            }
        }
    }

    fn record(&self, text: String) {
        let Ok(event) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        if event["type"] == "session.output_audio.delta" || text.len() > MOST_EVENT_BYTES {
            return;
        }
        let mut state = self.state();
        match event["type"].as_str() {
            Some("oracle_v2.usage") => {
                state.usage = event;
                if let Some(usage) = state.usage.as_object_mut() {
                    usage.remove("type");
                }
            }
            Some("oracle_v2.work") => {
                let work = event["items"].as_array().cloned().unwrap_or_default();
                if work == state.work {
                    return;
                }
                state.work = work;
            }
            // Session errors already come through as canonical events. The
            // transport sends a separate marker when finalization failed.
            Some("oracle_v2.webrtc_failed") => {
                state.error = event["message"].as_str().map(str::to_owned);
                return;
            }
            _ => {}
        }
        while state.events.len() >= MOST_EVENTS || state.bytes + text.len() > MOST_EVENT_BYTES {
            let Some((_, oldest)) = state.events.pop_front() else {
                break;
            };
            state.bytes -= oldest.len();
        }
        state.cursor += 1;
        state.bytes += text.len();
        let cursor = state.cursor;
        state.events.push_back((cursor, text));
    }
}

fn close_command() -> Value {
    json!({"type":"session.close"})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caller_that_is_full_gives_up_the_attempt_that_ended_longest_ago() {
        let attempts = Attempts::default();
        let reserve = |id: usize| attempts.reserve("phone", &id.to_string(), [0; 32]);
        let made: Vec<_> = (0..MOST_PER_CALLER)
            .filter_map(|id| Some(reserve(id).ok()?.0))
            .collect();
        assert_eq!(made.len(), MOST_PER_CALLER);
        assert!(reserve(100).is_err(), "every one of them is under way");
        let now = Instant::now();
        made[7].state().finished_at = Some(now);
        made[3].state().finished_at = Some(now + Duration::from_secs(1));
        assert!(reserve(100).is_ok());
        assert!(attempts.get("phone", "7").is_err());
        assert!(attempts.get("phone", "3").is_ok());
        assert!(attempts.get("phone", "0").is_ok());
    }
}
