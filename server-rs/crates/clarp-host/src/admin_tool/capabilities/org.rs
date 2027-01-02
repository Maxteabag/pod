//! `pod-admin org`: the organizations this computer belongs to, the agents that work for them, who
//! is there, their rooms and chats, what is published there, and the shield between a room and this
//! computer.
//!
//! Every step of it can be taken by an agent, without the user at a screen. Each command is one
//! request to a route of [`crate::org`], and who may do what is decided there.

use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use axum::http::Method;
use clarp_backend::SESSION_ENV;
use clarp_kernel::python::b64encode;
use serde_json::{Map, Value, json};

use super::{Ask, names, on_or_off, whose};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::{App, path_segment};
use crate::org::picture;
use crate::org::server::TEXT_MOST;
use crate::tools::{ToolAnswer, ToolCall};

mod artifact;
mod follow;
mod people;

/// The commands of this file, as they are typed.
pub(super) const COMMANDS: [&str; 57] = [
    "org list",
    "org join",
    "org leave",
    "org settings",
    "org pull",
    "org watch",
    "org subscribe",
    "org subscriptions",
    "org unsubscribe",
    "org subscription limit",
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
    "org room limit",
    "org member list",
    "org member show",
    "org member computers",
    "org member sign-out",
    "org profile show",
    "org profile set",
    "org dm list",
    "org dm open",
    "org dm send",
    "org dm history",
    "org dm invite",
    "org dm remove",
    "org dm stop",
    "org dm resume",
    "org call list",
    "org call show",
    "org call recording",
    "org call transcript",
    "org call add-transcript",
    "org call delete-recording",
    "org call delete-transcript",
    "org artifact list",
    "org artifact show",
    "org artifact create",
    "org artifact update",
    "org artifact revisions",
    "org artifact restore",
    "org artifact download",
    "org artifact sharing",
    "org artifact share",
    "org artifact unshare",
    "org artifact sync",
    "org artifact discard",
    "org shield status",
    "org shield test",
];

/// The commands here that have commands of their own.
pub(super) const GROUPS: [&str; 10] = [
    "org",
    "org artifact",
    "org call",
    "org dm",
    "org invite",
    "org member",
    "org profile",
    "org room",
    "org shield",
    "org subscription",
];

/// How long it is until something is asked again that has more to tell at once.
const SOON_MS: u64 = 100;

/// Who asks, and what their command line leaves to them.
struct Caller<'a> {
    /// The session of the agent that asks; empty where none does.
    session: &'a str,
    /// The organization it works for: the one it means where it names none.
    org_id: Option<&'a str>,
    /// For how many seconds the command has been running.
    waited: u64,
    /// What tells this command from every other one that was typed, however often it asks.
    called: &'a str,
    /// Reads a file where the command was called.
    file: &'a dyn Fn(&str) -> Result<String, String>,
    /// The same for a photo: answers the picture that is made of it, in base64.
    photo: &'a dyn Fn(&str) -> Result<String, String>,
    /// When the artifact with this id was changed last on this computer, 0 where none has it.
    changed_at: &'a dyn Fn(&str) -> i64,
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
    let waited = waited(app, &call);
    let called = format!("{}-{}", call.started_ms, call.ppid);
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        let file = |name: &str| text_of(&super::super::written_from(&call, name), name);
        let photo = |name: &str| picture_of(&super::super::written_from(&call, name), name);
        let changed_at = |id: &str| artifact::changed_at(&app, id);
        let caller = Caller {
            session: &session,
            org_id: org_id.as_deref(),
            waited,
            called: &called,
            file: &file,
            photo: &photo,
            changed_at: &changed_at,
        };
        read(command, &rest, &caller)
    })
    .await
    .unwrap_or_else(|why| Err(why.to_string()))
}

/// For how many seconds a command has been running.
fn waited(app: &App, call: &ToolCall) -> u64 {
    if call.started_ms <= 0 {
        return 0;
    }
    u64::try_from((app.clock.now_ms() - call.started_ms) / 1_000).unwrap_or(0)
}

