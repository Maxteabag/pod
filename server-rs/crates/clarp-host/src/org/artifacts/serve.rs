//! The files of an organization's artifact, for whoever may read it here.
//!
//! A file is told of beside the artifact that shows it, and given out for that one. It comes from
//! others: it is named by the id it has there and never by a name of theirs, to a browser it is a
//! download, and only what plays or is a picture has a type by which anything opens it.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use clarp_kernel::media::{Part, byte_range, is_image};
use clarp_org::Said;
use futures_util::stream;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _};

use super::access::Rooms;
use super::meant::Meant;
use super::media::{Came, Files, named, no_such_file, valid};
use crate::edge::App;
use crate::media::if_none_match;
use crate::org::routes::beside;
use crate::org::server::{OrgRefusal, Server};

/// What a file is said to be by whoever put it there. It is told, and not served as that.
pub(crate) const SAID_TO_BE: &str = "x-media-type";
/// What is neither played nor seen is bytes to be saved.
const BYTES: &str = "application/octet-stream";
const PIECE: usize = 64 * 1024;

/// The files an artifact shows, as its server answered with it: its own first, and each once.
pub(super) fn files_of(artifact: &Value) -> Vec<String> {
    let own = artifact["media_id"]
        .as_str()
        .filter(|id| valid(id))
        .map(str::to_owned);
    let mut all: Vec<String> = own.into_iter().collect();
    if let Some(read) = Said::read_over(&Said::default(), artifact) {
        for id in named(&read.said)
            .chain(read.text_in.clone())
            .filter(|id| valid(id))
        {
            if !all.contains(&id) {
                all.push(id);
            }
        }
    }
    all
}

/// The files of an artifact as they are told of beside it, to somebody who may have what was sent
/// into these `rooms`: one that is not for them is told of by its id alone. `server`: it is asked
/// about those that nothing is known of yet; without it they are told of by their ids as well.
pub(super) fn rows(
    files: &Files,
    server: Option<&Server>,
    artifact: &Value,
    rooms: &Rooms,
) -> Vec<Value> {
    let ids = files_of(artifact);
    let own = artifact["media_id"].as_str();
    // Of its own file the artifact says that itself.
    let others: Vec<String> = ids
        .iter()
        .filter(|id| own != Some(id.as_str()) || !artifact["size_bytes"].is_u64())
        .cloned()
        .collect();
    let mut known = files.about(server, &others);
    known.retain(|_, about| rooms.open(about.room.as_deref()));
    let row = |id: String| {
        let known = known.get(&id);
        let mut row = json!({
            "content_type": known.map(|known| known.content_type.as_str()),
            "size_bytes": known.map(|known| known.bytes),
        });
        if own == Some(id.as_str()) {
            for name in ["content_type", "size_bytes"] {
                if !artifact[name].is_null() {
                    row[name] = artifact[name].clone();
                }
            }
        }
        row["media_id"] = json!(id);
        row
    };
    ids.into_iter().map(row).collect()
}

/// A file of an artifact that whoever asks may read; without an id the artifact's own. `rooms`:
/// what was sent into another one is not for them.
pub(super) async fn file(
    app: &App,
    meant: &Meant,
    rooms: Rooms,
    media_id: Option<String>,
    asked: &HeaderMap,
) -> Result<Response, OrgRefusal> {
    let files = Files::of(&app.org, &meant.org.org_id())?;
    let media_id = match media_id {
        Some(id) if files.is_shown_by(&meant.id, &id) => id,
        // It may have been put into it a moment ago.
        wanted => {
            let now = meant.read(app, "").await?;
            let own = now["media_id"].as_str().map(str::to_owned);
            let wanted = wanted.or(own).ok_or_else(no_file_of_its_own)?;
            let shown = files_of(&now).contains(&wanted);
            if !shown {
                return Err(no_such_file());
            }
            wanted
        }
    };
    let server = meant.org.server();
    let got = beside(move || files.get(&server, &media_id, &rooms)).await;
    if got
        .as_ref()
        .is_err_and(|why| matches!(why.status, 403 | 404))
    {
        // Of a file nobody is told why it is not for them. It may be the artifact that was closed
        // to this member, and then nothing of it stays here.
        meant.read(app, "").await?;
    }
    let (path, came) = got?;
    // It is gone again where the artifact was closed to this member in that moment.
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| no_such_file())?;
    answered(file, &came, asked).await
}

