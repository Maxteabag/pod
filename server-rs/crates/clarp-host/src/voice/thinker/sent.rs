//! The user's words are sent (`call_thinking` of `POST /send`): what was found while they were
//! being said goes to the agent with them.
//!
//! A send is refused where it names what is not the caller's, and before anything is done with
//! it. Everything else, a helper that is gone, slow or has found nothing, leaves the send as it
//! is without one.
use super::calls::Call;
use super::tools::framed;
use crate::coordination::Made;
use crate::edge::{ApiError, App, Principal};
use crate::fleet::AgentRecord;
use crate::live_agent::brief::Receipt;
use axum::http::{HeaderMap, StatusCode};
use clarp_protocol::requests::SendRequest;
use clarp_protocol::responses::CallThinkingSent;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Who the user's own app is, where the request came from one: not from an agent, another Host,
/// or a device that may only read and send.
pub(crate) fn own_app(app: &App, principal: &Principal, headers: &HeaderMap) -> Option<String> {
    let from_another =
        principal.is_agent_request(headers) || crate::coordination::from_a_peer(headers);
    (!from_another && principal.connector_owner(app))
        .then(|| crate::calls::caller(principal).ok())
        .flatten()
}

/// Refuses a send that names words which are not its caller's, not of this agent or call, or
/// which this Host never named. A session that is over is no reason to refuse the user's words.
pub(crate) fn checked(app: &App, made: &Made, request: &SendRequest) -> Result<(), ApiError> {
    let Some(named) = &request.call_thinking else {
        return Ok(());
    };
    let refused = |why: &str| Err(ApiError::new(StatusCode::FORBIDDEN, why));
    let Some(owner) = &made.own_app else {
        return refused("call_thinking is for the user's own app");
    };
    let Some(call) = app.mouth.thinkers.get(&named.session_id) else {
        return Ok(());
    };
    if call.whose.owner != *owner {
        return refused("this call_thinking session is another's");
    }
    let session = request.session.trim();
    if !session.is_empty()
        && let Some(member) = app.member(session)
        && member.record.agent_id != call.agent_id
    {
        return refused("this call_thinking session is of another agent");
    }
    let call_id = request.call_id.as_deref().map(str::trim);
    if call_id.is_some_and(|id| !id.is_empty() && Some(id) != call.whose.call_id.as_deref()) {
        return refused("this call_thinking session is of another call");
    }
    if !call.knows(&named.nonce) {
        return refused("this call_thinking session has no words of this nonce");
    }
    Ok(())
}

/// What goes with a message to this agent, and what the app is told of it. It never waits.
pub(crate) fn taken(
    app: &App,
    made: &Made,
    request: &SendRequest,
    by_user: bool,
    (record, id, text): (&AgentRecord, &str, &str),
) -> (Vec<String>, Option<CallThinkingSent>) {
    let named = request.call_thinking.as_ref().filter(|_| by_user);
    let call: Option<(Arc<Call>, &str)> = named.and_then(|named| {
        let call = app.mouth.thinkers.get(&named.session_id)?;
        let is_theirs = made.own_app.as_ref() == Some(&call.whose.owner);
        is_theirs.then_some((call, named.nonce.as_str()))
    });
    let Some((call, nonce)) = call else {
        return (Vec::new(), None);
    };
    // The words are over whoever they went to.
    let found = call.sent(nonce, id);
    let voice = call.whose.call_id.is_none();
    if voice {
        app.mouth
            .thinkers
            .end(&call.id, "the voice message was sent");
    }
    let found = found.filter(|value| {
        call.thinker.is_for(app, record)
            && call.whose.scope().mode_of(app, &call.agent_id)
                != clarp_kernel::call_thinking::Mode::Off
            && (!voice
                || value["words"].as_str().is_some_and(|heard| {
                    !heard.is_empty() && super::calls::continues(heard, text.trim())
                }))
    });
    let tool = clarp_backend::by_id(&record.backend);
    let most = tool.and_then(|tool| tool.message_most());
    let room = most.map(|most| most.saturating_sub(text.len()));
    let told = found.and_then(|found| Some((written(&found, room)?, found["revision"].as_u64())));
    let (told, brief_revision) = told.unzip();
    if voice {
        return (told.into_iter().collect(), None);
    }
    let sent = CallThinkingSent {
        session_id: call.id.clone(),
        nonce: call.nonce(),
        brief_revision: brief_revision.flatten(),
    };
    (told.into_iter().collect(), Some(sent))
}

/// What was found, for the agent: which words it was made for, what the model made of it, and
/// every result in its frame. Where the agent's tool takes only so much (`room`, in bytes), the
/// results that the model rests on go first, and those left out are named. `None` where not even
/// that fits.
pub(super) fn written(found: &Value, room: Option<usize>) -> Option<String> {
    let room = room.unwrap_or(usize::MAX);
    let receipts: Vec<Receipt> = serde_json::from_value(found["receipts"].clone()).ok()?;
    let cited = |receipt: &Receipt| {
        let mut cite = found["reading"]["cite"].as_array().into_iter().flatten();
        cite.any(|id| *id == receipt.id.as_str())
    };
    let framed: Vec<String> = receipts.iter().map(framed).collect();
    // The newest of the rest first: they were looked up for later words.
    let mut order: Vec<usize> = (0..receipts.len()).rev().collect();
    order.sort_by_key(|at| !cited(&receipts[*at]));
    let mut whole: BTreeSet<usize> = order.iter().copied().collect();
    loop {
        let row = |(at, receipt): (usize, &Receipt)| {
            let mut row = json!({
                "receipt": receipt.id, "revision": receipt.revision, "status": receipt.status,
            });
            if !whole.contains(&at) {
                row["left_out"] = json!({
                    "tool": receipt.kind, "args": receipt.argument, "bytes": receipt.result.len(),
                    "why": "you can take no more in one message; look it up yourself if it matters",
                });
            }
            row
        };
        let results: Vec<Value> = receipts.iter().enumerate().map(row).collect();
        let head = json!({
            "words_heard": found["words"], "revision": found["revision"],
            "words_at_each_revision": found["read"], "findings": found["reading"],
            "results": results,
        });
        // In JSON these stand only inside a string.
        let head = head.to_string().replace('<', "\\u003c");
        let texts = whole.iter().map(|at| framed[*at].as_str());
        let text = std::iter::once(head.as_str())
            .chain(texts)
            .collect::<Vec<_>>()
            .join("\n");
        if text.len() <= room {
            return Some(text);
        }
        // Without the last of those that are still whole.
        let last = order.pop()?;
        whole.remove(&last);
    }
}
