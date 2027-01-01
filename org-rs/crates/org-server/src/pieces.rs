//! A long answer. It may be larger than the memory, and whoever reads it may be slow, so it is
//! written piece by piece, and the next piece is only made when the one before is on its way.
use axum::body::{Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use org_core::paging::PIECE;
use org_core::ApiError;
use serde_json::Value;
use std::future::Future;
use std::io;
use tokio::sync::mpsc::{channel, Sender};

/// An answer that is being written, as JSON.
pub(crate) struct Writer {
    to: Sender<io::Result<Bytes>>,
    /// What is not sent yet.
    piece: Vec<u8>,
    /// Whether the list that is open has anything in it.
    has_rows: bool,
}

impl Writer {
    /// What stands between the lists. It ends where one begins, or where nothing more comes.
    pub fn text(&mut self, text: &str) {
        self.piece.extend_from_slice(text.as_bytes());
        self.has_rows = false;
    }

    /// Begins an object with this in it, and after that a list of this name, whose rows are next.
    pub async fn open(&mut self, object: &Value, list: &str) -> Result<(), ApiError> {
        let object = object.to_string();
        let inside = object.strip_suffix('}').unwrap_or(&object);
        self.text(&format!("{inside},\"{list}\":["));
        self.send_if_full().await
    }

    /// Adds these to the list that is open.
    pub async fn rows(&mut self, rows: &[Value]) -> Result<(), ApiError> {
        for row in rows {
            if std::mem::replace(&mut self.has_rows, true) {
                self.piece.push(b',');
            }
            serde_json::to_writer(&mut self.piece, row)?;
        }
        self.send_if_full().await
    }

    /// Waits here while the reader is behind.
    async fn send_if_full(&mut self) -> Result<(), ApiError> {
        match self.piece.len() < PIECE {
            true => Ok(()),
            false => self.send().await,
        }
    }

    async fn send(&mut self) -> Result<(), ApiError> {
        let piece = Bytes::from(std::mem::take(&mut self.piece));
        let sent = self.to.send(Ok(piece)).await;
        sent.map_err(|_| ApiError::internal("nobody reads the rest of the answer"))
    }
}

/// The answer that `write` writes. Where that fails the answer ends in the middle, and the reader
/// sees that it is not whole.
pub(crate) fn answer<F>(write: impl FnOnce(Writer) -> F) -> Response
where
    F: Future<Output = Result<Writer, ApiError>> + Send + 'static,
{
    let (to, from) = channel(1);
    let failed = to.clone();
    let written = write(Writer {
        to,
        piece: Vec::new(),
        has_rows: false,
    });
    tokio::spawn(async move {
        let sent = match written.await {
            Ok(mut writer) => writer.send().await,
            Err(err) => Err(err),
        };
        if let Err(err) = sent {
            let _ = failed.send(Err(io::Error::other(err.message))).await;
        }
    });
    let pieces = stream::unfold(from, |mut from| async {
        from.recv().await.map(|piece| (piece, from))
    });
    let body = Body::from_stream(pieces);
    ([(CONTENT_TYPE, "application/json")], body).into_response()
}
