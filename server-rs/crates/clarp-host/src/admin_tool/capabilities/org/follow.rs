//! What is new in an organization, for whoever asks, waits for it, or has an agent woken by it.

use serde_json::{Map, Value, json};

use super::super::{Ask, one_of, queried, whose};
use super::{Caller, given, needed, number_or_none, org_of};
use crate::artifact_tool::{Parsed, parse};
use crate::edge::path_segment;
use crate::org::follow::WAIT_MOST;
use crate::tools::{On, ToolAnswer};

/// What can be named to wait for or to follow, under the names the routes have for it.
const NAMED: [(&str, &str); 3] = [
    ("--artifact", "artifact_id"),
    ("--room", "room_id"),
    ("--scope", "scope"),
];
/// How long it is until a server that did not answer is asked again.
const AGAIN_MS: u64 = 5_000;

/// `org pull`: of one artifact, of a chat's, of all there are, or without an option of those that
/// are shared from here or were asked about before.
pub(super) fn pull(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let parsed = parse(rest, &["--org", "--artifact", "--room"], &["--all"], &[])?;
    let which = one_of(&parsed, &["--artifact", "--room", "--all"])?;
    if let Some(named) = which.filter(|which| *which != "--all") {
        needed(&parsed, named)?;
    }
    let mut body: Map<String, Value> = given(
        &parsed,
        &[("--artifact", "artifact_id"), ("--room", "room_id")],
    );
    if which == Some("--all") {
        body.insert("all".to_owned(), json!(true));
    }
    Ok(Ask::post(
        format!("/orgs/{}/pull", org_of(&parsed, caller)?),
        Value::Object(body),
    ))
}

/// The option that names something, with what it names.
fn named(parsed: &Parsed) -> Result<Option<&'static str>, String> {
    let named = one_of(parsed, &NAMED.map(|(option, _)| option))?;
    if let Some(named) = named {
        needed(parsed, named)?;
    }
    Ok(named)
}

// ---- to wait for it ------------------------------------------------------------------------------

/// What `org watch` was called with.
struct Watch {
    parsed: Parsed,
    /// The option that names what it is about. `None`: all there is.
    named: Option<&'static str>,
    /// It ends with what comes first.
    once: bool,
    /// How many seconds it lasts. `None`: until somebody ends it.
    timeout: Option<u64>,
    /// The place in the organization's stream it goes on from.
    after: Option<u64>,
}

impl Watch {
    fn read(rest: &[String]) -> Result<Self, String> {
        let valued = [
            "--org",
            "--artifact",
            "--room",
            "--scope",
            "--timeout",
            "--after",
        ];
        let parsed = parse(rest, &valued, &["--once"], &[])?;
        let number = |option: &str| match parsed.whole(option)? {
            None => Ok(None),
            Some(number) => u64::try_from(number)
                .map(Some)
                .map_err(|_| format!("argument {option}: must not be negative")),
        };
        Ok(Self {
            named: named(&parsed)?,
            once: parsed.flags.contains("--once"),
            timeout: number("--timeout")?,
            after: number("--after")?,
            parsed,
        })
    }

    /// How many seconds are left of it.
    fn left(&self, waited: u64) -> Option<u64> {
        self.timeout.map(|timeout| timeout.saturating_sub(waited))
    }

    /// The words that go on from this place.
    fn from(&self, org_id: &str, at: u64) -> Vec<String> {
        let mut words = vec!["org", "watch", "--org", org_id];
        for option in self.named.into_iter().chain(["--timeout"]) {
            words.extend(
                self.parsed
                    .option(option)
                    .map(|given| [option, given])
                    .into_iter()
                    .flatten(),
            );
        }
        if self.once {
            words.push("--once");
        }
        let at = at.to_string();
        words.extend(["--after", at.as_str()]);
        words.into_iter().map(str::to_owned).collect()
    }
}

/// `org watch`: what happens there, a line for each thing, for as long as it runs.
pub(super) fn watch(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let watch = Watch::read(rest)?;
    let wait = watch
        .left(caller.waited)
        .map_or(WAIT_MOST, |left| left.min(WAIT_MOST));
    let (after, wait) = (watch.after.map(|after| after.to_string()), wait.to_string());
    let path = format!("/orgs/{}/changes", org_of(&watch.parsed, caller)?);
    let mut asked: Vec<(&str, Option<&str>)> = NAMED
        .iter()
        .map(|(option, key)| (*key, watch.parsed.option(option)))
        .collect();
    asked.extend([("after", after.as_deref()), ("wait", Some(wait.as_str()))]);
    Ok(Ask::get(queried(&path, &asked)))
}

