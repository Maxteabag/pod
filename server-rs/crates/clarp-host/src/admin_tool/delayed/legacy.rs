//! Timers armed by an older Linux Host stay with systemd. Inspect only the
//! timer and the exact argument vector, never a service's environment.
//! Legacy senders were names, without a stable identity. Flag them as
//! unverified and re-read the exact unit before cancelling it.
use crate::bound_privacy::Reader;

use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

use super::{App, ToolAnswer, preview};

const UNREAD: &str = "Some earlier Linux timers could not be read. Check systemctl --user list-timers before scheduling a replacement.";

fn suffix(key: &str) -> Option<&str> {
    key.strip_prefix("clarp-prompt-")
        .filter(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

async fn command(name: &str, args: &[&str]) -> Result<Vec<u8>, ()> {
    let mut child = crate::child::asynchronous(name);
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        child
            .args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;
    output.status.success().then_some(output.stdout).ok_or(())
}

fn prompt(start: &Value, tools: &Path, key: &str, due_ms: i64) -> Option<Value> {
    let [entry] = start["data"].as_array()?.as_slice() else {
        return None;
    };
    let exe = Path::new(entry[0].as_str()?);
    if exe != tools.join("pod-admin") && exe != tools.join("clarp-admin") {
        return None;
    }
    let args: Vec<_> = entry[1]
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    let [_, "prompt", "--to", to, "--text", text, tail @ ..] = args.as_slice() else {
        return None;
    };
    let mut rest = tail;
    let mut sender = None;
    let mut remote = false;
    let mut origin = None;
    while !rest.is_empty() {
        match rest {
            ["--scheduled-prompt", tail @ ..] => rest = tail,
            ["--from", from, tail @ ..] => {
                sender = Some(*from);
                rest = tail;
            }
            ["--server", _, tail @ ..] => {
                remote = true;
                rest = tail;
            }
            ["--origin", source, tail @ ..] => {
                origin = Some(*source);
                rest = tail;
            }
            _ => return None,
        }
    }
    Some(
        json!({"id":key, "due_ms":due_ms,"to":to,"preview":preview(text),
        "from":sender,"origin":origin,"remote":remote,"legacy":true,"sender_verified":false,"status":"pending","reason":null}),
    )
}

// A Linux install can have the systemctl executable without having
// a user service manager. Check for a user bus only after a failed read.
fn has_bus() -> bool {
    std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty())
        || std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| {
            let dir = Path::new(&dir);
            dir.join("bus").exists() || dir.join("systemd/private").exists()
        })
}

async fn timers() -> Result<Vec<(String, i64)>, ()> {
    if !cfg!(target_os = "linux") || clarp_child::which("systemctl").is_none() {
        return Ok(Vec::new());
    }
    let output = match command(
        "systemctl",
        &[
            "--user",
            "list-timers",
            "--all",
            "--output=json",
            "--no-pager",
            "clarp-prompt-*.timer",
        ],
    )
    .await
    {
        Ok(output) => output,
        Err(()) if !has_bus() => return Ok(Vec::new()),
        Err(()) => return Err(()),
    };
    let rows: Vec<Value> = serde_json::from_slice(&output).map_err(|_| ())?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let key = row["unit"].as_str()?.strip_suffix(".timer")?;
            suffix(key)?;
            let due = row["next"].as_i64()? / 1000;
            (due > 0).then(|| (key.to_string(), due))
        })
        .collect())
}

async fn read(key: &str, due: i64) -> Result<Value, ()> {
    let id = suffix(key).ok_or(())?;
    let path = format!("/org/freedesktop/systemd1/unit/clarp_2dprompt_2d{id}_2eservice");
    let data = command(
        "busctl",
        &[
            "--user",
            "--json=short",
            "get-property",
            "org.freedesktop.systemd1",
            &path,
            "org.freedesktop.systemd1.Service",
            "ExecStart",
        ],
    )
    .await?;
    let start: Value = serde_json::from_slice(&data).map_err(|_| ())?;
    let tools = crate::admin_tool::share_dir().join("tools");
    prompt(&start, &tools, key, due).ok_or(())
}

pub(super) async fn append(app: &App, by: &Reader, rows: &mut Vec<Value>) -> Option<&'static str> {
    let Ok(found) = timers().await else {
        return Some(UNREAD);
    };
    let mut warning = None;
    for (key, due) in found {
        match read(&key, due).await {
            Ok(mut row) => {
                if super::manage::legacy_allowed(app, by, &row) {
                    // Unknown senders cannot establish who owns the words.
                    if *by != Reader::Owner
                        && row["from"].as_str().and_then(|s| app.anyone(s)).is_none()
                    {
                        row["preview"] = Value::Null;
                    }
                    rows.push(row);
                }
            }
            Err(()) => warning = Some(UNREAD),
        }
    }
    warning
}

pub(super) async fn cancel(app: &App, by: &Reader, key: &str) -> ToolAnswer {
    let missing = || ToolAnswer::said(4, "Scheduled prompt not found");
    if suffix(key).is_none() {
        return missing();
    }
    let Ok(found) = timers().await else {
        return ToolAnswer::said(1, UNREAD);
    };
    let Some((_, due)) = found.into_iter().find(|(name, _)| name == key) else {
        return missing();
    };
    let Ok(row) = read(key, due).await else {
        return ToolAnswer::said(1, UNREAD);
    };
    if !super::manage::legacy_allowed(app, by, &row) {
        return missing();
    }
    if app.clock.now_ms() >= due
        || command("systemctl", &["--user", "stop", &format!("{key}.timer")])
            .await
            .is_err()
        || app.clock.now_ms() >= due
    {
        return ToolAnswer::said(
            4,
            "Cancellation was not confirmed. Check whether the message was delivered.",
        );
    }
    crate::admin_tool::activity::item(app, by, "prompt cancel legacy", None, Some(key)).await;
    if let Some(name) = row["from"].as_str() {
        super::changed(app, name);
    }
    crate::admin_tool::shown(&json!({"removed":key}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    #[test]
    fn legacy_timer_keeps_argument_boundaries_and_only_matches_the_installed_tool() {
        let key = "clarp-prompt-0123456789ab";
        let tools = Path::new("/opt/pod/tools");
        let exec = "/opt/pod/tools/pod-admin";
        let words = "first line\n --from another --server fake 💬";
        let start = json!({"data":[[exec,[exec,"prompt","--to","oak","--text",words,"--from","ivy"],false,0]]});
        let row = prompt(&start, tools, key, 12).unwrap();
        assert_eq!(row["from"], "ivy");
        assert_eq!(row["to"], "oak");
        assert_eq!(row["preview"], words);
        assert_eq!(row["remote"], false);
        let watcher = json!({"data":[[exec,[exec,"prompt","--to","oak","--text",words,"--scheduled-prompt","--origin","watcher"],false,0]]});
        let row = prompt(&watcher, tools, key, 12).unwrap();
        assert_eq!(row["origin"], "watcher");
        assert!(row["from"].is_null());
        assert!(prompt(&start, Path::new("/other/tools"), key, 12).is_none());
        assert!(suffix(key).is_some());
        for invalid in [
            "clarp-prompt-0123456789ab.timer",
            "clarp-prompt-*",
            "--all",
            "other",
        ] {
            assert!(suffix(invalid).is_none());
        }
    }
}
