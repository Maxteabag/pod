//! Opening the socket to a live engine.
//!
//! Gemini takes what it listens for in its first message, so its socket is opened whole while
//! the words are compiled ([`dial_upstream`]). Scribe takes them in the address of its socket,
//! so the connection and TLS are made while the words are compiled ([`reach`]), and the
//! WebSocket upgrade, with the words in its address, goes once they are ([`upgrade`]).

use std::sync::OnceLock;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio_tungstenite::MaybeTlsStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Request;

use super::UpstreamSocket;

/// Opens the socket at `url`, with `key` in the header `header`.
pub(super) async fn dial_upstream(
    url: &str,
    header: &'static str,
    key: &str,
    timeout: Duration,
) -> Result<UpstreamSocket, String> {
    let request = request(url, header, key)?;
    let dial = tokio_tungstenite::connect_async_tls_with_config(request, None, true, trust());
    match tokio::time::timeout(timeout, dial).await {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(err)) => Err(safe_ws_error(&err)),
        Err(_) => Err("upstream connection timed out".to_string()),
    }
}

/// The request that opens the socket at `url`, with `key` in the header `header`.
pub(super) fn request(url: &str, header: &'static str, key: &str) -> Result<Request, String> {
    let mut request = url
        .into_client_request()
        .map_err(|_| "invalid upstream endpoint".to_string())?;
    let value = key
        .parse()
        .map_err(|_| "invalid API key header".to_string())?;
    request.headers_mut().insert(header, value);
    Ok(request)
}

/// The connection to the host of `url` (`ws://` or `wss://`), over TLS for `wss://`: what
/// opening its socket waits on before the address's path and query are needed.
pub(super) async fn reach(
    url: &str,
    timeout: Duration,
) -> Result<MaybeTlsStream<TcpStream>, String> {
    let request = url
        .into_client_request()
        .map_err(|_| "invalid upstream endpoint".to_string())?;
    let uri = request.uri();
    let secure = uri.scheme_str() == Some("wss");
    let host = uri
        .host()
        .ok_or_else(|| "invalid upstream endpoint".to_string())?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = uri.port_u16().unwrap_or(if secure { 443 } else { 80 });
    let reached = async {
        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|err| format!("upstream I/O error: {}", err.kind()))?;
        let _ = tcp.set_nodelay(true);
        if !secure {
            return Ok(MaybeTlsStream::Plain(tcp));
        }
        let Some(tokio_tungstenite::Connector::Rustls(config)) = trust() else {
            return Err("no way to speak TLS".to_string());
        };
        let name = rustls::pki_types::ServerName::try_from(host.clone())
            .map_err(|_| "invalid upstream endpoint".to_string())?;
        let tls = tokio_rustls::TlsConnector::from(config)
            .connect(name, tcp)
            .await
            .map_err(|err| format!("upstream I/O error: {}", err.kind()))?;
        Ok(MaybeTlsStream::Rustls(tls))
    };
    match tokio::time::timeout(timeout, reached).await {
        Ok(reached) => reached,
        Err(_) => Err("upstream connection timed out".to_string()),
    }
}

/// Opens the socket of `request` on a connection [`reach`] made to its host.
pub(super) async fn upgrade(
    stream: MaybeTlsStream<TcpStream>,
    request: Request,
    timeout: Duration,
) -> Result<UpstreamSocket, String> {
    let upgrade = tokio_tungstenite::client_async_with_config(request, stream, None);
    match tokio::time::timeout(timeout, upgrade).await {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(err)) => Err(safe_ws_error(&err)),
        Err(_) => Err("upstream connection timed out".to_string()),
    }
}

/// One TLS client for every live stream: the web's roots are read once, and a later stream
/// can resume the TLS session of an earlier one.
fn trust() -> Option<tokio_tungstenite::Connector> {
    static TRUST: OnceLock<Option<tokio_tungstenite::Connector>> = OnceLock::new();
    TRUST
        .get_or_init(crate::connector::trust_of_the_web)
        .clone()
}

fn safe_ws_error(err: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    match err {
        Error::Http(resp) => format!("upstream returned HTTP {}", resp.status().as_u16()),
        Error::Io(io_err) => format!("upstream I/O error: {}", io_err.kind()),
        _ => "could not open upstream WebSocket".to_string(),
    }
}
