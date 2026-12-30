//! The `pod-admin` commands that are answered by a route of the Host.
//!
//! Each command here is one request ([`Ask`]) to a route the apps use too, asked in the
//! caller's own name ([`crate::edge::own_ask`]). What an agent may do is therefore decided in
//! one place: a command can do nothing its route refuses, and what the route leaves out for a
//! reader is left out here. What was once the owner's alone is in `capabilities/host.rs`.

use axum::http::Method;
use clarp_backend::SESSION_ENV;
use serde_json::{Map, Value, json};

use super::{refused_by_host, shown, usage_of};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::{App, own_ask, path_segment};
use crate::tools::{ToolAnswer, ToolCall};

mod host;

/// The commands of this file, as they are typed.
const COMMANDS: [&str; 29] = [
    "agent branch",
    "agent rename",
    "agent mute",
    "agent snooze",
    "agent archived",
    "agent cost",
    "agent diff",
    "agent tools",
    "agent proactive",
    "chats list",
    "chats show",
    "chats new",
    "chats restore",
    "chats delete",
    "coordination show",
    "coordination set",
    "decision snooze",
    "modules list",
    "modules show",
    "notifications show",
    "notifications set",
    "persona list",
    "persona edit",
    "persona delete",
    "picture delete",
    "playback-history",
    "proactive settings",
    "recording delete",
    "schedule edit",
];

/// The commands that have commands of their own and none beside those of this file.
const GROUPS: [&str; 11] = [
    "audio-central",
    "bridge",
    "chats",
    "coordination",
    "decision",
    "lockdown",
    "modules",
    "notifications",
    "picture",
    "proactive",
    "recording",
];

/// Every command here: those of this file, and those of [`host`].
fn commands() -> impl Iterator<Item = &'static str> {
    COMMANDS.into_iter().chain(host::COMMANDS)
}

/// Where the personas are told: beside the agents.
const PERSONAS: &str = "/agents/snapshot?include_archived=0";

/// What a command asks of the Host.
#[derive(Debug, PartialEq)]
struct Ask {
    method: Method,
    path: String,
    body: Option<Value>,
}

impl Ask {
    fn get(path: impl Into<String>) -> Self {
        Self {
            method: Method::GET,
            path: path.into(),
            body: None,
        }
    }

    fn with(method: Method, path: impl Into<String>, body: Value) -> Self {
        Self {
            method,
            path: path.into(),
            body: Some(body),
        }
    }

    fn post(path: impl Into<String>, body: Value) -> Self {
        Self::with(Method::POST, path, body)
    }

    fn delete(path: impl Into<String>) -> Self {
        Self {
            method: Method::DELETE,
            path: path.into(),
            body: None,
        }
    }
}

/// `path` with the parts of a query that were given.
fn queried(path: &str, given: &[(&str, Option<&str>)]) -> String {
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in given {
        if let Some(value) = value {
            query.append_pair(key, value);
        }
    }
    match query.finish() {
        query if query.is_empty() => path.to_owned(),
        query => format!("{path}?{query}"),
    }
}

/// Runs the command where it is one of this file's. `None`: it is another's.
pub(super) async fn run(app: &App, call: &ToolCall, owner_token: bool) -> Option<ToolAnswer> {
    let argv = &call.argv;
    let command = commands().find(|command| {
        let words = command.split(' ');
        argv.len() >= words.clone().count() && words.zip(argv).all(|(word, arg)| word == arg)
    });
    let Some(command) = command else {
        let group = GROUPS
            .into_iter()
            .find(|group| argv.first().is_some_and(|first| first == group))?;
        return Some(not_of(group, argv.get(1).map(String::as_str)));
    };
    let rest = &argv[command.split(' ').count()..];
    let own = call.env.get(SESSION_ENV).map_or("", String::as_str).trim();
    let asked = if command == "persona edit" {
        persona_edit(app, call, owner_token, rest).await
    } else {
        asked(command, rest, own, app.clock.now_ms())
    };
    let ask = match asked {
        Ok(ask) => ask,
        Err(why) => return Some(misread(command, &why)),
    };
    let (status, answer) = own_ask(app, call, owner_token, ask.method, &ask.path, ask.body).await;
    if !(200..300).contains(&status) {
        return Some(refused_by_host(status, &answer));
    }
    Some(match command {
        "persona list" => shown(&answer["personas"]),
        "coordination show" => shown(&coordination_of(&answer)),
        _ => shown(&answer),
    })
}

