//! Network clients for the Clarp Host: tagged JSON/bytes requests, the
//! single `/events` stream, and the desktop keyring that holds device tokens. Results go to a caller-supplied sink so the Qt
//! layer can queue them onto its own thread; nothing here depends on Qt.

mod api;
pub mod control;
pub mod control_voice;
pub use api::modules;
pub use api::{HostUpdateStart, HostUpdateStatus, connectors};
pub mod credentials;
pub mod device;
pub mod live_transcribe;
pub mod org;
pub mod org_console;
mod org_enterprise;
pub mod pairing;
pub mod probe;
mod sse;
pub mod terminal;
pub mod uploads;

pub use api::{Upload, ApiClient, ApiReply, MediaRange, MediaReadError, MEDIA_READ_TIMEOUT, CLIENT_HEADER, ReplyScope, TRAFFIC_ROUTES, Traffic, client_header, descriptor_exhausted};
pub use sse::{HEALTHY_STREAM_UPTIME, SseClient, SseSignal, should_reset_backoff};

pub const USER_AGENT: &str = "ClarpNativeDesktop/0.1";
