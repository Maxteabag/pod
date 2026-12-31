//! `pod-admin org`: the organizations this computer belongs to, the agents that work for them,
//! their rooms, what is published there, and the shield between a room and this computer.
//!
//! Every step of it can be taken by an agent, without the user at a screen. Each command is one
//! request to a route of [`crate::org`], and who may do what is decided there.

use std::path::Path;

use axum::http::Method;
use clarp_backend::SESSION_ENV;
use serde_json::{Map, Value, json};

use super::{Ask, names, on_or_off, one_of, queried, whose};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::{App, path_segment};
use crate::org::server::TEXT_MOST;
use crate::tools::ToolCall;

/// The commands of this file, as they are typed.
pub(super) const COMMANDS: [&str; 23] = [
    "org list",
    "org join",
    "org leave",
    "org invite create",
    "org bind",
    "org unbind",
    "org room list",
    "org room create",
    "org room join",
    "org room leave",
    "org room send",
    "org room history",
    "org room stop",
    "org room resume",
    "org artifact list",
    "org artifact show",
    "org artifact create",
    "org artifact update",
    "org artifact revisions",
    "org artifact share",
    "org artifact sync",
    "org shield status",
    "org shield test",
];

/// The commands here that have commands of their own.
pub(super) const GROUPS: [&str; 5] = [
    "org",
    "org artifact",
    "org invite",
    "org room",
    "org shield",
];

/// Who asks, and what their command line leaves to them.
struct Caller<'a> {
    /// The session of the agent that asks; empty where none does.
    session: &'a str,
    /// The organization it works for: the one it means where it names none.
    org_id: Option<&'a str>,
    /// Reads a file where the command was called.
    file: &'a dyn Fn(&str) -> Result<String, String>,
}

/// What a command line of this file asks. A file it names is read first, beside the runtime.
pub(super) async fn asked(
    app: &App,
    call: &ToolCall,
    command: &'static str,
    rest: &[String],
) -> Result<Ask, String> {
    let session = call.env.get(SESSION_ENV).map_or("", String::as_str);
    let session = session.trim().to_owned();
    let org_id = app
        .member(&session)
        .and_then(|agent| agent.record.org_id.clone());
    let (call, rest) = (call.clone(), rest.to_vec());
    tokio::task::spawn_blocking(move || {
        let file = |name: &str| text_of(&super::super::written_from(&call, name), name);
        let caller = Caller {
            session: &session,
            org_id: org_id.as_deref(),
            file: &file,
        };
        read(command, &rest, &caller)
    })
    .await
    .unwrap_or_else(|why| Err(why.to_string()))
}

/// A file as text. One that is none goes there another way.
fn text_of(path: &Path, named: &str) -> Result<String, String> {
    let unread = |why: std::io::Error| format!("argument --file: {named}: {why}");
    let size = std::fs::metadata(path).map_err(unread)?.len();
    let otherwise = |why: &str| {
        format!(
            "argument --file: {named} is {why}. Publish it as an artifact of yours first, and \
             then share that: pod-admin org artifact share ARTIFACT_ID"
        )
    };
    if size > TEXT_MOST as u64 {
        return Err(otherwise(
            "longer than an organization's server takes as text",
        ));
    }
    String::from_utf8(std::fs::read(path).map_err(unread)?).map_err(|_| otherwise("not text"))
}

/// Whether a command that was carried out says that something is not as it was asked to be, which
/// is no success for a script: the shield let a case through, or a room was halted on this
/// computer alone where all of it was to be.
pub(super) fn fell_short(command: &str, answer: &Value) -> bool {
    match command {
        "org shield test" => answer["ok"] != true,
        "org room stop" | "org room resume" => answer["room"].get("error").is_some(),
        _ => false,
    }
}

fn read(command: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let mut words = command.split(' ').skip(1);
    match (words.next().unwrap_or_default(), words.next()) {
        ("room", Some(verb)) => room(verb, rest, caller),
        ("artifact", Some(verb)) => artifact(verb, rest, caller),
        ("shield", Some(verb)) => shield(verb, rest, caller),
        ("invite", _) => invite(rest, caller),
        (verb, _) => membership(verb, rest, caller),
    }
}