/// What `org watch` prints of an answer, and whether it goes on.
pub(super) fn watched(rest: &[String], waited: u64, answer: &Value) -> ToolAnswer {
    let watch = match Watch::read(rest) {
        Ok(watch) => watch,
        Err(why) => return ToolAnswer::said(2, format!("pod-admin org watch: {why}")),
    };
    let org_id = answer["org_id"].as_str().unwrap_or_default();
    let changes = answer["changes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let stdout: String = changes.iter().map(|change| format!("{change}\n")).collect();
    let over = watch.left(waited) == Some(0);
    let missed = answer["missed"] == true;
    let mut stderr = String::new();
    if missed {
        stderr.push_str(&format!(
            "Something may have happened in {org_id} that is not known here any more. What is new \
             there: pod-admin org pull --org {org_id} --all\n"
        ));
    }
    if answer["listening"] == false && (watch.after.is_none() || over) {
        stderr.push_str(&format!(
            "{org_id} cannot be heard now. What happens there is told once it can.\n"
        ));
    }
    // Of one that is gone nothing more comes.
    let gone = watch.named == Some("--artifact")
        && changes.iter().any(|change| change["change"] == "gone");
    let ends = over || gone || (watch.once && (missed || !changes.is_empty()));
    if ends {
        return ToolAnswer {
            exit: i32::from(watch.once && changes.is_empty()),
            stdout,
            stderr,
            ..ToolAnswer::default()
        };
    }
    let argv = watch.from(org_id, answer["at"].as_u64().unwrap_or_default());
    let older = "This program is older than its Host, and does not go on by itself. Go on with: \
                 pod-admin";
    ToolAnswer {
        exit: 1,
        stdout: stdout.clone(),
        stderr: format!("{stderr}{older} {}\n", argv.join(" ")),
        on: Some(Box::new(On {
            argv,
            stdout,
            stderr,
        })),
        ..ToolAnswer::default()
    }
}

/// A watch that has begun goes on when the organization's server does not answer for a while.
/// `None`: it ends with why that was refused.
pub(super) fn tries_again(rest: &[String], waited: u64, status: u16) -> Option<ToolAnswer> {
    let watch = Watch::read(rest).ok()?;
    let passes = status == 429 || status >= 500;
    let goes_on = passes && watch.after.is_some() && watch.left(waited) != Some(0);
    goes_on.then(|| ToolAnswer::again(AGAIN_MS))
}

// ---- to be woken by it ---------------------------------------------------------------------------

/// `org subscribe`: has an agent follow something there, the caller itself unless it names one.
pub(super) fn subscribe(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let valued = [
        "--org",
        "--artifact",
        "--room",
        "--scope",
        "--session",
        "--brief",
    ];
    let parsed = parse(rest, &valued, &[], &[])?;
    if named(&parsed)?.is_none() {
        return Err("one of --artifact, --room, --scope is required".to_owned());
    }
    let mut body = given(&parsed, &NAMED);
    body.extend(given(&parsed, &[("--brief", "brief")]));
    let session = whose(parsed.option("--session"), caller.session)?;
    body.insert("session".to_owned(), json!(session));
    let path = format!("/orgs/{}/subscriptions", org_of(&parsed, caller)?);
    Ok(Ask::post(path, Value::Object(body)))
}

/// `org subscriptions`: what the agents of this computer follow there.
pub(super) fn subscriptions(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let parsed = parse(rest, &["--org"], &[], &[])?;
    Ok(Ask::get(format!(
        "/orgs/{}/subscriptions",
        org_of(&parsed, caller)?
    )))
}

/// `org unsubscribe`: it is not followed any more.
pub(super) fn unsubscribe(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let parsed = parse(rest, &["--org"], &[], &["subscription"])?;
    let (org_id, id) = (
        org_of(&parsed, caller)?,
        path_segment(&parsed.positional[0]),
    );
    Ok(Ask::delete(format!("/orgs/{org_id}/subscriptions/{id}")))
}

/// `org subscription limit`: how often what an agent follows there wakes it, and how long agents go
/// on by themselves.
pub(super) fn limit(rest: &[String], caller: &Caller<'_>) -> Result<Ask, String> {
    let valued = ["--org", "--session", "--an-hour", "--max-hops"];
    let parsed = parse(rest, &valued, &[], &[])?;
    let mut body = Map::new();
    for (option, key) in [("--an-hour", "an_hour"), ("--max-hops", "max_hops")] {
        if parsed.option(option).is_some() {
            body.insert(key.to_owned(), number_or_none(&parsed, option)?);
        }
    }
    if body.is_empty() {
        return Err("one of the arguments --an-hour --max-hops is required".to_owned());
    }
    let session = whose(parsed.option("--session"), caller.session)?;
    body.insert("session".to_owned(), json!(session));
    let path = format!("/orgs/{}/subscriptions/limit", org_of(&parsed, caller)?);
    Ok(Ask::post(path, Value::Object(body)))
}
