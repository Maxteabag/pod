use super::*;

/// A delivered card no longer has a timer to load its agent on restart, and of an agent that lies
/// closed only what it still asks is shown. The text match and the eventual action must both see
/// the real book.
pub(super) async fn decision_holder(
    app: &App,
    decision_id: &str,
    reader: Option<&crate::bound_privacy::Reader>,
) -> Result<(Arc<Member>, Arc<View>), ApiError> {
    let mut fleet = Fleet::holding(app, decision_id);
    let asker = fleet.asker(decision_id);
    if asker.is_none_or(|(_, view)| view.glanced)
        && let Some(id) = app
            .fleet
            .kept(DECISION_OWNER, decision_id.to_owned())
            .await?
        && let Some(owner) = decision_index::owner(&id)
    {
        // Open only the indexed agent, without restoring it to the roster.
        let directory = app.fleet.directory();
        if let Some(member) = directory.by_id(&owner)
            && member.agent.books_if_loaded().is_none()
        {
            let _ = member.agent.queue().await?;
        }
        fleet = Fleet::holding(app, decision_id);
    }
    let Some((member, view)) = fleet.asker(decision_id) else {
        return Err(refused(StatusCode::CONFLICT, "decision not found"));
    };
    // Authorize the exact holder whose decision is about to be used.
    if let Some(reader) = reader
        && !crate::bound_privacy::may_read(reader, &member.record)
    {
        return Err(crate::bound_privacy::words_refused(&member.record.persona));
    }
    Ok((member.clone(), view.clone()))
}

/// A card as it stands, whichever agent asked it, one that is put away too. `None` where this
/// Host has no such card.
pub(crate) async fn card_now(app: &App, decision_id: &str) -> Option<Artifact> {
    let (_, view) = decision_holder(app, decision_id, None).await.ok()?;
    let card = view.books.artifacts.of_decision(decision_id);
    card.filter(|card| card.deleted_at.is_none()).cloned()
}

/// The choice that a command means with its `option_id` where a card asks for a yes or a no.
pub(crate) fn approval_choice(option: &str) -> Option<&'static str> {
    match option {
        "accept" | "accepted" | "yes" => Some("accepted"),
        "reject" | "rejected" | "no" => Some("rejected"),
        _ => None,
    }
}

pub(crate) const USE_QUOTE: &str = "The card stays open. Use --reason to quote the user’s reply \
    after the latest revision. Only the owner may list your session in [agents] decision_on_behalf_sessions \
    to skip the quote only for another agent’s card.";

#[derive(Debug, Clone, PartialEq)]
pub struct Quotation {
    quote: String,
    other: Option<decisions::ChatAnswer>,
}

// The other chat is read before entering the asking agent's actor. Keep the
// actual row, never words supplied as authority by the calling tool.
async fn other_chat(
    caller: &Member,
    after: i64,
    quote: &str,
) -> Result<Option<decisions::ChatAnswer>, ApiError> {
    use clarp_actor::conversation::Which;
    use clarp_kernel::conversation::Entry;
    let mut page = caller.agent.tail(64, Which::All).await?;
    loop {
        for row in page.entries.iter().rev() {
            let Entry::Message(m) = &row.entry else {
                continue;
            };
            if let Some(mut proof) = clarp_actor::quoted_answer(m, row.ts_ms, after, quote) {
                proof.agent_id.clone_from(&caller.record.agent_id);
                return Ok(Some(proof));
            }
            if m.sent_at_ms.is_none() && row.ts_ms <= after {
                return Ok(None);
            }
        }
        let Some(oldest) = page.entries.first().filter(|_| page.has_more) else {
            return Ok(None);
        };
        let Some(next) = caller
            .agent
            .before(oldest.entry.id().to_owned(), 64, Which::All)
            .await?
        else {
            return Ok(None);
        };
        page = next;
    }
}

