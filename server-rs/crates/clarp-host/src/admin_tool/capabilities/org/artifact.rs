//! `pod-admin org artifact`: what is published in an organization, and what of this computer's
//! is shared with one.
//!
//! An artifact is named by the id it has there, or by the one it has here. Its revisions are
//! counted as the organization counts them.

use std::path::Path;

use axum::http::Method;
use serde_json::{Map, Value, json};

use super::super::{Ask, on_or_off, one_of, queried};
use super::{Caller, given, needed, numbers, org_of};
use crate::artifact_tool::{Parsed, extract_repeated, parse};
use crate::edge::{App, path_segment};
use crate::tools::{Save, Saved, ToolAnswer};

/// The fields of an artifact's text.
const WORDS: [(&str, &str); 5] = [
    ("--title", "title"),
    ("--summary", "summary"),
    ("--content", "content"),
    ("--content-type", "content_type"),
    ("--version-label", "version_label"),
];

pub(super) fn read(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    match verb {
        "list" => list(rest, caller),
        "show" | "revisions" => show(verb, rest, caller),
        "create" => create(rest, caller),
        "update" => update(rest, caller),
        "restore" => {
            let parsed = parse(rest, &["--org", "--revision"], &[], &["org_artifact_id"])?;
            needed(&parsed, "--revision")?;
            let body = numbers(&parsed, &[("--revision", "revision")])?;
            let path = format!("{}/restore", one(&parsed, caller)?);
            Ok(Ask::post(path, Value::Object(body)))
        }
        "download" => one(&download(rest)?, caller).map(Ask::get),
        "sharing" => sharing(rest, caller),
        "share" => share(rest, caller),
        "unshare" => {
            let parsed = parse(rest, &["--org"], &["--without-missing"], &["artifact_id"])?;
            let mut stop = Map::from_iter([("stop".to_owned(), json!(true))]);
            if parsed.flags.contains("--without-missing") {
                // Only of one that is on this computer something can be missing here.
                stop.insert("without_missing".to_owned(), json!(true));
                stop.extend(given(&parsed, &[("--org", "org_id")]));
            } else if parsed.option("--org").is_some() {
                // One that is not on this computer is known by its organization alone.
                return one(&parsed, caller).map(Ask::delete);
            }
            Ok(synced(&parsed, stop))
        }
        "discard" => {
            let parsed = parse(rest, &[], &[], &["artifact_id"])?;
            let id = &parsed.positional[0];
            let as_it_is = json!({ "expected_updated_at": (caller.changed_at)(id) });
            let path = format!("/artifacts/{}/discard", path_segment(id));
            Ok(Ask::post(path, as_it_is))
        }
        _ => sync(rest),
    }
}

/// When an artifact of this computer was changed last, 0 where there is none with this id.
pub(super) fn changed_at(app: &App, id: &str) -> i64 {
    let holder = crate::library::holder_of(app, id);
    let view = holder.map(|member| member.agent.view());
    let found = view.and_then(|view| Some(view.books.artifacts.get(id)?.updated_at));
    found.unwrap_or_default()
}

/// One artifact of an organization, as it stands in an address.
fn one(parsed: &Parsed, caller: &Caller<'_>) -> Result<String, String> {
    let org_id = org_of(parsed, caller)?;
    let id = path_segment(&parsed.positional[0]);
    Ok(format!("/orgs/{org_id}/artifacts/{id}"))
}

// ---- to read -----------------------------------------------------------------------------------

fn list(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let parsed = parse(rest, &["--org", "--query", "--scope", "--kind"], &[], &[])?;
    let path = format!("/orgs/{}/artifacts", org_of(&parsed, caller)?);
    let asked = [("q", "--query"), ("scope", "--scope"), ("kind", "--kind")];
    Ok(Ask::get(queried(
        &path,
        &asked.map(|(key, option)| (key, parsed.option(option))),
    )))
}

fn show(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let asked: &[(&str, &str)] = match verb {
        "show" => &[("revision", "--revision")],
        _ => &[("before", "--before"), ("limit", "--limit")],
    };
    let valued: Vec<&str> = asked
        .iter()
        .map(|(_, option)| *option)
        .chain(["--org"])
        .collect();
    let parsed = parse(rest, &valued, &[], &["org_artifact_id"])?;
    let mut query = Vec::new();
    for (key, option) in asked {
        numbers(&parsed, &[(option, "")])?;
        query.push((*key, parsed.option(option)));
    }
    let one = one(&parsed, caller)?;
    let path = if verb == "show" {
        one
    } else {
        format!("{one}/revisions")
    };
    Ok(Ask::get(queried(&path, &query)))
}

