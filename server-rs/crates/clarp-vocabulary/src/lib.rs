//! Pure vocabulary, transcription judgment, and diagnostic audio-clip domain.
//!
//! Contains zero HTTP server, HTTP client, or async runtime dependencies so decision-model
//! resolution, circuit-breaker policy, settings validation, clip
//! framing & retention sweeps, and run indexing can be compiled and unit-tested in isolation.

pub mod audio;
pub mod curator;
pub mod judge;
pub mod names;
pub mod runs;

pub use audio::{
    CLIP_MAX_AGE, CLIP_MAX_COUNT, ClipMeta, MAX_CLIP_META_BYTES, RETAIN_AUDIO_SETTING,
    clip_content_type, decode_clip_frame, encode_clip_frame, select_expired_clips, valid_trace_id,
};
pub use judge::{
    DEFAULT_TIMEOUT_MS, Judge, MAX_MODEL_LEN, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS, Provider,
    ProviderAvailability, Resolved, SITES, SettingsSnapshot, available_providers,
    build_settings_response, build_status, normalize_model_override, normalize_provider,
    parse_timeout_setting, recommended_models, resolve_provider, validate_settings_patch,
};
pub use runs::{
    DEFAULT_RUNS_LIMIT, PAGE_SIZE, RECENT_SPOKEN_LIMIT, Run, SessionIndex, WORKSPACE_MAX_BRANCHES,
    WORKSPACE_MAX_PATHS, build_stream_run_audit, clamp_runs_limit, parse_git_branches,
    parse_git_paths, parse_git_subjects, remember_id, select_provider_model, summarize_pack_totals,
};

#[cfg(test)]
mod tests;
