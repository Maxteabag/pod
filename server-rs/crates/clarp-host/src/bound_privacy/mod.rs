//! Who may read the words of an agent bound to a model provider of its own (issue 751), and the
//! line between the organizations the owner's agents work for: an agent of one neither reads nor
//! writes to an agent of another, nor to the owner's own.
//!
//! Pure access rules, route classification table, JSON/SSE redaction engine, and owner-approval
//! policy live in [`clarp_privacy`]. This module adapts them to Host types (`App`, `AgentRecord`,
//! `Principal`, Axum middleware, and `ToolCall`).

use std::sync::{Arc, Weak};

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

pub use clarp_privacy::{
    AgentPrivacy, AsAgentPrivacy, OTHER_ORG, REFUSED, Reader, Withheld, across_words,
    other_org_words, refusal_words,
};

use crate::edge::{App, Principal};
use crate::fleet::{AgentRecord, Directory};

impl AsAgentPrivacy for AgentRecord {
    fn as_agent_privacy(&self) -> AgentPrivacy<'_> {
        let (kind, home, provider) = self.bound_identity();
        AgentPrivacy {
            agent_id: &self.agent_id,
            session: &self.session,
            persona: &self.persona,
            bound: self.bound(),
            kind,
            home,
            provider,
            org_id: self.org_id.as_deref(),
            readers: &self.readers,
        }
    }
}

/// Constructs a `Reader::Agent` for `record` taking its organization's `org_agents_reach_owner`
/// setting into account (always false on a managed Host).
pub(crate) fn reader_of_agent(app: &App, record: &AgentRecord) -> Reader {
    reader_of_agent_with(&app.config, &app.org, record)
}

/// Same as [`reader_of_agent`], for callers that hold `Config` and `Orgs` rather than `App`.
pub(crate) fn reader_of_agent_with(
    config: &crate::config::Config,
    org: &crate::org::Orgs,
    record: &AgentRecord,
) -> Reader {
    let reaches = record
        .org_id
        .as_deref()
        .is_some_and(|org_id| org.agents_reach_owner_with(config, org_id));
    Reader::agent(record).with_reaches_owner(reaches)
}

/// The one check: whether this reader may read what this agent says.
pub fn may_read(reader: &Reader, record: &AgentRecord) -> bool {
    clarp_privacy::may_read(reader, &record.as_agent_privacy())
}

/// Whether this one may write to that agent: prompt it, hand it work, steer it.
pub fn may_prompt(reader: &Reader, record: &AgentRecord) -> bool {
    clarp_privacy::may_prompt(reader, &record.as_agent_privacy())
}

/// Whether every reader who may read `maker` may read `helper` too.
pub fn read_with(helper: &AgentRecord, maker: &AgentRecord) -> bool {
    clarp_privacy::read_with(&helper.as_agent_privacy(), &maker.as_agent_privacy())
}

/// Whether what these two agents say has the same readers: only then may their messages be read,
/// and answered, in one turn. An agent this Host does not know has readers it cannot tell.
pub(crate) fn same_readers(directory: &crate::fleet::Directory, one: &str, other: &str) -> bool {
    let (Some(one), Some(other)) = (directory.by_id(one), directory.by_id(other)) else {
        return false;
    };
    alike(&one.record, &other.record)
}

fn alike(one: &AgentRecord, other: &AgentRecord) -> bool {
    read_with(one, other) && read_with(other, one)
}

/// What this reader may not read on this Host now; `None` where it may read everything.
pub fn withheld_of(app: &App, reader: &Reader) -> Option<Withheld> {
    withheld_in(&app.fleet.directory(), reader)
}

/// What this reader may not read in this directory; `None` where it may read everything.
fn withheld_in(directory: &Directory, reader: &Reader) -> Option<Withheld> {
    if *reader == Reader::Owner {
        return None;
    }
    let everyone = directory.all();
    Withheld::among_named(
        everyone.map(|member| member.record.as_agent_privacy()),
        reader,
        || directory.names().clone(),
    )
}

/// What one reader may not read, worked out anew only when the directory is another: a stream
/// asks for every event. It is that reader's alone.
struct Judged {
    reader: Reader,
    of: Weak<Directory>,
    withheld: Option<Withheld>,
}

impl Judged {
    fn new(reader: Reader) -> Self {
        Self {
            reader,
            of: Weak::new(),
            withheld: None,
        }
    }

    /// What it may not read now that the directory is this one.
    fn now(&mut self, directory: &Arc<Directory>) -> Option<&Withheld> {
        // The weak reference keeps the address from being given to another directory.
        if !std::ptr::eq(self.of.as_ptr(), Arc::as_ptr(directory)) {
            self.withheld = withheld_in(directory, &self.reader);
            self.of = Arc::downgrade(directory);
        }
        self.withheld.as_ref()
    }
}

/// What this reader may not read among these agents; `None` where it may read them all.
#[cfg(test)]
pub fn withheld_among<'a>(
    records: impl IntoIterator<Item = &'a AgentRecord>,
    reader: &Reader,
) -> Option<Withheld> {
    Withheld::among(
        records.into_iter().map(AsAgentPrivacy::as_agent_privacy),
        reader,
    )
}

// ---- who asks ----------------------------------------------------------------------------------

