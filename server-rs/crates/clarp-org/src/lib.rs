//! Pure organization policy, verification, governance, and Room safety domain.
//!
//! Contains zero HTTP server, HTTP client, or async runtime dependencies so org policy
//! verification, tool/domain enforcement, MCP config materialization, the room shield,
//! and egress DLP scrubbing can be compiled and unit-tested in isolation.

pub mod cases;
pub mod crypto;
pub mod egress;
pub mod gate;
pub mod model;
pub mod policy;
pub mod room;
pub mod shield;
pub mod sync;

pub use cases::{CaseResult, RoomShieldCases, check_room_shield};
pub use crypto::{
    canonical_bundle_payload, decode_base64_flexible, encode_base64, same_org_key, sha256_hex,
    verify_bundle_signature, verify_bundle_skills,
};
pub use egress::{EgressDlpResult, scrub_egress};
pub use gate::{Asked, OwnerRequest, RoomAction, RoomAnswer, Verdict, artifact_id, room_file_name};
pub use model::{
    BundleFetchOutcome, ModelProfile, OrgConfig, OrgError, OrgMcpServer, OrgRule, OrgSkill,
    PolicyBundle, RoutingPolicy,
};
pub use policy::{EffectivePolicy, ToolDecision};
pub use room::{
    DEFAULT_MAX_HOPS, Heard, NotTaken, Quiet, RoomMemory, RoomMessage, Seat, Stopped, StoppedBy,
    Verified, Wake, verify_message,
};
pub use shield::{
    Capability, CapabilityProfile, TrustTier, audit_signals, envelope, envelope_header,
    format_attributed_turn, frame_tool_output, plain_name, quoted, who,
};
pub use sync::{Asking, Conflict, Held, OrgSync, Push};

#[cfg(test)]
mod room_tests;
#[cfg(test)]
mod shield_tests;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tests;