pub(super) async fn prepare(
    want: &mut Want,
    caller: &Member,
    owner: &Member,
    view: &View,
    data: &Map<String, Value>,
    restricted: bool,
) -> Result<(), ApiError> {
    let Want::Resolve {
        decision_id,
        chat_reply,
        verified,
        designated,
        expected_revision,
        ..
    } = want
    else {
        return Ok(());
    };
    if restricted || owner.record.org_id.is_some() {
        return Ok(());
    }
    let same = caller.record.agent_id == owner.record.agent_id;
    if !same && designated.iter().any(|s| s.trim() == verified.as_str()) {
        return Ok(());
    }
    // Only the owner file, never a name from a request, exempts an agent
    // answering another agent's question from bringing a quote.
    let quote = data
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let mut other = None;
    if !same
        && !quote.is_empty()
        && crate::bound_privacy::read_with(&caller.record, &owner.record)
        && let Some(card) = view.books.artifacts.of_decision(decision_id)
        && card
            .decision
            .as_ref()
            .is_some_and(|d| d.revision == *expected_revision && d.status == "pending")
    {
        other = other_chat(caller, card.updated_at.max(card.created_at), &quote).await?;
    }
    *chat_reply = Some(Quotation { quote, other });
    designated.push(verified.clone());
    Ok(())
}

pub(crate) fn verified_quote(
    actor: &Actor,
    record: &AgentRecord,
    card: Option<&Artifact>,
    revision: i64,
    request: Option<&Quotation>,
    through_app: bool,
) -> Result<Option<decisions::ChatAnswer>, ActorError> {
    let (Some(request), Some(card)) = (request, card) else {
        return Ok(None);
    };
    let eligible = card.agent_id == record.agent_id
        && card.there.is_none()
        && card.payload.get("input_hint").and_then(Value::as_str) != Some("one_time_code")
        && card.decision.as_ref().is_some_and(|d| {
            d.status == "pending"
                && !d.from_room
                && !d.host_managed_answer
                && d.revision == revision
        });
    if !eligible || request.quote.is_empty() {
        return Ok(None);
    }
    let after = card.created_at.max(card.updated_at);
    let mut found = actor.chat_answer(after, &request.quote)?;
    if let Some(proof) = &mut found {
        proof.agent_id.clone_from(&record.agent_id);
    } else {
        found = request.other.clone().filter(|p| p.sent_at_ms > after);
    }
    if let Some(proof) = &mut found {
        proof.through_app = through_app;
    }
    Ok(found)
}

/// Resolve here, before any device action is queued. Old clients would
/// otherwise submit the answer under their paired device's identity.
pub(crate) async fn app_decision(
    app: &App,
    action: &str,
    params: &Value,
    turn: Option<&str>,
) -> Result<Value, ApiError> {
    let caller = crate::turn_identity::presented(app, turn)
        .await?
        .ok_or_else(|| refused(StatusCode::FORBIDDEN, USE_QUOTE))?;
    let by = crate::bound_privacy::reader_of_agent(app, &caller.record);
    let id = params["id"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .ok_or_else(|| refused(StatusCode::BAD_REQUEST, "decision id required"))?;
    let (owner, view) = decision_holder(app, id, Some(&by)).await?;
    let card = view
        .books
        .artifacts
        .of_decision(id)
        .and_then(|a| a.decision.as_ref())
        .ok_or_else(|| refused(StatusCode::CONFLICT, "decision not found"))?;
    let (verb, body) = if action == "decision.dismiss" {
        if owner.record.agent_id != caller.record.agent_id {
            return Err(refused(
                StatusCode::FORBIDDEN,
                "Only the asking agent can withdraw this question.",
            ));
        }
        ("withdraw", json!({"session":caller.record.session}))
    } else {
        let mut body = json!({"on_behalf_session":caller.record.session,"expected_revision":params["expected_revision"].as_i64().unwrap_or(card.revision),"reason":params["reason"]});
        match (params["option_id"].as_str(), params["custom_text"].as_str()) {
            (Some(choice), None) if card.response_type == "approval" => {
                let choice = approval_choice(choice).ok_or_else(|| {
                    refused(StatusCode::BAD_REQUEST, "Choose accepted or rejected.")
                })?;
                body["choice"] = json!(choice);
            }
            (Some(id), None) => body["answer"] = json!({"option_id":id}),
            (None, Some(text)) => body["answer"] = json!({"text":text}),
            _ => {
                return Err(refused(
                    StatusCode::BAD_REQUEST,
                    "Give one option_id or custom_text.",
                ));
            }
        }
        ("resolve", body)
    };
    let data = body
        .as_object()
        .ok_or_else(|| refused(StatusCode::BAD_REQUEST, "invalid command"))?;
    let answer = decide_as(
        app,
        &format!("{id}/{verb}"),
        (turn, Side::Agent),
        Some(&Principal::Tools),
        data,
        true,
    )
    .await?;
    Ok(
        json!({"ok":true,"commands":[{"action":action,"status":"applied","result":{"changed":answer["changed"],"decision_id":id}}]}),
    )
}
