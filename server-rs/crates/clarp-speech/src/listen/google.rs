//! One Google audio request can be repeated once. Keep the reason typed
//! through the retry decision, even when the provider includes other errors
//! in the text it sends back. Each Chirp piece has its own retry state.
use super::{Observation, batch_request, shared_http_agent};
use serde_json::Value;
use std::time::Duration;

pub(crate) struct Failure {
    pub message: String,
    status: Option<u16>,
    timeout: bool,
}

impl Failure {
    fn other(message: String) -> Self {
        Self {
            message,
            status: None,
            timeout: false,
        }
    }
}

pub(crate) fn upload(
    observed: &Observation,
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
        let renew = failure.status == Some(401) && refresh.is_some();
        if renew && let Some(clear) = refresh {
            clear();
        }
        if repeated
            || !(renew || failure.timeout || matches!(failure.status, Some(429 | 500..=599)))
        {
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
    let failed = |e: ureq::Error| Failure {
        timeout: matches!(e, ureq::Error::Timeout(_))
            || matches!(&e, ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::TimedOut),
        ..Failure::other(format!("{what} request failed: {e}"))
    };
    let send = || request.send(body);
    let mut response = match audio {
        Some(observed) => observed.send_http(send),
        None => send(),
    }
    .map_err(failed)?;
    let status = response.status().as_u16();
    let said = response.body_mut().read_to_string().map_err(|e| {
        let failure = failed(e);
        if failure.timeout
            && let Some(piece) = audio
        {
            piece.note_timeout();
        }
        failure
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
