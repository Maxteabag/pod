//! Whose clip comes to `POST /transcribe`: by whose languages, engines and rules it is heard.
//!
//! What the user says in an app is for the chat that the app names, or the one that is open. What
//! an agent sends is a recording that it has. Which chat somebody has open says nothing of that,
//! so it is heard as the agent's own.
use super::*;
use crate::edge::{Principal, ToolCaller};
use crate::fleet::Member;
use http::request::Parts;

/// What an agent is told whose clip does not show whose it is, on a Host where that matters.
const NOT_SHOWN: &str = "An agent on this computer works for an organization or is kept off cloud \
                         speech, and this does not show whose turn it comes from. Show that with \
                         the header X-Clarp-Turn: its value is in CLARP_PROVIDER_TURN, or in the \
                         file that CLARP_PROVIDER_TURN_FILE names.";

/// Whether an agent sends this clip. One that is said in a call is the call's, whoever brings it.
pub(super) fn is_an_agents(parts: &Parts) -> bool {
    let sender = parts.extensions.get::<Principal>();
    !parts.headers.contains_key("x-clarp-call-id")
        && sender.is_none_or(|sender| sender.is_agent_request(&parts.headers))
}

/// As which agent an agent's clip is heard: as the one it names, or else as itself, by the turn it
/// shows. `None` is as nobody, with the engines of the Host.
///
/// An agent that is kept off cloud speech is heard as itself whomever it names. So is one that works
/// for an organization, unless whom it names works there too: what that organization decides of
/// speech holds for what its agents send, whomever its owner lets them reach. Where there is such an
/// agent, a clip that does not show whose it is may be theirs, and only a janitor can be named for
/// it.
pub(super) fn sent_as<'a>(
    directory: &'a Directory,
    parts: &Parts,
) -> Result<Option<&'a Arc<Member>>, Told> {
    let sender = parts.extensions.get::<ToolCaller>();
    let sender = sender.and_then(|sender| directory.by_id(&sender.agent_id));
    let named = header_text(&parts.headers, NAMED_CHAT);
    let named = directory.anyone(clarp_kernel::python::strip(&named));
    if let Some(sender) = sender.map(|sender| &sender.record) {
        let under_another_rule =
            |named: &Arc<Member>| sender.org_id.is_some() && named.record.org_id != sender.org_id;
        let itself = named.is_none_or(under_another_rule) || !sender.speaks_to_cloud();
        return Ok(if itself {
            directory.anyone(&sender.session)
        } else {
            named
        });
    }
    let has_a_rule =
        |agent: &Arc<Member>| agent.record.org_id.is_some() || !agent.record.speaks_to_cloud();
    let mut agents = directory.members.iter().chain(&directory.janitors);
    if !named.is_some_and(|named| named.record.is_janitor) && agents.any(has_a_rule) {
        let why = json!({ "error": "verified_turn_required", "message": NOT_SHOWN });
        return Err((StatusCode::FORBIDDEN, why));
    }
    Ok(named)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use axum::http::{Method, Request};

    use super::*;
    use crate::org::testing::{Host, OrgServer, done};

    /// As whom a clip is heard that an agent sends, with the turn of `by` (where that is an agent
    /// of this Host) and with this name.
    fn heard_as(host: &Host, by: &str, named: &str) -> Result<String, u16> {
        let directory = host.app.fleet.directory();
        let request = Request::builder().header(NAMED_CHAT, named).body(());
        let (mut parts, ()) = request.unwrap().into_parts();
        if let Some(sender) = directory.anyone(by) {
            let agent_id = sender.record.agent_id.clone();
            parts.extensions.insert(ToolCaller { agent_id, turn: 1 });
        }
        match sent_as(&directory, &parts) {
            Ok(agent) => Ok(agent.map_or_else(String::new, |it| it.record.session.clone())),
            Err((status, _)) => Err(status.as_u16()),
        }
    }

    #[tokio::test]
    async fn its_turn_tells_whose_a_clip_is_and_without_one_it_may_be_anybodys() {
        let host = Host::new("whose-clip").await;
        for name in ["agent-own", "agent-open", "agent-sweeper"] {
            host.agent(name, None).await;
        }
        let sweeper = json!({ "session": "agent-sweeper" });
        done(host.asks(Method::POST, "/janitors", sweeper).await);
        let heard = async |by: &str, named: &str, heard: Result<&str, u16>| {
            let heard = heard.map(str::to_owned);
            assert_eq!(heard_as(&host, by, named), heard, "{by:?} names {named:?}");
        };
        let keeps_off_the_cloud = async |off: Value| {
            let asked = json!({ "session": "agent-own", "cloud_speech": off });
            done(host.asks(Method::POST, "/agent-provider", asked).await);
        };

        // Nobody here has a rule of its own.
        heard("", "", Ok("")).await;
        heard("", "nobody-here", Ok("")).await;
        heard("", "agent-open", Ok("agent-open")).await;
        heard("agent-own", "", Ok("agent-own")).await;
        heard("agent-own", "nobody-here", Ok("agent-own")).await;
        heard("agent-own", "agent-open", Ok("agent-open")).await;

        // One that is kept off cloud speech does not get there by naming another.
        keeps_off_the_cloud(json!(false)).await;
        heard("agent-own", "agent-open", Ok("agent-own")).await;
        heard("agent-open", "", Ok("agent-open")).await;
        for named in ["", "nobody-here", "agent-open"] {
            heard("", named, Err(403)).await;
        }
        heard("", "agent-sweeper", Ok("agent-sweeper")).await;
        keeps_off_the_cloud(Value::Null).await;
        heard("", "agent-open", Ok("agent-open")).await;

        // Nor is anything taken for the owner's own that may be from an organization's agent.
        let org = OrgServer::start("org-alpha");
        org.person("alice", "member");
        host.joins(&org, "usr-alice").await;
        host.agent("agent-alice", Some("org-alpha")).await;
        host.agent("agent-ada", Some("org-alpha")).await;
        heard("agent-alice", "", Ok("agent-alice")).await;
        heard("agent-alice", "agent-ada", Ok("agent-ada")).await;
        heard("agent-alice", "agent-open", Ok("agent-alice")).await;
        heard("agent-alice", "agent-sweeper", Ok("agent-alice")).await;
        for named in ["", "agent-open", "agent-own"] {
            heard("", named, Err(403)).await;
        }
        heard("", "agent-sweeper", Ok("agent-sweeper")).await;
    }
}
