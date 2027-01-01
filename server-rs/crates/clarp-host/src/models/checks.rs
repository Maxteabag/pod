//! A single-agent check needs only its own installed tool. In particular, the
//! Anthropic HTTP catalogue may list models this version of Claude Code refuses.
use std::process::Stdio;
use std::time::Duration;

use clarp_backend::catalogue;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use super::{Shelf, WITHIN, asked, discovery, located};

impl Shelf {
    /// This is an offer list, never an invocation with a user prompt. Do not
    /// start unrelated providers or wait for a full picker refresh.
    pub(crate) async fn check_list(&self, tool: &str, now: i64) -> Option<Vec<Value>> {
        let program = clarp_backend::program(tool).and_then(|name| located(&name))?;
        let at = crate::wire::to_the_second(now);
        let rows = match tool {
            "claude" => tokio::time::timeout(Duration::from_secs(8), claude(&program))
                .await
                .ok()
                .flatten()
                .unwrap_or_default(),
            "codex" => {
                let text = asked(&program, &["debug".into(), "models".into()], WITHIN)
                    .await
                    .filter(|(code, _)| *code == 0)
                    .map(|(_, out)| out)
                    .unwrap_or_default();
                codex(&text, &at)
            }
            clarp_backend::agy_acp::ID => {
                let version = asked(&program, &["--version".into()], WITHIN)
                    .await
                    .filter(|(code, _)| *code == 0)
                    .map(|(_, out)| out)
                    .unwrap_or_default();
                discovery::discover_agy_acp(
                    program,
                    crate::config::home(),
                    self.data_dir.clone(),
                    version,
                    at,
                    now,
                )
                .await
                .models
            }
            _ => return None,
        };
        Some(rows)
    }
}

async fn claude(program: &std::path::Path) -> Option<Vec<Value>> {
    let mut child = crate::child::asynchronous(program)
        .args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--strict-mcp-config",
            "--settings",
            r#"{"disableAllHooks":true}"#,
            "--disable-slash-commands",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let request = b"{\"type\":\"control_request\",\"request_id\":\"offers\",\"request\":{\"subtype\":\"initialize\"}}\n";
    child.stdin.take()?.write_all(request).await.ok()?;
    let output = child.wait_with_output().await.ok()?;
    for line in output.stdout.split(|byte| *byte == b'\n') {
        let Ok(event) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let reply = &event["response"];
        if event["type"] == "control_response"
            && reply["request_id"] == "offers"
            && reply["subtype"] == "success"
        {
            return Some(claude_offers(reply["response"]["models"].as_array()?));
        }
    }
    None
}

fn claude_offers(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .filter_map(|row| {
            if row["disabled"] == true
                || row["enabled"] == false
                || row["disabledReason"].is_string()
            {
                return None;
            }
            let alias = row["value"].as_str()?.trim();
            let id = row["resolvedModel"].as_str().unwrap_or(alias).trim();
            if id.is_empty() || id == "default" || id.starts_with('-') {
                return None;
            }
            let efforts = if row["supportsEffort"] == false {
                Value::Array(vec![])
            } else {
                row["supportedEffortLevels"].clone()
            };
            Some(json!({"id":id, "alias":alias, "supported_efforts":efforts}))
        })
        .collect()
}

fn codex(text: &str, at: &str) -> Vec<Value> {
    let mut models = catalogue::codex_models(text, at);
    // Codex describes maximum reasoning separately from modes that delegate
    // or keep a task running longer. Only the former is depth for one model.
    let raw: Value = serde_json::from_str(text).unwrap_or_default();
    for item in raw["models"].as_array().into_iter().flatten() {
        if item["visibility"] != "list" {
            continue;
        }
        let Some(model) = models.iter_mut().find(|m| m["id"] == item["slug"]) else {
            continue;
        };
        let Some(levels) = item["supported_reasoning_levels"].as_array() else {
            continue;
        };
        let allowed: Vec<_> = levels
            .iter()
            .filter(|level| {
                let description = level["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                !description.contains("automatic task delegation")
                    && !description.contains("long-running tasks")
            })
            .filter_map(|level| level["effort"].as_str().map(str::to_lowercase))
            .collect();
        model["supported_efforts"] = json!(allowed);
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_claude_excludes_upgrade_notices_and_preserves_per_model_levels() {
        let offered = claude_offers(&[
            json!({"value":"upgrade","disabled":true,"resolvedModel":"future"}),
            json!({"value":"alias","resolvedModel":"available","supportedEffortLevels":["low","high"]}),
        ]);
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0]["id"], "available");
        assert_eq!(offered[0]["supported_efforts"], json!(["low", "high"]));
    }

    #[test]
    fn account_descriptions_can_exclude_delegation_even_below_the_depth_ceiling() {
        let text = json!({"models":[{"slug":"sample","visibility":"list",
            "supported_reasoning_levels":[{"effort":"high","description":"More reasoning"},
                {"effort":"max","description":"Maximum reasoning with automatic task delegation"}]}]});
        assert_eq!(
            codex(&text.to_string(), "now")[0]["supported_efforts"],
            json!(["high"])
        );
    }
}