/// What a command line that cannot be read is told: how the command is used, and why.
fn misread(command: &str, why: &str) -> ToolAnswer {
    let usage = usage_of(command).map_or("", |(_, usage)| usage);
    ToolAnswer::said(2, format!("{usage}\npod-admin {command}: error: {why}"))
}

fn not_of(group: &str, asked: Option<&str>) -> ToolAnswer {
    match asked {
        Some(other) => misread(group, &format!("no such command: '{other}'")),
        None => misread(group, "a command is required"),
    }
}

/// The one of these flags that was given; more than one is refused.
fn one_of<'a>(parsed: &Parsed, flags: &[&'a str]) -> Result<Option<&'a str>, String> {
    let mut given = flags
        .iter()
        .copied()
        .filter(|flag| parsed.flags.contains(*flag) || parsed.option(flag).is_some());
    let first = given.next();
    match given.next() {
        Some(second) => Err(format!(
            "argument {second}: not allowed with argument {}",
            first.unwrap_or_default()
        )),
        None => Ok(first),
    }
}

fn on_or_off(what: &str, said: &str) -> Result<bool, String> {
    match said {
        "on" => Ok(true),
        "off" => Ok(false),
        other => Err(format!(
            "argument {what}: invalid choice: '{other}' (choose from 'on', 'off')"
        )),
    }
}

/// The agent named, or the caller itself where none is.
fn whose<'a>(named: Option<&'a str>, own: &'a str) -> Result<&'a str, String> {
    let session = named.map_or(own, str::trim);
    if session.is_empty() {
        return Err("no session: say which agent".to_owned());
    }
    Ok(session)
}

fn minutes(parsed: &Parsed, name: &str) -> Result<Option<i64>, String> {
    match parsed.whole(name)? {
        Some(minutes) if minutes < 1 => Err(format!("argument {name}: must be 1 or more")),
        minutes => Ok(minutes),
    }
}

