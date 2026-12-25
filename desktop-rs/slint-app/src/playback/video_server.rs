//! A per-player loopback capability for the media in one player. Dropping the server
//! aborts its listener and all in-flight browser requests.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use super::video_source::{CHUNK, VideoSource};

mod audiobook;
pub(crate) use audiobook::{Audiobook, Chapter, Heard, Resume};

pub(crate) struct Server {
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
    poster: String,
    token: String,
    canvas: Option<CanvasPage>,
}

pub(crate) struct CanvasPage {
    pub kind: clarp_presenter::artifact_panel::MediaKind,
    pub caption: String,
    pub error: String,
    pub poster: Option<Arc<VideoSource>>,
    pub audiobook: Option<Audiobook>,
    /// Where audio without chapters starts, on a Host that keeps the user's place in it.
    pub start: Option<f64>,
}

impl CanvasPage {
    async fn html(&self, route: &Route, source: &VideoSource) -> String {
        use clarp_presenter::artifact_panel::MediaKind;

        if self.kind == MediaKind::Audio && let Some(book) = &self.audiobook {
            return book.html(route, self);
        }
        let path = &route.media;
        let element = match self.kind {
            MediaKind::Video => {
                let poster = self.poster.as_ref().map_or_else(String::new, |_| {
                    format!(r#" poster="{}""#, route.poster)
                });
                format!(r#"<video controls playsinline preload="metadata"{poster} src="{path}"></video>"#)
            }
            MediaKind::Audio => {
                let start = self.start.map_or_else(String::new, |at| format!(r#" data-start="{at}""#));
                format!(r#"<audio controls preload="metadata"{start} src="{path}"></audio>"#)
            }
            MediaKind::Image => format!(r#"<img alt="" src="{path}">"#),
            MediaKind::Html => match read_text(source).await {
                Ok(text) => return text,
                Err(()) => format!(r#"<main class="document" role="alert">{}</main>"#, escape(&self.error)),
            },
            MediaKind::Markdown | MediaKind::Text => {
                match read_text(source).await {
                    Ok(text) => {
                        let body = match self.kind {
                            MediaKind::Markdown => clarp_core::markdown_style::styled_markdown_html(
                                &text, &clarp_core::markdown_style::StyleOptions::default()
                            ),
                            _ => {
                                let pretty = serde_json::from_str::<serde_json::Value>(&text)
                                    .ok().and_then(|value| serde_json::to_string_pretty(&value).ok())
                                    .unwrap_or(text);
                                format!("<pre>{}</pre>", escape(&pretty))
                            }
                        };
                        format!(r#"<main class="document">{body}</main>"#)
                    }
                    Err(()) => format!(r#"<main class="document" role="alert">{}</main>"#, escape(&self.error)),
                }
            }
        };
        let caption = escape(&self.caption);
        let error = escape(&self.error);
        let template = include_str!("canvas_media.html")
            .replace("CLARP_NONCE", &route.token)
            .replace("CLARP_ELEMENT", &element);
        // User text is interpolated only after all template substitutions.
        format!("{template}<p id=caption>{caption}</p><p id=error hidden role=alert>{error}</p>")
    }
}

async fn read_text(source: &VideoSource) -> Result<String, ()> {
    let metadata = source.metadata().await.map_err(|_| ())?;
    if metadata.total > clarp_core::media::MAX_INLINE_MEDIA_BYTES as u64 {
        return Err(());
    }
    let mut bytes = Vec::with_capacity(metadata.total as usize);
    while (bytes.len() as u64) < metadata.total {
        let start = bytes.len() as u64;
        bytes.extend(source.part(metadata, start, (metadata.total - start).min(CHUNK)).await.map_err(|_| ())?);
    }
    let text = String::from_utf8(bytes).map_err(|_| ())?;
    if text.contains('\0') {
        return Err(());
    }
    Ok(text)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

impl Server {
    pub fn start(runtime: &tokio::runtime::Handle, source: Arc<VideoSource>) -> io::Result<Self> {
        Self::start_route(runtime, source, None)
    }

    #[cfg(feature = "embedded-webview")]
    pub(crate) fn start_canvas(
        runtime: &tokio::runtime::Handle,
        source: Arc<VideoSource>,
        canvas: CanvasPage,
    ) -> io::Result<Self> {
        Self::start_route(runtime, source, Some(canvas))
    }

    fn start_route(runtime: &tokio::runtime::Handle, source: Arc<VideoSource>, canvas: Option<CanvasPage>) -> io::Result<Self> {
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let authority = listener.local_addr()?.to_string();
        let token = uuid::Uuid::new_v4().simple().to_string();
        let route = Arc::new(Route {
            origin: format!("http://{authority}"),
            authority,
            player: format!("/player/{token}"),
            media: format!("/media/{token}"),
            poster: format!("/poster/{token}"),
            token,
            canvas,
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
    if request.target == Target::Player {
        let page = if let Some(page) = &route.canvas {
            page.html(&route, &source).await
        } else {
            include_str!("video_player.html")
                .replace("CLARP_MEDIA", &route.media)
                .replace("CLARP_NONCE", &route.token)
        };
        // Raw HTML files are static documents. Interactive HTML forms are
        // served separately by the Host-bound form journal.
        let headers = if route.canvas.as_ref().is_some_and(|page|
            page.kind == clarp_presenter::artifact_panel::MediaKind::Html)
        {
            "Content-Security-Policy: sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'\r\n"
        } else {
            ""
        };
        if reply(
            socket,
            "200 OK",
            "text/html; charset=utf-8",
            page.len() as u64,
            headers,
        )
        .await
        .is_ok()
            && !request.head
        {
            let _ = write(socket, page.as_bytes()).await;
        }
        return;
    }
    use clarp_presenter::artifact_panel::MediaKind;
    let canvas = route.canvas.as_ref();
    let (source, kind) = match request.target {
        Target::Player => return,
        Target::Poster => {
            let Some(poster) = canvas.and_then(|page| page.poster.as_deref()) else { return };
            (poster, Some(MediaKind::Image))
        }
        Target::Chapter(index) => {
            let Some(source) = canvas.and_then(|page| page.audiobook.as_ref())
                .and_then(|book| book.chapters.get(index))
                .and_then(|chapter| chapter.source.as_deref())
            else { return };
            (source, Some(MediaKind::Audio))
        }
        Target::Media => (source.as_ref(), canvas.map(|page| page.kind)),
    };
    let _ = serve_media(socket, request, source, kind).await;
}

#[derive(PartialEq, Eq)]
enum Target {
    Player,
    Media,
    Poster,
    Chapter(usize),
}

impl Route {
    fn target(&self, path: &str) -> Option<Target> {
        if path == self.player {
            return Some(Target::Player);
        }
        if path == self.media {
            return Some(Target::Media);
        }
        let canvas = self.canvas.as_ref()?;
        if path == self.poster && canvas.poster.is_some() {
            return Some(Target::Poster);
        }
        let (prefix, index) = path.rsplit_once('/')?;
        if prefix != self.media {
            return None;
        }
        let number: usize = index.parse().ok()?;
        if number.to_string() != index {
            return None;
        }
        canvas.audiobook.as_ref()?.chapters.get(number)?.source.as_ref()?;
        Some(Target::Chapter(number))
    }
}

struct Request {
    head: bool,
    target: Target,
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
        let target = route.target(words.next()?)?;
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
            target,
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
    kind: Option<clarp_presenter::artifact_panel::MediaKind>,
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
    let headers = if let Some(kind) = kind {
        use clarp_presenter::artifact_panel::MediaKind;
        let prefix = match kind {
            MediaKind::Video => "video/",
            MediaKind::Audio => "audio/",
            MediaKind::Image => "image/",
            MediaKind::Html | MediaKind::Markdown | MediaKind::Text => {
                return reply(socket, "404 Not Found", "text/plain", 0, "").await;
            }
        };
        if !mime.starts_with(prefix) {
            return reply(socket, "415 Unsupported Media Type", "text/plain", 0, "").await;
        }
        format!("{headers}Content-Security-Policy: default-src 'none'; sandbox\r\n")
    } else {
        headers
    };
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
