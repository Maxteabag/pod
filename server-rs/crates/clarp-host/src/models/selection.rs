//! Select a model for an agent's proactive checks from the same offers as the picker.

use clarp_backend::{agy_acp, catalogue};
use serde_json::Value;

use super::{ACP_EFFORTS, Shelf};

impl Shelf {
    /// The account cache can be keyed by name, and the picker appends compatibility
    /// rows even when the account did not list them. Use catalogue order for rank,
    /// and only the tool's own rows for availability and model-specific effort.
    pub(crate) fn strongest(&self, tool: &str, current: &str) -> Option<(String, String)> {
        let declared = catalogue::declared(tool);
        let ranked = declared["models"].as_array()?;
        let kept = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(cache) = kept.as_ref() else {
            return at_max(tool, current, ranked);
        };
        let provider = &cache.told["providers"][tool];
        if provider["availability"] == "unavailable" {
            return None;
        }
        let rows = provider["models"].as_array()?;
        // Prefer the CLI account list over any extra API-key models. The picker
        // appends the lower-priority sources in groups after the primary one.
        let source = &provider["source"]["kind"];
        if !matches!(
            source.as_str(),
            Some("cli_cache" | "cli_probe" | "api_probe")
        ) {
            return at_max(tool, current, rows);
        }
        let end = rows
            .iter()
            .position(|row| row["source"]["kind"] != *source)
            .unwrap_or(rows.len());
        let offered = &rows[..end];
        let key = declared["runs_through"].as_str().unwrap_or(tool);
        let remote = cache
            .remote
            .as_ref()
            .filter(|loaded| loaded.freshness == "fresh")
            .and_then(|loaded| loaded.value[key]["models"].as_array());
        let best = remote
            .into_iter()
            .flatten()
            .chain(ranked)
            .filter_map(|row| row["id"].as_str())
            .find(|id| {
                offered
                    .iter()
                    .filter_map(|row| row["id"].as_str())
                    .any(|offer| family(tool, offer) == family(tool, id))
            });
        at_max(tool, best.unwrap_or(current), offered).or_else(|| at_max(tool, current, rows))
    }

    /// A fixed fallback model must not be upgraded along with the agent's provider.
    pub(crate) fn highest_effort(&self, tool: &str, model: &str) -> Option<(String, String)> {
        let kept = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(rows) = kept
            .as_ref()
            .and_then(|k| k.told["providers"][tool]["models"].as_array())
            && !rows.is_empty()
        {
            return at_max(tool, model, rows);
        }
        at_max(tool, model, catalogue::declared(tool)["models"].as_array()?)
    }
}

fn family<'a>(tool: &str, id: &'a str) -> &'a str {
    if tool == agy_acp::ID
        && let Some((base, level)) = id.rsplit_once('-')
        && ACP_EFFORTS.contains(&level)
    {
        return base;
    }
    id
}

fn at_max(tool: &str, model: &str, rows: &[Value]) -> Option<(String, String)> {
    let model = family(tool, model.trim());
    if model.is_empty() {
        return None;
    }
    // ACP gives a thinking level folded into the id precedence over a separate
    // effort. Some families offer more levels than the generic flag accepts.
    if tool == agy_acp::ID {
        for level in ACP_EFFORTS.iter().rev() {
            let folded = format!("{model}-{level}");
            if rows.iter().any(|row| row["id"] == folded) {
                return Some((folded, (*level).to_owned()));
            }
        }
    }
    let row = rows.iter().find(|row| row["id"] == model)?;
    let supported = row["supported_efforts"].as_array();
    let highest = clarp_backend::efforts(tool).iter().rev().find(|level| {
        supported.is_none_or(|list| list.iter().any(|value| value.as_str() == Some(**level)))
    });
    Some((
        model.to_owned(),
        highest.copied().unwrap_or_default().to_owned(),
    ))
}
