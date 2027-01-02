//! The commands of `pod-admin` for what was once the owner's alone: a Lockdown with its presets
//! and schedules, the modules, the answer to a question, the other Hosts, Audio Central, the
//! local bridge. An agent asks them in its own name, and their routes decide.

use axum::http::Method;
use serde_json::{Map, Value, json};

use super::{Ask, minutes, names, one_of, queried};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::path_segment;

/// The commands of this file, as they are typed.
pub(super) const COMMANDS: [&str; 38] = [
    "accounts usage",
    "accounts status",
    "accounts desk",
    "accounts enable-switching",
    "accounts disable-switching",
    "accounts summary",
    "accounts switch",
    "artifact-export",
    "audio-central status",
    "audio-central claim",
    "audio-central disconnect",
    "bridge status",
    "bridge disconnect",
    "decision answer",
    "host-activity",
    "lockdown status",
    "lockdown start",
    "lockdown extend",
    "lockdown unlock",
    "lockdown presets",
    "lockdown preset-add",
    "lockdown preset-edit",
    "lockdown preset-delete",
    "lockdown schedule-add",
    "lockdown schedule-edit",
    "lockdown schedule-delete",
    "lockdown notes",
    "lockdown note-add",
    "lockdown note-edit",
    "lockdown note-done",
    "lockdown note-delete",
    "modules enable",
    "modules disable",
    "modules janitor",
    "oracle meta-key",
    "peers snapshot",
    "playback-report",
    "proactive audit",
];

/// A status report has no unfinished sign-in tasks, device codes or login links.
pub(super) fn sign_ins(answer: &Value) -> Value {
    let mut rows = Vec::new();
    for row in answer["backends"].as_array().into_iter().flatten() {
        let mut fields = Map::new();
        for key in [
            "id",
            "name",
            "installed",
            "state",
            "logged_in",
            "can_login",
            "can_logout",
        ] {
            if let Some(value) = row.get(key) {
                fields.insert(key.to_owned(), value.clone());
            }
        }
        rows.push(fields);
    }
    json!({"backends":rows})
}

/// What a command line of this file asks. `own` is the caller's session, where it has one.
pub(super) fn asked(command: &str, rest: &[String], own: &str) -> Result<Ask, String> {
    if let Some(verb) = command.strip_prefix("lockdown ") {
        return match verb {
            "status" | "start" | "extend" | "unlock" => lockdown(verb, rest),
            _ if verb.starts_with("note") => note(verb, rest),
            _ => plan(verb, rest),
        };
    }
    match command {
        "decision answer" => answer(rest, own),
        "modules janitor" => janitor(rest),
        "proactive audit" => {
            let parsed = parse(rest, &["--limit"], &["--clear"], &[])?;
            Ok(match one_of(&parsed, &["--limit", "--clear"])? {
                Some("--clear") => Ask::delete("/proactive-audit"),
                _ => Ask::get(queried(
                    "/proactive-audit",
                    &[("limit", parsed.option("--limit"))],
                )),
            })
        }
        "playback-report" => {
            let parsed = parse(rest, &["--set"], &[], &["artifact_id"])?;
            Ok(Ask::with(
                Method::PUT,
                format!(
                    "/artifacts/{}/playback-progress",
                    path_segment(&parsed.positional[0])
                ),
                object(&parsed, "--set")?.ok_or("the following arguments are required: --set")?,
            ))
        }
        _ => plain(command, rest),
    }
}