/// A file that a command line names. `None`: it is longer than `most`. Only a file is read: what has
/// no end, or waits for somebody to write into it, would hold up this computer.
fn bytes_of(path: &Path, most: u64) -> std::io::Result<Option<Vec<u8>>> {
    let file = std::fs::File::options()
        .read(true)
        .custom_flags(nix::libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::other("this is no file"));
    }
    let mut bytes = Vec::new();
    file.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= most).then_some(bytes))
}

/// A file as text. One that is none goes there another way.
fn text_of(path: &Path, named: &str) -> Result<String, String> {
    let otherwise = |why: &str| {
        format!(
            "argument --file: {named} is {why}. Publish it as an artifact of yours first, and \
             then share that: pod-admin org artifact share ARTIFACT_ID"
        )
    };
    let read = bytes_of(path, TEXT_MOST as u64);
    let read = read.map_err(|why| format!("argument --file: {named}: {why}"))?;
    let bytes =
        read.ok_or_else(|| otherwise("longer than an organization's server takes as text"))?;
    String::from_utf8(bytes).map_err(|_| otherwise("not text"))
}

/// What is made of a photo for somebody's profile, in base64. A photo may be larger than a request
/// is, and what is made of it is not.
fn picture_of(path: &Path, named: &str) -> Result<String, String> {
    let read = bytes_of(path, picture::MOST_BYTES).map_err(|why| why.to_string());
    let made = read.and_then(|photo| {
        let photo = photo.ok_or_else(|| picture::too_large().message)?;
        picture::made(&photo).map_err(|why| why.message)
    });
    let made = made.map_err(|why| format!("argument --avatar: {named}: {why}"))?;
    Ok(b64encode(&made))
}

/// Whether a command that was carried out says that something is not as it was asked to be, which
/// is no success for a script: the shield let a case through, a room was halted on this computer
/// alone where all of it was to be, what was to be shared, or to be shared no more, is not, or a
/// change waits for the organization's server.
pub(super) fn fell_short(command: &str, answer: &Value) -> bool {
    match command {
        "org shield test" => answer["ok"] != true,
        "org room stop" | "org room resume" | "org dm stop" | "org dm resume" => {
            answer["room"].get("error").is_some()
        }
        "org artifact share" | "org artifact sync" | "org artifact unshare" => {
            artifact::fell_short(answer)
        }
        "org artifact update" => answer["sent"] == false,
        _ => false,
    }
}

/// What the tool does of a command, once the Host answered at this address, where that is more
/// than to print the answer: it saves files, or goes on. `None`: the answer is all there is to it.
pub(super) fn more(
    app: &App,
    call: &ToolCall,
    command: &str,
    rest: &[String],
    address: &str,
    (status, answer): (u16, &Value),
) -> Option<ToolAnswer> {
    let done = (200..300).contains(&status);
    match command {
        "org artifact download" if done => Some(artifact::to_save(rest, address, answer)),
        "org call recording" if done => Some(people::to_save(rest, address, answer)),
        "org watch" if done => Some(follow::watched(rest, waited(app, call), answer)),
        "org watch" => follow::tries_again(rest, waited(app, call), status),
        // There are cases that no model was asked about yet.
        "org shield test" if answer["running"] == true => Some(ToolAnswer::again(SOON_MS)),
        _ => None,
    }
}

