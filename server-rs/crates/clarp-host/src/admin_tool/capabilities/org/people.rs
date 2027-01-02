//! `pod-admin org member`, `org profile`, `org dm` and `org call`: who is in an organization, what
//! the owner is called there, their chats with somebody that an agent of theirs is in, and the calls
//! in those.
//!
//! Nothing here writes to anybody as the owner, and nothing calls anybody.

use std::path::Path;

use axum::http::Method;
use serde_json::{Map, Value, json};

use super::super::{Ask, one_of, queried};
use super::artifact::kind_of;
use super::{Caller, given, lists, needed, numbers, org_of, terms};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::path_segment;
use crate::tools::{Save, Saved, ToolAnswer};

/// What an option gives, as it stands in an address.
fn named(parsed: &Parsed, option: &str) -> Result<String, String> {
    Ok(path_segment(needed(parsed, option)?.trim()))
}

/// Asks for a page of something. The options that count are whole numbers.
fn paged(
    parsed: &Parsed,
    path: &str,
    asked: &[(&str, &str)],
    count: &[&str],
) -> Result<Ask, String> {
    for option in count {
        numbers(parsed, &[(option, "")])?;
    }
    let asked = asked
        .iter()
        .map(|(key, option)| (*key, parsed.option(option)));
    Ok(Ask::get(queried(path, &asked.collect::<Vec<_>>())))
}

// ---- who is there ------------------------------------------------------------------------------

pub(super) fn member(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    if matches!(verb, "show" | "computers" | "sign-out") {
        let parsed = parse(rest, &["--org", "--user", "--computer"], &[], &[])?;
        let org_id = org_of(&parsed, caller)?;
        let member = format!("/orgs/{org_id}/members/{}", named(&parsed, "--user")?);
        return Ok(match verb {
            "show" => Ask::get(member),
            "computers" => Ask::get(format!("{member}/hosts")),
            _ => Ask::delete(format!("{member}/hosts/{}", named(&parsed, "--computer")?)),
        });
    }
    let valued = ["--org", "--query", "--after", "--limit"];
    let parsed = parse(rest, &valued, &[], &[])?;
    let members = format!("/orgs/{}/members", org_of(&parsed, caller)?);
    let asked = [("q", "--query"), ("after", "--after"), ("limit", "--limit")];
    paged(&parsed, &members, &asked, &["--limit"])
}

/// `org profile show`: what the owner is called there. `org profile set`: what they are called from
/// now on, say of themselves and are seen with.
pub(super) fn profile(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    if verb == "show" {
        let parsed = parse(rest, &["--org"], &[], &[])?;
        return Ok(Ask::get(format!(
            "/orgs/{}/profile",
            org_of(&parsed, caller)?
        )));
    }
    let valued = ["--org", "--name", "--bio", "--avatar"];
    let parsed = parse(rest, &valued, &["--no-avatar"], &[])?;
    let path = format!("/orgs/{}/profile", org_of(&parsed, caller)?);
    let mut body = given(&parsed, &[("--name", "display_name"), ("--bio", "bio")]);
    match one_of(&parsed, &["--avatar", "--no-avatar"])? {
        Some("--avatar") => {
            let photo = (caller.photo)(needed(&parsed, "--avatar")?)?;
            body.insert("avatar_base64".to_owned(), json!(photo));
        }
        Some(_) => {
            body.insert("remove_avatar".to_owned(), json!(true));
        }
        None => {}
    }
    if body.is_empty() {
        return Err("say what to change: --name, --bio, --avatar or --no-avatar".to_owned());
    }
    Ok(Ask::with(Method::PATCH, path, Value::Object(body)))
}

// ---- chats with somebody -----------------------------------------------------------------------

