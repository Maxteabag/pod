use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use clarp_kernel::gallery::Refusal;
use clarp_kernel::media::{self, Part};
use clarp_ports::blobs::Blobs;
use futures_util::stream;
use tokio::sync::mpsc;

use super::cache::{CachedAssetMeta, CachedRange, MEDIA_DELETE_EPOCH, media_cache};
use super::{
    CHUNK, HEAD_SLAB_BYTES, IMMUTABLE_CACHE, STREAM_CHANNEL_CAP, TAIL_SLAB_BYTES, header_text,
};
use crate::edge::{ApiError, App};
use crate::hub::Hub;
use crate::media_manage;

fn not_found() -> Response {
    ApiError::plain(StatusCode::NOT_FOUND, "not found").into_response()
}

pub(super) async fn no_id() -> Response {
    ApiError::plain(StatusCode::BAD_REQUEST, "bad asset id").into_response()
}

/// What a browser may do with a file an agent made: show it as what the Host says it is,
/// and run nothing in it.
fn guarded(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox; default-src 'none'"),
    );
    response
}

/// Whether an `If-None-Match` header matches this asset's ETag (strong or weak, or `*`).
pub(crate) fn if_none_match(headers: &HeaderMap, sha256: &str) -> bool {
    if sha256.is_empty() {
        return false;
    }
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|text| text.split(','))
        .map(str::trim)
        .any(|candidate| {
            let candidate = candidate.strip_prefix("W/").unwrap_or(candidate);
            candidate == "*" || candidate.trim_matches('"') == sha256
        })
}

pub(super) fn is_head_cacheable(first: u64, length: u64, total: u64) -> bool {
    let head_limit = total.min(HEAD_SLAB_BYTES as u64);
    length > 0
        && first
            .checked_add(length)
            .is_some_and(|end| end <= head_limit)
}

pub(super) fn is_tail_cacheable(first: u64, length: u64, total: u64) -> bool {
    if length == 0 || total <= HEAD_SLAB_BYTES as u64 {
        return false;
    }
    let tail_start = total.saturating_sub(TAIL_SLAB_BYTES as u64);
    first >= tail_start && first.checked_add(length).is_some_and(|end| end <= total)
}

fn is_streamed_av(mime_type: &str) -> bool {
    mime_type.starts_with("video/") || mime_type.starts_with("audio/")
}

async fn resolve_asset_meta(app: &App, id: &str) -> Result<CachedAssetMeta, Box<Response>> {
    let import_epoch = {
        let mut cache = media_cache().lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = cache.get_meta(&app.hub, id) {
            return Ok(cached);
        }
        cache.import_epoch
    };
    let delete_epoch = MEDIA_DELETE_EPOCH.load(Ordering::Acquire);
    let key = id.to_owned();
    let target = match app
        .gallery
        .ask(move |store| store.stream_target(&key))
        .await
    {
        Ok(found) => found,
        Err(crate::gallery::Failure::Refused(Refusal::Unknown)) => {
            return Err(Box::new(not_found()));
        }
        Err(why) => return Err(Box::new(media_manage::error(id, why).into_response())),
    };
    let disk_path = clarp_store_files::blob_path(&app.config.data_dir.join("media"), &target.blob);
    let named_only = target.image.asset.named_only;
    let meta = CachedAssetMeta::from_target(&app.hub, target, delete_epoch, disk_path);
    if MEDIA_DELETE_EPOCH.load(Ordering::Acquire) == delete_epoch
        && !meta.tombstones.is_removed(id, meta.generation)
    {
        media_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .cache_resolved(&app.hub, id, &meta, named_only, import_epoch);
    }
    Ok(meta)
}

