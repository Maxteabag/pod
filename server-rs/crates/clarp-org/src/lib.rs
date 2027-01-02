//! Pure organization policy, verification, governance, and Room safety domain.
//!
//! Contains zero HTTP server, HTTP client, or async runtime dependencies so org policy
//! verification, tool/domain enforcement, MCP config materialization, the room shield,
//! and egress DLP scrubbing can be compiled and unit-tested in isolation.

pub mod cases;
pub mod crypto;
pub mod egress;
pub mod follow;
pub mod gate;
pub mod link;
pub mod merge;
pub mod model;
pub mod people;
pub mod policy;
pub mod room;
pub mod said;
pub mod shield;

pub use cases::{CaseResult, RoomShieldCases, check_room_shield};
pub use crypto::{
    canonical_bundle_payload, decode_base64_flexible, encode_base64, same_org_key, sha256_hex,
    verify_bundle_signature, verify_bundle_skills,
};
pub use egress::{EgressDlpResult, Scrub, scrub_all_but_contact_details, scrub_egress};
pub use gate::{Asked, OwnerRequest, RoomAction, RoomAnswer, Verdict, artifact_id, room_file_name};
pub use link::{Begun, Conflict, First, OrgLink, Pending, Role, State as LinkState, Upload};
pub use model::{
    BundleFetchOutcome, ModelProfile, OrgConfig, OrgError, OrgMcpServer, OrgRule, OrgSkill,
    OwnerDecides, PolicyBundle, RoutingPolicy,
};
pub use people::{BIO_UNTOLD, chosen_bio, chosen_name};
pub use policy::{EffectivePolicy, ToolDecision};
pub use room::{
    DEFAULT_MAX_HOPS, Heard, NotTaken, Question, Quiet, RoomMemory, RoomMessage, Seat, Stopped,
    StoppedBy, Verified, Wake, verify_message,
};
pub use said::{Followed, Incoming, Said, TakenOut};
pub use shield::{
    AChange, Capability, CapabilityProfile, NAME_CHARS, Outside, TrustTier, audit_signals,
    envelope, envelope_header, envelope_to_you, envelope_with, format_attributed_turn,
    frame_tool_output, made_by, plain_name, quoted, who,
};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod egress_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod follow_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod link_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod merge_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod records_tests;
#[cfg(test)]
mod room_tests;
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod said_tests;
#[cfg(test)]
mod shield_tests;
#[cfg(test)]
mod tests;