pub(super) fn dm(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    match verb {
        "list" => {
            let parsed = parse(rest, &["--org"], &[], &[])?;
            Ok(Ask::get(format!("/orgs/{}/dms", org_of(&parsed, caller)?)))
        }
        "open" => comes_in(rest, ("--with", "user_id"), caller),
        "invite" => comes_in(rest, ("--room", "room_id"), caller),
        "send" => send(rest, caller),
        "history" => {
            let valued = ["--org", "--room", "--before", "--after", "--limit"];
            let parsed = parse(rest, &valued, &[], &[])?;
            history(&parsed, &room_of(&parsed, caller)?)
        }
        "remove" => {
            let parsed = parse(rest, &["--org", "--room", "--session"], &[], &[])?;
            let body = given(&parsed, &[("--session", "session")]);
            Ok(Ask::post(
                format!("{}/leave", room_of(&parsed, caller)?),
                Value::Object(body),
            ))
        }
        _ => {
            let parsed = parse(rest, &["--org", "--room"], &["--here"], &[])?;
            let body = match parsed.flags.contains("--here") {
                true => json!({ "here": true }),
                false => json!({}),
            };
            Ok(Ask::post(
                format!("{}/{verb}", room_of(&parsed, caller)?),
                body,
            ))
        }
    }
}

/// A room of an organization, as it stands in an address.
fn room_of(parsed: &Parsed, caller: &Caller<'_>) -> Result<String, String> {
    let org_id = org_of(parsed, caller)?;
    Ok(format!("/orgs/{org_id}/rooms/{}", named(parsed, "--room")?))
}

/// What was said in this room: the last of it, or what comes before or after a message.
pub(super) fn history(parsed: &Parsed, room: &str) -> Result<Ask, String> {
    one_of(parsed, &["--before", "--after"])?;
    let asked = [
        ("before_seq", "--before"),
        ("after_seq", "--after"),
        ("limit", "--limit"),
    ];
    paged(
        parsed,
        &format!("{room}/history"),
        &asked,
        &["--before", "--after", "--limit"],
    )
}

/// Has the owner of an agent be asked whether it may come into this chat.
fn comes_in(
    rest: &[String],
    (which, key): (&str, &str),
    caller: &Caller<'_>,
) -> Result<Ask, String> {
    let valued = [
        "--org",
        which,
        "--session",
        "--wake",
        "--handles",
        "--brief",
        "--history",
    ];
    let parsed = parse(rest, &valued, &[], &[])?;
    let path = format!("/orgs/{}/dms", org_of(&parsed, caller)?);
    needed(&parsed, which)?;
    let mut body = given(&parsed, &[(which, key), ("--session", "session")]);
    body.extend(terms(&parsed)?);
    // Where it is not named, all of the chat is asked for.
    if parsed.option("--history").is_some() {
        let history = parsed.choice("--history", &["all", "new"], "all")?;
        body.insert("history".to_owned(), json!(history));
    }
    Ok(Ask::post(path, Value::Object(body)))
}

fn send(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let valued = [
        "--org",
        "--with",
        "--room",
        "--text",
        "--file",
        "--session",
        "--reply-to",
        "--mention",
        "--artifact",
    ];
    let parsed = parse(rest, &valued, &[], &[])?;
    let path = format!("/orgs/{}/dms/send", org_of(&parsed, caller)?);
    needed(&parsed, "--text")?;
    let Some(whom) = one_of(&parsed, &["--with", "--room"])? else {
        return Err("one of --with, --room is required".to_owned());
    };
    needed(&parsed, whom)?;
    let mut body = given(
        &parsed,
        &[
            ("--with", "user_id"),
            ("--room", "room_id"),
            ("--text", "text"),
            ("--session", "session"),
            ("--reply-to", "reply_to"),
        ],
    );
    body.extend(lists(
        &parsed,
        &[("--mention", "mentions"), ("--artifact", "artifacts")],
    ));
    if let Some(path) = parsed.option("--file") {
        body.insert("file".to_owned(), file(path, caller)?);
    }
    Ok(Ask::post(path, Value::Object(body)))
}

/// A text that goes with a message, by its own name: where it lies here is nobody's to know.
fn file(path: &str, caller: &Caller<'_>) -> Result<Value, String> {
    let name = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned());
    let mut file = Map::new();
    file.insert(
        "name".to_owned(),
        json!(name.unwrap_or_else(|| path.to_owned())),
    );
    file.insert("content".to_owned(), json!((caller.file)(path)?));
    file.extend(kind_of(path).map(|kind| ("content_type".to_owned(), json!(kind))));
    Ok(Value::Object(file))
}

// ---- calls -------------------------------------------------------------------------------------

/// What a call's recording is saved with.
fn recording(rest: &[String]) -> Result<Parsed, String> {
    let valued = ["--org", "--call", "--output", "--speaker"];
    let parsed = parse(rest, &valued, &["--force"], &[])?;
    if needed(&parsed, "--output")? == "-" {
        return Err("argument --output: name a file".to_owned());
    }
    Ok(parsed)
}

