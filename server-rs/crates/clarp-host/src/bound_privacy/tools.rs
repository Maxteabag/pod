pub use clarp_privacy::TOOL_REFUSED;

use super::{AsAgentPrivacy, REFUSED, Reader, Withheld, reader_of_call, refusal_words};
use crate::edge::App;
use crate::fleet::AgentRecord;
use crate::tools::{ToolAnswer, ToolCall};

/// Whose call this is. A turn that cannot be placed reads as an agent that cannot say whose it
/// is; where agents work for organizations the call is refused, for it may be of any of them.
pub(crate) async fn caller_of(
    app: &App,
    call: &ToolCall,
    owner_token: bool,
) -> Result<Reader, ToolAnswer> {
    match reader_of_call(app, call, owner_token).await {
        Err(why) if super::crossing::drawn(&app.fleet.directory()) => {
            let said = format!("{}: {}", call.tool, why.message());
            Err(ToolAnswer::said(TOOL_REFUSED, said))
        }
        reader => Ok(reader.unwrap_or(Reader::Unknown)),
    }
}

/// What an agent is given of a message a bound agent sends it, where it may not read the
/// sender: that one came, and not what it says. `None` where it may read it.
pub fn withheld_message(sender: &AgentRecord, recipient: &AgentRecord) -> Option<String> {
    clarp_privacy::withheld_message(&sender.as_agent_privacy(), &recipient.as_agent_privacy())
}

/// Like [`withheld_message`], taking the Host's `org_agents_reach_owner` setting into account so
/// an organization's agent allowed to reach the owner delivers its words to personal agents.
pub(crate) fn withheld_message_in(
    app: &App,
    sender: &AgentRecord,
    recipient: &AgentRecord,
) -> Option<String> {
    let sender_reader = super::reader_of_agent(app, sender);
    clarp_privacy::withheld_message_from(
        &sender_reader,
        &sender.as_agent_privacy(),
        &recipient.as_agent_privacy(),
    )
}

/// The refusal of a tool's read about a withheld agent: one named by its session or id, by a
/// goal of its, or by an artifact it made. `None` where the call reads no such agent. One across
/// the line between organizations is not acted on either ([`super::crossing`]).
pub async fn tool_refused(
    app: &App,
    call: &crate::tools::ToolCall,
    reader: &Reader,
    withheld: &Withheld,
) -> Option<crate::tools::ToolAnswer> {
    if let Some(refused) = super::crossing::tool(app, call, reader, withheld).await {
        return Some(refused);
    }
    let verb = call.argv.first().map_or("", String::as_str);
    if !clarp_privacy::reads_about(&call.tool, verb) {
        return None;
    }
    let goals = !matches!(
        call.tool.as_str(),
        "pod-agent-artifacts" | "pod-story" | "clarp-agent-artifacts" | "clarp-story"
    );
    let about = call.argv.iter().find_map(|said| {
        let said = said.trim();
        let said = said.strip_prefix("--session=").unwrap_or(said);
        let maker = (!goals)
            .then(|| crate::library::maker_of(app, said))
            .flatten();
        let owner = goals.then(|| crate::goaltool::owner_of(said).to_string());
        [Some(said.to_string()), maker, owner]
            .into_iter()
            .flatten()
            .find(|agent| withheld.has(agent))
    })?;
    let directory = app.fleet.directory();
    let mut everyone = directory.members.iter().chain(directory.janitors.iter());
    let persona = everyone
        .find(|member| member.record.session == about || member.record.agent_id == about)
        .map_or_else(|| about.clone(), |member| member.record.persona.clone());
    Some(crate::tools::ToolAnswer::said(
        TOOL_REFUSED,
        format!("{}: {REFUSED}: {}", call.tool, refusal_words(&persona)),
    ))
}

/// A tool's answer with every object of a withheld agent in what it printed as JSON blanked.
pub fn tool_blanked(
    mut answer: crate::tools::ToolAnswer,
    withheld: &Withheld,
) -> crate::tools::ToolAnswer {
    if let Some(redacted) = withheld.blank_json_stdout(&answer.stdout) {
        answer.stdout = redacted;
    }
    answer
}
