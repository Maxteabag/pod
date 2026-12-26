//! Standalone Stories domain crate: pure story models, CLI argument parsing, media/video-cap
//! policies, and slide/group artifact builders.
//!
//! Zero dependency on `clarp-host`, `axum`, or `tokio`.

pub mod cli;
pub mod media;
pub mod model;
pub mod payload;

#[cfg(test)]
mod tests;

pub use cli::{
    DeleteArgs, ListArgs, PublishArgs, StoryCommand, USAGE, parse_command, parse_delete,
    parse_list, parse_publish, resolve_session,
};
pub use media::{
    MAX_STORY_VIDEO_DURATION_MS, MAX_STORY_VIDEO_DURATION_SECS, MediaKind, SplitSegment,
    declared_mime_for_path, fallback_title, format_part_title, is_video_story_payload,
    media_kind_for_mime, over_limit_video_error, plan_video_splits, story_video_part_count,
};
pub use model::{PartLabel, StoredAssetMeta, StorySlideInput};
pub use payload::{
    build_batch_publish_output, build_delete_output, build_list_output, build_media_slide_body,
    build_story_output, build_text_story_body, validate_delete_target,
};
