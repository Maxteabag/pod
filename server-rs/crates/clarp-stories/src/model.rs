//! Pure Stories domain models: stored assets and slides.

use serde::{Deserialize, Serialize};

use crate::media::MediaKind;

/// Sequential part label for a split video story (`Part index/count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartLabel {
    pub part_index: usize,
    pub part_count: usize,
}

/// Transport-free metadata of an already-stored media asset used to build a story slide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAssetMeta {
    pub asset_id: String,
    pub mime_type: String,
    pub source_name: String,
    pub bytes: u64,
    pub url: String,
    pub media_kind: MediaKind,
    pub duration_ms: Option<i64>,
}

/// Pure input for building one media slide's artifact request body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorySlideInput<'a> {
    pub raw_path: &'a str,
    pub asset: StoredAssetMeta,
    pub part_label: Option<PartLabel>,
}