fn download(rest: &[String]) -> Result<Parsed, String> {
    let valued = ["--org", "--output", "--media"];
    let parsed = parse(rest, &valued, &["--all", "--force"], &["org_artifact_id"])?;
    one_of(&parsed, &["--media", "--all"])?;
    if needed(&parsed, "--output")? == "-" {
        return Err("argument --output: name a file or a folder".to_owned());
    }
    Ok(parsed)
}

/// What a download has the tool save, of the artifact at this address: the files lie with the
/// Host, and are written by whoever called the command. An older tool than this Host does not
/// know how, and ends with what is said here.
pub(super) fn to_save(rest: &[String], address: &str, artifact: &Value) -> ToolAnswer {
    let refused =
        |why: &str| ToolAnswer::said(1, format!("pod-admin org artifact download: {why}"));
    let parsed = match download(rest) {
        Ok(parsed) => parsed,
        Err(why) => return refused(&why),
    };
    let rows = artifact["files"].as_array().into_iter().flatten();
    let shown: Vec<&str> = rows.filter_map(|row| row["media_id"].as_str()).collect();
    let all = parsed.flags.contains("--all");
    let files = match (parsed.option("--media"), artifact["media_id"].as_str()) {
        _ if shown.is_empty() => {
            return refused(
                "it has no files. What it says is read with pod-admin org artifact show.",
            );
        }
        _ if all => shown,
        (Some(named), _) if shown.contains(&named) => vec![named],
        (Some(_), _) => {
            return refused(
                "it shows no file with this id. It shows those of files \
                                        in pod-admin org artifact show.",
            );
        }
        (None, Some(own)) => vec![own],
        (None, None) => {
            return refused(
                "it is a text that shows files, and no file itself. Say --all, or --media with \
                 the id of one of those in pod-admin org artifact show.",
            );
        }
    };
    let file = |media_id: &str| Saved {
        media_id: media_id.to_owned(),
        path: format!("{address}/media/{}", path_segment(media_id)),
        given_on: false,
    };
    ToolAnswer {
        save: Some(Box::new(Save {
            output: parsed.option("--output").unwrap_or_default().to_owned(),
            folder: all,
            force: parsed.flags.contains("--force"),
            files: files.into_iter().map(file).collect(),
            // An agent is told of the artifact that others wrote it. That holds for its files.
            note: artifact["note"].as_str().unwrap_or_default().to_owned(),
        })),
        ..refused("this tool is older than its Host and cannot save files. Nothing was saved.")
    }
}

// ---- to write ----------------------------------------------------------------------------------

/// The text a command line gives for an artifact, a file's among it.
fn words(parsed: &Parsed, caller: &Caller<'_>) -> Result<Map<String, Value>, String> {
    let mut body = given(parsed, &WORDS);
    if one_of(parsed, &["--content", "--file"])? == Some("--file") {
        let named = parsed.option("--file").unwrap_or_default();
        body.insert("content".to_owned(), json!((caller.file)(named)?));
        if let Some(kind) = kind_of(named).filter(|_| !body.contains_key("content_type")) {
            body.insert("content_type".to_owned(), json!(kind));
        }
    }
    Ok(body)
}

/// What kind of text a file holds, by its name, where that is not Markdown: what the
/// organization takes text for that nobody says the kind of.
pub(super) fn kind_of(name: &str) -> Option<&'static str> {
    let kind = Path::new(name).extension()?.to_str()?.to_lowercase();
    Some(match kind.as_str() {
        "html" | "htm" => "text/html",
        "csv" => "text/csv",
        "json" => "application/json",
        "txt" | "log" => "text/plain",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// The options that give a text, with these beside them.
fn valued<'a>(more: &[&'a str]) -> Vec<&'a str> {
    let words = WORDS.iter().map(|(option, _)| *option);
    words
        .chain(["--org", "--file"])
        .chain(more.iter().copied())
        .collect()
}

fn create(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let (with, rest) = extract_repeated(rest, "--with")?;
    let parsed = parse(&rest, &valued(&["--scope", "--role", "--room"]), &[], &[])?;
    let org_id = org_of(&parsed, caller)?;
    needed(&parsed, "--title")?;
    let mut body = words(&parsed, caller)?;
    if !body.contains_key("content") {
        return Err("one of --content, --file is required".to_owned());
    }
    body.extend(readers(&parsed, &with)?);
    Ok(Ask::post(
        format!("/orgs/{org_id}/artifacts"),
        Value::Object(body),
    ))
}

fn update(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let parsed = parse(rest, &valued(&["--revision"]), &[], &["org_artifact_id"])?;
    let one = one(&parsed, caller)?;
    let mut body = words(&parsed, caller)?;
    if body.is_empty() {
        return Err("say what to change".to_owned());
    }
    needed(&parsed, "--revision")?;
    body.extend(numbers(&parsed, &[("--revision", "expected_revision")])?);
    Ok(Ask::with(Method::PUT, one, Value::Object(body)))
}