/// The names in a list with commas between them.
fn names(list: &str) -> Vec<&str> {
    list.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

/// What a command line asks. `own` is the caller's session, where it has one.
fn asked(command: &str, rest: &[String], own: &str, now_ms: i64) -> Result<Ask, String> {
    if host::COMMANDS.contains(&command) {
        return host::asked(command, rest, own);
    }
    match command.split_once(' ') {
        Some(("agent", verb)) => agent(verb, rest, own, now_ms),
        Some(("chats", verb)) => chats(verb, rest, own),
        Some(("coordination", verb)) => coordination(verb, rest),
        Some(("notifications" | "proactive", _)) => settings(command, rest),
        _ => other(command, rest),
    }
}

fn agent(verb: &str, rest: &[String], own: &str, now_ms: i64) -> Result<Ask, String> {
    match verb {
        "branch" => {
            let valued = ["--message", "--name"];
            let parsed = parse(rest, &valued, &["--full-history"], &["[session]"])?;
            let session = whose(parsed.positional.first().map(String::as_str), own)?;
            let mut body = Map::new();
            if let Some(message) = parsed.option("--message") {
                body.insert("message_id".to_owned(), json!(message));
            }
            if let Some(name) = parsed.option("--name") {
                body.insert("name".to_owned(), json!(name));
            }
            if parsed.flags.contains("--full-history") {
                if parsed.option("--message").is_some() {
                    return Err(
                        "argument --message: not allowed with argument --full-history".to_owned(),
                    );
                }
                body.insert("full_history".to_owned(), json!(true));
            }
            let path = format!("/agents/{}/branch", path_segment(session));
            Ok(Ask::post(path, Value::Object(body)))
        }
        "rename" => {
            let parsed = parse(rest, &[], &[], &["session", "name"])?;
            let (session, name) = (&parsed.positional[0], &parsed.positional[1]);
            let body = json!({ "session": session, "name": name });
            Ok(Ask::post("/agent-rename", body))
        }
        "mute" => {
            let parsed = parse(rest, &[], &[], &["session", "{on,off}"])?;
            let muted = on_or_off("{on,off}", &parsed.positional[1])?;
            let body = json!({ "session": parsed.positional[0], "muted": muted });
            Ok(Ask::post("/agent-mute", body))
        }
        "snooze" => {
            let valued = ["--minutes", "--until-ms"];
            let parsed = parse(rest, &valued, &["--clear"], &["session"])?;
            let until = match one_of(&parsed, &["--minutes", "--until-ms", "--clear"])? {
                Some("--minutes") => minutes(&parsed, "--minutes")?
                    .map(|minutes| now_ms.saturating_add(minutes.saturating_mul(60_000))),
                Some("--until-ms") => parsed.whole("--until-ms")?,
                Some(_) => None,
                None => return Err("one of --minutes, --until-ms, --clear is required".to_owned()),
            };
            let body = json!({ "session": parsed.positional[0], "snoozed_until": until });
            Ok(Ask::post("/agent-snooze", body))
        }
        "archived" => {
            let parsed = parse(rest, &["--limit", "--cursor"], &[], &[])?;
            Ok(Ask::get(queried(
                "/agents/archived",
                &[
                    ("limit", parsed.option("--limit")),
                    ("cursor", parsed.option("--cursor")),
                ],
            )))
        }
        "cost" => {
            let parsed = parse(rest, &[], &[], &["[session]"])?;
            let session = whose(parsed.positional.first().map(String::as_str), own)?;
            Ok(Ask::get(format!("/agents/{}/cost", path_segment(session))))
        }
        "diff" => {
            let parsed = parse(rest, &["--base"], &[], &["[session]"])?;
            let session = whose(parsed.positional.first().map(String::as_str), own)?;
            let path = format!("/agents/{}/diff", path_segment(session));
            Ok(Ask::get(queried(
                &path,
                &[("base", parsed.option("--base"))],
            )))
        }
        "tools" => {
            let parsed = parse(rest, &["--set", "--user-mcp"], &["--none"], &["session"])?;
            let session = &parsed.positional[0];
            let mut body = json!({ "session": session });
            match one_of(&parsed, &["--set", "--none"])? {
                Some("--none") => body["mcp_servers"] = json!([]),
                Some(_) => {
                    let servers = names(parsed.option("--set").unwrap_or_default());
                    if servers.is_empty() {
                        return Err("argument --set: name a server, or use --none".to_owned());
                    }
                    body["mcp_servers"] = json!(servers);
                }
                None => {}
            }
            match parsed.option("--user-mcp") {
                None => {}
                Some("default") => body["claude_allow_user_mcp"] = Value::Null,
                Some(said) => {
                    body["claude_allow_user_mcp"] = json!(on_or_off("--user-mcp", said)?);
                }
            }
            if body.as_object().is_some_and(|fields| fields.len() == 1) {
                return Err("one of --set, --none, --user-mcp is required".to_owned());
            }
            Ok(Ask::post("/agent-mcp", body))
        }
        _ => {
            let valued = ["--second-thought", "--lingering"];
            let parsed = parse(rest, &valued, &[], &["session"])?;
            let mut body = json!({ "session": parsed.positional[0] });
            for (option, key) in [
                ("--second-thought", "second_thought"),
                ("--lingering", "lingering"),
            ] {
                if parsed.option(option).is_some() {
                    body[key] = json!(parsed.choice(option, &["default", "on", "off"], "")?);
                }
            }
            if body.as_object().is_some_and(|fields| fields.len() == 1) {
                return Err("one of --second-thought, --lingering is required".to_owned());
            }
            Ok(Ask::post("/agent-proactive", body))
        }
    }
}

/// The saved chats of an agent. Its own chat runs while an agent asks, so a switch of it waits
/// for the end of the turn unless the command says otherwise.
fn chats(verb: &str, rest: &[String], own: &str) -> Result<Ask, String> {
    let switches = matches!(verb, "new" | "restore");
    let valued: &[&str] = if switches {
        &["--session", "--when"]
    } else {
        &["--session"]
    };
    let flags: &[&str] = if verb == "new" { &["--compacted"] } else { &[] };
    let positional: &[&str] = if matches!(verb, "list" | "new") {
        &[]
    } else {
        &["chat_id"]
    };
    let parsed = parse(rest, valued, flags, positional)?;
    let session = whose(parsed.option("--session"), own)?;
    let base = format!("/agents/{}/sessions", path_segment(session));
    let saved = parsed
        .positional
        .first()
        .map(|id| format!("{base}/{}", path_segment(id)));
    let mut body = json!({});
    if switches {
        let otherwise = if session == own { "turn_end" } else { "now" };
        body["when"] = json!(parsed.choice("--when", &["now", "turn_end"], otherwise)?);
    }
    Ok(match (verb, saved) {
        ("new", _) => {
            if parsed.flags.contains("--compacted") {
                body["mode"] = json!("compacted");
            }
            Ask::post(format!("{base}/new"), body)
        }
        ("restore", Some(saved)) => Ask::post(format!("{saved}/restore"), body),
        ("delete", Some(saved)) => Ask::delete(saved),
        (_, Some(saved)) => Ask::get(saved),
        (_, None) => Ask::get(base),
    })
}

/// Whether the messages agents send each other are shown: in every chat, or in the one named,
/// which follows the Host again at `default`.
fn coordination(verb: &str, rest: &[String]) -> Result<Ask, String> {
    let set = verb == "set";
    let positional: &[&str] = if set { &["{show,hide,default}"] } else { &[] };
    let parsed = parse(rest, &["--session"], &[], positional)?;
    let session = parsed.option("--session").map(str::trim);
    if session == Some("") {
        return Err("argument --session: name an agent".to_owned());
    }
    if !set {
        return Ok(Ask::get(session.map_or_else(
            || "/coordination-settings".to_owned(),
            |session| format!("/agents/{}", path_segment(session)),
        )));
    }
    match (parsed.positional[0].as_str(), session) {
        (said @ ("show" | "hide" | "default"), Some(session)) => Ok(Ask::post(
            "/agent-coordination",
            json!({ "session": session, "visibility": said }),
        )),
        (said @ ("show" | "hide"), None) => Ok(Ask::post(
            "/coordination-settings",
            json!({ "coordination_visibility": said }),
        )),
        ("default", None) => Err("'default' is for one agent: name it with --session".to_owned()),
        (other, _) => Err(format!(
            "argument {{show,hide,default}}: invalid choice: '{other}' (choose from 'show', \
             'hide', 'default')"
        )),
    }
}

/// What `coordination show` says of an agent: its two fields of the agent's whole row.
fn coordination_of(answer: &Value) -> Value {
    if answer.get("session").is_none() {
        return answer.clone();
    }
    json!({
        "session": answer["session"],
        "coordination_visibility": answer["coordination_visibility"],
        "coordination_override": answer["coordination_override"],
    })
}

/// The Host's settings that take a JSON object, or are shown where none is given.
fn settings(command: &str, rest: &[String]) -> Result<Ask, String> {
    match command {
        "notifications show" => {
            parse(rest, &[], &[], &[]).map(|_| Ask::get("/notification-settings"))
        }
        "notifications set" => {
            let parsed = parse(rest, &["--session"], &[], &["event", "{on,off,default}"])?;
            let (event, said) = (&parsed.positional[0], parsed.positional[1].as_str());
            let session = parsed.option("--session");
            let choice = match (said, session) {
                ("default", Some(_)) => Value::Null,
                ("default", None) => {
                    return Err("'default' is for one agent: name it with --session".to_owned());
                }
                (said, _) => json!(on_or_off("{on,off,default}", said)?),
            };
            let mut body = json!({ "events": { event.as_str(): choice } });
            if let Some(session) = session {
                body["agent"] = json!(session);
            }
            Ok(Ask::post("/notification-settings", body))
        }
        _ => {
            let parsed = parse(rest, &["--set"], &[], &[])?;
            let Some(given) = parsed.option("--set") else {
                return Ok(Ask::get("/proactive-settings"));
            };
            let fields: Map<String, Value> = serde_json::from_str(given)
                .map_err(|why| format!("argument --set: not a JSON object: {why}"))?;
            Ok(Ask::with(
                Method::PUT,
                "/proactive-settings",
                Value::Object(fields),
            ))
        }
    }
}

fn other(command: &str, rest: &[String]) -> Result<Ask, String> {
    match command {
        "decision snooze" => {
            let valued = ["--minutes", "--until-ms"];
            let parsed = parse(rest, &valued, &["--clear"], &["decision_id"])?;
            let body = match one_of(&parsed, &["--minutes", "--until-ms", "--clear"])? {
                Some("--minutes") => {
                    let minutes = minutes(&parsed, "--minutes")?.unwrap_or_default();
                    json!({ "duration_secs": minutes.saturating_mul(60) })
                }
                Some("--until-ms") => json!({ "until_ms": parsed.whole("--until-ms")? }),
                Some(_) => json!({ "clear": true }),
                None => return Err("one of --minutes, --until-ms, --clear is required".to_owned()),
            };
            let id = path_segment(&parsed.positional[0]);
            Ok(Ask::post(format!("/decisions/{id}/snooze"), body))
        }
        "modules list" => parse(rest, &[], &[], &[]).map(|_| Ask::get("/modules")),
        "persona list" => parse(rest, &[], &[], &[]).map(|_| Ask::get(PERSONAS)),
        "playback-history" => {
            let valued = [
                "--artifact",
                "--search",
                "--since-ms",
                "--until-ms",
                "--limit",
            ];
            let parsed = parse(rest, &valued, &[], &[])?;
            Ok(Ask::get(queried(
                "/artifacts/playback-history",
                &[
                    ("artifact_id", parsed.option("--artifact")),
                    ("search", parsed.option("--search")),
                    ("since_ms", parsed.option("--since-ms")),
                    ("until_ms", parsed.option("--until-ms")),
                    ("limit", parsed.option("--limit")),
                ],
            )))
        }
        "schedule edit" => {
            let valued = ["--name", "-n", "--cron", "-c", "--prompt", "-p"];
            let flags = ["--enable", "--disable"];
            let parsed = parse(rest, &valued, &flags, &["schedule_id"])?;
            let mut body = Map::new();
            for (long, short, key) in [
                ("--name", "-n", "name"),
                ("--cron", "-c", "cron_expression"),
                ("--prompt", "-p", "prompt"),
            ] {
                if let Some(said) = parsed.option(long).or(parsed.option(short)) {
                    if said.trim().is_empty() {
                        return Err(format!("argument {long}: must not be empty"));
                    }
                    body.insert(key.to_owned(), json!(said));
                }
            }
            if let Some(flag) = one_of(&parsed, &flags)? {
                body.insert("enabled".to_owned(), json!(flag == "--enable"));
            }
            if body.is_empty() {
                return Err("say what to change".to_owned());
            }
            Ok(Ask::with(
                Method::PATCH,
                format!("/schedules/{}", path_segment(&parsed.positional[0])),
                Value::Object(body),
            ))
        }
        _ => {
            let (at, what) = match command {
                "modules show" => ("/modules", "module_id"),
                "persona delete" => ("/personas", "name"),
                "picture delete" => ("/media", "asset_id"),
                _ => ("/recordings", "recording_id"),
            };
            let parsed = parse(rest, &[], &[], &[what])?;
            let path = format!("{at}/{}", path_segment(&parsed.positional[0]));
            Ok(if command == "modules show" {
                Ask::get(path)
            } else {
                Ask::delete(path)
            })
        }
    }
}

/// `persona edit NAME`: the route takes a whole persona, so what the command does not name is
/// sent as it is now.
async fn persona_edit(
    app: &App,
    call: &ToolCall,
    owner_token: bool,
    rest: &[String],
) -> Result<Ask, String> {
    let fields = [
        ("--name", "name"),
        ("--voice-id", "voice_id"),
        ("--personality", "personality"),
        ("--avatar-symbol", "avatar_symbol"),
    ];
    let valued = fields.map(|(option, _)| option);
    let parsed = parse(rest, &valued, &[], &["name"])?;
    if valued.iter().all(|option| parsed.option(option).is_none()) {
        return Err("say what to change".to_owned());
    }
    let named = parsed.positional[0].trim();
    let (_, answer) = own_ask(app, call, owner_token, Method::GET, PERSONAS, None).await;
    let personas = answer["personas"].as_array().cloned().unwrap_or_default();
    let held = personas
        .iter()
        .find(|persona| {
            persona["name"]
                .as_str()
                .is_some_and(|name| name.to_lowercase() == named.to_lowercase())
        })
        .ok_or_else(|| format!("no such persona: '{named}'"))?;
    let mut body = json!({ "original_name": named });
    for (option, key) in fields {
        body[key] = parsed
            .option(option)
            .map_or_else(|| held[key].clone(), |said| json!(said));
    }
    Ok(Ask::post("/personas/update", body))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn read(line: &[&str]) -> Result<Ask, String> {
        let argv: Vec<String> = line.iter().map(ToString::to_string).collect();
        let command = commands()
            .find(|command| line.join(" ").starts_with(command))
            .unwrap();
        asked(command, &argv[command.split(' ').count()..], "me", 1_000)
    }

    #[test]
    fn every_command_has_its_usage() {
        for command in commands().chain(GROUPS) {
            let (_, usage) = usage_of(command).unwrap_or_else(|| panic!("no usage: {command}"));
            assert!(usage.starts_with(&format!("usage: pod-admin {command}")));
        }
    }

    #[test]
    fn a_name_in_a_path_stays_one_segment() {
        let ask = read(&["chats", "show", "a/../b", "--session", "x y"]).unwrap();
        assert_eq!(ask, Ask::get("/agents/x%20y/sessions/a%2F..%2Fb"));
    }

    #[test]
    fn ones_own_chat_is_switched_when_the_turn_ends() {
        let own = read(&["chats", "new", "--compacted"]).unwrap();
        assert_eq!(own.path, "/agents/me/sessions/new");
        assert_eq!(
            own.body.unwrap(),
            json!({ "when": "turn_end", "mode": "compacted" })
        );
        let other = read(&["chats", "restore", "c1", "--session", "iris"]).unwrap();
        assert_eq!(other.path, "/agents/iris/sessions/c1/restore");
        assert_eq!(other.body.unwrap(), json!({ "when": "now" }));
    }

    #[test]
    fn coordination_is_set_for_every_chat_or_for_one() {
        let set = |line: &[&str]| read(&[&["coordination", "set"], line].concat());
        assert_eq!(
            set(&["show"]).unwrap(),
            Ask::post(
                "/coordination-settings",
                json!({ "coordination_visibility": "show" })
            )
        );
        for said in ["show", "hide", "default"] {
            assert_eq!(
                set(&[said, "--session", "iris"]).unwrap(),
                Ask::post(
                    "/agent-coordination",
                    json!({ "session": "iris", "visibility": said })
                )
            );
        }
        assert!(set(&["default"]).unwrap_err().contains("--session"));
        assert!(set(&["on"]).unwrap_err().contains("invalid choice"));
        assert!(set(&["hide", "--session", " "]).is_err());
        assert_eq!(
            read(&["coordination", "show"]).unwrap(),
            Ask::get("/coordination-settings")
        );
        assert_eq!(
            read(&["coordination", "show", "--session", "iris"]).unwrap(),
            Ask::get("/agents/iris")
        );
    }

    #[test]
    fn a_snooze_needs_exactly_one_end() {
        let until = |line: &[&str]| read(line).map(|ask| ask.body.unwrap());
        assert_eq!(
            until(&["agent", "snooze", "iris", "--minutes", "2"]).unwrap(),
            json!({ "session": "iris", "snoozed_until": 121_000 })
        );
        assert_eq!(
            until(&["agent", "snooze", "iris", "--clear"]).unwrap(),
            json!({ "session": "iris", "snoozed_until": null })
        );
        assert!(until(&["agent", "snooze", "iris"]).is_err());
        assert!(until(&["agent", "snooze", "iris", "--clear", "--minutes", "2"]).is_err());
        assert!(until(&["decision", "snooze", "d", "--minutes", "0"]).is_err());
    }

    #[test]
    fn a_lockdown_is_ended_planned_and_its_notes_deleted() {
        let unlock = read(&["lockdown", "unlock"]).unwrap();
        assert_eq!(unlock, Ask::post("/lockdown/unlock", json!({})));
        let schedule = [
            "lockdown",
            "schedule-add",
            "--days",
            "1,5",
            "--start",
            "22:00",
        ];
        assert!(read(&schedule).unwrap_err().contains("--end"));
        let mut whole = schedule.to_vec();
        whole.extend(["--end", "07:00"]);
        assert_eq!(
            read(&whole).unwrap(),
            Ask::post(
                "/lockdown/schedules",
                json!({ "days": [1, 5], "start_time": "22:00", "end_time": "07:00" })
            )
        );
        let preset = read(&["lockdown", "preset-edit", "p1", "--allow", "iris, theo"]).unwrap();
        assert_eq!(preset.path, "/lockdown/presets/p1");
        assert_eq!(
            preset.body.unwrap(),
            json!({ "allowed_sessions": ["iris", "theo"] })
        );
        assert!(read(&["lockdown", "schedule-edit", "s1"]).is_err());
        let note = read(&["lockdown", "note-delete", "n1"]).unwrap();
        assert_eq!(note, Ask::delete("/lockdown/notes/n1"));
    }

    #[test]
    fn an_answer_for_the_user_names_who_gives_it() {
        let ask = read(&["decision", "answer", "d1", "--revision", "2", "--accept"]).unwrap();
        assert_eq!(ask.path, "/decisions/d1/resolve");
        assert_eq!(
            ask.body.unwrap(),
            json!({ "choice": "accepted", "expected_revision": 2, "on_behalf_session": "me" })
        );
        assert!(read(&["decision", "answer", "d1", "--accept"]).is_err());
        assert!(read(&["decision", "answer", "d1", "--revision", "2"]).is_err());
    }
}