/// The organization a command is about, as it stands in an address.
fn org_of(parsed: &Parsed, caller: &Caller<'_>) -> Result<String, String> {
    let named = parsed.option("--org").map(str::trim);
    named
        .or(caller.org_id)
        .filter(|org_id| !org_id.is_empty())
        .map(path_segment)
        .ok_or_else(|| {
            "the following arguments are required: --org (pod-admin org list names them)".to_owned()
        })
}

/// An option's text that has to be there.
fn needed<'a>(parsed: &'a Parsed, name: &str) -> Result<&'a str, String> {
    match parsed.option(name) {
        Some(given) if given.trim().is_empty() => Err(format!("argument {name}: is empty")),
        Some(given) => Ok(given),
        None => Err(format!("the following arguments are required: {name}")),
    }
}

/// The options that were given, under the names the routes have for them.
fn given(parsed: &Parsed, fields: &[(&str, &str)]) -> Map<String, Value> {
    let said = fields
        .iter()
        .filter_map(|(option, key)| Some(((*key).to_owned(), json!(parsed.option(option)?))));
    said.collect()
}

/// The lists that were given, under the names the routes have for them.
fn lists(parsed: &Parsed, fields: &[(&str, &str)]) -> Map<String, Value> {
    let said = fields.iter().filter_map(|(option, key)| {
        Some(((*key).to_owned(), json!(names(parsed.option(option)?))))
    });
    said.collect()
}

/// The whole numbers that were given, under the names the routes have for them.
fn numbers(parsed: &Parsed, fields: &[(&str, &str)]) -> Result<Map<String, Value>, String> {
    let mut said = Map::new();
    for (option, key) in fields {
        match parsed.whole(option)? {
            Some(number) if number < 0 => {
                return Err(format!("argument {option}: must not be negative"));
            }
            Some(number) => {
                said.insert((*key).to_owned(), json!(number));
            }
            None => {}
        }
    }
    Ok(said)
}

// ---- belonging to one --------------------------------------------------------------------------

fn membership(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    match verb {
        "list" => parse(rest, &[], &[], &[]).map(|_| Ask::get("/orgs")),
        "join" => {
            let valued = ["--url", "--token", "--org", "--host-name"];
            let parsed = parse(rest, &valued, &[], &["[link]"])?;
            let mut body = given(
                &parsed,
                &[
                    ("--url", "url"),
                    ("--token", "token"),
                    ("--org", "org_id"),
                    ("--host-name", "host_name"),
                ],
            );
            match parsed.positional.first() {
                Some(link) => {
                    body.insert("link".to_owned(), json!(link));
                }
                None => {
                    needed(&parsed, "--url")?;
                    needed(&parsed, "--token")?;
                }
            }
            Ok(Ask::post("/orgs", Value::Object(body)))
        }
        "leave" => {
            let parsed = parse(rest, &["--org"], &[], &[])?;
            // Never the one the caller happens to work for: this is for the whole computer.
            let org_id = path_segment(needed(&parsed, "--org")?.trim());
            Ok(Ask::delete(format!("/orgs/{org_id}")))
        }
        "bind" => {
            let parsed = parse(rest, &["--session", "--org"], &[], &[])?;
            let session = whose(parsed.option("--session"), caller.session)?;
            let org_id = needed(&parsed, "--org")?.trim();
            let body = json!({ "session": session, "org_id": org_id });
            Ok(Ask::post("/agent-org", body))
        }
        _ => {
            let parsed = parse(rest, &["--session"], &[], &[])?;
            let session = whose(parsed.option("--session"), caller.session)?;
            let body = json!({ "session": session, "org_id": null });
            Ok(Ask::post("/agent-org", body))
        }
    }
}

fn invite(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let valued = [
        "--org", "--email", "--name", "--role", "--groups", "--rooms", "--ttl",
    ];
    let parsed = parse(rest, &valued, &[], &[])?;
    let org_id = org_of(&parsed, caller)?;
    needed(&parsed, "--email")?;
    let mut body = given(
        &parsed,
        &[
            ("--email", "email"),
            ("--name", "display_name"),
            ("--role", "role"),
        ],
    );
    body.extend(lists(
        &parsed,
        &[("--groups", "groups"), ("--rooms", "room_ids")],
    ));
    body.extend(numbers(&parsed, &[("--ttl", "ttl_seconds")])?);
    Ok(Ask::post(
        format!("/orgs/{org_id}/invites"),
        Value::Object(body),
    ))
}

