//! Something at an organization's server that is given on while it comes, and kept nowhere here.

use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use axum::response::Response;
use futures_util::stream;
use tokio::sync::mpsc;

use super::{OrgRefusal, Server};

/// What somebody who plays a file asks for of it: a part, or only what they have not yet.
const ASKED: [HeaderName; 3] = [header::RANGE, header::IF_RANGE, header::IF_NONE_MATCH];
/// What they are told of it as its server says it. What kind of a file it is this computer says.
const TOLD: [HeaderName; 4] = [
    header::ACCEPT_RANGES,
    header::CONTENT_LENGTH,
    header::CONTENT_RANGE,
    header::ETAG,
];
const PIECE: usize = 64 * 1024;
/// So many pieces wait for somebody who is slower than the server.
const AHEAD: usize = 4;
/// A line that broke without a word is let go of after this.
const WITHIN: Duration = Duration::from_secs(2 * 60 * 60);

impl Server {
    /// The file at `path`, for somebody who asks for it like this. Blocks until it begins to come.
    pub(crate) fn gives_on(
        &self,
        method: &Method,
        path: &str,
        asked: &HeaderMap,
    ) -> Result<Response, OrgRefusal> {
        let patient: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(WITHIN))
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .build()
            .into();
        let request = match *method == Method::HEAD {
            true => patient.head(self.at(path)),
            false => patient.get(self.at(path)),
        };
        let mut request = self.signed_for(request, "*/*");
        for name in ASKED {
            if let Some(value) = asked.get(&name) {
                request = request.header(name, value);
            }
        }
        let answered = request
            .call()
            .map_err(|_| self.unless_away(OrgRefusal::no_answer(&self.base)))?;
        let status = answered.status();
        if !matches!(
            status,
            StatusCode::OK
                | StatusCode::PARTIAL_CONTENT
                | StatusCode::NOT_MODIFIED
                | StatusCode::RANGE_NOT_SATISFIABLE
        ) {
            return Err(self
                .read(Ok(answered))
                .err()
                .unwrap_or_else(|| self.not_read()));
        }
        let told = TOLD.map(|name| (answered.headers().get(&name).cloned(), name));
        let has_body = *method != Method::HEAD
            && matches!(status, StatusCode::OK | StatusCode::PARTIAL_CONTENT);
        let body = match has_body {
            true => as_it_comes(answered.into_body().into_reader()),
            false => Body::empty(),
        };
        let mut response = Response::new(body);
        *response.status_mut() = status;
        for (value, name) in told {
            if let Some(value) = value {
                response.headers_mut().insert(name, value);
            }
        }
        Ok(response)
    }
}

/// Reads it on beside the Host's runtime, no faster than somebody takes it, and no longer than they
/// are there.
fn as_it_comes(mut from: impl std::io::Read + Send + 'static) -> Body {
    let (pieces, mut comes) = mpsc::channel::<std::io::Result<Bytes>>(AHEAD);
    tokio::task::spawn_blocking(move || {
        loop {
            let mut piece = vec![0; PIECE];
            let read = match from.read(&mut piece) {
                Ok(0) => return,
                Ok(read) => read,
                Err(why) => {
                    // Whoever takes it sees that it broke off, and not that it is whole.
                    let _ = pieces.blocking_send(Err(why));
                    return;
                }
            };
            piece.truncate(read);
            if pieces.blocking_send(Ok(piece.into())).is_err() {
                return;
            }
        }
    });
    Body::from_stream(stream::poll_fn(move |context| comes.poll_recv(context)))
}
