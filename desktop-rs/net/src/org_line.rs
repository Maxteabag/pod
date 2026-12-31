//! The line an event stream comes over. Nobody says that it is dead: after a
//! sleep, or in another network, the old one just stays quiet. The server
//! says something at least every 15 seconds, so that a computer can tell.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::device;

/// When a stream is taken for dead, and what is looked at meanwhile.
#[derive(Clone)]
pub struct Watch {
    pub silence: Duration,
    /// How often the network is looked at.
    pub every: Duration,
    /// Names the networks the computer is in.
    pub network: Arc<dyn Fn() -> String + Send + Sync>,
}

impl Default for Watch {
    fn default() -> Self {
        Self {
            silence: Duration::from_secs(20),
            every: Duration::from_secs(2),
            network: Arc::new(|| device::interfaces().as_deref().map(device::whereabouts).unwrap_or_default()),
        }
    }
}

impl Watch {
    pub(crate) fn here(&self) -> String {
        (self.network)()
    }

    /// The next bytes of a stream that was opened in the network `before`.
    /// None when it is over, or dead.
    pub(crate) async fn next(&self, stream: &mut reqwest::Response, before: &str) -> Result<Option<impl AsRef<[u8]> + use<>>, String> {
        let since = Instant::now();
        let every = self.every.min(self.silence);
        loop {
            match tokio::time::timeout(every, stream.chunk()).await {
                Ok(bytes) => return bytes.map_err(|error| error.without_url().to_string()),
                Err(_) if self.here() != before || since.elapsed() >= self.silence => return Ok(None),
                Err(_) => {}
            }
        }
    }

    /// Waits before the next try, unless the computer is in another network
    /// than `before`, or gets into one. True when it is.
    pub(crate) async fn rest(&self, wait: Duration, before: &str) -> bool {
        let end = Instant::now() + wait;
        loop {
            if self.here() != before {
                return true;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            tokio::time::sleep(left.min(self.every)).await;
        }
    }
}