// ---- its rooms ---------------------------------------------------------------------------------

fn room(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let (valued, flags): (&[&str], &[&str]) = match verb {
        "list" => (&["--org"], &[]),
        "create" => (
            &[
                "--org",
                "--name",
                "--kind",
                "--group",
                "--members",
                "--guests",
                "--max-hops",
            ],
            &[],
        ),
        "join" => (
            &[
                "--org",
                "--room",
                "--session",
                "--wake",
                "--handles",
                "--brief",
            ],
            &[],
        ),
        "leave" => (&["--org", "--room", "--session"], &[]),
        "send" => (
            &[
                "--org",
                "--room",
                "--text",
                "--session",
                "--reply-to",
                "--mention",
                "--artifact",
            ],
            &[],
        ),
        "history" => (&["--org", "--room", "--after", "--limit"], &[]),
        _ => (&["--org", "--room"], &["--here"]),
    };
    let parsed = parse(rest, valued, flags, &[])?;
    let rooms = format!("/orgs/{}/rooms", org_of(&parsed, caller)?);
    if verb == "list" {
        return Ok(Ask::get(rooms));
    }
    if verb == "create" {
        needed(&parsed, "--name")?;
        let mut body = given(&parsed, &[("--name", "name"), ("--group", "group_slug")]);
        if parsed.option("--kind").is_some() {
            let kind = parsed.choice("--kind", &["group", "dm"], "group")?;
            body.insert("kind".to_owned(), json!(kind));
        }
        body.extend(lists(
            &parsed,
            &[
                ("--members", "member_user_ids"),
                ("--guests", "guest_user_ids"),
            ],
        ));
        body.extend(numbers(&parsed, &[("--max-hops", "max_hops")])?);
        return Ok(Ask::post(rooms, Value::Object(body)));
    }
    let room = format!(
        "{rooms}/{}",
        path_segment(needed(&parsed, "--room")?.trim())
    );
    if verb == "history" {
        numbers(&parsed, &[("--after", ""), ("--limit", "")])?;
        return Ok(Ask::get(queried(
            &format!("{room}/history"),
            &[
                ("after_seq", parsed.option("--after")),
                ("limit", parsed.option("--limit")),
            ],
        )));
    }
    let mut body = given(&parsed, &[("--session", "session")]);
    match verb {
        "join" => {
            if parsed.option("--wake").is_some() {
                let wake = parsed.choice("--wake", &["mention", "every"], "mention")?;
                body.insert("wake".to_owned(), json!(wake));
            }
            body.extend(given(&parsed, &[("--brief", "brief")]));
            body.extend(lists(&parsed, &[("--handles", "handles")]));
        }
        "send" => {
            needed(&parsed, "--text")?;
            body.extend(given(
                &parsed,
                &[("--text", "text"), ("--reply-to", "reply_to")],
            ));
            body.extend(lists(
                &parsed,
                &[("--mention", "mentions"), ("--artifact", "artifacts")],
            ));
        }
        "stop" | "resume" if parsed.flags.contains("--here") => {
            body.insert("here".to_owned(), json!(true));
        }
        _ => {}
    }
    Ok(Ask::post(format!("{room}/{verb}"), Value::Object(body)))
}

// ---- what is published there -------------------------------------------------------------------

/// The fields of an artifact's text.
const WORDS: [(&str, &str); 4] = [
    ("--title", "title"),
    ("--summary", "summary"),
    ("--content", "content"),
    ("--content-type", "content_type"),
];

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
fn kind_of(name: &str) -> Option<&'static str> {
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

