//! What an agent does to another, where that would cross the line between organizations.
//!
//! What an agent reads is held by each route's class ([`super::guard`]). What it does is held by
//! whom it names: a word of a request or of a tool's call that is an agent's session or id, or the
//! id of something that agent made or is woken by, means that agent, and one across the line is
//! not touched. What reaches agents without naming one is the owner's ([`super::owners`]). The
//! places that give an agent words ask once more for themselves ([`super::may_prompt`]).

use std::borrow::Cow;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use clarp_calls::cli::{CallCliCommand, parse_call_subcommand};
use clarp_kernel::artifacts::render_spec::json;
use clarp_kernel::jobs::parse_handle;
use clarp_kernel::{calls, python, request_body};
use serde_json::Value;

use super::owners::{refused, under};
use super::tools::caller_of;
use super::{Reader, Withheld, across_words, may_prompt, other_org, reader_of, withheld_in};
use crate::controller_actions;
use crate::edge::{ApiError, App, Principal};
use crate::fleet::{AgentRecord, Directory};
use crate::library::Makers;
use crate::tools::{ToolAnswer, ToolCall};

/// What judges by itself whom it names: what asks the owner before it crosses the line, and so is
/// let through to ask; a tool's call, which says in its own words whose turn it is of, where its
/// request knows only that it is some agent's ([`tool`]); and an agent that is taken in with its
/// conversation, in which anybody may be named.
const JUDGED_THERE: [&str; 5] = [
    // This is a read. Its handler checks access before looking up any supplied ID.
    "/artifact-sync",
    "/agent-provider",
    "/agent-org",
    "/agents/import",
    "/tools/run",
];
/// Where a piece of a file is sent, and no JSON.
const PIECES: [&str; 2] = [
    "/recordings/sessions/{id}/chunks/{seq}",
    "/upload/chunked/{id}",
];
/// Where an agent is also called by its name, or by what sounds like it: a call, and the Oracle's.
const CALLED: [&str; 2] = ["/calls", "/oracle"];
/// The fields that call one there.
const CALLS_ONE: [&str; 3] = ["agent", "agents", "session"];
/// The fields and options whose text is words, and names nobody whatever it says.
const WORDS: [&str; 9] = [
    "text",
    "body",
    "message",
    "title",
    "question",
    "answer",
    "reason",
    "say",
    "opening_line",
];
/// The headers whose text is words.
const WORDED: [&str; 5] = [
    "x-caption",
    "x-file-name",
    "x-filename",
    "x-recording-tags",
    "x-recording-title",
];
/// Where a tool finds whose it is, when its words do not say.
const SESSIONS: [&str; 3] = ["CLAUDE_PWA_SESSION", "CLARP_SESSION", "POD_SESSION"];
/// The longest name or id there is.
const LONGEST: usize = 256;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

/// Whether any agent works for an organization: with none there is no line.
pub(super) fn drawn(directory: &Directory) -> bool {
    let mut everyone = directory.members.iter().chain(&directory.janitors);
    everyone.any(|member| member.record.org_id.is_some())
}

/// The line as one request sees it: which agents are across it, and whose the things are that it
/// may name.
struct Line<'a> {
    directory: &'a Directory,
    withheld: &'a Withheld,
    made: Makers,
    /// The schedules, each with the session of the agent it wakes, and where the owner's buttons
    /// are meant, each of those with the session of the agent it prompts.
    wakes: Vec<(String, String)>,
}

impl<'a> Line<'a> {
    /// `buttons`: whether the owner's buttons are meant. They have the names the owner gave them,
    /// which are words like any other everywhere else.
    async fn new(
        app: &App,
        directory: &'a Directory,
        withheld: &'a Withheld,
        buttons: bool,
    ) -> Self {
        let wakes = app.schedules.ask(app, |schedules, _| {
            let rows = schedules.rows().iter();
            rows.map(|row| (row.schedule_id.clone(), row.session.clone()))
                .collect()
        });
        // Where the schedules cannot be read, none is changed either, and no button is pressed
        // where those cannot be.
        let mut wakes: Vec<(String, String)> = wakes.await.unwrap_or_default();
        if buttons {
            wakes.extend(controller_actions::prompts(app).await.unwrap_or_default());
        }
        Self {
            directory,
            withheld,
            made: Makers::of(app),
            wakes,
        }
    }