/// The reader a request is: an agent by the turn it presents (`X-Clarp-Turn`), an agent's tool
/// by its token, another Host by `X-Clarp-Peer`, and otherwise the owner (a paired device,
/// from any page it reads, and the administrator's token without a turn).
pub async fn reader_of(
    app: &App,
    principal: Option<&Principal>,
    headers: &HeaderMap,
) -> Result<Reader, crate::edge::ApiError> {
    let turn = headers
        .get(crate::turn_identity::HEADER)
        .map(|token| token.to_str().unwrap_or_default().trim())
        .filter(|token| !token.is_empty());
    if let Some(token) = turn {
        return by_turn(app, token).await;
    }
    if matches!(principal, Some(Principal::Tools)) {
        return Ok(Reader::Unknown);
    }
    if crate::coordination::from_a_peer(headers) {
        return Ok(Reader::Elsewhere);
    }
    Ok(Reader::Owner)
}

/// The reader an agent's own tool is: the agent whose turn it carries, the owner where it
/// carries none and was called with the owner's token, and otherwise an agent that cannot
/// say whose turn it is.
pub async fn reader_of_call(
    app: &App,
    call: &crate::tools::ToolCall,
    owner_token: bool,
) -> Result<Reader, crate::edge::ApiError> {
    let turn = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(|token| token.trim())
        .filter(|token| !token.is_empty());
    match turn {
        Some(token) => by_turn(app, token).await,
        None if owner_token => Ok(Reader::Owner),
        None => Ok(Reader::Unknown),
    }
}

/// The agent whose turn this token is of. One that proves nothing (its turn has not begun, or
/// ended long ago) is an agent that cannot say whose it is; but where it names an organization's
/// agent it is refused, for that agent is not to be taken for one that reads the owner's own.
async fn by_turn(app: &App, token: &str) -> Result<Reader, crate::edge::ApiError> {
    use crate::edge::ApiError;
    use crate::turn_identity::{UNVERIFIED, caller, claim};
    let unavailable = |why: crate::agent::Unavailable| {
        ApiError::retryable(StatusCode::SERVICE_UNAVAILABLE, why.0)
    };
    if let Some(member) = caller(app, token).await.map_err(unavailable)? {
        return Ok(reader_of_agent(app, &member.record));
    }
    let claimed = claim(app, token).await.map_err(unavailable)?;
    let directory = app.fleet.directory();
    let named = claimed.and_then(|(agent_id, _)| directory.by_id(&agent_id));
    if named.is_some_and(|member| member.record.org_id.is_some()) {
        return Err(ApiError::new(StatusCode::FORBIDDEN, UNVERIFIED));
    }
    Ok(Reader::Unknown)
}

/// The refusal of a read of a withheld agent's words.
pub fn refused(persona: &str) -> Response {
    words_refused(persona).into_response()
}

pub(crate) fn words_refused(persona: &str) -> crate::edge::ApiError {
    let message = refusal_words(persona);
    let body = json!({ "error": REFUSED, "message": message });
    crate::edge::ApiError::custom(StatusCode::FORBIDDEN, message, body)
}

/// The refusal of anything that would cross the line between two organizations, or between one
/// and the owner's own agents. Who showed no turn hears how to show it.
pub(crate) fn other_org(reader: &Reader, persona: &str) -> crate::edge::ApiError {
    across(across_words(reader, persona))
}

/// The same where it is a thing that is across it, made by the owner or by who knows whom.
pub(crate) fn others_thing(what: &str) -> crate::edge::ApiError {
    across(format!(
        "This {what} is the owner's own, or was made by an agent that does not work for the same \
         organization as you."
    ))
}

fn across(message: String) -> crate::edge::ApiError {
    let body = json!({ "error": OTHER_ORG, "message": message });
    crate::edge::ApiError::custom(StatusCode::FORBIDDEN, message, body)
}

/// Existing calls from a script without turn proof are local to personal-only
/// Hosts. Never use this exception to grant a new command.
pub(crate) fn local_script(app: &App) -> bool {
    !crossing::drawn(&app.fleet.directory())
}

mod crossing;
mod guard;
mod left_out;
mod owners;
mod personal;
mod policy;
#[cfg(test)]
mod tests;
mod tools;

pub(crate) use crossing::{in_its_name, may_send, media as may_change_media, passed_on};
pub use guard::{CLASSES, Class, Names, class_of, guard};
pub(crate) use left_out::LeftOut;
pub(crate) fn owners_tool(
    app: &App,
    call: &crate::tools::ToolCall,
    reader: &Reader,
) -> Option<crate::tools::ToolAnswer> {
    if matches!(call.tool.as_str(), "pod-admin" | "clarp-admin")
        && matches!(call.argv.as_slice(),[group,verb,..] if group=="transcription" && verb=="settings")
        && *reader != Reader::Owner
        && crate::features::package_control::managed(app)
    {
        return Some(crate::tools::ToolAnswer::said(
            TOOL_REFUSED,
            "organization_managed",
        ));
    }
    owners::owners_tool(
        call,
        reader,
        *reader == Reader::Unknown && crossing::drawn(&app.fleet.directory()),
    )
}
pub use policy::{
    Asked, Avatar, Binding, Change, ReadersChange, answered, ask_binding, ask_org, asks,
    binding_of, change_readers, let_go, must_ask,
};
pub(crate) use policy::{KEPT, ask_for_itself, ask_for_org, asked_no_more, links_agreed_to};
pub(crate) use tools::{caller_of, withheld_message_in};
pub use tools::{TOOL_REFUSED, tool_blanked, tool_refused, withheld_message};
