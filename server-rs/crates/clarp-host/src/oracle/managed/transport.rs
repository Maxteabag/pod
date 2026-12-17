//! Exactly one upgrade to the pinned authority. The single-stream handshake
//! never follows a redirect and cannot retry after a possible quota hold.
use super::{Account, App, Lease};
use crate::calls::Voice;
use crate::oracle::upstream::Failure;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderValue, header::AUTHORIZATION};
use serde_json::Value;
use std::time::Duration;
use tokio::net::{TcpStream, lookup_host};
use tokio::time::timeout;
use tokio_tungstenite::client_async_tls_with_config;
use tokio_tungstenite::tungstenite::{
    Error, Message, client::IntoClientRequest, protocol::WebSocketConfig,
};
use url::Url;

const LIMIT: usize = 1024 * 1024;

/// A missing or ambiguous label must not redial or change the selected
/// provider. The gateway supplies only a model ID, never a resource path.
fn model_name(headers: &http::HeaderMap) -> Option<&str> {
    let mut values = headers.get_all("x-pod-live-model").into_iter();
    let value = values.next()?.to_str().ok()?;
    let id = value.strip_prefix("gemini-")?;
    (values.next().is_none()
        && id.split(['.', '-']).all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        }))
    .then_some(value)
}

impl Lease {
    pub(in crate::oracle) async fn connect(&self, app: &App) -> Result<(Voice, String), Failure> {
        timeout(Duration::from_secs(10), self.upgrade(app))
            .await
            .map_err(|_| Failure::new("Managed WebSocket handshake timed out"))?
    }

    pub(in crate::oracle) async fn setup(
        &self,
        app: &App,
        socket: &mut Voice,
        prepare: impl Future<Output = Option<Value>>,
    ) -> Result<Value, Failure> {
        let setup = async {
            if !self.current(app) {
                return Err(Failure::new("The managed voice authorization expired"));
            }
            // The author lookups share the handshake deadline and revocation wait.
            let frame = prepare
                .await
                .ok_or_else(|| Failure::new("Could not prepare managed voice setup"))?;
            socket
                .send(Message::text(frame.to_string()))
                .await
                .map_err(|_| Failure::new("Could not send managed voice setup"))?;
            loop {
                let frame = socket
                    .next()
                    .await
                    .ok_or_else(|| Failure::new("Managed voice disconnected during setup"))?
                    .map_err(|_| Failure::new("Managed WebSocket failed during setup"))?;
                if frame.is_close() {
                    return Err(Failure::close(&frame).unwrap_or_else(|| {
                        Failure::new("Managed voice closed before acknowledging setup")
                    }));
                }
                let ack: Value = match frame {
                    Message::Text(text) => serde_json::from_str(&text),
                    Message::Binary(bytes) => serde_json::from_slice(&bytes),
                    Message::Ping(_) | Message::Pong(_) => continue,
                    _ => return Err(Failure::new("Unexpected managed voice setup frame")),
                }
                .map_err(|_| Failure::new("Invalid managed voice setup frame"))?;
                if let Some(failure) = Failure::protocol(&ack) {
                    return Err(failure);
                }
                if ack["setupComplete"].is_object()
                    && ack.as_object().is_some_and(|ack| {
                        ack.keys()
                            .all(|key| matches!(key.as_str(), "setupComplete" | "podOracleReady"))
                    })
                    && ack["podOracleReady"] == 1
                    && self.current(app)
                {
                    return Ok(ack);
                }
                return Err(Failure::new("Invalid managed voice setup acknowledgement"));
            }
        };
        let revoked = async {
            while self.current(app) {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        };
        tokio::select! {
            _ = revoked => Err(Failure::new("The managed voice authorization expired")),
            answer = timeout(Duration::from_secs(10), setup) => {
                answer.map_err(|_| Failure::new("Managed voice setup timed out"))?
            },
        }
    }

    async fn upgrade(&self, app: &App) -> Result<(Voice, String), Failure> {
        let invalid = || Failure::new("Invalid managed voice endpoint");
        let mut url = Url::parse(&self.origin).map_err(|_| invalid())?;
        let test = url.scheme() == "http";
        url.set_scheme(if test { "ws" } else { "wss" })
            .map_err(|()| invalid())?;
        url.set_path("/v1/live/gemini/ws");
        let host = url.host_str().ok_or_else(invalid)?.trim_matches(['[', ']']);
        let addresses: Vec<_> =
            lookup_host((host, url.port_or_known_default().ok_or_else(invalid)?))
                .await
                .map_err(|_| Failure::new("Could not resolve the managed voice endpoint"))?
                .collect();
        if addresses.iter().any(|addr| {
            let ip = addr.ip().to_canonical();
            ip.is_unspecified() || ip.is_multicast() || ip.is_loopback() != test
        }) {
            return Err(invalid());
        }
        let stream = TcpStream::connect(addresses.as_slice())
            .await
            .map_err(|_| Failure::new("Could not connect to managed voice"))?;
        stream
            .set_nodelay(true)
            .map_err(|_| Failure::new("Could not configure the managed voice socket"))?;
        if !self.current(app) {
            return Err(Failure::new("The managed voice authorization expired"));
        }
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(Failure::upgrade)?;
        let mut header = match &self.account {
            Account::Org => {
                HeaderValue::from_str(&format!("Bearer {}", app.config.gateway.api_key())).ok()
            }
            Account::Computer(link) => link.authorization(&app.mouth.central),
        }
        .ok_or_else(|| Failure::new("Managed voice authorization unavailable"))?;
        header.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, header);
        let config = WebSocketConfig::default()
            .max_frame_size(Some(LIMIT))
            .max_message_size(Some(LIMIT));
        let trust = crate::connector::trust_of_the_web()
            .ok_or_else(|| Failure::new("Managed voice TLS trust unavailable"))?;
        match client_async_tls_with_config(request, stream, Some(config), Some(trust)).await {
            Ok((socket, response)) => {
                let model = model_name(response.headers()).unwrap_or(super::MODEL);
                Ok((socket, model.to_owned()))
            }
            Err(Error::Http(response)) if response.status() == 401 => {
                if let Account::Computer(link) = &self.account
                    && link.rejected(app.mouth.central.clone()).await
                {
                    app.hub
                        .publish(crate::profile::changed_for_all(), app.clock.now_ms());
                }
                Err(Failure::http("WebSocket handshake", 401))
            }
            Err(error) => Err(Failure::upgrade(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_only_a_single_configured_gemini_model() {
        let mut headers = http::HeaderMap::new();
        let name = "x-pod-live-model";
        assert_eq!(model_name(&headers), None);
        for model in ["gemini-4-live", "gemini-live-2.5-flash-native-audio"] {
            headers.insert(name, HeaderValue::from_static(model));
            assert_eq!(model_name(&headers), Some(model));
        }
        headers.append(name, HeaderValue::from_static("gemini-4-live"));
        assert_eq!(model_name(&headers), None);
        for invalid in [
            "gemini-",
            "gemini-4..live",
            "other-voice",
            "projects/example/models/gemini-4-live",
            "gemini-live, gemini-4-live",
        ] {
            headers.insert(name, HeaderValue::from_static(invalid));
            assert_eq!(model_name(&headers), None);
        }
    }
}