    /// The persona of an agent across the line that `word` is the session or the id of.
    fn agent(&self, word: &str) -> Option<String> {
        let word = python::strip(word);
        if !self.withheld.across_orgs(word) {
            return None;
        }
        let mut everyone = self.directory.all();
        everyone
            .find(|member| member.record.session == word || member.record.agent_id == word)
            .map(|member| member.record.persona.clone())
    }

    /// [`Self::agent`], or the one whose the thing is that `word` is the id of: an artifact, a
    /// question it asked, a goal, a schedule that wakes it.
    fn whose(&self, word: &str) -> Option<String> {
        let word = python::strip(word);
        if word.is_empty() || word.len() > LONGEST {
            return None;
        }
        let woken = || self.wakes.iter().find(|(id, _)| id == word);
        self.agent(word)
            .or_else(|| self.agent(self.made.by(word)?))
            .or_else(|| self.agent(crate::goaltool::owner_of(word)))
            .or_else(|| self.agent(&woken()?.1))
    }

    /// The name itself, where it calls an agent across the line, or may: as it is written, or by
    /// what sounds like it.
    fn called(&self, name: &str) -> Option<String> {
        let across = |session: &str| self.withheld.across_orgs(session);
        let roster = crate::calls::roster(self.directory);
        let heard = match calls::named(name, &roster, &[]) {
            Ok(one) => across(&one.session),
            Err(refusal) => {
                let candidates = refusal.body["candidates"].as_array();
                let mut sessions = candidates.into_iter().flatten().map(|one| &one["session"]);
                sessions.any(|session| session.as_str().is_some_and(across))
            }
        };
        let folded = |name: &str| python::casefold(python::strip(name));
        let mut written = roster.iter().filter(|one| across(&one.session));
        let named = heard || written.any(|one| folded(&one.persona) == folded(name));
        named.then(|| python::strip(name).to_owned())
    }

    /// Whom a request or a file says something about, as the Host reads either.
    fn said(&self, bytes: &[u8], called: bool) -> Option<String> {
        let said = read(bytes)?;
        let calls = || {
            let fields = CALLS_ONE.iter().filter_map(|field| said.get(*field));
            let mut names = fields.flat_map(|one| match one {
                Value::Array(many) => many.as_slice(),
                one => std::slice::from_ref(one),
            });
            names.find_map(|name| self.called(name.as_str()?))
        };
        in_json(&said, self).or_else(|| called.then(calls).flatten())
    }
}

/// The JSON of a request, as any of its readers here takes it: some keep to the letter of it, and
/// one takes what Python writes too (`NaN`).
fn read(bytes: &[u8]) -> Option<Value> {
    let strictly = serde_json::from_slice(bytes).ok();
    strictly.or_else(|| Some(json::read(bytes)?.to_value()))
}

/// A request that changes something, let on to its route unless it names an agent across the line.
pub(super) async fn request(
    app: &App,
    route: &str,
    request: Request,
) -> Result<Request, Box<Response>> {
    let directory = app.fleet.directory();
    if !drawn(&directory) || JUDGED_THERE.contains(&route) {
        return Ok(request);
    }
    let principal = request.extensions().get::<Principal>().cloned();
    let reader = reader_of(app, principal.as_ref(), request.headers())
        .await
        .map_err(|refused| Box::new(refused.into_response()))?;
    let Some(withheld) = withheld_in(&directory, &reader) else {
        return Ok(request);
    };
    let buttons = under(route, &["/controller-actions"]);
    let line = Line::new(app, &directory, &withheld, buttons).await;
    let mut around = in_address(request.uri());
    around.extend(in_headers(request.headers()));
    let mut named = around.iter().find_map(|word| line.whose(word));
    let limit = json_limit(request.method(), route).filter(|_| named.is_none());
    let request = match limit {
        Some(limit) => {
            let (parts, body) = request.into_parts();
            let bytes = axum::body::to_bytes(body, limit)
                .await
                .map_err(|_| Box::new(crate::edge::too_large(true)))?;
            named = line.said(&bytes, under(route, &CALLED));
            Request::from_parts(parts, Body::from(bytes))
        }
        None => request,
    };
    match named {
        Some(persona) => Err(Box::new(other_org(&reader, &persona).into_response())),
        None => Ok(request),
    }
}

