//! Sends a file to whoever asks for it, or the part of it that they ask for.
use crate::ApiError;
use axum::body::{Body, Bytes};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_NONE_MATCH,
    IF_RANGE, RANGE, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use std::future::Future;
use std::io::{self, SeekFrom};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

const READ_BYTES: usize = 256 * 1024;

/// What a reader is told of a file.
pub struct Served {
    pub size_bytes: u64,
    pub content_type: String,
    /// It is another one as soon as there is something else in the file.
    pub etag: String,
    pub cache: &'static str,
}

/// What a request wants of a file.
enum Part {
    Whole,
    /// From one byte to another, both of them included.
    Bytes(u64, u64),
    /// Something that comes after its end.
    Beyond,
}

/// Players ask for one part after the other. Of any other request for parts, as for several at
/// once, they get the whole file, and so they do when they hold a part of another one.
fn part(headers: &HeaderMap, etag: &str, size: u64) -> Part {
    if headers.get(IF_RANGE).is_some_and(|known| known != etag) {
        return Part::Whole;
    }
    let range = headers.get(RANGE).and_then(|range| range.to_str().ok());
    let Some((unit, range)) = range.and_then(|range| range.split_once('=')) else {
        return Part::Whole;
    };
    let Some((from, to)) = range.trim().split_once('-') else {
        return Part::Whole;
    };
    let is_number = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    if !unit.trim().eq_ignore_ascii_case("bytes") || !is_number(from) || !is_number(to) {
        return Part::Whole;
    }
    // One that is too large for a number is after the end too.
    let number = |text: &str| (!text.is_empty()).then(|| text.parse().unwrap_or(u64::MAX));
    let last = size.saturating_sub(1);
    match (number(from), number(to)) {
        (None, None) => Part::Whole,
        (Some(from), Some(to)) if to < from => Part::Whole,
        (Some(from), _) if from > last => Part::Beyond,
        (Some(from), to) => Part::Bytes(from, to.unwrap_or(last).min(last)),
        (None, Some(0)) => Part::Beyond,
        (None, Some(count)) => Part::Bytes(size.saturating_sub(count), last),
    }
}

fn normalize_etag(s: &str) -> &str {
    let s = s.trim();
    let s = s.strip_prefix("W/").unwrap_or(s);
    s.trim_matches('"')
}

pub fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    let target = normalize_etag(etag);
    if_none_match
        .split(',')
        .any(|part| part.trim() == "*" || normalize_etag(part) == target)
}

/// The bytes of a file, or those that the client asks for, unless it has them already. Only then
/// is it opened.
pub async fn serve(
    Served {
        size_bytes: size,
        content_type,
        etag,
        cache,
    }: Served,
    open: impl Future<Output = io::Result<File>>,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let kept = [
        (ETAG, etag.clone()),
        (CACHE_CONTROL, cache.to_string()),
        (ACCEPT_RANGES, "bytes".to_string()),
    ];
    let known = headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    if known.is_some_and(|known| etag_matches(known, &etag)) {
        return Ok((StatusCode::NOT_MODIFIED, kept).into_response());
    }
    // Whoever only asks what a file is asks about all of it.
    let wanted = match *method {
        Method::GET => part(headers, &etag, size),
        _ => Part::Whole,
    };
    let (status, from, count) = match wanted {
        Part::Whole => (StatusCode::OK, 0, size),
        Part::Bytes(from, to) => (StatusCode::PARTIAL_CONTENT, from, to - from + 1),
        Part::Beyond => {
            let refusal = ApiError::new(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                format!("the file has {size} bytes"),
            );
            let end = [
                (CONTENT_RANGE, format!("bytes */{size}")),
                (ACCEPT_RANGES, "bytes".to_string()),
            ];
            return Ok((end, refusal).into_response());
        }
    };

    let failed = |err: io::Error| ApiError::internal(format!("cannot read a file: {err}"));
    let mut file = open.await.map_err(failed)?;
    file.seek(SeekFrom::Start(from)).await.map_err(failed)?;
    let bytes = stream::try_unfold(file.take(count), |mut file| async move {
        let mut chunk = Vec::with_capacity(READ_BYTES);
        file.read_buf(&mut chunk).await?;
        let more = (!chunk.is_empty()).then(|| (Bytes::from(chunk), file));
        Ok::<_, io::Error>(more)
    });
    let described = [
        (CONTENT_TYPE, content_type),
        (CONTENT_LENGTH, count.to_string()),
        (X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
    ];
    let which = (status == StatusCode::PARTIAL_CONTENT).then(|| {
        let to = from + count - 1;
        [(CONTENT_RANGE, format!("bytes {from}-{to}/{size}"))]
    });
    Ok((status, kept, described, which, Body::from_stream(bytes)).into_response())
}
