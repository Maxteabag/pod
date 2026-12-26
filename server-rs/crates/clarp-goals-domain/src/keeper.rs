//! Goal keeper receipt retention, ordering, and client receipt projection.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};

/// How many keeper receipts are retained per goal.
pub const RECEIPTS_PER_GOAL_CAP: usize = 200;

/// Maximum total keeper receipts kept across all goals in `fleet.db`.
pub const RECEIPTS_MAX_TOTAL: usize = 500;

/// Maximum retention age for keeper receipts (7 days in milliseconds).
pub const RECEIPTS_MAX_AGE_MS: i64 = 7 * 86_400_000;

/// Chunk size when pruning legacy excess receipts on load.
pub const RECEIPTS_PRUNE_CHUNK: usize = 500;

/// Default `next_work` wording recorded when a keeper marks a goal stalled.
pub const STALLED_NEXT_WORK: &str =
    "Waiting for the owner to resume it, or for the user to resume or close the goal.";

/// Detail recorded on a step claimed completed without supporting evidence.
pub const HELD_STEP_DETAIL: &str = "Completed claimed without evidence; left in progress";

/// Fields surfaced on a plan's newest keeper receipt in client responses.
pub const SHOWN_OF_A_RECEIPT: [&str; 10] = [
    "run_id",
    "outcome",
    "reason",
    "steps",
    "model",
    "input_tokens",
    "output_tokens",
    "duration_ms",
    "error",
    "created_at",
];

/// Deterministic sort key `(created_at, receipt_id)` for keeper receipts.
pub fn receipt_order_key(receipt: &Value) -> (i64, String) {
    let id = receipt["receipt_id"].as_str().unwrap_or_default();
    (receipt["created_at"].as_i64().unwrap_or(0), id.to_string())
}

/// Enforces per-goal (200), age (7-day), and global rolling (500-row) retention caps on
/// keeper receipts, returning the `receipt_id`s to delete from persistence.
pub fn prune_receipts(receipts: &mut BTreeMap<String, Vec<Value>>, now_ms: i64) -> Vec<String> {
    let mut let_go = Vec::new();
    for of_the_goal in receipts.values_mut() {
        of_the_goal.sort_by_key(receipt_order_key);
        let mut kept_rows = Vec::with_capacity(of_the_goal.len());
        for receipt in of_the_goal.drain(..) {
            let created_at = receipt["created_at"].as_i64().unwrap_or(0);
            let expired = created_at > 0 && now_ms.saturating_sub(created_at) > RECEIPTS_MAX_AGE_MS;
            if expired {
                if let Some(id) = receipt["receipt_id"].as_str()
                    && !id.is_empty()
                {
                    let_go.push(id.to_string());
                }
            } else {
                kept_rows.push(receipt);
            }
        }
        let over = kept_rows.len().saturating_sub(RECEIPTS_PER_GOAL_CAP);
        for old in kept_rows.drain(..over) {
            if let Some(id) = old["receipt_id"].as_str()
                && !id.is_empty()
            {
                let_go.push(id.to_string());
            }
        }
        *of_the_goal = kept_rows;
    }
    receipts.retain(|_, rows| !rows.is_empty());

    let total: usize = receipts.values().map(Vec::len).sum();
    if total > RECEIPTS_MAX_TOTAL {
        let mut ranked: Vec<(i64, String)> = Vec::with_capacity(total);
        for rows in receipts.values() {
            for receipt in rows {
                ranked.push(receipt_order_key(receipt));
            }
        }
        ranked.sort();
        let excess = total - RECEIPTS_MAX_TOTAL;
        let drop_ids: HashSet<String> = ranked
            .into_iter()
            .take(excess)
            .map(|(_, id)| id)
            .filter(|id| !id.is_empty())
            .collect();
        for rows in receipts.values_mut() {
            rows.retain(|receipt| {
                let id = receipt["receipt_id"].as_str().unwrap_or_default();
                !drop_ids.contains(id)
            });
        }
        receipts.retain(|_, rows| !rows.is_empty());
        let_go.extend(drop_ids);
    }
    let_go
}

/// Projects only the client-visible summary fields from a stored keeper receipt.
pub fn project_receipt_summary(receipt: &Value) -> Value {
    let mut out = Map::with_capacity(SHOWN_OF_A_RECEIPT.len());
    for key in SHOWN_OF_A_RECEIPT {
        out.insert(key.to_string(), receipt[key].clone());
    }
    Value::Object(out)
}