async fn fetch_and_cache_slab(
    hub: &Arc<Hub>,
    meta: &CachedAssetMeta,
    first: u64,
    length: u64,
) -> Option<Bytes> {
    let total = meta.total;
    // Published blobs have full slabs. After eviction or restart, grow the cached
    // windows on demand so a two-byte probe need not read 1.5 MiB before responding.
    let head_bytes = if is_head_cacheable(first, length, total) {
        (first + length).max(CHUNK as u64).min(total) as usize
    } else {
        0
    };
    let tail_probe_bytes = CHUNK / 2;
    let tail_bytes = if is_tail_cacheable(first, length, total) {
        (total - first).max(tail_probe_bytes as u64) as usize
    } else if head_bytes == CHUNK && total > HEAD_SLAB_BYTES as u64 && meta.response.streamed {
        tail_probe_bytes
    } else {
        0
    };
    if head_bytes == 0 && tail_bytes == 0 {
        return None;
    }
    let blobs = meta.blobs.clone();
    let blob = meta.blob.clone();
    let disk_path = meta.disk_path.clone();
    let (head_slab, tail_slab) = tokio::task::spawn_blocking(move || {
        let mut local_file = disk_path.as_deref().and_then(|path| {
            clarp_store_files::open_verified(path, total, 0)
                .ok()
                .flatten()
        });
        let mut read_exact = |offset: u64, want: usize| -> Option<Bytes> {
            let bytes = if let Some(file) = local_file.as_mut() {
                clarp_store_files::read_range_from_file(file, offset, want).ok()?
            } else {
                blobs.read(&blob, offset, want).ok()?
            };
            (bytes.len() == want).then(|| Bytes::from(bytes))
        };
        let head = (head_bytes > 0)
            .then(|| read_exact(0, head_bytes))
            .flatten();
        let tail_offset = total - tail_bytes as u64;
        let tail = (tail_bytes > 0)
            .then(|| read_exact(tail_offset, tail_bytes).map(|bytes| (tail_offset, bytes)))
            .flatten();
        (head, tail)
    })
    .await
    .ok()?;

    let end = first.checked_add(length)?;
    let result = if let Some(head) = &head_slab
        && end <= head.len() as u64
    {
        let start = usize::try_from(first).ok()?;
        let stop = usize::try_from(end).ok()?;
        Some(head.slice(start..stop))
    } else if let Some((tail_offset, tail)) = &tail_slab {
        let tail_end = tail_offset.checked_add(tail.len() as u64)?;
        if first >= *tail_offset && end <= tail_end {
            let start = usize::try_from(first - tail_offset).ok()?;
            let stop = usize::try_from(end - tail_offset).ok()?;
            Some(tail.slice(start..stop))
        } else {
            None
        }
    } else {
        None
    };

    if head_slab.is_some() || tail_slab.is_some() {
        media_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put_slabs(hub, meta.blob.clone(), total, head_slab, tail_slab);
    }
    result
}

/// HTTP ranges are normally ASCII. Keep the media endpoint's existing
/// byte-to-character and trim rules for any extended header bytes.
fn requested_range(headers: &HeaderMap, total: u64) -> Part {
    let Some(value) = headers.get(header::RANGE) else {
        return Part::Whole;
    };
    match value.to_str() {
        Ok(text) => media::byte_range(text.trim(), total),
        Err(_) => media::byte_range(&header_text(headers, "range"), total),
    }
}

fn media_tag(sha256: &str) -> Option<HeaderValue> {
    if sha256.is_empty() {
        return None;
    }
    HeaderValue::try_from(format!("\"{sha256}\"")).ok()
}

fn range_value(first: u64, length: u64, total: u64) -> Option<HeaderValue> {
    use std::fmt::Write;
    let last = first + length - 1;
    let mut content = String::with_capacity(68);
    write!(content, "bytes {first}-{last}/{total}").ok()?;
    HeaderValue::try_from(content).ok()
}

fn headers_for_media(
    mime_type: Option<HeaderValue>,
    etag: Option<HeaderValue>,
    length: u64,
    range: Option<HeaderValue>,
) -> HeaderMap {
    let mut headers = HeaderMap::with_capacity(8);
    if let Some(mime) = mime_type {
        headers.insert(header::CONTENT_TYPE, mime);
    }
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(IMMUTABLE_CACHE),
    );
    if let Some(tag) = etag {
        headers.insert(header::ETAG, tag);
    }
    if let Some(value) = range {
        headers.insert(header::CONTENT_RANGE, value);
    }
    headers
}

/// Immutable response fields are resolved once per live publication. These
/// headers carry no request or authorization decision. Each read still checks
/// the asset generation and tombstones before using the cached fields.
pub(super) struct AssetHeaders {
    pub(super) mime: Option<HeaderValue>,
    pub(super) sha256: String,
    tag: Option<HeaderValue>,
    probe: Option<HeaderValue>,
    streamed: bool,
}

