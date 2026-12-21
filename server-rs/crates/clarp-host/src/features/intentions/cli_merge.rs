//! `pod-admin intention merge --target PARENT --source SRC1[,SRC2,...] [--summary "..."] [--note "..."]`
//!
//! Supports batch merging multiple sub-requirements or duplicates into one parent
//! intention while preserving and appending summary bullets by default.

use std::path::Path;

use clarp_intentions::model::{MergeIntentionsRequest, UpsertIntentionRequest};
use clarp_intentions::ops::{apply_merge_records, apply_upsert_record};
use clarp_intentions::store::{load_tracked_records, lock_store, save_tracked_records};
use serde_json::json;

use super::live::find_intention_view;
use crate::artifact_tool::parse;
use crate::edge::App;
use crate::tools::ToolAnswer;

pub(super) fn run(app: &App, root: &Path, actor: &str, rest: &[String], now_ms: i64) -> ToolAnswer {
    let parsed = match parse(
        rest,
        &["--source", "--sources", "--target", "--summary", "--note"],
        &[],
        &[],
    ) {
        Ok(p) => p,
        Err(why) => {
            return ToolAnswer::said(2, format!("pod-admin intention merge: {why}"));
        }
    };
    let raw_sources = parsed
        .option("--source")
        .or_else(|| parsed.option("--sources"));
    let source_ids: Vec<String> = raw_sources
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if source_ids.is_empty() {
        return ToolAnswer::said(
            2,
            "pod-admin intention merge: --source ID[,ID2,...] is required",
        );
    }
    let Some(target_id) = parsed.option("--target") else {
        return ToolAnswer::said(2, "pod-admin intention merge: --target is required");
    };
    let note = parsed.option("--note").map(str::to_string);
    let explicit_summary = parsed.option("--summary").map(str::to_string);
    let merged = {
        let _guard = lock_store();
        let mut records = load_tracked_records(root, now_ms);
        let mut resolved_target = target_id.to_string();
        let mut result = Ok(());
        for source_id in &source_ids {
            let req = MergeIntentionsRequest {
                source_id: source_id.clone(),
                target_id: resolved_target.clone(),
                actor: Some(actor.to_string()),
                note: note.clone(),
            };
            match apply_merge_records(&mut records, &req, now_ms) {
                Ok(target) => resolved_target = target,
                Err(why) => {
                    result = Err(why);
                    break;
                }
            }
        }
        result.and_then(|()| {
            if let Some(summary) = explicit_summary {
                apply_upsert_record(
                    &mut records,
                    &resolved_target,
                    UpsertIntentionRequest {
                        summary: Some(summary),
                        actor: Some(actor.to_string()),
                        ..UpsertIntentionRequest::default()
                    },
                    now_ms,
                )?;
            }
            save_tracked_records(root, &records).map(|()| resolved_target)
        })
    };
    match merged {
        Ok(target) => {
            for id in source_ids
                .iter()
                .map(String::as_str)
                .chain([target.as_str()])
            {
                app.hub
                    .publish(json!({"type": "intention-updated", "id": id}), now_ms);
            }
            match find_intention_view(app, &target) {
                Some(view) => ToolAnswer::printed(
                    0,
                    serde_json::to_string_pretty(&json!(view)).unwrap_or_default(),
                ),
                None => ToolAnswer::said(1, "merged intention could not be reloaded"),
            }
        }
        Err(why) => ToolAnswer::said(1, format!("pod-admin intention merge: {}", why.message())),
    }
}
