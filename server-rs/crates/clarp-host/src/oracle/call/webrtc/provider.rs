//! OpenAI's SDP exchange and authenticated sideband attachment.
use super::*;
use futures_util::SinkExt;
use url::Url;

use crate::calls::{Voice, dial_at};

pub(super) const CONNECTIONS: &str = "/v1/live/connections";
const SESSIONS: &str = "/v1/live/sessions";
const SDP_MOST: usize = 240 * 1024;
const NEGOTIATION: Duration = Duration::from_secs(15);
pub(in crate::oracle) const FINALIZE: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub(in crate::oracle) struct Provider {
    create: Url,
    key: String,
}

impl Provider {
    pub(super) fn new(app: &App, key: String) -> Result<Self, ()> {
        let web = &app.config.openai_base_url;
        let socket = &app.config.live_endpoint;
        let mut create = if !web.is_empty() {
            Url::parse(web).map_err(|_| ())?
        } else if !socket.is_empty() {
            let mut base = Url::parse(socket).map_err(|_| ())?;
            base.set_scheme("http")?;
            base
        } else {
            Url::parse("https://api.openai.com").map_err(|_| ())?
        };
        create.set_path(SESSIONS);
        create.set_query(None);
        Ok(Self { create, key })
    }

    pub(super) async fn negotiate(
        &self,
        transport: Value,
        session: Value,
    ) -> Result<(String, String, Voice), Refusal> {
        let (_, response) = self
            .post(&[], json!({"session": session, "transport": transport}))
            .await?;
        self.connect_response(response).await
    }

    pub(super) async fn fork(
        &self,
        source: &str,
        transport: Value,
    ) -> Result<(String, String, Voice), Refusal> {
        let (_, response) = self
            .post(&[source, "fork"], json!({"transport": transport}))
            .await?;
        self.connect_response(response).await
    }

    pub(super) async fn ticket(
        &self,
        refresh: Option<&str>,
        transport: Value,
        session: &Value,
    ) -> Result<(StatusCode, Value), Refusal> {
        let mut provider = self.clone();
        provider.create.set_path(CONNECTIONS);
        let segments: Vec<_> = refresh.into_iter().collect();
        provider
            .post(
                &segments,
                json!({"transport": transport, "session": session}),
            )
            .await
    }

    async fn post(&self, segments: &[&str], body: Value) -> Result<(StatusCode, Value), Refusal> {
        let provider = self.clone();
        let mut address = self.create.clone();
        address
            .path_segments_mut()
            .map_err(|_| UNAVAILABLE)?
            .extend(segments.iter().copied());
        let fork = segments.last() == Some(&"fork");
        let refresh = self.create.path() == CONNECTIONS && !segments.is_empty();
        tokio::task::spawn_blocking(move || provider.exchange(address, body, fork, refresh))
            .await
            .map_err(|_| UNAVAILABLE)?
    }

    async fn connect_response(&self, response: Value) -> Result<(String, String, Voice), Refusal> {
        let id = response["session"]["id"]
            .as_str()
            .filter(|id| {
                (1..=512).contains(&id.len())
                    && id.bytes().all(|byte| byte.is_ascii_graphic())
                    && !matches!(*id, "." | "..")
                    && !id.contains(&self.key)
            })
            .ok_or(UNAVAILABLE)?;
        let answer = self.answer(&response);
        let Some(answer) = answer else {
            self.cleanup(id).await;
            return Err(UNAVAILABLE);
        };
        let Ok(socket) = self.attach_ready(id).await else {
            self.cleanup(id).await;
            return Err((StatusCode::BAD_GATEWAY, "Oracle Live sideband unavailable"));
        };
        Ok((id.to_owned(), answer.to_owned(), socket))
    }

    pub(super) fn same_account(&self, previous: &Self) -> bool {
        self.create == previous.create && self.key == previous.key
    }

    pub(super) fn accepts_id(&self, id: &str) -> bool {
        opaque_id(id) && !id.contains(&self.key)
    }