// ---- who can read it ---------------------------------------------------------------------------

/// People as they are named to share with: `USER:view` or `USER:edit`.
fn people(named: &[String]) -> Result<Vec<Value>, String> {
    let one = |named: &String| {
        let (user_id, role) = named.rsplit_once(':')?;
        let known = !user_id.trim().is_empty() && matches!(role, "view" | "edit");
        known.then(|| json!({ "user_id": user_id.trim(), "role": role }))
    };
    let wrong =
        |named: &String| format!("argument --with: say USER:view or USER:edit, not {named}");
    named
        .iter()
        .map(|named| one(named).ok_or_else(|| wrong(named)))
        .collect()
}

/// For whom something new is.
fn readers(parsed: &Parsed, with: &[String]) -> Result<Map<String, Value>, String> {
    let mut body = given(
        parsed,
        &[("--scope", "scope"), ("--room", "source_room_id")],
    );
    if parsed.option("--role").is_some() {
        let role = parsed.choice("--role", &["view", "edit"], "view")?;
        body.insert("scope_role".to_owned(), json!(role));
    }
    if !with.is_empty() {
        body.insert("members".to_owned(), json!(people(with)?));
    }
    Ok(body)
}

/// `org artifact sharing`: who can read it, and with options who can from now on.
fn sharing(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let (with, rest) = extract_repeated(rest, "--with")?;
    let (without, rest) = extract_repeated(&rest, "--without")?;
    let valued = ["--org", "--scope", "--role"];
    let parsed = parse(&rest, &valued, &[], &["org_artifact_id"])?;
    let path = format!("{}/sharing", one(&parsed, caller)?);
    let mut body = readers(&parsed, &[])?;
    if !with.is_empty() {
        body.insert("with".to_owned(), json!(people(&with)?));
    }
    if !without.is_empty() {
        body.insert("without".to_owned(), json!(without));
    }
    if body.is_empty() {
        return Ok(Ask::get(path));
    }
    Ok(Ask::with(Method::PUT, path, Value::Object(body)))
}

// ---- what is shared from here ------------------------------------------------------------------

fn share(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let (with, rest) = extract_repeated(rest, "--with")?;
    let valued = ["--org", "--scope", "--role", "--room"];
    let parsed = parse(&rest, &valued, &["--no-auto"], &["artifact_id"])?;
    let org_id = parsed.option("--org").map(str::trim).or(caller.org_id);
    let Some(org_id) = org_id.filter(|org_id| !org_id.is_empty()) else {
        return Err("the following arguments are required: --org".to_owned());
    };
    let mut body = readers(&parsed, &with)?;
    body.insert("org_id".to_owned(), json!(org_id));
    let auto_push = !parsed.flags.contains("--no-auto");
    body.insert("auto_push".to_owned(), json!(auto_push));
    let id = path_segment(&parsed.positional[0]);
    Ok(Ask::post(
        format!("/artifacts/{id}/share-to-org"),
        Value::Object(body),
    ))
}

/// `org artifact sync`: sends a shared artifact as it is now. With `--auto` it says whether that
/// happens on its own from here on. Where two changes do not go together, `--over` has the one
/// from here stand and `--theirs` the one from there. With `--stop` it is shared no more.
fn sync(rest: &[String]) -> Result<Ask, String> {
    let flags = ["--over", "--theirs", "--stop"];
    let parsed = parse(rest, &["--org", "--auto"], &flags, &["artifact_id"])?;
    let mut body = given(&parsed, &[("--org", "org_id")]);
    if let Some(flag) = one_of(&parsed, &flags)? {
        body.insert(flag.trim_start_matches('-').to_owned(), json!(true));
    }
    if let Some(said) = parsed.option("--auto") {
        if parsed.flags.contains("--stop") {
            return Err("argument --auto: not allowed with argument --stop".to_owned());
        }
        body.insert("auto_push".to_owned(), json!(on_or_off("--auto", said)?));
    }
    Ok(synced(&parsed, body))
}

fn synced(parsed: &Parsed, body: Map<String, Value>) -> Ask {
    let id = path_segment(&parsed.positional[0]);
    Ask::post(format!("/artifacts/{id}/org-sync"), Value::Object(body))
}

/// Whether what is shared is not as it was asked to be: it was not sent, waits for somebody to
/// choose, or is shared or there still.
pub(super) fn fell_short(answer: &Value) -> bool {
    let sync = &answer["org_sync"];
    let waits = ["conflict", "stopping", "revoked"]
        .iter()
        .any(|state| sync["state"] == *state);
    // What an agent asked its owner for is with them.
    answer["asked"].is_null() && (waits || !sync["failed"].is_null() || answer["removed"] == false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