/// What was said in a call, as a file has it: Markdown, or piece by piece in JSON as
/// `org call transcript --format json` prints it.
fn written_down(path: &str, caller: &Caller<'_>) -> Result<Value, String> {
    let text = (caller.file)(path)?;
    let is_json = Path::new(path)
        .extension()
        .is_some_and(|kind| kind == "json");
    if !is_json {
        return Ok(json!({ "text": text }));
    }
    let read: Value =
        serde_json::from_str(&text).map_err(|why| format!("argument --file: {path}: {why}"))?;
    let pieces = match read {
        Value::Array(_) => read,
        mut read => read["segments"].take(),
    };
    if !pieces.is_array() {
        return Err(format!(
            "argument --file: {path} has no segments. Give a list of {{speaker, start_ms, end_ms, \
             text}}, or the text itself in a file that is no .json."
        ));
    }
    Ok(json!({ "segments": pieces }))
}

pub(super) fn call(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let valued: &[&str] = match verb {
        "list" => &["--org", "--room", "--before", "--limit"],
        "show" => &["--org", "--room", "--call"],
        "add-transcript" => &["--org", "--call", "--file"],
        "delete-recording" | "delete-transcript" => &["--org", "--call"],
        _ => &["--org", "--call", "--format"],
    };
    let parsed = match verb {
        "recording" => recording(rest)?,
        _ => parse(rest, valued, &[], &[])?,
    };
    if verb == "list" {
        let path = format!("{}/calls", room_of(&parsed, caller)?);
        return paged(
            &parsed,
            &path,
            &[("before", "--before"), ("limit", "--limit")],
            &["--limit"],
        );
    }
    let calls = format!("/orgs/{}/calls", org_of(&parsed, caller)?);
    let one = format!("{calls}/{}", named(&parsed, "--call")?);
    match verb {
        "show" => return paged(&parsed, &one, &[("room_id", "--room")], &[]),
        // Whether there is one the call says. The file is fetched after that ([`to_save`]).
        "recording" => return Ok(Ask::get(one)),
        "add-transcript" => {
            let text = written_down(needed(&parsed, "--file")?, caller)?;
            let path = format!("{one}/transcript");
            return Ok(Ask::with(Method::PUT, path, text));
        }
        "delete-recording" => return Ok(Ask::delete(format!("{one}/recording"))),
        "delete-transcript" => return Ok(Ask::delete(format!("{one}/transcript"))),
        _ => {}
    }
    parsed.choice("--format", &["md", "json"], "md")?;
    paged(
        &parsed,
        &format!("{one}/transcript"),
        &[("format", "--format")],
        &[],
    )
}

/// What the tool saves of the call at this address: its recording comes from the organization as it
/// is written, and no copy of it stays with the Host.
pub(super) fn to_save(rest: &[String], address: &str, answer: &Value) -> ToolAnswer {
    let refused = |why: &str| ToolAnswer::said(1, format!("pod-admin org call recording: {why}"));
    let parsed = match recording(rest) {
        Ok(parsed) => parsed,
        Err(why) => return refused(&why),
    };
    let call = &answer["call"];
    let is_ready = call["recording"]["state"] == "ready";
    if !is_ready {
        return refused(match call["recording"]["state"].as_str() {
            Some("processing") => "it is not ready yet. Try again in a moment.",
            Some("deleted") => "it was deleted.",
            Some("failed") => "there is none: it could not be saved.",
            _ if call.get("recording").is_none() => {
                "this organization's server needs an update before calls are recorded."
            }
            _ => "nothing was recorded of this call.",
        });
    }
    let speaker = [("speaker", parsed.option("--speaker"))];
    let file = Saved {
        media_id: call["call_id"].as_str().unwrap_or_default().to_owned(),
        path: queried(&format!("{address}/recording"), &speaker),
        given_on: true,
    };
    ToolAnswer {
        save: Some(Box::new(Save {
            output: parsed.option("--output").unwrap_or_default().to_owned(),
            folder: false,
            force: parsed.flags.contains("--force"),
            files: vec![file],
            note: String::new(),
        })),
        ..refused("this tool is older than its Host and cannot save files. Nothing was saved.")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