impl AssetHeaders {
    pub(super) fn new(mime: &str, sha256: String, total: u64) -> Arc<Self> {
        Arc::new(Self {
            mime: HeaderValue::from_str(mime).ok(),
            tag: media_tag(&sha256),
            sha256,
            probe: if total >= 2 {
                range_value(0, 2, total)
            } else {
                None
            },
            streamed: is_streamed_av(mime),
        })
    }

    fn for_read(&self, status: StatusCode, first: u64, length: u64, total: u64) -> HeaderMap {
        let range = if status != StatusCode::PARTIAL_CONTENT {
            None
        } else if first == 0 && length == 2 {
            self.probe.clone()
        } else {
            range_value(first, length, total)
        };
        headers_for_media(self.mime.clone(), self.tag.clone(), length, range)
    }
}

pub(super) async fn serve_media_meta(
    hub: &Arc<Hub>,
    method: Method,
    id: String,
    meta: CachedAssetMeta,
    headers: &HeaderMap,
) -> Response {
    if if_none_match(headers, &meta.response.sha256) {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        if let Some(tag) = meta.response.tag.clone() {
            response.headers_mut().insert(header::ETAG, tag);
        }
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(IMMUTABLE_CACHE),
        );
        return guarded(response);
    }
    let total = meta.total;
    let (status, first, last) = match requested_range(headers, total) {
        Part::Missing => {
            let range = format!("bytes */{total}");
            let said = [
                (header::CONTENT_TYPE, "text/plain".to_string()),
                (header::CONTENT_RANGE, range),
            ];
            return guarded((StatusCode::RANGE_NOT_SATISFIABLE, said).into_response());
        }
        Part::Whole => (StatusCode::OK, 0, total.saturating_sub(1)),
        Part::Bytes { first, last } => (StatusCode::PARTIAL_CONTENT, first, last),
    };
    let length = if total == 0 { 0 } else { last - first + 1 };
    let fields = meta.response.for_read(status, first, length, total);
    let streamed = meta.response.streamed;
    let can_seek =
        || status == StatusCode::PARTIAL_CONTENT && length <= super::seek::MAX_WINDOW && streamed;
    // Release the cache lock before checking tombstones or building a body.
    let lookup = || {
        media_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_range(hub, &meta.blob, total, first, length, can_seek)
    };
    let body = if method == Method::HEAD || length == 0 {
        Body::empty()
    } else if let Some(cached) = lookup() {
        match cached {
            CachedRange::Slab(bytes) => Body::from(bytes),
            CachedRange::Window(blocks) => {
                super::seek::replay(blocks, meta.tombstones, meta.generation, id)
            }
        }
    } else if is_head_cacheable(first, length, total) || is_tail_cacheable(first, length, total) {
        match fetch_and_cache_slab(hub, &meta, first, length).await {
            Some(bytes) => Body::from(bytes),
            None => {
                media_cache()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .evict_meta(hub, &id);
                stream_parts(meta, id, first, length)
            }
        }
    } else if can_seek() {
        super::seek::capture_body(hub, meta, id, first, length).await
    } else {
        stream_parts(meta, id, first, length)
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = fields;
    guarded(response)
}