/// The commands that are a route and at most its names.
fn plain(command: &str, rest: &[String]) -> Result<Ask, String> {
    let wanted: &[&str] = match command {
        "accounts switch" => &["provider", "alias"],
        "artifact-export" => &["artifact_id"],
        "audio-central claim" => &["claim_code", "central_url"],
        "modules enable" | "modules disable" => &["module_id"],
        "oracle meta-key" => &["api_key"],
        _ => &[],
    };
    let given = parse(rest, &[], &[], wanted)?.positional;
    let segment = || path_segment(&given[0]);
    Ok(match command {
        "accounts disable-switching" => Ask::post("/hotseat/switching", json!({"enabled":false})),
        "accounts usage" => Ask::get("/backend-usage"),
        "accounts status" | "accounts summary" => Ask::get("/backend-auth"),
        "accounts desk" => Ask::get("/hotseat/desk"),
        "accounts enable-switching" => Ask::post("/hotseat/switching", json!({"enabled":true})),
        "accounts switch" => Ask::post(
            "/hotseat/switch",
            json!({"provider":given[0],"alias":given[1]}),
        ),
        "artifact-export" => Ask::get(format!("/artifacts/{}/export", segment())),
        "audio-central status" => Ask::get("/audio-central/status"),
        "audio-central claim" => Ask::post(
            "/audio-central/claim",
            json!({ "claim_code": given[0], "central_url": given[1] }),
        ),
        "audio-central disconnect" => Ask::post("/audio-central/disconnect", json!({})),
        "bridge status" => Ask::get("/local-bridge/status"),
        "bridge disconnect" => Ask::post("/local-bridge/disconnect", json!({})),
        "modules enable" => Ask::post(format!("/modules/{}/enable", segment()), json!({})),
        "modules disable" => Ask::post(format!("/modules/{}/disable", segment()), json!({})),
        "oracle meta-key" => Ask::with(
            Method::PUT,
            "/oracle/muse-key",
            json!({ "api_key": given[0] }),
        ),
        "peers snapshot" => Ask::get("/peers/snapshot"),
        _ => Ask::get("/host/activity"),
    })
}

/// The JSON object an option carries, where it was given.
fn object(parsed: &Parsed, name: &str) -> Result<Option<Value>, String> {
    let Some(given) = parsed.option(name) else {
        return Ok(None);
    };
    serde_json::from_str::<Map<String, Value>>(given)
        .map(|fields| Some(Value::Object(fields)))
        .map_err(|why| format!("argument {name}: not a JSON object: {why}"))
}

/// The user's answer to a question, given for them by the agent that calls.
fn answer(rest: &[String], own: &str) -> Result<Ask, String> {
    let valued = ["--revision", "--answer", "--reason"];
    let parsed = parse(rest, &valued, &["--accept", "--reject"], &["decision_id"])?;
    let Some(revision) = parsed.whole("--revision")? else {
        return Err("the following arguments are required: --revision".to_owned());
    };
    let mut body = json!({ "expected_revision": revision });
    match one_of(&parsed, &["--accept", "--reject", "--answer"])? {
        Some("--accept") => body["choice"] = json!("accepted"),
        Some("--reject") => body["choice"] = json!("rejected"),
        Some(_) => body["answer"] = object(&parsed, "--answer")?.unwrap_or_default(),
        None => return Err("one of --accept, --reject, --answer is required".to_owned()),
    }
    if let Some(why) = parsed.option("--reason") {
        body["reason"] = json!(why);
    }
    if !own.is_empty() {
        body["on_behalf_session"] = json!(own);
    }
    let id = path_segment(&parsed.positional[0]);
    Ok(Ask::post(format!("/decisions/{id}/resolve"), body))
}

fn janitor(rest: &[String]) -> Result<Ask, String> {
    let parsed = parse(rest, &["--set"], &["--reset"], &["module_id", "janitor_id"])?;
    let (module, id) = (&parsed.positional[0], &parsed.positional[1]);
    let path = format!(
        "/modules/{}/janitors/{}",
        path_segment(module),
        path_segment(id)
    );
    match one_of(&parsed, &["--set", "--reset"])? {
        Some("--set") => {
            let fields = object(&parsed, "--set")?.unwrap_or_default();
            Ok(Ask::with(Method::PATCH, path, fields))
        }
        Some(_) => Ok(Ask::post(format!("{path}/reset"), json!({}))),
        None => Err("one of --set, --reset is required".to_owned()),
    }
}

fn lockdown(verb: &str, rest: &[String]) -> Result<Ask, String> {
    let valued: &[&str] = match verb {
        "start" => &["--minutes", "--label", "--allow", "--preset"],
        "extend" => &["--minutes"],
        _ => &[],
    };
    let parsed = parse(rest, valued, &[], &[])?;
    if verb == "status" {
        return Ok(Ask::get("/lockdown"));
    }
    if verb == "unlock" {
        return Ok(Ask::post("/lockdown/unlock", json!({})));
    }
    let Some(minutes) = minutes(&parsed, "--minutes")? else {
        return Err("the following arguments are required: --minutes".to_owned());
    };
    if verb == "extend" {
        return Ok(Ask::post(
            "/lockdown/extend",
            json!({ "add_minutes": minutes }),
        ));
    }
    let mut body = json!({ "duration_minutes": minutes });
    if let Some(label) = parsed.option("--label") {
        body["label"] = json!(label);
    }
    if let Some(preset) = parsed.option("--preset") {
        body["preset_id"] = json!(preset);
    }
    if let Some(allowed) = parsed.option("--allow") {
        body["allowed_sessions"] = json!(names(allowed));
    }
    Ok(Ask::post("/lockdown/start", body))
}

