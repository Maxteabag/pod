//! An agent that would share something in a turn its user did not write in asks them for it: on a
//! card that says what goes out, for whom and for how long.
//!
//! The yes to it is the user's own, and it is a yes to one link to what the artifact said when the
//! card was made. This Host makes that link itself, once, and tells it to the agent. So a janitor
//! or work at night comes to a link without anybody having to type, and never to another one.

use clarp_kernel::artifacts::decisions::{Ask, ForAgent};
use clarp_kernel::turn::LINK_ASKED_PREFIX;
use serde_json::{Value, json};

use super::making::{self, Wish, name};
use super::words;
use crate::bound_privacy::{Asked, Change, ask_for_itself};
use crate::edge::App;
use crate::fleet::Member;
use crate::org::ask::tell;

const WAITS: &str = "Your user was asked on a card. No link is made until they say yes. This \
    computer makes it then and tells you: do not ask again, and go on with your other work. You \
    find it with `links` too.";

/// What an agent asks for.
pub(super) struct Asking {
    pub artifact_id: String,
    /// In milliseconds from the yes.
    pub life: i64,
    pub one_person: bool,
    pub from_name: String,
    pub whom: String,
}

/// Puts the question. Answers the agent that it was put.
pub(super) async fn ask(app: &App, asker: &Member, asking: Asking) -> Result<Value, String> {
    let told = |why: crate::edge::ApiError| why.message().to_owned();
    super::origin(app).map_err(told)?;
    let asking = Asking {
        from_name: name(&asking.from_name),
        whom: name(&asking.whom),
        ..asking
    };
    let out = making::outgoing(app, &asking.artifact_id, &asking.from_name, false).await;
    let out = out.map_err(told)?;
    let title = out.title().to_owned();
    let by = &asker.record.persona;
    let agents = ForAgent {
        question: format!(
            "{by} asks for a link to the artifact {}.",
            asking.artifact_id
        ),
        ..ForAgent::default()
    };
    let card = Ask {
        by_host: true,
        ..words::card(by, &title, &asking, &out.told).ask(agents)
    };
    let change = Change::Link {
        artifact_id: asking.artifact_id.clone(),
        title,
        says: out.says,
        unchecked: out.told.unchecked_as(),
        life: asking.life,
        one_person: asking.one_person,
        from_name: asking.from_name,
        whom: asking.whom,
    };
    let made = ask_for_itself(app, asker, change, card).await;
    let made =
        made.map_err(|(_, why)| why["message"].as_str().unwrap_or("not asked").to_owned())?;
    Ok(json!({
        "artifact_id": asking.artifact_id,
        "asked": {
            "artifact_id": made["artifact_id"],
            "decision_id": made["decision"]["decision_id"],
        },
        "note": WAITS,
    }))
}

/// Makes the link the user said yes to, and tells the agent that asked for it.
pub(crate) async fn approved(app: &App, asked: &Asked) {
    let Change::Link {
        artifact_id,
        title,
        says,
        life,
        one_person,
        from_name,
        unchecked,
        ..
    } = &asked.change
    else {
        return;
    };
    let Some(asker) = app.fleet.directory().anyone(&asked.asker_id).cloned() else {
        return;
    };
    let agreed = asked.agreed_at.unwrap_or_else(|| app.clock.now_ms());
    let wish = Wish {
        expires_at: agreed.saturating_add(*life),
        one_person: *one_person,
        from_name: from_name.clone(),
        says: Some(says.clone()),
        asked: asked.decision_id.clone(),
        unchecked: unchecked.clone(),
    };
    // It may have been made already, where this Host stopped before its agent heard of it.
    let before = app.share_links.place().map(super::Place::all_sent);
    let mut before = before.unwrap_or_default().into_iter();
    let made = match before.find(|row| row.asked == asked.decision_id) {
        Some(row) => Ok(row),
        None => {
            let made = making::make(app, artifact_id, wish, &asker.record.session).await;
            made.map(|(row, _)| row)
        }
    };
    let line = words::became(title, made.is_ok());
    let text = match made {
        Ok(row) => format!(
            "Your user said yes to your request for a link to the artifact {artifact_id}. Here is \
             that one link, which works for {}: {}",
            words::long(*life).en,
            row.url
        ),
        Err(why) => {
            eprintln!(
                "clarp-host: a link the user said yes to was not made: {}",
                why.message()
            );
            format!(
                "Your user said yes to your request for a link to the artifact {artifact_id}, but \
                 it was not made: {} Ask again only if it is still needed.",
                why.message()
            )
        }
    };
    let id = format!("{LINK_ASKED_PREFIX}{}", asked.decision_id);
    tell(app, &asked.asker_id, id, (line, text)).await;
}
