//! The JSON answered for the dashboard routes.

use std::path::Path;

use serde_json::{Value, json};

use crate::check;
use crate::discover::{resolved_icon, resolved_kind, resolved_title};
use crate::error::Error;
use crate::model::{ActionRequest, Dashboard, UpsertRequest};

/// What a dashboard's command said: its stdout, its stderr, and whether it succeeded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ran {
    pub stdout: String,
    pub stderr: String,
    pub ok: bool,
}

/// `GET /dashboards`. One whose maker the reader may not read (`reads`) is listed as
/// [`withheld`] says.
pub fn list(root: &Path, dashboards: &[Dashboard], reads: impl Fn(&Dashboard) -> bool) -> Value {
    let items: Vec<Value> = dashboards
        .iter()
        .map(|d| {
            if reads(d) {
                summary(d)
            } else {
                withheld(&d.id)
            }
        })
        .collect();
    json!({
        "dashboards": items,
        "dir": root.to_string_lossy(),
    })
}

/// A dashboard to a reader who may not read its maker: that there is one of this id, so that
/// it writes no other over it, and nothing of what it says.
pub fn withheld(id: &str) -> Value {
    json!({ "id": id, "words_withheld": true })
}

/// One dashboard as it is listed.
pub fn summary(d: &Dashboard) -> Value {
    let kind = resolved_kind(&d.manifest, &d.source);
    json!({
        "id": d.id,
        "title": resolved_title(&d.id, &d.manifest, &d.source),
        "subtitle": d.manifest.subtitle.clone().unwrap_or_default(),
        "icon": resolved_icon(&d.manifest, kind),
        "kind": kind,
        "order": d.manifest.order.unwrap_or(1000),
        "refresh_interval_sec": d.manifest.refresh_interval_sec.unwrap_or(0),
        "updated_at": d.updated_at,
        "has_command": d.manifest.command.as_deref().is_some_and(|c| !c.trim().is_empty()),
        "has_action_command": d.manifest.action_command.as_deref().is_some_and(|c| !c.trim().is_empty()),
    })
}

/// `GET /dashboards/{id}`: the summary with its `html` or `spec`, given what its live
/// `command` said (`ran`, `None` when it has none) or why it could not be run.
pub fn dashboard(root: &Path, found: Dashboard, ran: Option<Result<Ran, String>>) -> Value {
    let kind = resolved_kind(&found.manifest, &found.source);
    let mut html_out: Option<String> = None;
    let mut spec_out: Option<Value> = found.manifest.spec.clone();
    let mut error_out: Option<String> = None;

    match ran {
        Some(Ok(Ran {
            stdout,
            stderr,
            ok: true,
        })) => {
            if kind == "html" {
                html_out = Some(stdout);
            } else {
                match serde_json::from_str::<Value>(&stdout) {
                    Ok(val) => spec_out = Some(val),
                    Err(e) => {
                        error_out = Some(format!(
                            "command returned invalid JSON: {e}{}",
                            if stderr.trim().is_empty() {
                                String::new()
                            } else {
                                format!(" ({})", stderr.trim())
                            }
                        ));
                    }
                }
            }
        }
        Some(Ok(Ran { stderr, .. })) => {
            error_out = Some(if stderr.trim().is_empty() {
                "dashboard command exited with non-zero status".to_string()
            } else {
                stderr.trim().to_string()
            });
        }
        Some(Err(why)) => error_out = Some(why),
        None => {}
    }

    if kind == "html" && html_out.is_none() {
        if let Some(inline) = found.manifest.html.clone() {
            html_out = Some(inline);
        } else {
            match std::fs::read_to_string(found.html_path(root)) {
                Ok(content) => html_out = Some(content),
                // Why its command gave no page says more than that there is no file either.
                Err(e) => {
                    error_out.get_or_insert_with(|| format!("could not read HTML file: {e}"));
                }
            }
        }
    }

    let mut body = summary(&found);
    if let Some(obj) = body.as_object_mut() {
        if let Some(html) = html_out {
            obj.insert("html".to_string(), Value::String(html));
        }
        if let Some(spec) = spec_out {
            obj.insert("spec".to_string(), spec);
        }
        if let Some(err) = error_out {
            obj.insert("error".to_string(), Value::String(err));
        }
        if let Some(cmd) = found.manifest.command {
            obj.insert("command".to_string(), Value::String(cmd));
        }
        if let Some(cmd) = found.manifest.action_command {
            obj.insert("action_command".to_string(), Value::String(cmd));
        }
    }
    body
}

/// `PUT /dashboards/{id}?validate_only=1`: whether the apps can draw the request's `spec`, with
/// every mistake in it at once (`path`, `code`, `message`, `hint`; a path begins at `$.spec`).
/// Nothing is written and no command is run, so what a `command` prints is checked by sending it
/// as the `spec`.
pub fn validation(req: &UpsertRequest) -> Result<Value, Error> {
    if req.kept_kind() != "native" {
        return Err(Error::bad("validate_only checks native dashboards only"));
    }
    let errors = check::mistakes(req.spec.as_ref());
    Ok(json!({ "valid": errors.is_empty(), "errors": errors }))
}

/// `POST /dashboards/{id}/action` on a dashboard without an `action_command`.
pub fn acknowledged(req: &ActionRequest) -> Value {
    json!({
        "ok": true,
        "action": req.action,
        "refresh": true,
        "message": "Action acknowledged (no action_command configured on dashboard).",
    })
}

/// The page an `action_command` answered with, when the apps can draw it: with its aliases put
/// right where the template rules take it too, else as it is, as a dashboard's own `spec` is sent.
fn opened_page(raw: &Value) -> Option<Value> {
    match pod_ui_v1::compile_check(&json!({ "spec": raw })) {
        Ok(definition) => Some(definition.spec),
        Err(_) => check::layout(raw).is_empty().then(|| raw.clone()),
    }
}

/// `POST /dashboards/{id}/action`, after its `action_command` ran.
///
/// When `action_command` exits 0 and prints a JSON object carrying a valid
/// native `spec` (e.g. `{"spec": {...}, "message"?: "..."}`), the validated
/// `spec` is passed through in the response for on-demand `drill_down` views.
/// Plain-text stdout continues to populate `message` with `refresh: true`.
pub fn action(req: &ActionRequest, ran: Ran) -> Value {
    let Ran { stdout, stderr, ok } = ran;
    let trimmed_out = stdout.trim().to_string();
    let mut drill_spec: Option<Value> = None;
    let mut custom_message: Option<String> = None;
    let mut refresh = true;

    if ok
        && trimmed_out.starts_with('{')
        && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&trimmed_out)
        && let Some(raw_spec) = obj.get("spec").filter(|v| v.is_object())
        && let Some(page) = opened_page(raw_spec)
    {
        drill_spec = Some(page);
        custom_message = Some(
            obj.get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned(),
        );
        refresh = obj.get("refresh").and_then(Value::as_bool).unwrap_or(false);
    }

    let message = if let Some(msg) = custom_message {
        msg
    } else if ok {
        if trimmed_out.is_empty() {
            format!("Ran {}", req.action)
        } else {
            trimmed_out.clone()
        }
    } else if !stderr.trim().is_empty() {
        stderr.trim().to_string()
    } else {
        format!("Action {} failed", req.action)
    };
    let mut out = json!({
        "ok": ok,
        "action": req.action,
        "stdout": trimmed_out,
        "stderr": stderr.trim(),
        "message": message,
        "refresh": refresh,
    });
    if let Some(spec) = drill_spec
        && let Some(map) = out.as_object_mut()
    {
        map.insert("spec".to_string(), spec);
    }
    out
}
