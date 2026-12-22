//! Safe media source validation, dashboard asset resolution, and parsing for
//! `pod_ui_multimodal` blocks (`image`, `audio`, `video`).

use serde_json::Value;

use crate::json::{self, Object};

use super::{NativeDashboardAction, NativeDashboardBlock, opt_string};

/// Validates a media source URL/path for `image`, `audio`, and `video` blocks.
/// Allows `https://` URLs without credentials, dashboard-relative `assets/...`,
/// and Host-relative `/dashboards/{id}/assets/...` or `/media/...` paths.
pub(super) fn is_safe_media_src(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() || s.bytes().any(|b| b < 0x20 || b == 0x7f) || s.contains('\\') {
        return false;
    }
    let lower = s.to_ascii_lowercase();
    if lower.contains("%2e%2e") || lower.contains("%2f..") || lower.contains("..%2f") {
        return false;
    }
    if lower.starts_with("https://") {
        let rest = &s[8..];
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        return !authority.is_empty() && !authority.contains('@');
    }
    if s.starts_with("//") || s.contains(':') {
        return false;
    }
    let path_only = s.split(['?', '#']).next().unwrap_or(s);
    if path_only.split('/').any(|seg| seg == "..") {
        return false;
    }
    if let Some(rest) = path_only.strip_prefix("/dashboards/") {
        let Some((dash_id, tail)) = rest.split_once("/assets/") else {
            return false;
        };
        return !dash_id.is_empty()
            && dash_id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            && !tail.is_empty()
            && !tail.starts_with('/');
    }
    if let Some(rest) = path_only.strip_prefix("/media/") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    if let Some(rest) = path_only.strip_prefix("assets/") {
        return !rest.is_empty() && !rest.starts_with('/');
    }
    false
}

fn resolve_asset_src(src: &mut String, dashboard_id: &str) {
    if let Some(tail) = src.strip_prefix("assets/")
        && !tail.is_empty()
    {
        *src = format!("/dashboards/{dashboard_id}/assets/{tail}");
    }
}

fn resolve_action_assets(action: &mut NativeDashboardAction, dashboard_id: &str) {
    if let Some(spec) = action.spec.as_deref_mut() {
        spec.resolve_dashboard_assets(dashboard_id);
    }
}

pub(super) fn resolve_blocks_assets(blocks: &mut [NativeDashboardBlock], dashboard_id: &str) {
    for block in blocks {
        match block {
            NativeDashboardBlock::Image { src, action, .. } => {
                resolve_asset_src(src, dashboard_id);
                if let Some(act) = action {
                    resolve_action_assets(act, dashboard_id);
                }
            }
            NativeDashboardBlock::Audio { src, .. } => {
                resolve_asset_src(src, dashboard_id);
            }
            NativeDashboardBlock::Video { src, poster, .. } => {
                resolve_asset_src(src, dashboard_id);
                resolve_asset_src(poster, dashboard_id);
            }
            NativeDashboardBlock::Grid { blocks, .. }
            | NativeDashboardBlock::Disclosure { blocks, .. } => {
                resolve_blocks_assets(blocks, dashboard_id);
            }
            NativeDashboardBlock::Group { group, items, .. } => {
                resolve_blocks_assets(&mut group.blocks, dashboard_id);
                for item in items {
                    resolve_blocks_assets(&mut item.blocks, dashboard_id);
                }
            }
            NativeDashboardBlock::Hero {
                primary_action,
                secondary_action,
                ..
            } => {
                if let Some(a) = primary_action {
                    resolve_action_assets(&mut a.action, dashboard_id);
                }
                if let Some(a) = secondary_action {
                    resolve_action_assets(&mut a.action, dashboard_id);
                }
            }
            NativeDashboardBlock::List { items } | NativeDashboardBlock::Timeline { items } => {
                for item in items {
                    if let Some(act) = item.action.as_mut() {
                        resolve_action_assets(act, dashboard_id);
                    }
                }
            }
            NativeDashboardBlock::Actions { items } => {
                for item in items {
                    resolve_action_assets(&mut item.action, dashboard_id);
                }
            }
            _ => {}
        }
    }
}

fn parse_media_src(obj: &Object) -> Option<String> {
    let raw = opt_string(obj, "src").or_else(|| opt_string(obj, "url"))?;
    is_safe_media_src(&raw).then_some(raw)
}

pub(super) fn parse_image(
    obj: &Object,
    action: Option<NativeDashboardAction>,
) -> Option<NativeDashboardBlock> {
    let src = parse_media_src(obj)?;
    let aspect_ratio = obj
        .get("aspect_ratio")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v as f32);
    let height = obj
        .get("height")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v as f32);
    Some(NativeDashboardBlock::Image {
        src,
        alt: json::string(obj, "alt"),
        caption: json::string(obj, "caption"),
        aspect_ratio,
        height,
        action,
    })
}

pub(super) fn parse_audio(obj: &Object) -> Option<NativeDashboardBlock> {
    let src = parse_media_src(obj)?;
    let duration_sec = obj
        .get("duration_sec")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0);
    Some(NativeDashboardBlock::Audio {
        src,
        title: json::string(obj, "title"),
        subtitle: json::string(obj, "subtitle"),
        duration_sec,
    })
}

pub(super) fn parse_video(obj: &Object) -> Option<NativeDashboardBlock> {
    let src = parse_media_src(obj)?;
    let poster = opt_string(obj, "poster")
        .filter(|p| is_safe_media_src(p))
        .unwrap_or_default();
    let aspect_ratio = obj
        .get("aspect_ratio")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v as f32);
    Some(NativeDashboardBlock::Video {
        src,
        poster,
        title: json::string(obj, "title"),
        caption: json::string(obj, "caption"),
        aspect_ratio,
    })
}
