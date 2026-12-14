//! A per-player loopback capability for a single video. Dropping the server
//! aborts its listener and all in-flight browser requests.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use super::video_source::{CHUNK, VideoSource};

pub(super) struct Server {
    pub page: String,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Route {
    authority: String,
    origin: String,
    player: String,
    media: String,
    token: String,
}

impl Server {
    pub fn start(runtime: &tokio::runtime::Handle, source: Arc<VideoSource>) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let authority = listener.local_addr()?.to_string();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let route = Arc::new(Route {
            origin: format!("http://{authority}"),
            authority,
            player: format!("/player/{token}"),
            media: format!("/media/{token}"),
            token,
        });
        let page = format!("{}{}", route.origin, route.player);
        let listener = {
            let _guard = runtime.enter();
            TcpListener::from_std(listener)?
        };
        let task = runtime.spawn(async move {
            let mut requests = JoinSet::new();
            loop {
                tokio::select! {
                    _ = requests.join_next(), if !requests.is_empty() => {}
                    result = listener.accept(), if requests.len() < 16 => {
                        let Ok((socket, _)) = result else { break };
                        requests.spawn(serve(socket, route.clone(), source.clone()));
                    }
                }
            }
        });
        Ok(Self { page, task })
    }
}

async fn serve(socket: TcpStream, route: Arc<Route>, source: Arc<VideoSource>) {
    let mut socket = BufReader::new(socket);
    let Ok(Some(request)) =
        tokio::time::timeout(Duration::from_secs(5), Request::read(&mut socket, &route)).await
    else {
        return;
    };
    let socket = socket.get_mut();
    if !source.current() {
        let _ = reply(socket, "410 Gone", "text/plain", 0, "").await;
        return;
    }
    if request.player {
        let page = include_str!("video_player.html")
            .replace("CLARP_MEDIA", &route.media)
            .replace("CLARP_NONCE", &route.token);
        if reply(
            socket,
            "200 OK",
            "text/html; charset=utf-8",
            page.len() as u64,
            "",
        )
        .await
        .is_ok()
            && !request.head
        {
            let _ = write(socket, page.as_bytes()).await;
        }
        return;
    }
    let _ = serve_media(socket, request, &source).await;
}

struct Request {
    head: bool,
    player: bool,
    range: Option<String>,
}

impl Request {
    async fn read(socket: &mut BufReader<TcpStream>, route: &Route) -> Option<Self> {
        let mut limited = socket.take(8192);
        let mut line = String::new();
        limited.read_line(&mut line).await.ok()?;
        let mut words = line.split_whitespace();
        let head = match words.next()? {
            "HEAD" => true,
            "GET" => false,
            _ => return None,
        };
        let path = words.next()?;
        let player = path == route.player;
        if !player && path != route.media {
            return None;
        }
        if !matches!(words.next(), Some("HTTP/1.1" | "HTTP/1.0")) || words.next().is_some() {
            return None;
        }
        let mut host = false;
        let mut range = None;
        loop {
            line.clear();
            limited.read_line(&mut line).await.ok()?;
            if line == "\r\n" {
                break;
            }
            let (key, value) = line.split_once(':')?;
            let value = value.trim();
            if key.eq_ignore_ascii_case("host") {
                if host || value != route.authority {
                    return None;
                }
                host = true;
            } else if (key.eq_ignore_ascii_case("origin") && value != route.origin)
                || (key.eq_ignore_ascii_case("sec-fetch-site")
                    && matches!(value, "cross-site" | "same-site"))
                || (key.eq_ignore_ascii_case("range") && range.replace(value.to_owned()).is_some())
            {
                return None;
            }
        }
        host.then_some(Self {
            head,
            player,
            range,
        })
    }
}

/// HTTP single byte range, inclusive. Open-ended and suffix ranges are
/// required by the media stacks, including Safari's initial bytes=0-1 probe.
fn span(header: &str, total: u64) -> Option<(u64, u64)> {
    let last = total.checked_sub(1)?;
    let (unit, bounds) = header.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (first, end) = bounds.split_once('-')?;
    let number = |n: &str| {
        n.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| n.parse::<u64>().ok())
            .flatten()
    };
    if first.is_empty() {
        let count = number(end)?;
        return (count != 0).then(|| (total.saturating_sub(count), last));
    }
    let start = number(first)?;
    let end = if end.is_empty() {
        last
    } else {
        number(end)?.min(last)
    };
    (start <= end).then_some((start, end))
}

async fn serve_media(
    socket: &mut TcpStream,
    request: Request,
    source: &VideoSource,
) -> io::Result<()> {
    let Ok(meta) = source.metadata().await else {
        return reply(socket, "502 Bad Gateway", "text/plain", 0, "").await;
    };
    let (status, mut offset, len, headers) = if let Some(range) = request.range {
        let Some((start, end)) = span(&range, meta.total) else {
            return reply(
                socket,
                "416 Range Not Satisfiable",
                "text/plain",
                0,
                &format!("Content-Range: bytes */{}\r\n", meta.total),
            )
            .await;
        };
        (
            "206 Partial Content",
            start,
            end - start + 1,
            format!("Content-Range: bytes {start}-{end}/{}\r\n", meta.total),
        )
    } else {
        ("200 OK", 0, meta.total, String::new())
    };
    let mime = meta
        .format
        .map_or("application/octet-stream", |format| format.mime);
    reply(socket, status, mime, len, &headers).await?;
    if !request.head {
        let end = offset + len;
        while offset < end {
            let bytes = source
                .part(meta, offset, (end - offset).min(CHUNK))
                .await
                .map_err(io::Error::other)?;
            write(socket, &bytes).await?;
            offset += bytes.len() as u64;
        }
    }
    Ok(())
}

async fn reply(
    socket: &mut TcpStream,
    status: &str,
    mime: &str,
    len: u64,
    headers: &str,
) -> io::Result<()> {
    write(socket, format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {len}\r\nAccept-Ranges: bytes\r\n\
         Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\n\
         Cross-Origin-Resource-Policy: same-origin\r\nX-Frame-Options: DENY\r\nConnection: close\r\n{headers}\r\n"
    ).as_bytes()).await
}

async fn write(socket: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    tokio::time::timeout(Duration::from_secs(15), socket.write_all(bytes)).await?
}

#[cfg(test)]
mod tests;
