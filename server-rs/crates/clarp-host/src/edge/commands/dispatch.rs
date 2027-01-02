//! Send execution (`send_as`/`send_as_with`), stop, slot repair, and agent selection.

use super::*;

pub(in crate::edge) async fn send_as(
    app: &App,
    request: SendRequest,
    own: bool,
    binding: Option<(&str, &str, u64)>,
    made: &crate::coordination::Made,
    recipient: Option<&mut String>,
) -> Result<SendResponse, ApiError> {
    send_as_with(
        app,
        request,
        own,
        binding,
        made,
        recipient,
        OracleDestination::Public,
    )
    .await
}

pub(in crate::edge) async fn send_as_with(
    app: &App,
    request: SendRequest,
    own: bool,
    binding: Option<(&str, &str, u64)>,
    made: &crate::coordination::Made,
    recipient: Option<&mut String>,
    destination: OracleDestination<'_>,
) -> Result<SendResponse, ApiError> {
    // What the Python Host refuses a send with, in its order and its words (plain text).
    let text = python::strip(&request.text).to_string();
    if text.is_empty() {
        return Err(ApiError::plain(StatusCode::BAD_REQUEST, "empty text"));
    }
    // What the owner's send does while the agent works (feature `send_while_busy`); only the
    // owner's own send said to the agent acts on it, which the agent's thread decides.
    let while_busy = match request.while_busy.as_deref().map(python::strip) {
        None => crate::agent::Busy::Unasked,
        Some(word) => match clarp_kernel::while_busy::WhileBusy::named(word) {
            Some(asked) => crate::agent::Busy::Asked(asked),
            None => {
                return Err(ApiError::plain(
                    StatusCode::BAD_REQUEST,
                    clarp_kernel::while_busy::NOT_A_VALUE,
                ));
            }
        },
    };
    // The trace it travels under: the one it names, or one of the Host's.
    let trace_id = match request.trace_id.as_deref().map(python::strip) {
        Some(named) if !named.is_empty() => named.to_string(),
        _ => ids::hex(8),
    };
    // Whom it is for. What was typed, or dictated for the agent that is open, is for the
    // agent it names. What was dictated hands-free stays with the agent that is open, word for
    // word: who is meant in the words is for a model to say (`addressed`).
    let asked = match python::strip(&request.session) {
        "" => addressed::DEFAULT_SESSION,
        asked => asked,
    };
    let forced = request.force_session == Some(true) || request.hands_free != Some(true);
    let (member, chosen) = if forced {
        let found = app.member(asked).or_else(|| {
            matches!(destination, OracleDestination::Tool)
                .then(|| app.oracle_internal_named(asked))
                .flatten()
        });
        let Some(member) = found else {
            return Err(ApiError::plain(
                StatusCode::NOT_FOUND,
                "unknown forced agent",
            ));
        };
        (member, true)
    } else if request.orchestrator_fallback == Some(true) {
        // The app could not tell whom it is for and asks the router of spoken messages. This
        // Host has none: the answer of a Python Host whose router is off, which is how it
        // comes. Nothing is sent, and the app asks its user.
        return Ok(SendResponse {
            ok: true,
            trace_id,
            orchestrator: Some(
                json!({ "action": "disabled", "decision_id": null, "decision": null }),
            ),
            ..SendResponse::default()
        });
    } else {
        let directory = app.fleet.directory();
        let open = directory
            .focus
            .as_deref()
            .and_then(|open| directory.by_id(open))
            .map_or("", |member| member.record.session.as_str());
        let session = addressed::target((asked, open, addressed::DEFAULT_SESSION), |session| {
            directory.by_session(session).is_some()
        });
        let Some(member) = directory.by_session(session).cloned() else {
            return Err(ApiError::plain(StatusCode::NOT_FOUND, "unknown agent"));
        };
        (member, false)
    };
    if let Some(owner) = request.if_agent_id.as_deref()
        && owner != member.record.agent_id
    {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "notification_target_changed",
        ));
    }
    // Check the same member handle that will own the send. Another
    // thread can reassign a session between two directory snapshots.
    if let OracleDestination::Direct(id) | OracleDestination::Mind(id, _) = destination
        && (member.record.agent_id != id
            || member.record.session != asked
            || member.record.archived_at_ms.is_some()
            || member.record.is_janitor)
    {
        return Err(ApiError::plain(
            StatusCode::NOT_FOUND,
            "unknown forced agent",
        ));
    }
    if let Some(recipient) = recipient {
        recipient.clone_from(&member.record.agent_id);
    }
    member.agent.accepting_work()?;
    member.agent.require_here()?;
    // Refuse an obsolete selection before accepting text. Launch checks again for
    // work already in the queue when a grant or profile is withdrawn.
    let org_id = member.record.org_id.as_deref();
    if let Some(why) = org_id.and_then(|org_id| app.governing(Some(org_id)).unready()) {
        return Err(why.into());
    }
    app.routing_of(org_id)
        .selection(&member.record.backend, &member.record.model)
        .map_err(|code| ApiError::new(StatusCode::FORBIDDEN, code))?;
    // A tool that takes its message on its command line takes no more than fits there:
    // refused before anything is kept, in the Python Host's words.
    let tool = clarp_backend::by_id(&member.record.backend);
    if let Some(most) = tool.and_then(|tool| tool.message_most())
        && text.len() > most
    {
        let why = format!(
            "This message is {} KiB, more than the {} KiB this agent can take in one \
             message. Shorten it or split it into several messages.",
            text.len() / 1024,
            most / 1024
        );
        return Err(ApiError::plain(StatusCode::PAYLOAD_TOO_LARGE, why));
    }
    // Who it comes from. A sender named in the body is a claim. It supplies the message's
    // sender, while a user or Oracle origin still governs the coordination audience (PR 482).
    // Without a sender, use the origin the client names if it is allowed, or the user.
    // Only the Host can stamp an origin such as a janitor.
    //
    // Who made it decides too (the Python Host's `SendRequest.from_payload`, its PR 482): a
    // send made from another agent's own turn (the token it presents) is that agent's, its
    // sender where it names none, and never the user's word; a turn of one agent may not name
    // another as its sender; a peer Host forwards only its agents' messages; and an agent
    // waking itself from its own turn is automation.
    let (caller, caller_session) = made.turn.clone().unwrap_or_default();
    let known_sender = sender_known(app, request.sender.as_ref());
    let provided = sender_named(request.sender.as_ref())
        .map(python::strip)
        .filter(|name| !name.is_empty());
    let foreign = made.internal_sender.or_else(|| {
        provided.filter(|_| {
            made.owner_token && made.turn.is_none() && !made.peer && known_sender.is_empty()
        })
    });
    let principal_sender = if made.internal_sender.is_some() {
        ""
    } else {
        &known_sender
    };
    let mut principal = coordination::principal(
        &member.record.agent_id,
        principal_sender,
        &caller,
        caller_session.as_deref(),
    )
    .map_err(crate::coordination::refused)?;
    let mut claimed = request.sender.as_ref();
    if caller_session.is_some() && known_sender.is_empty() && provided.is_some() {
        // A foreign label cannot stand in for a local agent with a verified turn.
        claimed = None;
        principal.sender_agent_id.clone_from(&caller);
    }
    let sender = if let Some(name) = foreign {
        Some(Sender {
            agent_id: String::new(),
            name: name.to_owned(),
            session: name.to_owned(),
        })
    } else {
        sender(app, claimed).or_else(|| {
            (!principal.sender_agent_id.is_empty())
                .then(|| sender_by_id(app, &principal.sender_agent_id))
                .flatten()
        })
    };
    // Nobody writes across the line between organizations but the owner, whatever way the
    // message came here (`bound_privacy`).
    let from = sender.as_ref().map(|sender| sender.agent_id.as_str());
    crate::bound_privacy::may_send(app, made, from, &member.record)?;
    // From an agent bound to a model provider of its own, to an agent that may not read it:
    // that a message came, and not what it says (`bound_privacy`).
    let withheld = sender
        .as_ref()
        .filter(|sender| !sender.agent_id.is_empty())
        .and_then(|sender| {
            let directory = app.fleet.directory();
            let from = directory.by_id(&sender.agent_id)?;
            crate::bound_privacy::withheld_message(&from.record, &member.record)
        });
    let words_withheld = withheld.is_some();
    let text = withheld.unwrap_or(text);
    if let Some(sender) = &sender
        && app
            .fleet
            .delegation_view
            .has_principal(&member.record.agent_id)
    {
        let delegation = app
            .fleet
            .goal_delegation(crate::fleet::delegations::Request::Current(
                member.record.agent_id.clone(),
            ))
            .await?;
        if delegation["delegate_agent_id"].as_str() == Some(sender.agent_id.as_str()) {
            return Err(ApiError::plain(
                StatusCode::FORBIDDEN,
                "a bookkeeping delegate does not message its principal",
            ));
        }
    }
    let from_agent = || Origin::Agent {
        agent_id: sender
            .as_ref()
            .map(|sender| sender.agent_id.clone())
            .unwrap_or_default(),
    };
    let named = if foreign.is_some() {
        "agent".to_owned()
    } else {
        coordination::origin(request.origin.as_deref(), &principal, made.peer)
    };
    // The local prompt tool and scheduler mark their housekeeping before it gets here.
    // A shared origin name or sender identity alone does not identify a reminder.
    let coordination = (coordination::is_coordination(
        &member.record.agent_id,
        Some(&named),
        Some(&principal.sender_agent_id),
    ) || made.housekeeping)
        .then(|| principal.sender_agent_id.clone());
    if named == "heartbeat" && app.config.heartbeats_disabled {
        // A Host whose heartbeats are off takes none from outside either: the Python Host's
        // words for it.
        return Err(ApiError::plain(
            StatusCode::CONFLICT,
            "Heartbeats are disabled on this computer",
        ));
    }
    let origin = match (sender.is_some(), named.as_str()) {
        (true, _) | (false, "agent") => from_agent(),
        (false, "oracle" | "schedule" | "automation" | "watcher" | "heartbeat") => {
            Origin::Trigger {
                name: named.clone(),
            }
        }
        (false, _) => Origin::User,
    };
    let now_ms = app.clock.now_ms();
    // Defense-in-depth Lockdown Mode v2 enforcement:
    // 1. User sends to any non-whitelisted session (including hands-free routed targets) are rejected.
    // 2. Whitelisted agents cannot relay/message non-whitelisted agents during active Lockdown.
    //    Non-whitelisted autonomous background agents are unaffected.
    let mut lockdown_gate = None;
    if origin == Origin::User && !own {
        let caller_device_id = made.caller_device_id.as_deref();
        if let Some(summary) = app.lockdown.blocked_for_session_for_caller(
            now_ms,
            &member.record.session,
            caller_device_id,
        ) {
            return Err(crate::lockdown::locked_api_error(&summary));
        }
        lockdown_gate = app.lockdown.security_gate_for_session_for_caller(
            now_ms,
            &member.record.session,
            caller_device_id,
        );
    } else if !own {
        let caller_session_name = caller_session
            .as_deref()
            .or_else(|| sender.as_ref().map(|s| s.session.as_str()));
        if let Some(from_sess) = caller_session_name
            && let Some(summary) = app.lockdown.blocked_cross_agent_bypass(
                now_ms,
                from_sess,
                Some(member.record.session.as_str()),
            )
        {
            return Err(crate::lockdown::bypass_blocked_api_error(&summary));
        }
    }
    // A person's words in a call are speech, answered aloud unless the app says otherwise:
    // its greeting, and what it sends with the call's id.
    let mut fluid = match destination {
        OracleDestination::Mind(_, told) => Some(told.clone()),
        _ => crate::voice::fluid::of(&request, member.agent.view().speech.lines())?,
    };
    if let Some(fluid) = fluid.as_mut().filter(|fluid| fluid.speaks()) {
        let session = &member.record.session;
        fluid.waited = app.mouth.waits.told(session, &fluid.heard, now_ms);
    }
    // Whatever the setting says: in a fluid call the agent never works on in the background once
    // the user has spoken again. Its turn is stopped and it goes on from the new words.
    let while_busy = if fluid.is_some() {
        crate::agent::Busy::Asked(clarp_kernel::while_busy::WhileBusy::TakeOver)
    } else {
        while_busy
    };
    let in_a_call = binding.is_some()
        || fluid.is_some()
        || request
            .call_id
            .as_deref()
            .is_some_and(|call| !python::strip(call).is_empty());
    let spoken_unasked = in_a_call && origin == Origin::User;
    // Only a person moves the focus: the user, and the Oracle acting on what the user said
    // (the Python Host's `origins.FOCUS_ORIGINS`).
    let by_a_person = origin.is_user_send();
    // A message to an agent that is busy waits its turn, as on the Python Host, in the queue,
    // and enters the conversation when its turn starts, whoever sent it (issue 491). What
    // differs is what is told of it. A plain message was said: it keeps its delivery receipt
    // while it waits. One sent with `queue_if_busy` was left for later: it goes through the
    // queue even when nothing is in its way, and when it does not come from a person, a Stop
    // holds it. A person's plain message never waits behind a turn that is not a person's:
    // the agent steers it into that turn where its tool takes it now, else admits it direct
    // and that turn makes way (issue 839, `Agent::owner_goes_first`, `Actor::can_steer`).
    // A message from another agent of this Host never takes a running turn's place either:
    // it waits behind it like one left for later, and a Stop that came before does not hold
    // it (the Python Host's rule for a peer's message; one that asks to wait keeps its own).
    let from_peer =
        foreign.is_some() || matches!(&origin, Origin::Agent { agent_id } if !agent_id.is_empty());
    let admission = match (request.queue_if_busy.unwrap_or(false), by_a_person) {
        (false, _) if from_peer => Admission::Later,
        (false, _) => Admission::Queue,
        (true, true) => Admission::Later,
        (true, false) => Admission::Background,
    };
    // The id the app minted for it; where it minted none, its trace is its id, as on the
    // Python Host. It is filed under that id as it is where the id has the mark of a
    // message, as the phone's ids have, and with the mark before it otherwise.
    let minted = request.client_msg_id.as_deref().map(python::strip);
    let minted = minted.filter(|minted| !minted.is_empty());
    let (id, marked) = Message::filed(minted.unwrap_or(&trace_id));
    // The app names the sessions whose agents said something its user has not heard (the
    // first 64 names of a list; anything else names none).
    let unheard = match &request.unheard_audio_sessions {
        Some(Value::Array(sessions)) => {
            let named = sessions.iter().take(64).filter_map(Value::as_str);
            named
                .map(python::strip)
                .any(|session| session == member.record.session)
        }
        _ => false,
    };
    // Answered aloud only when the app asks for it: it does when its user has voice on. A send
    // that says nothing is answered in text, whoever sent it, but for a person's words in a
    // call. And never where nothing on this Host could speak the agent: such a turn is not
    // framed as spoken, and its reply is not reported as not spoken (issue 802); the agent's
    // profile says once that speech is not set up.
    // A fluid call is speech alone: it never falls back to text. Where another model speaks for
    // the agent, its own voice never does.
    let wants_speak = match &fluid {
        Some(fluid) => fluid.speaks(),
        None => request.synthesize_audio.unwrap_or(spoken_unasked),
    };
    if wants_speak && made.restricted_speech && app.mouth.uses_managed(&member.record).await {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "full device bearer required",
        ));
    }
    let (speak, call_header, (), user_word) = tokio::join!(
        async { wants_speak && app.mouth.can_speak(&member.record).await },
        app.calls.header(app, &member.record.session),
        async {
            if by_a_person && !member.record.is_hidden() {
                // The herald follows the owner's attention. A message from an agent or an
                // automation cannot move it away from the chat or call the owner is using.
                app.mouth.sent(&member.record.session).await;
            }
        },
        crate::coordination::front_desk_word(app, made),
    );
    let text_chat =
        made.text_chat && origin == Origin::User && coordination.is_none() && !in_a_call && !own;
    let voice_call = made.voice_call.clone().filter(|call| {
        by_a_person
            && coordination.is_none()
            && binding.is_none()
            && request.call_id.as_deref().map(python::strip) == Some(call.as_str())
    });
    let by_user = by_a_person && origin == Origin::User && !own;
    let (looked_up, call_thinking) =
        crate::voice::thinker::taken(app, made, &request, by_user, (&member.record, &id, &text));
    let message = Message {
        managed_model: None,
        sent_at_ms: None,
        id,
        marked,
        unminted: own,
        text,
        origin,
        trace_id: Some(trace_id.clone()),
        sender,
        client: request.client.as_deref().and_then(client_name),
        speak,
        text_chat,
        in_person: made.in_person && by_user && coordination.is_none(),
        by_a_tool: made.by_a_tool && by_a_person,
        queue_edit: None,
        unheard,
        fluid,
        looked_up,
        // An agent the user spoke to in a call, not long ago, is told who else is in the
        // call and what was said since it last spoke.
        call: Some(call_header).filter(|header| !header.is_empty()),
        voice_call,
        intention: None,
        lockdown_gate,
        afresh_above: None,
        card: None,
    };
    let plain = binding.is_none()
        && !in_a_call
        && !own
        && message.origin == Origin::User
        && coordination.is_none()
        && made.turn.is_none()
        && !made.peer
        && !made.housekeeping
        && !user_word;
    if !plain && message.origin.is_users_words() && message.sender.is_none() {
        crate::casual_director::on_words_past_it(app, &member).await?;
    }
    let guard = if binding.is_some() {
        Some(app.mouth.binding_admission.write().await)
    } else {
        None
    };
    let proof = binding
        .map(|(ring, _, epoch)| json!({"ring_id":ring,"kind":"greeting_reply","epoch":epoch}));
    // A plain send of the owner's in a chat, to an agent that is still being opened, is kept on
    // disk and answered at once; the agent takes it when it is open (issue 935).
    if plain
        && guard.is_none()
        && member.agent.view().broken.as_deref() == Some(crate::agent::OPENING)
    {
        let accepted = crate::accepted::Accepted {
            agent_id: member.record.agent_id.clone(),
            message: message.clone(),
            admission,
            while_busy: request
                .while_busy
                .as_deref()
                .map(|word| python::strip(word).to_string()),
            trace_named: made.trace_named,
            at_ms: app.clock.now_ms(),
        };
        let early = match member.agent.keep_while_opening(accepted).await.transpose() {
            Ok(Some(crate::agent::Early::Unkept(why))) => {
                eprintln!(
                    "clarp-host: send {} for agent {} goes to its mailbox: {why}",
                    crate::accepted::mark(&message.id),
                    member.record.session
                );
                None
            }
            Ok(early) => early,
            Err(why) => return Err(why.into()),
        };
        if let Some(early) = early {
            let kept = match early {
                crate::agent::Early::TraceTaken => {
                    return Err(ApiError::new(
                        StatusCode::CONFLICT,
                        clarp_actor::TRACE_TAKEN,
                    ));
                }
                crate::agent::Early::Had => None,
                crate::agent::Early::Unkept(_) => None,
                crate::agent::Early::Kept(kept) => Some(*kept),
            };
            let at = crate::accepted::mark(&message.id);
            match &kept {
                Some(early) => eprintln!(
                    "clarp-host: send {at} kept for agent {} while it is opened ({} ahead, again {}, \
                     queued {})",
                    member.record.session, early.kept.ahead, early.kept.again, early.queued
                ),
                None => eprintln!(
                    "clarp-host: send {at} for agent {} while it is opened: its log has it",
                    member.record.session
                ),
            }
            // The focus is the fleet's to keep: written beside the answer, never before it.
            if by_a_person && chosen {
                let (app, session) = (app.clone(), member.record.session.clone());
                tokio::spawn(async move {
                    if let Err(why) = app.fleet.open(session).await {
                        app.fleet.unkept("focus", &why.0);
                    }
                });
            }
            // One the log had already stands where it stands: nothing is told of it.
            let Some(early) = kept else {
                return Ok(SendResponse {
                    ok: true,
                    session: member.record.session.clone(),
                    dispatch: member.record.backend.clone(),
                    trace_id,
                    queued: Some(false),
                    queue_depth: Some(0),
                    queue_revision: Some(0),
                    ..SendResponse::default()
                });
            };
            // Where it stands and what is told of it, as the glance it was checked against has
            // the agent (never a view read after it), told while the agent's route is still
            // held: the agent takes nothing kept before this word is out, so its own word of
            // the send (its start, its row) comes after this one.
            let crate::agent::KeptEarly {
                kept,
                status,
                queued,
                route,
            } = early;
            let depth = status.listed_queue_depth + kept.ahead + 1;
            if !kept.again {
                let now = app.clock.now_ms();
                if queued {
                    // It waits: those who watch see it join the queue, as a waiting send does.
                    let mut told = wire::queue_joined(
                        &member.record,
                        &status,
                        wire::QueueIdentity {
                            client_id: message.told_id(),
                            origin: &message.origin,
                            sender_agent_id: None,
                            sender_name: None,
                        },
                        false,
                    );
                    told["queue_depth"] = json!(depth);
                    app.hub.publish(told, now);
                } else {
                    // Its row is the newest of the conversation now (`with_kept`).
                    let mut told = wire::transcript_updated(&member.record, &status);
                    told["head_revision"] = json!(status.head_revision + 1);
                    app.hub.publish(told, now);
                }
            }
            drop(route);
            return Ok(SendResponse {
                ok: true,
                session: member.record.session.clone(),
                dispatch: member.record.backend.clone(),
                trace_id,
                queued: Some(queued),
                queue_depth: Some(if queued { depth as u64 } else { 0 }),
                queue_revision: Some(if queued { status.queue_revision } else { 0 }),
                ..SendResponse::default()
            });
        }
    }
    if plain
        && guard.is_none()
        && let Some(handled) = crate::casual_director::on_user_message(
            app,
            &member,
            &message,
            made.trace_named,
            while_busy,
        )
        .await
    {
        let response = handled?;
        if by_a_person
            && chosen
            && !member.record.is_hidden()
            && app.fleet.directory().focus.as_deref() != Some(member.record.agent_id.as_str())
        {
            let (app, session) = (app.clone(), member.record.session.clone());
            tokio::spawn(async move {
                if let Err(why) = app.fleet.open(session).await {
                    app.fleet.unkept("focus", &why.0);
                }
            });
        }
        return Ok(response);
    }
    let marks = clarp_actor::Marks {
        coordination,
        trace_named: made.trace_named,
        user_word,
        wait_for_turn: false,
        helper_receipt: None,
    };
    let said = message
        .fluid
        .clone()
        .filter(clarp_kernel::fluid::Fluid::speaks)
        .map(|fluid| (fluid, message.text.clone()));
    let sent = match app
        .fleet
        .send_with_handoff(&member, message, admission, proof, marks, while_busy)
        .await
    {
        Ok(Ok(sent)) => sent,
        // A trace another message of the agent has: no caller attaches its words, and the
        // mark with them, to that message's turn.
        Ok(Err(clarp_actor::TraceTaken)) => {
            drop(guard);
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                clarp_actor::TRACE_TAKEN,
            ));
        }
        Err(why) => {
            drop(guard);
            return Err(why.into());
        }
    };
    if let Some((fluid, text)) = said.filter(|_| !sent.duplicate) {
        let of = (member.record.session.as_str(), trace_id.as_str());
        let utterance = request.transcription_id.as_deref();
        let busy = sent.while_busy.map(|done| done.done.name());
        crate::voice::fluid::filed(app, of, utterance, &text, &fluid, busy);
    }
    if let Some(turn) = sent.turn
        && crate::casual_director::is_casual(app, &member)
    {
        app.casual_director
            .watch_turn(app.clone(), Arc::clone(&member), turn.0);
    }
    if let (Some((ring, id, epoch)), Some(turn)) = (binding, sent.turn) {
        app.calls
            .bind_clip(
                app,
                ring,
                &member.record.agent_id,
                clarp_kernel::rings::binding::Binding {
                    turn_id: turn.0,
                    kind: clarp_kernel::rings::binding::Kind::GreetingReply,
                    admission_id: id.into(),
                    epoch,
                },
            )
            .await?;
    }
    if sent.duplicate
        && let Some((ring, id, _)) = binding
    {
        app.calls
            .recover_clip(
                app,
                &member,
                ring,
                clarp_kernel::rings::binding::Kind::GreetingReply,
                id,
            )
            .await?;
    }
    drop(guard);
    if by_a_person
        && chosen
        && !member.record.is_hidden()
        && app.fleet.directory().focus.as_deref() != Some(member.record.agent_id.as_str())
    {
        // Writing to an agent makes it the open one, without a word about it: an agent a
        // message names by its session. A message that only stayed
        // with the agent that was open opens nothing; skip the fleet actor hop when already open.
        if let Err(why) = app.fleet.open(member.record.session.clone()).await {
            app.fleet.unkept("focus", &why.0);
        }
    }
    Ok(SendResponse {
        ok: true,
        session: member.record.session.clone(),
        dispatch: member.record.backend.clone(),
        trace_id,
        queued: Some(sent.queued),
        // Where the queue stands with this message in it. A message that did not have to
        // wait says nothing about the queue: the Python Host answers zeros, and so does this.
        queue_depth: Some(if sent.queued {
            sent.queue.listed as u64
        } else {
            0
        }),
        queue_revision: Some(if sent.queued { sent.queue.revision } else { 0 }),
        words_withheld: words_withheld.then_some(true),
        call_thinking,
        while_busy: sent.while_busy.map(|done| done.done.name().to_owned()),
        fallback: sent.while_busy.and_then(|done| {
            let (from, reason) = done.fallback?;
            Some(clarp_protocol::responses::WhileBusyFallback {
                from: from.name().to_owned(),
                to: done.done.name().to_owned(),
                reason: reason.name().to_owned(),
                text: done.text()?.to_owned(),
            })
        }),
        ..SendResponse::default()
    })
}

pub(in crate::edge) async fn stop(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Json(request): Json<StopRequest>,
) -> Result<Json<StopResponse>, ApiError> {
    let by = crate::controls::control_of(
        &app,
        (&principal).into(),
        turn_of(&headers),
        request.actor.as_ref(),
        request.reason.as_ref(),
    )
    .await?;
    let main = request.target.as_deref().map(str::trim) == Some("main");
    Ok(Json(
        crate::controls::stop(&app, &request.session, by, main).await?,
    ))
}

/// The token of the turn a request says it comes from (`X-Clarp-Turn`), where it says so. A
/// header that is no text is a token of nobody.
pub(crate) fn turn_of(headers: &HeaderMap) -> Option<&str> {
    let token = headers.get(crate::turn_identity::HEADER);
    token.map(|token| token.to_str().unwrap_or_default())
}
