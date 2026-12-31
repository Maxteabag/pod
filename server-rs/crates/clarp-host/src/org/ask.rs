//! What an agent asks its owner about an organization, on a card in its own chat: what the owner
//! alone decides there. This computer does it once they have said yes, and tells the agent only
//! where that could not be done.

use clarp_kernel::artifacts::decisions::Ask;
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::{Admission, Origin};
use serde_json::Value;

use super::artifacts;
use super::people::{self, Words};
use super::server::OrgRefusal;
use super::who::Asker;
use crate::bound_privacy::{Asked, Change, ask_for_org};
use crate::edge::App;
use crate::fleet::AgentRecord;

/// What the asking agent is told beside the card.
pub(super) const WAITS: &str = "Your owner was asked on a card. Nothing changes until they say \
                                yes. This computer does it then: do not do it again.";

/// Asks for a change about an agent, or about what is this agent's. The same question is not put
/// twice while it waits.
pub(super) async fn asked(
    app: &App,
    asker: &Asker,
    of: &AgentRecord,
    change: Change,
    card: Ask,
) -> Result<Value, OrgRefusal> {
    let asked = ask_for_org(app, &asker.0, of, change, card).await;
    asked.map_err(|(status, body)| {
        let text = |key: &str| body[key].as_str().unwrap_or_default().to_owned();
        OrgRefusal::new(status.as_u16(), &text("error"), text("message"))
    })
}

/// What the agent that asks is called.
pub(super) fn asks(app: &App, asker: &Asker) -> String {
    let agent = asker.agent(app);
    agent.map_or_else(|| "An agent".to_owned(), |agent| agent.record.persona.clone())
}

/// Does what the owner said yes to. Where it cannot be done, the agent that asked hears that, in
/// words of this computer's own.
pub(crate) async fn approved(app: &App, asked: &Asked) {
    let (what, done) = match &asked.change {
        Change::Sharing {
            org_id,
            artifact_id,
            sharing,
        } => (
            format!("change who can read the artifact {artifact_id} of {org_id}"),
            artifacts::shares(app, org_id, artifact_id, sharing).await,
        ),
        Change::Unshare { artifact_id } => (
            format!("end the sharing of the artifact {artifact_id}"),
            artifacts::ended(app, artifact_id).await,
        ),
        Change::Profile {
            org_id,
            display_name,
            bio,
            revision,
        } => {
            let words = Words {
                display_name: display_name.clone(),
                bio: bio.clone(),
            };
            let done = people::written(app, org_id, words, *revision).await;
            (format!("change your owner's profile in {org_id}"), done.map(|_| ()))
        }
        Change::Reader { .. } | Change::Binding { .. } | Change::Org { .. } => return,
    };
    let Err(why) = done else {
        return;
    };
    eprintln!("clarp-host: what an owner approved was not done: {}", why.code);
    // The code is a word of the server's. Nothing else it says is told in a turn like this one.
    let code: String = why.code.chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_').collect();
    let code: String = code.chars().take(60).collect();
    let text = format!(
        "Your owner said yes to a request of yours: to {what}. It was not done ({code}). Look at \
         how it stands before you ask again."
    );
    tell(app, asked, text).await;
}

async fn tell(app: &App, asked: &Asked, text: String) {
    let directory = app.fleet.directory();
    let Some(agent) = directory.member_by_id(&asked.asker_id) else {
        return;
    };
    let message = Message {
        id: format!("u-org-asked-{}", asked.decision_id),
        text,
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        unminted: true,
        ..Message::default()
    };
    if let Err(why) = agent.agent.send(message, Admission::Background).await {
        eprintln!("clarp-host: an agent was not told what became of its request: {}", why.0);
    }
}