fn no_file_of_its_own() -> OrgRefusal {
    let why = "This artifact has no file of its own. Name one of the files it shows, or read what \
               it says.";
    OrgRefusal::new(404, "media_not_found", why)
}

/// The type a file is served under, of the one it is said to have.
fn served_as(said: &str) -> &str {
    let plain = said.split(';').next().unwrap_or_default().trim();
    let plays = ["audio/", "video/"]
        .iter()
        .any(|kind| plain.starts_with(kind));
    if plays || is_image(plain) {
        plain
    } else {
        BYTES
    }
}

async fn answered(
    mut file: tokio::fs::File,
    came: &Came,
    asked: &HeaderMap,
) -> Result<Response, OrgRefusal> {
    let broken = |_| OrgRefusal::new(503, "not_kept", "The file could not be read.");
    let total = came.about.bytes;
    let tag = format!("\"{}\"", came.sha256);
    let said = HeaderValue::from_str(&came.about.content_type);
    let served = HeaderValue::from_str(served_as(&came.about.content_type));
    let bytes = HeaderValue::from_static(BYTES);
    let response = Response::builder()
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CONTENT_TYPE, served.unwrap_or(bytes.clone()))
        .header(SAID_TO_BE, said.unwrap_or(bytes))
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'",
        )
        // Whoever has it asks again before they show it: it may be closed to them by then.
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header(header::ETAG, &tag);
    let built = |built: Result<Response, axum::http::Error>| {
        built.map_err(|_| OrgRefusal::new(500, "not_answered", "The file could not be answered."))
    };
    if if_none_match(asked, &came.sha256) {
        return built(
            response
                .status(StatusCode::NOT_MODIFIED)
                .body(Body::empty()),
        );
    }
    let field = |name| {
        asked
            .get(name)
            .and_then(|value: &HeaderValue| value.to_str().ok())
    };
    // A part of another file than the one they have is of no use to them.
    let same = field(header::IF_RANGE).is_none_or(|theirs| theirs.trim() == tag);
    let range = field(header::RANGE).filter(|_| same);
    let part = range.map_or(Part::Whole, |range| byte_range(range.trim(), total));
    let (response, length) = match part {
        Part::Missing => {
            let response = response
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"));
            return built(response.body(Body::empty()));
        }
        Part::Whole => (response, total),
        Part::Bytes { first, last } => {
            file.seek(std::io::SeekFrom::Start(first))
                .await
                .map_err(broken)?;
            let response = response.status(StatusCode::PARTIAL_CONTENT).header(
                header::CONTENT_RANGE,
                format!("bytes {first}-{last}/{total}"),
            );
            (response, last - first + 1)
        }
    };
    let pieces = stream::try_unfold(file.take(length), |mut file| async move {
        let mut piece = vec![0; PIECE];
        let read = file.read(&mut piece).await?;
        piece.truncate(read);
        Ok::<_, std::io::Error>((read > 0).then_some((piece, file)))
    });
    let response = response.header(header::CONTENT_LENGTH, length);
    built(response.body(Body::from_stream(pieces)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_plays_or_is_a_picture_opens_by_itself() {
        for (said, served) in [
            ("audio/mpeg", "audio/mpeg"),
            ("video/mp4; codecs=avc1", "video/mp4"),
            ("image/png", "image/png"),
            ("image/svg+xml", BYTES),
            ("text/html; charset=utf-8", BYTES),
            ("application/pdf", BYTES),
            ("", BYTES),
        ] {
            assert_eq!(served_as(said), served, "{said}");
        }
    }

    #[test]
    fn the_files_of_an_artifact_are_told_once_and_its_own_first() {
        let artifact = json!({
            "title": "A podcast", "content": "", "content_type": "audio/mpeg",
            "media_id": "med_1", "artifact_kind": "audio",
            "payload": {
                "url": "/v1/media/med_1",
                "thumbnail_url": "/v1/media/med_2",
                "chapters": [{ "url": "/v1/media/med_3" }, { "url": "/v1/media/med_2" }],
            },
        });
        assert_eq!(files_of(&artifact), ["med_1", "med_2", "med_3"]);
        assert!(files_of(&json!({ "title": "A text", "content": "words" })).is_empty());
    }
}