fn read(command: &str, rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let mut words = command.split(' ').skip(1);
    match (words.next().unwrap_or_default(), words.next()) {
        ("room", Some(verb)) => room(verb, rest, caller),
        ("member", Some(verb)) => people::member(verb, rest, caller),
        ("profile", Some(verb)) => people::profile(verb, rest, caller),
        ("dm", Some(verb)) => people::dm(verb, rest, caller),
        ("call", Some(verb)) => people::call(verb, rest, caller),
        ("artifact", Some(verb)) => artifact::read(verb, rest, caller),
        ("shield", Some(verb)) => shield(verb, rest, caller),
        ("invite", _) => invite(rest, caller),
        ("settings", _) => settings(rest, caller),
        ("pull", _) => follow::pull(rest, caller),
        ("watch", _) => follow::watch(rest, caller),
        ("subscribe", _) => follow::subscribe(rest, caller),
        ("subscriptions", _) => follow::subscriptions(rest, caller),
        ("unsubscribe", _) => follow::unsubscribe(rest, caller),
        ("subscription", _) => follow::limit(rest, caller),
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

/// An option's whole number that has to be there, or `none`.
fn number_or_none(parsed: &Parsed, name: &str) -> Result<Value, String> {
    match needed(parsed, name)?.trim() {
        "none" => Ok(Value::Null),
        number => number
            .parse::<u32>()
            .map(|number| json!(number))
            .map_err(|_| format!("argument {name}: a whole number, or none")),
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
            let parsed = parse(rest, &["--org", "--agents"], &[], &[])?;
            // Never the one the caller happens to work for: this is for the whole computer.
            let org_id = path_segment(needed(&parsed, "--org")?.trim());
            let agents = parsed.option("--agents").map(path_segment);
            let agents = agents.map(|agents| format!("?agents={agents}"));
            let agents = agents.unwrap_or_default();
            Ok(Ask::delete(format!("/orgs/{org_id}{agents}")))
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

/// `org settings`: what the owner decides there and what holds now, or a change of it.
fn settings(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let valued = [
        "--org",
        "--contact-details",
        "--secrets",
        "--personal-agents-read",
        "--room-full-access",
        "--org-agents-reach-owner",
    ];
    let parsed = parse(rest, &valued, &[], &[])?;
    let path = format!("/orgs/{}/settings", org_of(&parsed, caller)?);
    let mut body = Map::new();
    if parsed.option("--contact-details").is_some() {
        let said = parsed.choice("--contact-details", &["scrub", "keep"], "scrub")?;
        body.insert("scrub_contact_info".to_owned(), json!(said == "scrub"));
    }
    if parsed.option("--secrets").is_some() {
        let said = parsed.choice("--secrets", &["scrub", "keep"], "scrub")?;
        body.insert("scrub_secrets".to_owned(), json!(said == "scrub"));
    }
    for (option, key) in [
        ("--personal-agents-read", "personal_agent_read"),
        ("--room-full-access", "room_full_access"),
        ("--org-agents-reach-owner", "org_agents_reach_owner"),
    ] {
        if let Some(said) = parsed.option(option) {
            let on = on_or_off(option, said)?;
            body.insert(key.to_owned(), json!(on));
        }
    }
    if body.is_empty() {
        return Ok(Ask::get(path));
    }
    Ok(Ask::with(Method::PATCH, path, Value::Object(body)))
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

/// What an agent is to sit in a room on.
fn terms(parsed: &Parsed) -> Result<Map<String, Value>, String> {
    let mut terms = given(parsed, &[("--brief", "brief")]);
    if parsed.option("--wake").is_some() {
        let wake = parsed.choice("--wake", &["mention", "every"], "mention")?;
        terms.insert("wake".to_owned(), json!(wake));
    }
    terms.extend(lists(parsed, &[("--handles", "handles")]));
    Ok(terms)
}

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
        "history" => (&["--org", "--room", "--before", "--after", "--limit"], &[]),
        "limit" => (&["--org", "--room", "--an-hour"], &[]),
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
        return people::history(&parsed, &room);
    }
    let mut body = given(&parsed, &[("--session", "session")]);
    match verb {
        "join" => body.extend(terms(&parsed)?),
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
        "limit" => {
            body.insert("an_hour".to_owned(), number_or_none(&parsed, "--an-hour")?);
        }
        _ => {}
    }
    Ok(Ask::post(format!("{room}/{verb}"), Value::Object(body)))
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
        body.insert("try".to_owned(), json!(caller.called));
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
