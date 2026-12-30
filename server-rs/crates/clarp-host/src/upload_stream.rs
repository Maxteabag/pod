//! Stream from the verified descriptor even if the attachment is deleted mid-read.
use super::*;
use axum::body::{Body, Bytes};
use axum::http::header;
use media::Part;
use std::collections::VecDeque;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

enum Piece {
    Header(Bytes),
    Data { first: u64, length: u64 },
}

fn body(file: File, pieces: VecDeque<Piece>) -> Body {
    let file = tokio::fs::File::from_std(file);
    Body::from_stream(futures_util::stream::try_unfold(
        (file, 0u64, pieces),
        |(mut file, mut remaining, mut pieces)| async move {
            let bytes = if remaining == 0 {
                match pieces.pop_front() {
                    None => return Ok::<_, std::io::Error>(None),
                    Some(Piece::Header(bytes)) => Some(bytes),
                    Some(Piece::Data { first, length }) => {
                        file.seek(std::io::SeekFrom::Start(first)).await?;
                        remaining = length;
                        None
                    }
                }
            } else {
                None
            };
            let bytes = match bytes {
                Some(bytes) => bytes,
                None => {
                    let mut buf = vec![0; remaining.min(65536) as usize];
                    file.read_exact(&mut buf).await?;
                    remaining -= buf.len() as u64;
                    Bytes::from(buf)
                }
            };
            Ok(Some((bytes, (file, remaining, pieces))))
        },
    ))
}

fn ranges(headers: &HeaderMap, total: u64, modified: &str, etag: &str) -> Option<Vec<(u64, u64)>> {
    if headers
        .get(header::IF_RANGE)
        .is_some_and(|v| ![modified.as_bytes(), etag.as_bytes()].contains(&v.as_bytes()))
    {
        return None;
    }
    let value = headers.get(header::RANGE)?.to_str().ok()?;
    let (unit, specs) = value.split_once('=')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let mut ranges = Vec::new();
    for spec in specs.split(',') {
        match media::byte_range(&format!("bytes={}", spec.trim()), total) {
            Part::Whole => return None,
            Part::Missing => continue,
            Part::Bytes { first, last } => {
                // Ignore overlapping or unordered sets instead of amplifying the response.
                if ranges.last().is_some_and(|&(_, end)| first <= end) {
                    return None;
                }
                ranges.push((first, last));
            }
        }
    }
    Some(ranges)
}

pub(super) fn serve(
    file: File,
    name: &str,
    mime: &str,
    id: Option<&str>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let meta = file.metadata().map_err(disk)?;
    let total = meta.len();
    let modified =
        httpdate::fmt_http_date(meta.modified().map_err(disk)?.max(std::time::UNIX_EPOCH));
    let etag = crate::files::etag(&meta);
    let safe = name.replace(['"', '\\'], "_");
    let mut response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::LAST_MODIFIED, modified.as_str())
        .header(header::ETAG, etag.as_str())
        .header(
            header::CONTENT_DISPOSITION,
            format!("inline; filename=\"{safe}\""),
        )
        .header("x-content-type-options", "nosniff")
        .header("content-security-policy", "sandbox; default-src 'none'")
        .header("cache-control", "private, no-store");
    if let Some(id) = id {
        response = response
            .header("x-upload-id", id)
            .header("x-upload-size", total);
    }
    let mut pieces = VecDeque::new();
    let mut content_type = mime.to_owned();
    match ranges(&headers, total, &modified, &etag).as_deref() {
        None => {
            if total > 0 {
                pieces.push_back(Piece::Data {
                    first: 0,
                    length: total,
                });
            }
        }
        Some([]) => {
            return response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .body(Body::empty())
                .map_err(disk);
        }
        Some(&[(first, last)]) => {
            response = response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {first}-{last}/{total}"),
            );
            pieces.push_back(Piece::Data {
                first,
                length: last - first + 1,
            });
        }
        Some(parts) => {
            let boundary = ids::hex(16);
            content_type = format!("multipart/byteranges; boundary={boundary}");
            response = response.status(StatusCode::PARTIAL_CONTENT);
            for &(first, last) in parts {
                pieces.push_back(Piece::Header(format!("--{boundary}\r\nContent-Type: {mime}\r\nContent-Range: bytes {first}-{last}/{total}\r\n\r\n").into()));
                pieces.push_back(Piece::Data {
                    first,
                    length: last - first + 1,
                });
                pieces.push_back(Piece::Header(Bytes::from_static(b"\r\n")));
            }
            pieces.push_back(Piece::Header(format!("--{boundary}--\r\n").into()));
        }
    }
    let length: u64 = pieces
        .iter()
        .map(|p| match p {
            Piece::Header(b) => b.len() as u64,
            Piece::Data { length, .. } => *length,
        })
        .sum();
    response
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, length)
        .body(body(file, pieces))
        .map_err(disk)
}
