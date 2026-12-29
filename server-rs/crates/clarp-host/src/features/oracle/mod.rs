//! The Oracle feature: the voice front door's routes and the deadlines of its handoffs.
//!
//! The Oracle itself (contact, primary agent, delegations, handoffs, the live call) is
//! `crate::oracle`. This module mounts it and is registered only when the `oracle` module is
//! enabled: its `/oracle/*` routes and the handoff deadline worker. When it is off those paths
//! answer the Host's 404, the worker never starts, and the `oracle*` entries of `FEATURES` are
//! not advertised.

use std::sync::Arc;

use axum::Router;

use super::{EventKinds, FeatureBuild, FeatureContext, PodHostFeature};
use crate::edge::App;
use crate::modules::Module;

/// The `FEATURES` entries this feature owns, advertised only while its routes are there.
pub const CAPABILITIES: &[&str] = &[
    "oracle",
    "oracle_contact",
    "oracle_direct_contact",
    "oracle_context_memory",
    "oracle_earcons",
    "oracle_handoff",
    "oracle_handoff_resume_receipt",
    "oracle_gemini_voice",
    "oracle_gemini_playback_drain",
    "oracle_managed_model_receipt",
    "oracle_openai_realtime",
    "oracle_openai_live_model",
    "oracle_openai_live_video",
    "oracle_openai_live_1_2_pack",
    "oracle_internal_primary",
    "oracle_eleven_realtime",
    "oracle_muse_voice",
    "oracle_work_timestamps",
    "oracle_transcript_history",
    "oracle_agent_mind",
    "oracle_eleven_norwegian_transcription",
];

/// The hub events that belong to the Oracle.
pub const EVENT_KINDS: EventKinds = EventKinds {
    exact: &["orchestrator-decision"],
    prefixes: &["oracle_v2.", "oracle-", "oracle_"],
    roster_prefixes: &[],
    artifact_types: &[],
};

/// Builds the feature; the registry calls it only when the `oracle` module is enabled.
pub fn build(_: &FeatureBuild<'_>) -> Result<Arc<dyn PodHostFeature>, String> {
    Ok(Arc::new(Oracle))
}

struct Oracle;

impl PodHostFeature for Oracle {
    fn id(&self) -> &'static str {
        Module::Oracle.key()
    }

    fn capabilities(&self) -> &'static [&'static str] {
        CAPABILITIES
    }

    fn event_kinds(&self) -> &'static EventKinds {
        &EVENT_KINDS
    }

    fn routes(&self) -> Router<App> {
        crate::oracle::routes()
    }

    fn start_workers(&self, ctx: &FeatureContext<'_>) {
        // A handoff of the Oracle's that a phone does not get on with is not waited for.
        crate::oracle::run(ctx.app);
    }
}