/// `GET`/`HEAD /media/<id>`: the file's bytes, or the part of them a `Range` header asks for.
/// Serves `304`, `HEAD`, and cached head/tail byte ranges directly from RAM without blocking
/// worker threads or touching disk, and streams larger ranges over a single open file descriptor.
pub(super) async fn content(
    State(app): State<App>,
    method: Method,
    Path(asset_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let asset_id = asset_id.trim_matches('/');
    if asset_id.is_empty() || asset_id.contains('/') {
        return no_id().await;
    }
    let id = asset_id.to_owned();
    let meta = match resolve_asset_meta(&app, &id).await {
        Ok(found) => found,
        Err(response) => return *response,
    };
    serve_media_meta(&app.hub, method, id, meta, &headers).await
}

pub(super) struct StreamRequest {
    pub(super) blobs: Arc<dyn Blobs>,
    pub(super) blob: String,
    pub(super) disk_path: Option<PathBuf>,
    pub(super) total: u64,
    pub(super) first: u64,
    pub(super) length: u64,
    pub(super) tombstone: Option<(crate::gallery::Tombstones, String, u64)>,
    pub(super) short_error: &'static str,
}

fn read_file_chunk(file: &mut std::fs::File, want: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; want];
    let mut filled = 0;
    while filled < want {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    buf.truncate(filled);
    Ok(buf)
}

/// Streams a byte range from a single open file descriptor (falling back to `Blobs::read` for
/// non-filesystem stores) on one blocking reader task with bounded channel backpressure.
pub(super) fn stream_blob(req: StreamRequest) -> Body {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(STREAM_CHANNEL_CAP);
    tokio::task::spawn_blocking(move || {
        let StreamRequest {
            blobs,
            blob,
            disk_path,
            total,
            first,
            length,
            tombstone,
            short_error,
        } = req;
        let mut local_file = disk_path.as_deref().and_then(|path| {
            clarp_store_files::open_verified(path, total, first)
                .ok()
                .flatten()
        });
        let mut offset = first;
        let mut remaining = length;
        while remaining > 0 {
            if tx.is_closed() {
                return;
            }
            if let Some((tombstones, id, generation)) = tombstone.as_ref()
                && tombstones.is_removed(id, *generation)
            {
                let _ = tx.blocking_send(Err(std::io::Error::other(Refusal::Removed(0).words())));
                return;
            }
            let want = usize::try_from(remaining).map_or(CHUNK, |left| left.min(CHUNK));
            let chunk = if let Some(file) = local_file.as_mut() {
                read_file_chunk(file, want)
            } else {
                blobs
                    .read(&blob, offset, want)
                    .map_err(|why| std::io::Error::other(why.to_string()))
            };
            match chunk {
                Ok(bytes) if !bytes.is_empty() => {
                    let sent = bytes.len() as u64;
                    offset = offset.saturating_add(sent);
                    remaining = remaining.saturating_sub(sent);
                    if tx.blocking_send(Ok(Bytes::from(bytes))).is_err() {
                        return;
                    }
                }
                Ok(_) => {
                    let _ = tx.blocking_send(Err(std::io::Error::other(short_error)));
                    return;
                }
                Err(why) => {
                    let _ = tx.blocking_send(Err(why));
                    return;
                }
            }
        }
    });
    let parts = stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });
    Body::from_stream(parts)
}

/// Stream media bytes directly from disk (one open fd, sequential chunks) or `blobs`
/// without contending on the single gallery writer thread.
pub(super) fn stream_parts(meta: CachedAssetMeta, id: String, first: u64, length: u64) -> Body {
    stream_blob(StreamRequest {
        blobs: meta.blobs,
        blob: meta.blob,
        disk_path: meta.disk_path,
        total: meta.total,
        first,
        length,
        tombstone: Some((meta.tombstones, id, meta.generation)),
        short_error: "incomplete media",
    })
}

pub(super) fn slice_from_slabs(
    head: Option<&Bytes>,
    tail_offset: u64,
    tail: Option<&Bytes>,
    offset: u64,
    want: usize,
) -> Option<Vec<u8>> {
    let end = offset.checked_add(want as u64)?;
    if let Some(head) = head
        && end <= head.len() as u64
    {
        let start = usize::try_from(offset).ok()?;
        let stop = usize::try_from(end).ok()?;
        return Some(head[start..stop].to_vec());
    }
    if let Some(tail) = tail {
        let tail_end = tail_offset.checked_add(tail.len() as u64)?;
        if offset >= tail_offset && end <= tail_end {
            let start = usize::try_from(offset - tail_offset).ok()?;
            let stop = usize::try_from(end - tail_offset).ok()?;
            return Some(tail[start..stop].to_vec());
        }
    }
    None
}

enum KeptRead {
    Missing,
    NotModified,
    RangeInvalid(u64),
    Inline {
        status: StatusCode,
        kind: String,
        total: u64,
        first: u64,
        bytes: Bytes,
    },
    Stream {
        status: StatusCode,
        kind: String,
        total: u64,
        first: u64,
        length: u64,
    },
}