fn note(verb: &str, rest: &[String]) -> Result<Ask, String> {
    let (flags, wanted): (&[&str], &[&str]) = match verb {
        "notes" => (&[], &[]),
        "note-add" => (&[], &["text"]),
        "note-edit" => (&[], &["note_id", "text"]),
        "note-done" => (&["--undo"], &["note_id"]),
        _ => (&[], &["note_id"]),
    };
    let parsed = parse(rest, &[], flags, wanted)?;
    let given = &parsed.positional;
    let one = || format!("/lockdown/notes/{}", path_segment(&given[0]));
    Ok(match verb {
        "notes" => Ask::get("/lockdown/notes"),
        "note-add" => Ask::post("/lockdown/notes", json!({ "text": given[0] })),
        "note-edit" => Ask::with(Method::PATCH, one(), json!({ "text": given[1] })),
        "note-done" => {
            let processed = !parsed.flags.contains("--undo");
            Ask::with(Method::PATCH, one(), json!({ "processed": processed }))
        }
        _ => Ask::delete(one()),
    })
}

/// The presets and the schedules of a Lockdown: added whole, changed in the parts named.
fn plan(verb: &str, rest: &[String]) -> Result<Ask, String> {
    if verb == "presets" {
        return parse(rest, &[], &[], &[]).map(|_| Ask::get("/lockdown/presets"));
    }
    let (kind, act) = verb.split_once('-').unwrap_or((verb, ""));
    let at = format!("/lockdown/{kind}s");
    let id = if kind == "preset" {
        "preset_id"
    } else {
        "schedule_id"
    };
    if act == "delete" {
        let parsed = parse(rest, &[], &[], &[id])?;
        let one = path_segment(&parsed.positional[0]);
        return Ok(Ask::delete(format!("{at}/{one}")));
    }
    let adds = act == "add";
    let (valued, flags): (&[&str], &[&str]) = if kind == "preset" {
        (&["--name", "--description", "--allow", "--minutes"], &[])
    } else {
        (
            &["--name", "--days", "--start", "--end", "--timezone"],
            &["--enable", "--disable"],
        )
    };
    let wanted: &[&str] = if adds { &[] } else { &[id] };
    let parsed = parse(rest, valued, flags, wanted)?;
    let mut body = Map::new();
    for (option, key) in [
        ("--name", "name"),
        ("--description", "description"),
        ("--start", "start_time"),
        ("--end", "end_time"),
        ("--timezone", "timezone"),
    ] {
        if let Some(said) = parsed.option(option) {
            body.insert(key.to_owned(), json!(said));
        }
    }
    if let Some(allowed) = parsed.option("--allow") {
        body.insert("allowed_sessions".to_owned(), json!(names(allowed)));
    }
    if let Some(minutes) = minutes(&parsed, "--minutes")? {
        body.insert("default_duration_mins".to_owned(), json!(minutes));
    }
    if let Some(days) = parsed.option("--days") {
        let days: Result<Vec<u8>, _> = names(days).into_iter().map(str::parse).collect();
        let days = days.map_err(|_| "argument --days: 1 (Monday) to 7, as 1,2,5".to_owned())?;
        body.insert("days".to_owned(), json!(days));
    }
    if let Some(flag) = one_of(&parsed, &["--enable", "--disable"])? {
        body.insert("enabled".to_owned(), json!(flag == "--enable"));
    }
    if !adds {
        if body.is_empty() {
            return Err("say what to change".to_owned());
        }
        let one = path_segment(&parsed.positional[0]);
        let path = format!("{at}/{one}");
        return Ok(Ask::with(Method::PATCH, path, Value::Object(body)));
    }
    let needed: &[(&str, &str)] = if kind == "preset" {
        &[("--name", "name")]
    } else {
        &[
            ("--days", "days"),
            ("--start", "start_time"),
            ("--end", "end_time"),
        ]
    };
    let missing: Vec<&str> = needed
        .iter()
        .filter(|(_, key)| !body.contains_key(*key))
        .map(|(option, _)| *option)
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "the following arguments are required: {}",
            missing.join(", ")
        ));
    }
    Ok(Ask::post(at, Value::Object(body)))
}