    pub(super) fn answer<'a>(&self, response: &'a Value) -> Option<&'a str> {
        response["transport"]["sdp"].as_str().filter(|answer| {
            response["transport"]["type"] == "webrtc"
                && valid_sdp(answer)
                && !answer.contains(&self.key)
        })
    }

    fn exchange(
        &self,
        address: Url,
        body: Value,
        fork: bool,
        refresh: bool,
    ) -> Result<(StatusCode, Value), Refusal> {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(NEGOTIATION))
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .build();
        let agent: ureq::Agent = config.into();
        let bearer = format!("Bearer {}", self.key);
        let mut response = agent
            .post(address.as_str())
            .header("Authorization", &bearer)
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .map_err(|_| UNAVAILABLE)?;
        let status = response.status();
        match status {
            StatusCode::CREATED => {}
            StatusCode::OK if refresh => {}
            StatusCode::NOT_FOUND | StatusCode::GONE if fork || refresh => {
                return Err((StatusCode::GONE, "OpenAI Live source or connection expired"));
            }
            StatusCode::BAD_REQUEST | StatusCode::CONFLICT if fork || refresh => {
                return Err((status, "OpenAI Live source or connection cannot be used"));
            }
            StatusCode::TOO_MANY_REQUESTS => {
                let rejected = response
                    .body_mut()
                    .with_config()
                    .limit(16_384)
                    .read_json::<Value>()
                    .ok();
                let message = if rejected
                    .is_some_and(|body| body["error"]["code"] == "credit_balance_exhausted")
                {
                    "OpenAI Live credits exhausted (credit_balance_exhausted)"
                } else {
                    "OpenAI Live request rate limited"
                };
                return Err((StatusCode::TOO_MANY_REQUESTS, message));
            }
            StatusCode::BAD_REQUEST => {
                return Err((
                    StatusCode::BAD_GATEWAY,
                    "OpenAI Live rejected session creation (HTTP 400)",
                ));
            }
            _ => return Err(UNAVAILABLE),
        }
        response
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_json()
            .map(|body| (status, body))
            .map_err(|_| UNAVAILABLE)
    }

    pub(super) async fn attach_ready(&self, id: &str) -> Result<Voice, ()> {
        tokio::time::timeout(NEGOTIATION, async {
            for delay in [Some(100), Some(250), None] {
                match self.attach(id).await {
                    Ok(socket) => return Ok(socket),
                    Err(tokio_tungstenite::tungstenite::Error::Http(response))
                        if response.status() == StatusCode::SERVICE_UNAVAILABLE =>
                    {
                        let delay = delay.ok_or(())?;
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                    }
                    Err(_) => return Err(()),
                }
            }
            Err(())
        })
        .await
        .map_err(|_| ())?
    }

    async fn attach(&self, id: &str) -> Result<Voice, tokio_tungstenite::tungstenite::Error> {
        let mut attach = self.create.clone();
        let scheme = if attach.scheme() == "https" {
            "wss"
        } else {
            "ws"
        };
        let invalid = |_| std::io::Error::from(std::io::ErrorKind::InvalidInput);
        attach.set_scheme(scheme).map_err(invalid)?;
        attach
            .path_segments_mut()
            .map_err(invalid)?
            .push(id)
            .push("attach");
        dial_at(attach.as_str(), &self.key).await
    }

    /// Try the documented sideband close if the original attachment could
    /// not finalize. Never retry the paid create.
    pub(in crate::oracle) async fn cleanup(&self, id: &str) -> Option<Value> {
        tokio::time::timeout(FINALIZE, async {
            let mut socket = self.attach(id).await.ok()?;
            socket
                .send(Message::text(r#"{"type":"session.close"}"#))
                .await
                .ok()?;
            let closed = final_event(&mut socket).await.ok().flatten();
            let _ = socket.close(None).await;
            closed
        })
        .await
        .ok()
        .flatten()
    }
}

pub(in crate::oracle) async fn final_event(socket: &mut Voice) -> Result<Option<Value>, ()> {
    while let Some(Ok(frame)) = socket.next().await {
        if frame.is_close() {
            break;
        }
        if let Some(event) = super::super::super::upstream::provider_event(&frame) {
            match event["type"].as_str() {
                Some("session.closed") => return Ok(Some(event)),
                Some("error") => return Err(()),
                _ => {}
            }
        }
    }
    Ok(None)
}

pub(super) fn valid_sdp(sdp: &str) -> bool {
    sdp.len() <= SDP_MOST
        && sdp.starts_with("v=0")
        && sdp.lines().any(|line| line.starts_with("m=audio "))
}

pub(super) fn opaque_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

/// Locate an enabled H.264 video section in the appropriate media direction.
/// SDP goes through verbatim, regardless of this additional response hint.
pub(super) fn h264(sdp: &str, direction: &str) -> bool {
    let mut lines = sdp.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(video) = line.strip_prefix("m=video ") else {
            continue;
        };
        let mut media = video.split_ascii_whitespace();
        let active = media
            .next()
            .and_then(|port| port.split('/').next())
            .and_then(|port| port.parse::<u16>().ok())
            .is_some_and(|port| port != 0);
        let payloads: Vec<_> = media.skip(1).collect();
        let mut codec = false;
        let mut allowed = true;
        while let Some(attribute) = lines.next_if(|next| !next.starts_with("m=")) {
            if matches!(
                attribute,
                "a=sendonly" | "a=recvonly" | "a=inactive" | "a=sendrecv"
            ) {
                allowed = attribute == direction || attribute == "a=sendrecv";
            }
            if let Some((payload, encoding)) = attribute
                .strip_prefix("a=rtpmap:")
                .and_then(|map| map.split_once(' '))
            {
                codec |= payloads.contains(&payload) && encoding.eq_ignore_ascii_case("H264/90000");
            }
        }
        if active && codec && allowed {
            return true;
        }
    }
    false
}