fn set_kept_headers(
    response: &mut Response,
    kind: &str,
    length: u64,
    status: StatusCode,
    first: u64,
    total: u64,
) {
    let mut said = vec![
        (header::CONTENT_TYPE, kind.to_string()),
        (header::CONTENT_LENGTH, length.to_string()),
        (header::CACHE_CONTROL, "no-store".to_string()),
        (header::ACCEPT_RANGES, "bytes".to_string()),
    ];
    if status == StatusCode::PARTIAL_CONTENT {
        let last = first + length - 1;
        said.push((
            header::CONTENT_RANGE,
            format!("bytes {first}-{last}/{total}"),
        ));
    }
    for (name, value) in said {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
}

/// Sends a kept blob without blocking async worker threads: checks length, sniffs MIME type,
/// returns `304 Not Modified` when `not_modified` is set, and reads small blobs (`<= CHUNK`)
/// inline in a single blocking file open instead of opening the blob multiple times.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_kept_async(
    blobs: &Arc<dyn Blobs>,
    name: String,
    kind: Option<&str>,
    sniff: fn(&[u8]) -> &'static str,
    range: &str,
    etag: Option<&str>,
    not_modified: bool,
) -> Response {
    let blobs_for_task = blobs.clone();
    let name_for_task = name.clone();
    let kind_owned = kind.map(str::to_owned);
    let range_owned = range.to_owned();
    let result = tokio::task::spawn_blocking(move || {
        let Ok(Some(total)) = blobs_for_task.len(&name_for_task) else {
            return KeptRead::Missing;
        };
        if not_modified {
            return KeptRead::NotModified;
        }
        let (status, first, last) = match media::byte_range(&range_owned, total) {
            Part::Missing => return KeptRead::RangeInvalid(total),
            Part::Whole => (StatusCode::OK, 0, total.saturating_sub(1)),
            Part::Bytes { first, last } => (StatusCode::PARTIAL_CONTENT, first, last),
        };
        let length = if total == 0 { 0 } else { last - first + 1 };
        if length <= CHUNK as u64 {
            let bytes = if length == 0 {
                Vec::new()
            } else {
                match blobs_for_task.read(&name_for_task, first, length as usize) {
                    Ok(bytes) if bytes.len() as u64 == length => bytes,
                    _ => return KeptRead::Missing,
                }
            };
            let resolved_kind = match kind_owned {
                Some(kind) => kind,
                None if first == 0 => sniff(&bytes[..bytes.len().min(12)]).to_owned(),
                None => {
                    let head = blobs_for_task
                        .read(&name_for_task, 0, 12)
                        .unwrap_or_default();
                    sniff(&head).to_owned()
                }
            };
            KeptRead::Inline {
                status,
                kind: resolved_kind,
                total,
                first,
                bytes: Bytes::from(bytes),
            }
        } else {
            let resolved_kind = match kind_owned {
                Some(kind) => kind,
                None => {
                    let head = blobs_for_task
                        .read(&name_for_task, 0, 12)
                        .unwrap_or_default();
                    sniff(&head).to_owned()
                }
            };
            KeptRead::Stream {
                status,
                kind: resolved_kind,
                total,
                first,
                length,
            }
        }
    })
    .await
    .unwrap_or(KeptRead::Missing);

    let mut response = match result {
        KeptRead::Missing => return not_found(),
        KeptRead::NotModified => {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response
        }
        KeptRead::RangeInvalid(total) => {
            let said = [
                (header::CONTENT_TYPE, "text/plain".to_string()),
                (header::CONTENT_RANGE, format!("bytes */{total}")),
            ];
            return (StatusCode::RANGE_NOT_SATISFIABLE, said).into_response();
        }
        KeptRead::Inline {
            status,
            kind,
            total,
            first,
            bytes,
        } => {
            let length = bytes.len() as u64;
            let mut response = Response::new(Body::from(bytes));
            *response.status_mut() = status;
            set_kept_headers(&mut response, &kind, length, status, first, total);
            response
        }
        KeptRead::Stream {
            status,
            kind,
            total,
            first,
            length,
        } => {
            let mut response = Response::new(parts_of(blobs.clone(), name, first, length));
            *response.status_mut() = status;
            set_kept_headers(&mut response, &kind, length, status, first, total);
            response
        }
    };
    if let Some(tag) = etag
        && let Ok(value) = HeaderValue::from_str(&format!("\"{tag}\""))
    {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

/// A file's bytes from `first` on, `length` of them, read and sent a part at a time on a single
/// blocking producer task with bounded read-ahead.
fn parts_of(blobs: Arc<dyn Blobs>, name: String, first: u64, length: u64) -> Body {
    stream_blob(StreamRequest {
        blobs,
        blob: name,
        disk_path: None,
        total: first.saturating_add(length),
        first,
        length,
        tombstone: None,
        short_error: "a published file ended early",
    })
}