/// The segments of a request's path and the values of its query, as they are meant.
fn in_address(uri: &axum::http::Uri) -> Vec<String> {
    let query = uri.query().unwrap_or_default().as_bytes();
    clarp_privacy::routes::path_segments(uri.path())
        .into_iter()
        .chain(url::form_urlencoded::parse(query).map(|(_, value)| value.into_owned()))
        .collect()
}

/// The values of a request's own headers, as its route reads them. The turn it presents is a
/// proof and no name.
fn in_headers(headers: &HeaderMap) -> Vec<String> {
    let names = headers.keys().map(axum::http::HeaderName::as_str);
    let own = names.filter(|name| {
        name.starts_with("x-") && !WORDED.contains(name) && *name != crate::turn_identity::HEADER
    });
    own.flat_map(|name| headers.get_all(name))
        .map(crate::media::header_value)
        .collect()
}

/// How long the body of a request may be that its route reads as JSON. The route says which do,
/// for what a caller calls its body decides nothing. `None`: it is sound, a picture or a piece of
/// a file, and names nobody.
fn json_limit(method: &Method, route: &str) -> Option<usize> {
    if *method == Method::PUT && PIECES.contains(&route) {
        return None;
    }
    request_body::limit(method.as_str(), route)
}

fn in_json(said: &Value, line: &Line<'_>) -> Option<String> {
    match said {
        Value::String(word) => line.whose(word),
        Value::Array(items) => items.iter().find_map(|item| in_json(item, line)),
        Value::Object(fields) => fields
            .iter()
            .filter(|(key, value)| !(value.is_string() && WORDS.contains(&key.as_str())))
            .find_map(|(_, value)| in_json(value, line)),
        _ => None,
    }
}

/// Refuses a change of a picture or a sound that an agent across the line published.
pub(crate) async fn media(app: &App, reader: &Reader, ids: &[String]) -> Result<(), ApiError> {
    let directory = app.fleet.directory();
    let withheld = drawn(&directory)
        .then(|| withheld_in(&directory, reader))
        .flatten();
    let Some(withheld) = withheld else {
        return Ok(());
    };
    let ids = ids.to_vec();
    let published_in = app.gallery.ask(move |store| {
        let content = ids.iter().filter_map(|id| store.content(id).ok());
        Ok(content
            .map(|(image, _)| image.asset.session)
            .collect::<Vec<_>>())
    });
    let published_in = published_in
        .await
        .map_err(|why| ApiError::new(StatusCode::SERVICE_UNAVAILABLE, why.words()))?;
    let across = published_in
        .iter()
        .find(|session| withheld.across_orgs(session));
    let persona = across.map(|session| {
        let member = directory.anyone(session);
        member.map_or_else(|| session.clone(), |member| member.record.persona.clone())
    });
    persona.map_or(Ok(()), |persona| Err(other_org(reader, &persona)))
}

/// The words of a command line that may name somebody, each after the option it is given with, or
/// after none.
fn words<'a>(argv: &[&'a str]) -> Vec<(&'a str, &'a str)> {
    let mut option = "";
    let mut found = Vec::new();
    for word in argv {
        let (given, word) = match word.strip_prefix("--").map(|name| name.split_once('=')) {
            Some(Some((name, value))) => (name, value),
            Some(None) => {
                option = &word[2..];
                continue;
            }
            None => (option, *word),
        };
        option = "";
        if !WORDS.contains(&given) {
            found.push((given, word));
        }
    }
    found
}

/// The words of a call's command, or of the Oracle's, that call an agent by its name.
fn calling<'a>(argv: &[&'a str]) -> Vec<&'a str> {
    let (all, rest) = match argv {
        ["oracle", "connect", rest @ ..] => (true, rest),
        ["call", verb, rest @ ..] => {
            let verb = parse_call_subcommand(verb);
            let all = matches!(
                verb,
                Some(CallCliCommand::Start | CallCliCommand::Change(_))
            );
            (all, rest)
        }
        _ => return Vec::new(),
    };
    let named = words(rest).into_iter();
    named
        .filter(|(option, _)| match *option {
            "agent" => true,
            "call" | "principal" => false,
            _ => all,
        })
        .map(|(_, name)| name)
        .collect()
}

