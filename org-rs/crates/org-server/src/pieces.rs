//! A long answer. It may be larger than the memory, and whoever reads it may be slow or stand still.
//! So it is written piece by piece, and each of them is only made when the reader wants it.
use axum::body::{Body, Bytes};
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use futures_util::stream;
use org_core::paging::PIECE;
use org_core::ApiError;
use serde_json::Value;
use std::future::Future;
use std::io;
use std::pin::Pin;
use tokio::sync::mpsc::{channel, Receiver, Sender};

/// An answer that is being written, as JSON.
pub(crate) struct Writer {
    to: Sender<Bytes>,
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

    /// Adds these to the list that is open. Nothing is left of them while the reader is waited for.
    pub async fn rows(&mut self, rows: Vec<Value>) -> Result<(), ApiError> {
        for row in rows {
            if std::mem::replace(&mut self.has_rows, true) {
                self.piece.push(b',');
            }
            serde_json::to_writer(&mut self.piece, &row)?;
        }
        self.send_if_full().await
    }

    /// Goes on when the reader has taken the piece and wants the next one.
    async fn send_if_full(&mut self) -> Result<(), ApiError> {
        if self.piece.len() < PIECE {
            return Ok(());
        }
        let gone = || ApiError::internal("nobody reads the rest of the answer");
        let piece = Bytes::from(std::mem::take(&mut self.piece));
        self.to.send(piece).await.map_err(|_| gone())?;
        self.to.reserve().await.map_err(|_| gone())?;
        Ok(())
    }
}

/// A writer and what it has written. It gets on only while somebody reads.
struct Pieces<F> {
    from: Receiver<Bytes>,
    /// `None` once it is done.
    written: Option<Pin<Box<F>>>,
}

impl<F: Future<Output = Result<Writer, ApiError>>> Pieces<F> {
    async fn next(&mut self) -> Option<io::Result<Bytes>> {
        let end = tokio::select! {
            biased;
            Some(piece) = self.from.recv() => return Some(Ok(piece)),
            end = self.written.as_mut()? => end,
        };
        self.written = None;
        let last = end.map(|writer| Bytes::from(writer.piece));
        Some(last.map_err(|err| io::Error::other(err.message)))
    }
}

/// The answer that `write` writes. Where that fails the answer ends in the middle, and the reader
/// sees that it is not whole.
pub(crate) fn answer<F>(write: impl FnOnce(Writer) -> F) -> Response
where
    F: Future<Output = Result<Writer, ApiError>> + Send + 'static,
{
    let (to, from) = channel(1);
    let written = write(Writer {
        to,
        piece: Vec::new(),
        has_rows: false,
    });
    let pieces = Pieces {
        from,
        written: Some(Box::pin(written)),
    };
    let body = Body::from_stream(stream::unfold(pieces, |mut pieces| async {
        pieces.next().await.map(|piece| (piece, pieces))
    }));
    ([(CONTENT_TYPE, "application/json")], body).into_response()
}
