//! The research worker has no native tools, settings, MCP, Host token or API keys.
//! Only a subscription login may be linked into its otherwise empty profile.
use super::{Scratch, a_place, run_with};
use clarp_backend::Reading;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub(crate) async fn ask(shim: &Path, question: &Reading) -> Result<String, String> {
    let login = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".claude")))
        .ok_or("missing subscription home")?
        .join(".credentials.json");
    let raw = tokio::fs::read(&login)
        .await
        .map_err(|_| "missing subscription")?;
    let credentials: Value = serde_json::from_slice(&raw).map_err(|_| "invalid subscription")?;
    let oauth = &credentials["claudeAiOauth"];
    if !matches!(
        oauth["subscriptionType"].as_str(),
        Some("pro" | "max" | "team" | "enterprise")
    ) || oauth["accessToken"].as_str().is_none_or(str::is_empty)
    {
        return Err("Claude subscription required".into());
    }
    let scratch = Scratch(a_place("fluid-reader").map_err(|e| e.words())?);
    tokio::fs::symlink(login, scratch.0.join(".credentials.json"))
        .await
        .map_err(|_| "could not isolate subscription")?;
    let mut launch = clarp_backend::by_id("claude")
        .and_then(|cli| cli.reads(question))
        .ok_or("no isolated reader")?
        .launch;
    if question.read_dir.is_some()
        || !launch.args.windows(2).any(|a| a == ["--tools", ""])
        || !launch.args.iter().any(|a| a == "--strict-mcp-config")
    {
        return Err("unsafe reader configuration".into());
    }
    launch
        .args
        .extend(["--safe-mode", "--output-format", "json"].map(str::to_owned));
    let home = scratch.0.to_string_lossy().into_owned();
    launch.env = vec![
        ("HOME".into(), home.clone()),
        ("CLAUDE_CONFIG_DIR".into(), home),
        (
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC".into(),
            "1".into(),
        ),
    ];
    let printed = run_with(
        shim,
        &launch,
        &scratch.0,
        Duration::from_secs(45),
        Some(&["PATH", "LANG"]),
        ("claude", &question.asked),
    )
    .await
    .map_err(|_| "subscription reader failed")?;
    let response: Value = serde_json::from_str(&printed).map_err(|_| "invalid CLI response")?;
    if response["is_error"] == true {
        return Err("subscription reader refused".into());
    }
    response["result"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "no answer".into())
}
