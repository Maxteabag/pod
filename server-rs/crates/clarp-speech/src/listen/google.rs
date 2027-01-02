//! One Google audio request can be repeated once. Keep the reason typed
//! through the retry decision, even when the provider includes other errors
//! in the text it sends back. Each Chirp piece has its own retry state.
use super::{Observation, batch_request, shared_http_agent};
use serde_json::Value;
use std::time::Duration;

/// What the phones wait for the words of one recording, all engines together.
const PHONES_WAIT: Duration = Duration::from_secs(600);

pub(crate) struct Failure {
    pub message: String,
    status: Option<u16>,
}

impl Failure {
    fn other(message: String) -> Self {
        Self {
            message,
            status: None,
        }
    }
}

/// `wait` is how long one answer is waited for.
pub(crate) fn upload(
    observed: &Observation,
    wait: Duration,
    mut send: impl FnMut(&Observation) -> Result<Value, Failure>,
    refresh: Option<&dyn Fn()>,
) -> Result<Value, String> {
    let mut retry = false;
    let mut repeated = false;
    loop {
        let piece = Observation::default();
        let result = send(&piece);
        if piece.sent() {
            observed.sends.fetch_add(1, super::Ordering::Relaxed);
        }
        piece.record_retry(&mut retry);
        let failure = match result {
            Ok(answer) => return Ok(answer),
            Err(failure) => failure,
        };
        // Where no connection came about nothing is stuck. Two waits here and one for the
        // engine after this one must fit into the phone's: else that engine is asked at once.
        let stuck = piece.timed_out() && wait * 3 <= PHONES_WAIT;
        let renew = failure.status == Some(401) && refresh.is_some();
        if renew && let Some(clear) = refresh {
            clear();
        }
        if repeated || !(renew || stuck || matches!(failure.status, Some(429 | 500..=599))) {
            if retry {
                observed.note_timeout();
            }
            return Err(failure.message);
        }
        repeated = true;
    }
}

pub(crate) fn post(
    url: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    timeout: Duration,
    what: &str,
    audio: Option<&Observation>,
) -> Result<Value, Failure> {
    let request = shared_http_agent().post(url);
    let mut request = if audio.is_some() {
        batch_request(request, timeout)
    } else {
        // OAuth exchanges have no audio and retain their own deadline.
        request.config().timeout_global(Some(timeout)).build()
    };
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let failed = |e: ureq::Error| Failure::other(format!("{what} request failed: {e}"));
    let send = || request.send(body);
    let mut response = match audio {
        Some(observed) => observed.send_http(send),
        None => send(),
    }
    .map_err(failed)?;
    let status = response.status().as_u16();
    let said = response.body_mut().read_to_string().map_err(|e| {
        if matches!(e, ureq::Error::Timeout(_))
            && let Some(piece) = audio
        {
            piece.note_timeout();
        }
        failed(e)
    })?;
    if !(200..300).contains(&status) {
        let detail: String = said.chars().take(300).collect();
        let detail = if detail.is_empty() {
            "no reason given"
        } else {
            &detail
        };
        return Err(Failure {
            status: Some(status),
            ..Failure::other(format!("{what} HTTP {status}: {detail}"))
        });
    }
    serde_json::from_str(&said).map_err(|e| Failure::other(format!("{what} request failed: {e}")))
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::other(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often a request is made that always fails in this way.
    fn asked(wait: u64, why: impl Fn() -> ureq::Error) -> usize {
        let observed = Observation::default();
        let mut asked = 0;
        let said = upload(
            &observed,
            Duration::from_secs(wait),
            |piece| {
                asked += 1;
                piece
                    .send_http(|| Err::<Value, _>(why()))
                    .map_err(|e| Failure::other(e.to_string()))
            },
            None,
        );
        assert!(said.is_err());
        asked
    }

    #[test]
    fn a_silent_request_is_repeated_only_if_it_left_and_the_phone_still_waits() {
        let silent = || ureq::Error::Timeout(ureq::Timeout::RecvResponse);
        assert_eq!(asked(200, silent), 2);
        // Twice this would leave too little of the phone's ten minutes for the next engine.
        assert_eq!(asked(201, silent), 1);
        let unreached = || ureq::Error::Timeout(ureq::Timeout::Connect);
        assert_eq!(asked(20, unreached), 1);
    }
}
