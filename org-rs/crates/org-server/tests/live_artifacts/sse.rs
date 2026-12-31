//! A reader of event streams, for a body read in memory and for one read over the network.
use axum::body::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::Value;
use std::pin::Pin;
use std::time::Duration;
use tokio::time::timeout;

/// Whatever comes at all comes well within this, also from a machine under load.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub struct Frame {
    pub id: String,
    pub event: String,
    pub data: Value,
}

pub struct Events {
    bytes: Pin<Box<dyn Stream<Item = Bytes> + Send>>,
    text: String,
    /// The last `id` seen, which a client sends as `Last-Event-ID` when it comes back.
    pub place: String,
}

impl Events {
    pub fn new(bytes: impl Stream<Item = Bytes> + Send + 'static) -> Self {
        Self {
            bytes: Box::pin(bytes),
            text: String::new(),
            place: String::new(),
        }
    }

    /// The next block of lines, whatever it holds. `None` when the stream has ended.
    async fn block(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.text.find("\n\n") {
                let rest = self.text.split_off(end + 2);
                return Some(std::mem::replace(&mut self.text, rest));
            }
            let chunk = timeout(PATIENCE, self.bytes.next())
                .await
                .expect("nothing came")?;
            self.text.push_str(&String::from_utf8_lossy(&chunk));
        }
    }

    /// The next event. A block without data moves the place on, and is not one.
    async fn event(&mut self) -> Option<Frame> {
        loop {
            let block = self.block().await?;
            let mut event = String::from("message");
            let mut data = String::new();
            for line in block.lines() {
                match line.split_once(':') {
                    Some(("id", value)) => self.place = value.trim_start().to_string(),
                    Some(("event", value)) => event = value.trim_start().to_string(),
                    Some(("data", value)) => data.push_str(value.trim_start()),
                    _ => {}
                }
            }
            if !data.is_empty() {
                return Some(Frame {
                    id: self.place.clone(),
                    event,
                    data: serde_json::from_str(&data).unwrap(),
                });
            }
        }
    }

    pub async fn next(&mut self, event: &str) -> Frame {
        let frame = self.event().await.expect("the stream ended");
        assert_eq!(frame.event, event, "{frame:?}");
        frame
    }

    /// Waits for the first block, with which a stream says where it begins.
    pub async fn opened(mut self) -> Self {
        let first = self.block().await.expect("the stream ended");
        assert!(!first.contains("data:"), "{first}");
        let id = first.lines().find_map(|line| line.strip_prefix("id:"));
        self.place = id.expect("no place to go on from").trim().to_string();
        self
    }

    pub async fn ended(&mut self) {
        let more = self.event().await;
        assert!(more.is_none(), "expected the end, got {more:?}");
    }
}
