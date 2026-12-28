//! Starting a turn of the agent for what a check found, where its model says that the agent itself
//! has to act on it now.
//!
//! What a check said is told to the agent in its next turn anyway, whoever asks for that turn
//! (`clarp_actor::Actor::tap`), and that costs no turn of its own. So a wake carries no copy of it:
//! it is a turn that begins now, and is told as any other. The check only looks at turns the user
//! asked for, so a woken turn is followed by no check, and wakes nobody again.

use clarp_kernel::turn::AFTERTHOUGHT_WAKE_PREFIX;
use clarp_protocol::requests::SendRequest;

use super::{Settings, Track, quiet_now};
use crate::edge::App;
use crate::fleet::Member;

/// What a check's model is told of it.
pub(super) const WAKE: &str = "If you speak, your session in that chat reads the message and your \
`note_for_agent` at the start of its next turn, whenever that is, at no extra cost. `wake_agent` \
starts that turn right away instead, for when you should act on this there before the user writes \
again. Whether that is worth a turn is your call; most often the user reading it is enough. In quiet \
hours none is started. Until a turn starts nothing more is done, so tell the user that you will do \
something only where it will be.";

/// The prompt of the turn. The words of the check are in the block before it.
const PROMPT: &str = "A check of your work in this chat found something it wants you to act on now, \
without waiting for the user. What it told them, and what it left for you alone, is in the \
<clarp-afterthoughts> block; if there is none here, an earlier turn of yours had it. Do what it \
calls for, within what the user has asked and allowed, and tell them briefly what you did. If it is \
taken care of already, or is wrong, say so in a line. The user did not write this message.";

/// Has the agent begin a turn for what was just said under `name`, once, behind whatever runs. In
/// quiet hours it does not: it is told in its next turn. What became of it is added to the note.
pub(super) async fn now(app: &App, member: &Member, track: Track, name: &str, note: &mut String) {
    let settings = Settings::of(&app.fleet.directory());
    if quiet_now(app, &settings) {
        note.push_str("\n(The agent was not woken: quiet hours.)");
        return;
    }
    let request = SendRequest {
        session: member.record.session.clone(),
        text: PROMPT.to_owned(),
        client_msg_id: Some(format!("{AFTERTHOUGHT_WAKE_PREFIX}{}-{name}", track.word())),
        synthesize_audio: Some(false),
        hands_free: Some(false),
        force_session: Some(true),
        queue_if_busy: Some(true),
        origin: Some("automation".to_owned()),
        ..SendRequest::default()
    };
    match crate::edge::send_own(app, request).await {
        Ok(_) => note.push_str("\n(The agent was woken to act on it.)"),
        Err(why) => {
            eprintln!(
                "clarp-host: {} was not woken for an afterthought: {}",
                member.record.session,
                why.message()
            );
            note.push_str("\n(The agent could not be woken.)");
        }
    }
}