/// The refusal of a tool's call that names an agent across the line, whatever it would do to it:
/// with its words, or with the session it says it is of.
pub(super) async fn tool(
    app: &App,
    call: &ToolCall,
    reader: &Reader,
    withheld: &Withheld,
) -> Option<ToolAnswer> {
    let argv: Vec<&str> = call.argv.iter().map(String::as_str).collect();
    let directory = app.fleet.directory();
    if !drawn(&directory) {
        return None;
    }
    let buttons = argv.first() == Some(&"controller-action");
    let line = Line::new(app, &directory, withheld, buttons).await;
    let asks = matches!(argv.as_slice(), ["org", ..] | ["agent", "provider", ..]);
    let own = SESSIONS.iter().filter_map(|name| call.env.get(*name));
    let named = own.map(String::as_str).find_map(|word| line.whose(word));
    let named = named.or_else(|| {
        let mut words = words(&argv).into_iter().filter(|_| !asks);
        words.find_map(|(_, word)| line.whose(word))
    });
    let mut named = named.or_else(|| {
        let mut names = calling(&argv).into_iter();
        names.find_map(|name| line.called(name))
    });
    if named.is_none()
        && let Some(job) = job(call)
        && let Ok(Some(owner)) = app.fleet.job_owner(job).await
    {
        named = line.agent(&owner);
    }
    named.map(|persona| refused(call, &across_words(reader, &persona)))
}

/// The background job a tool's call is about, which is found by its id whatever session is named
/// beside it.
fn job(call: &ToolCall) -> Option<String> {
    let of_jobs = matches!(call.tool.as_str(), "pod-agent-bg" | "clarp-agent-bg");
    let [_, verb, handle, ..] = call.argv.as_slice() else {
        return None;
    };
    (of_jobs && verb.starts_with("job-")).then(|| parse_handle(handle).0)
}

/// The refusal of a file that a tool passes on as a request, where that names an agent across the
/// line.
pub(crate) async fn passed_on(
    app: &App,
    call: &ToolCall,
    owner_token: bool,
    file: &[u8],
) -> Option<ToolAnswer> {
    let directory = app.fleet.directory();
    if !drawn(&directory) {
        return None;
    }
    let reader = match caller_of(app, call, owner_token).await {
        Ok(reader) => reader,
        Err(refused) => return Some(refused),
    };
    let withheld = withheld_in(&directory, &reader)?;
    let line = Line::new(app, &directory, &withheld, false).await;
    let persona = line.said(file, false)?;
    Some(refused(call, &across_words(&reader, &persona)))
}

/// A call of an organization's agent, which is its own where it does not say whose it is: a tool
/// that is nobody's would act as the owner.
pub(crate) fn in_its_name<'a>(app: &App, call: &'a ToolCall, reader: &Reader) -> Cow<'a, ToolCall> {
    let directory = app.fleet.directory();
    let own = reader.org_id().and(reader.agent_id());
    let Some(own) = own.and_then(|agent_id| directory.by_id(agent_id)) else {
        return Cow::Borrowed(call);
    };
    let mut call = call.clone();
    for name in SESSIONS {
        let said = call.env.get(name).map_or("", |said| python::strip(said));
        if directory.anyone(said).is_none() {
            call.env.insert(name.to_owned(), own.record.session.clone());
        }
    }
    Cow::Owned(call)
}

/// Lets a message go to `to`, whoever made it and whoever it says it is from (an agent's id):
/// neither may be across the line. A sender that is only named proves nothing, so it never opens
/// the way for a caller that cannot say who it is.
pub(crate) fn may_send(
    app: &App,
    made: &crate::coordination::Made,
    from: Option<&str>,
    to: &AgentRecord,
) -> Result<(), ApiError> {
    let directory = app.fleet.directory();
    let agent = |id: &str| {
        let member = directory.by_id(id);
        member.map_or(Reader::Unknown, |member| {
            super::reader_of_agent(app, &member.record)
        })
    };
    let caller = match &made.turn {
        Some((caller, _)) => agent(caller),
        None if made.peer => Reader::Elsewhere,
        None if made.tools => Reader::Unknown,
        None => Reader::Owner,
    };
    let from = from.filter(|from| !from.is_empty()).map(agent);
    if may_prompt(&caller, to) && from.is_none_or(|from| may_prompt(&from, to)) {
        return Ok(());
    }
    Err(other_org(&caller, &to.persona))
}