fn artifact(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    match verb {
        "list" => {
            let parsed = parse(rest, &["--org", "--query", "--scope"], &[], &[])?;
            let path = format!("/orgs/{}/artifacts", org_of(&parsed, caller)?);
            Ok(Ask::get(queried(
                &path,
                &[
                    ("q", parsed.option("--query")),
                    ("scope", parsed.option("--scope")),
                ],
            )))
        }
        "show" | "revisions" => {
            let valued: &[&str] = match verb {
                "show" => &["--org", "--revision"],
                _ => &["--org"],
            };
            let parsed = parse(rest, valued, &[], &["org_artifact_id"])?;
            let one = one(&parsed, caller)?;
            if verb == "revisions" {
                return Ok(Ask::get(format!("{one}/revisions")));
            }
            numbers(&parsed, &[("--revision", "")])?;
            Ok(Ask::get(queried(
                &one,
                &[("revision", parsed.option("--revision"))],
            )))
        }
        "create" => {
            let valued = [
                "--org",
                "--title",
                "--summary",
                "--content",
                "--content-type",
                "--file",
                "--scope",
                "--room",
            ];
            let parsed = parse(rest, &valued, &[], &[])?;
            let org_id = org_of(&parsed, caller)?;
            needed(&parsed, "--title")?;
            let mut body = words(&parsed, caller)?;
            if !body.contains_key("content") {
                return Err("one of --content, --file is required".to_owned());
            }
            body.extend(given(
                &parsed,
                &[("--scope", "scope"), ("--room", "source_room_id")],
            ));
            Ok(Ask::post(
                format!("/orgs/{org_id}/artifacts"),
                Value::Object(body),
            ))
        }
        "update" => {
            let valued = [
                "--org",
                "--revision",
                "--title",
                "--summary",
                "--content",
                "--content-type",
                "--file",
            ];
            let parsed = parse(rest, &valued, &[], &["org_artifact_id"])?;
            let one = one(&parsed, caller)?;
            let mut body = words(&parsed, caller)?;
            if body.is_empty() {
                return Err("say what to change".to_owned());
            }
            needed(&parsed, "--revision")?;
            body.extend(numbers(&parsed, &[("--revision", "expected_revision")])?);
            Ok(Ask::with(Method::PUT, one, Value::Object(body)))
        }
        "share" => {
            let valued = ["--org", "--scope", "--room"];
            let parsed = parse(rest, &valued, &["--no-auto"], &["artifact_id"])?;
            let org_id = parsed.option("--org").map(str::trim).or(caller.org_id);
            let Some(org_id) = org_id.filter(|org_id| !org_id.is_empty()) else {
                return Err("the following arguments are required: --org".to_owned());
            };
            let mut body = given(
                &parsed,
                &[("--scope", "scope"), ("--room", "source_room_id")],
            );
            body.insert("org_id".to_owned(), json!(org_id));
            let auto_push = !parsed.flags.contains("--no-auto");
            body.insert("auto_push".to_owned(), json!(auto_push));
            let id = path_segment(&parsed.positional[0]);
            Ok(Ask::post(
                format!("/artifacts/{id}/share-to-org"),
                Value::Object(body),
            ))
        }
        _ => sync(rest),
    }
}

/// One artifact of an organization, as it stands in an address.
fn one(parsed: &Parsed, caller: &Caller<'_>) -> Result<String, String> {
    let org_id = org_of(parsed, caller)?;
    let id = path_segment(&parsed.positional[0]);
    Ok(format!("/orgs/{org_id}/artifacts/{id}"))
}

/// `org artifact sync`: sends a shared artifact as it is now. With `--auto` it says whether that
/// happens on its own from here on, with `--over` it replaces what somebody there wrote, and with
/// `--stop` it is shared no more.
fn sync(rest: &[String]) -> Result<Ask, String> {
    let flags = ["--over", "--stop"];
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
    let id = path_segment(&parsed.positional[0]);
    Ok(Ask::post(
        format!("/artifacts/{id}/org-sync"),
        Value::Object(body),
    ))
}

// ---- the shield --------------------------------------------------------------------------------

fn shield(verb: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    if verb == "status" {
        let parsed = parse(rest, &["--org"], &[], &[])?;
        let org_id = org_of(&parsed, caller)?;
        return Ok(Ask::get(format!("/orgs/{org_id}/shield")));
    }
    let valued = ["--org", "--session", "--cases"];
    let parsed = parse(rest, &valued, &["--live"], &[])?;
    let org_id = org_of(&parsed, caller)?;
    let mut body = lists(&parsed, &[("--cases", "cases")]);
    if parsed.flags.contains("--live") || parsed.option("--session").is_some() {
        let session = whose(parsed.option("--session"), caller.session)?;
        body.insert("session".to_owned(), json!(session));
    }
    Ok(Ask::post(
        format!("/orgs/{org_id}/shield/test"),
        Value::Object(body),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "org_tests.rs"]
mod tests;
