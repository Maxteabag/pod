//! HTTP routes, resolution, push notifications, and attention inbox for decisions.

use super::*;
use crate::fleet::decision_index::{self, Step, TABLE as DECISION_OWNER};
use clarp_artifacts::model::SAFE_INTEGER;
use clarp_kernel::artifacts::decisions::ByName;

pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    DECISION_OWNER,
    crate::kept::Key::Plain,
    decision_index::valid,
)];

pub(super) async fn create_decision(
    State(app): State<App>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let artifact = request(&app, &object(&body)?).await?;
    Ok((StatusCode::CREATED, Json(json!({ "artifact": artifact }))).into_response())
}

/// Asks the user something for an agent, from what a request says. Answers the artifact
/// the request is, as it is shown.
pub(crate) async fn request(app: &App, data: &Map<String, Value>) -> Result<Value, ApiError> {
    let session = said(data, "session", "");
    let Some(member) = app.member(session.trim()) else {
        return Err(conflict(decisions::ask_of_nobody(
            &ask_of(data),
            app.clock.now_ms(),
        )));
    };
    asked_of(app, &member, data).await
}

pub(crate) struct DecisionRequest<'a> {
    pub fields: &'a Map<String, Value>,
    pub guard: Option<DecisionGuard>,
}

impl<'a> From<&'a Map<String, Value>> for DecisionRequest<'a> {
    fn from(fields: &'a Map<String, Value>) -> Self {
        Self {
            fields,
            guard: None,
        }
    }
}

/// Asks the user something for this agent or janitor, from what a request says: the
/// artifact the request is, as it is shown. The Quota keeper asks its owner so.
pub(crate) async fn asked_of<'a>(
    app: &App,
    member: &Member,
    data: impl Into<DecisionRequest<'a>>,
) -> Result<Value, ApiError> {
    let DecisionRequest { fields, guard } = data.into();
    publish_request(app, member, Want::Request(Box::new(ask_of(fields)), guard)).await
}

pub(crate) async fn publish_request(
    app: &App,
    member: &Member,
    request: Want,
) -> Result<Value, ApiError> {
    let by_name = match &request {
        Want::Request(ask, _) => ask.by_name.clone(),
        _ => None,
    };
    let asked = ask_agent(member, request).await?.artifact;
    if let Some(id) = asked["decision"]["decision_id"].as_str()
        && asked["decision"]["status"] == "pending"
        && let Err(why) = app
            .fleet
            .decision_step(&member.record.agent_id, id, Step::Asked)
            .await
    {
        app.fleet.unkept(DECISION_OWNER, &why.0);
    }
    push_request(app, &asked, by_name.as_ref()).await;
    Ok(asked)
}

/// What a request for a decision asks, from its fields.
pub(crate) fn ask_of(data: &Map<String, Value>) -> Ask {
    let given = |key: &str, otherwise: Value| data.get(key).cloned().unwrap_or(otherwise);
    let mut payload = data.get("payload").cloned();
    if let Some(about) = data.get("about").filter(|value| value.is_object()) {
        let fields = payload.get_or_insert_with(|| json!({}));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert("about".to_string(), about.clone());
        }
    }
    Ask {
        title: said(data, "title", "Decision"),
        question: json!(said(data, "question", "")),
        context: json!(said(data, "context", "")),
        yes_label: json!(said(data, "yes_label", "Yes")),
        no_label: json!(said(data, "no_label", "No")),
        payload,
        reference_id: said(data, "reference_id", ""),
        expires_at: data.get("expires_at").cloned(),
        response_type: given("response_type", json!("approval")),
        options: data.get("options").cloned(),
        allow_custom_text: data.get("allow_custom_text").cloned(),
        recommended_option_id: data.get("recommended_option_id").cloned(),
        blocks_progress: given("blocks_progress", json!(false)),
        priority_reason: given("priority_reason", json!("")),
        urgency: given("urgency", json!("normal")),
        response_effort: given("response_effort", json!("review")),
        deadline_at: data.get("deadline_at").cloned(),
        input_hint: data.get("input_hint").cloned(),
        from_room: false,
        by_host: false,
        said: None,
        for_agent: None,
        by_name: None,
    }
}

/// Tells the phones of a request that was just made. A request is the one thing an agent
/// cannot finish without its user, and an agent that asks in the middle of a turn goes on
/// working: without this the request would sit unseen until the user opened that chat.
async fn push_request(app: &App, artifact: &Value, by_name: Option<&ByName>) {
    let now = app.clock.now_ms();
    let directory = app.fleet.directory();
    let Some((mut told, mut asked)) = decision_notice(&directory, artifact, by_name, now) else {
        return;
    };
    asked.order = crate::pusher::observe_order(app.clock.as_ref());
    crate::pusher::stamp_order_event(asked.order, &mut told);
    app.hub.publish(told, now);
    app.pusher.offer_decision(app, asked).await;
}

/// Build from current settings and privacy both on creation and on recovery.
/// Only the initial announcement publishes an SSE event.
/// `by_name`: what it says there, where the card itself says more.
pub(crate) fn decision_notice(
    directory: &Directory,
    artifact: &Value,
    by_name: Option<&ByName>,
    now: i64,
) -> Option<(Value, Requested)> {
    let decision = &artifact["decision"];
    let text = |value: &Value| value.as_str().unwrap_or("").to_string();
    let decision_id = text(&decision["decision_id"]);
    if decision_id.is_empty()
        || decision["status"].as_str().unwrap_or("pending") != "pending"
        || decision["snoozed_until"]
            .as_i64()
            .is_some_and(|until| until > now)
    {
        return None;
    }
    // An agent the user muted pages nobody, also when it asks. The request waits in the
    // inbox like any other. A quiet agent (a janitor: the Quota keeper's card) pages nobody
    // either, as the Python Host's push of a request is suppressed for it (`quiet-agent`).
    let asker = artifact["agent_id"].as_str().unwrap_or("");
    let muted = directory.members.iter().any(|member| {
        member.record.agent_id == asker
            && (member.record.muted
                || member.record.is_helper()
                || member.record.active_snoozed_until(now).is_some())
    });
    let quiet = directory
        .janitors
        .iter()
        .any(|janitor| janitor.record.agent_id == asker && janitor.record.is_quiet());
    if muted || quiet {
        return None;
    }
    // A push goes through the phone maker's service: of an agent bound to a model provider of
    // its own it says that it asks, not what. The same for what somebody in an organization's
    // room wants: the words are theirs.
    let withheld = directory.members.iter().find(|member| {
        member.record.agent_id == asker
            && (member.record.bound() || crate::org::rooms::approval::shown_from_room(artifact))
    });
    let or = |said: String, otherwise: String| if said.is_empty() { otherwise } else { said };
    let (title, question, title_loc, body_loc, options) = match withheld {
        Some(member) => {
            let asks = Loc::new(
                "notify.body.asks",
                &[crate::pusher::display_name(&member.record)],
            );
            let open = Loc::new("notify.body.open_to_answer", &[]);
            // What it asks is withheld, so nothing answers it from a banner: no choices and no
            // answering category. A tap opens the card, behind the app's own sign-in.
            (
                asks.english(),
                open.english(),
                Some(asks),
                Some(open),
                Vec::new(),
            )
        }
        None => (
            text(&artifact["title"]),
            by_name.map_or_else(
                || or(text(&decision["question"]), text(&artifact["summary"])),
                |told| told.question.en.clone(),
            ),
            None,
            None,
            if decision["response_type"] == "approval" {
                approval_options(
                    decision["yes_label"].as_str().unwrap_or(""),
                    decision["no_label"].as_str().unwrap_or(""),
                )
            } else {
                decision["options"].as_array().cloned().unwrap_or_default()
            },
        ),
    };
    // The owner's choice of questions (`needs_you`). Where it is on, the apps are told at
    // once, so a desk shows it while the phones wait (`crate::pusher::ESCALATE_AFTER`).
    let event = clarp_kernel::notify_events::Event::NeedsYou;
    if !crate::notify_settings::settings(directory).alerts(event, asker, false, true) {
        return None;
    }
    let session = text(&artifact["session"]);
    let persona = or(text(&artifact["agent_name"]), "Clarp".to_string());
    // How it is answered, where it may be answered from a notification; empty where what it
    // asks is withheld. Neither a connector's arguments nor how somebody is reached goes into a
    // push: where the card says more, it is opened before anything is answered.
    let says_more = artifact["payload"]["oauth_connector"].is_string()
        || by_name.is_some_and(|told| decision["question"] != told.question.en);
    let options = if says_more { Vec::new() } else { options };
    let response_type = if withheld.is_some() || says_more {
        String::new()
    } else {
        text(&decision["response_type"])
    };
    let text_input = response_type == "text_input";
    let mut told = serde_json::json!({
        "type": "user-notification",
        "event": event.id(),
        "alert": true,
        "notification_id": push::decision_notification_id(&decision_id),
        "agent_id": asker,
        "session": session,
        "persona": persona,
        "origin": "decision",
        "reason": "decision",
        "decision_id": decision_id,
        "artifact_id": text(&artifact["artifact_id"]),
        "response_type": response_type,
        "revision": decision["revision"].as_i64().unwrap_or(1),
        "title": title,
        "preview": question,
        "cause_message_id": "",
        "source_message_id": "",
        "done_ts": now,
        "badge": false,
        "unread": false,
        "push": true,
        "muted": false,
    });
    // The answers a desk can offer as buttons, as the push offers them.
    let category = push::decision_category(&response_type, options.len(), text_input);
    if let Some(offered) = push::offered_options(&category, &options) {
        told["options"] = serde_json::json!(offered);
    }
    if let Some(loc) = &body_loc {
        told["body_loc_key"] = serde_json::json!(loc.key);
        told["body_loc_args"] = serde_json::json!(loc.args);
    }
    let asked = Requested {
        agent_id: asker.to_string(),
        response_type,
        options,
        title_loc,
        body_loc,
        session: text(&artifact["session"]),
        persona: or(text(&artifact["agent_name"]), "Clarp".to_string()),
        title,
        question,
        decision_id,
        artifact_id: text(&artifact["artifact_id"]),
        time_sensitive: push::needs_interruption(
            decision["blocks_progress"] == true,
            decision["urgency"].as_str().unwrap_or(""),
        ),
        text_input,
        revision: decision["revision"].as_i64().unwrap_or(1),
        expires_at: decision["expires_at"].as_i64(),
        ..Requested::default()
    };
    Some((told, asked))
}

/// The two answers of an approval, as a notification's buttons: the card's own words for yes
/// and no, or Yes and No where it gave none. Their ids are the choices `resolve` takes.
pub(super) fn approval_options(yes: &str, no: &str) -> Vec<Value> {
    clarp_artifacts::model::approval_options(yes, no)
}

/// Decision actions under `POST /decisions/<id>/`.
pub(super) async fn post_decision(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Path(rest): Path<String>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<Value>, ApiError> {
    // A header that is no text is a token that names nobody.
    let turn = headers
        .get(crate::turn_identity::HEADER)
        .map(|token| token.to_str().unwrap_or_default());
    let data = object(&body)?;
    let side = read_by(&principal, &headers);
    Ok(Json(
        decide(&app, &rest, (turn, side), Some(&principal), &data).await?,
    ))
}

/// Acts on a decision. `rest` is the decision ID and action following `/decisions/`.
/// `turn`: the token the caller presents as an agent's turn (`X-Clarp-Turn`, or what the call
/// of a tool carries), where it presents one. `side`: for whom the card in the answer is. The
/// direct HTTP principal is absent when a Host tool calls this internally. Answers the body of
/// the answer.
pub(crate) async fn decide(
    app: &App,
    rest: &str,
    (turn, side): (Option<&str>, Side),
    principal: Option<&Principal>,
    data: &Map<String, Value>,
) -> Result<Value, ApiError> {
    let found = rest
        .trim_matches('/')
        .rsplit_once('/')
        .filter(|(_, action)| {
            matches!(
                *action,
                "resolve" | "dismiss" | "withdraw" | "undo" | "match" | "snooze"
            )
        });
    let Some((decision_id, action)) = found else {
        return Err(ApiError::plain(StatusCode::NOT_FOUND, "not found"));
    };
    let decision_id = decision_id.trim_matches('/').to_string();
    let is_agent_token = principal == Some(&Principal::Tools);
    let tool_caller = if is_agent_token {
        let caller = crate::turn_identity::presented(app, turn).await?;
        let who = caller
            .as_ref()
            .map_or("unattributed", |c| c.record.session.as_str());
        eprintln!("clarp-host: agent ({who}) POST /decisions/{decision_id}/{action}");
        caller
    } else {
        None
    };
    // Put off by the user, or by an agent that can prove whose turn it is (feature
    // `agent_expanded_capabilities`): nothing is answered in the user's place.
    let by_user = turn.is_none() && principal.is_some_and(|p| p.connector_owner(app));
    let personal = !crate::features::package_control::managed(app);
    if action == "snooze" && !by_user && tool_caller.is_none() {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "decision snooze requires the user or a verified agent turn",
        ));
    }
    let reader = is_agent_token.then(|| match &tool_caller {
        Some(caller) => crate::bound_privacy::Reader::agent(&caller.record),
        None => crate::bound_privacy::Reader::Unknown,
    });
    if action == "match" {
        return spoken(app, &decision_id, data, reader.as_ref()).await;
    }
    let mut want = match action {
        "snooze" => Want::Snooze {
            until: snooze_deadline(data, app.clock.now_ms())?,
            expected_revision: data
                .get("expected_revision")
                .map(|revision| decisions::integer(revision, "expected_revision", 1))
                .transpose()
                .map_err(|why| refused(StatusCode::BAD_REQUEST, why.message))?,
            decision_id: decision_id.clone(),
        },
        "undo" => {
            let expected = whole(data, "expected_revision")?;
            Want::Undo {
                expected_revision: decisions::integer(&expected, "expected_revision", 1)
                    .map_err(conflict)?,
                decision_id: decision_id.clone(),
            }
        }
        "resolve" => {
            let on_behalf = data
                .get("on_behalf_session")
                .filter(|value| !value.is_null());
            let on_behalf_session = match on_behalf.map(Value::as_str) {
                None => None,
                Some(Some(session)) if !session.trim().is_empty() => Some(session.to_string()),
                Some(_) => {
                    let why = "on_behalf_session must be a nonempty session";
                    return Err(refused(StatusCode::BAD_REQUEST, why));
                }
            };
            let choice = data.get("choice").filter(|value| !value.is_null());
            let answer = data.get("answer").filter(|value| !value.is_null());
            if choice.is_some() == answer.is_some() {
                let why = "exactly one of choice or answer is required";
                return Err(refused(StatusCode::BAD_REQUEST, why));
            }
            let choice = match choice.map(|choice| choice.as_str().map(|c| c.trim().to_lowercase()))
            {
                None => None,
                Some(Some(choice)) if matches!(choice.as_str(), "accepted" | "rejected") => {
                    Some(json!(choice))
                }
                Some(_) => return Err(refused(StatusCode::BAD_REQUEST, "invalid decision choice")),
            };
            let expected = whole(data, "expected_revision")?;
            let hold_ms = forms::undo_ms(data.get("undo_ms"))
                .map_err(|why| refused(StatusCode::BAD_REQUEST, why.message))?;
            // The message the answer becomes is spoken only when the app asks for it.
            let synthesize_audio = match data.get("synthesize_audio") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(audio)) => *audio,
                Some(_) => {
                    let why = "synthesize_audio must be a boolean";
                    return Err(refused(StatusCode::BAD_REQUEST, why));
                }
            };
            // Whose turn asks, where one says it is a turn: a token that names nobody is
            // refused, and an agent never answers as the user.
            let caller = match &tool_caller {
                Some(caller) => Some(Arc::clone(caller)),
                None => crate::turn_identity::presented(app, turn).await?,
            };
            if caller.is_some() && on_behalf_session.is_none() {
                let why = "agent resolution requires on_behalf_session";
                return Err(refused(StatusCode::FORBIDDEN, why));
            }
            // In the user's place: those the owner names, the session of the turn that asks, and
            // whether an agent has the session that answers (every agent counts, the janitors
            // and those put away too, as on the Python Host).
            let (designated, verified, known) = match &on_behalf_session {
                None => (Vec::new(), String::new(), false),
                Some(acting) => {
                    let owners = crate::owner::OwnerFile::new(app.config.speech_keys.clone());
                    let mut designated = owners
                        .read()
                        .as_ref()
                        .map(crate::owner::on_behalf_sessions)
                        .unwrap_or_default();
                    let verified = caller.as_ref().map(|member| member.record.session.clone());
                    // Where no organization manages the Host, every agent may answer for the
                    // user, in its own name; what it was told to answer is in its skill.
                    if personal && let Some(session) = &verified {
                        designated.push(session.clone());
                    }
                    let directory = app.fleet.directory();
                    let mut everyone = directory.members.iter().chain(directory.janitors.iter());
                    let known = everyone.any(|member| member.record.session == acting.trim());
                    (designated, verified.unwrap_or_default(), known)
                }
            };
            Want::Resolve {
                expected_revision: decisions::integer(&expected, "expected_revision", 1)
                    .map_err(conflict)?,
                decision_id: decision_id.clone(),
                choice,
                answer: answer.cloned(),
                on_behalf_session,
                designated,
                verified,
                known,
                synthesize_audio,
                hold_ms,
            }
        }
        "dismiss" => {
            let expected = whole(data, "expected_revision")?;
            Want::Dismiss {
                expected_revision: decisions::integer(&expected, "expected_revision", 1)
                    .map_err(conflict)?,
                decision_id: decision_id.clone(),
            }
        }
        _ => {
            let session = data.get("session").and_then(Value::as_str);
            let Some(session) = session.filter(|session| !session.trim().is_empty()) else {
                return Err(refused(StatusCode::BAD_REQUEST, "session required"));
            };
            Want::Withdraw {
                decision_id: decision_id.clone(),
                session: session.to_string(),
            }
        }
    };
    let on_behalf = match &want {
        Want::Resolve {
            on_behalf_session, ..
        } => on_behalf_session.clone(),
        _ => None,
    };
    let (owner, view) = decision_holder(app, &decision_id, reader.as_ref()).await?;
    let member = &owner;
    // Connector decisions take effect immediately, like other Host actions.
    // Resolve by exact ID even after newer cards push this one off the first page.
    let connector = view
        .books
        .artifacts
        .of_decision(&decision_id)
        .is_some_and(|card| card.payload.contains_key("oauth_connector"));
    // The user, or an agent that answers for them in its own name: the book holds it to that.
    let in_the_users_place = match &on_behalf {
        Some(_) => personal,
        None => by_user,
    };
    // A goal override comes from the user or from whoever answers for them. Free text keeps
    // the ordinary delivery, delegation and undo rules.
    if let Want::Resolve {
        answer: Some(answer),
        ..
    } = &want
        && answer.get("option_id").is_some()
        && view
            .books
            .artifacts
            .of_decision(&decision_id)
            .is_some_and(crate::keeper::question::is_card)
        && !in_the_users_place
    {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "goal actions require the user",
        ));
    }
    if connector {
        if matches!(want, Want::Undo { .. }) {
            return Err(refused(StatusCode::CONFLICT, "too_late"));
        }
        if let Want::Resolve { hold_ms, .. } = &mut want {
            if !in_the_users_place {
                return Err(refused(
                    StatusCode::FORBIDDEN,
                    "connector approval requires the user",
                ));
            }
            *hold_ms = 0;
        }
    }
    // Who may read an agent, which organization it works for, and whether what somebody in a
    // room wants is done: a yes to these is the owner's own word, in person, and no agent's for
    // them. A no is anybody's who may answer.
    let hosts_own = crate::bound_privacy::asks(app, &decision_id).await;
    let from_a_room = view
        .books
        .artifacts
        .of_decision(&decision_id)
        .is_some_and(crate::org::rooms::approval::is_rooms);
    if let Want::Resolve { choice, .. } = &want
        && (hosts_own || from_a_room)
        && *choice != Some(json!("rejected"))
        && (on_behalf.is_some() || !by_user)
    {
        return Err(refused(StatusCode::FORBIDDEN, "owner_only"));
    }
    // The message the answer becomes is spoken only where something on this Host could speak
    // the agent, as a send is (issue 802).
    if let Want::Resolve {
        synthesize_audio, ..
    } = &mut want
        && *synthesize_audio
    {
        *synthesize_audio = app.mouth.can_speak(&member.record).await;
    }
    // A card of the Host's own does what it asked the moment it is answered: there is nothing
    // to hold, and nothing an undo could take back.
    if let Want::Resolve { hold_ms, .. } = &mut want
        && hosts_own
    {
        *hold_ms = 0;
    }
    // An accepted actor command can outlive the HTTP connection. Its
    // preparation and completion must have the same lifetime, including
    // a refusal and its share of the outstanding action count.
    let app = app.clone();
    tokio::spawn(
        async move { finish_action(&app, &owner, decision_id, want, (on_behalf, side)).await },
    )
    .await
    .map_err(|_| {
        refused(
            StatusCode::INTERNAL_SERVER_ERROR,
            "decision action interrupted",
        )
    })?
}

fn snooze_deadline(data: &Map<String, Value>, now: i64) -> Result<Option<i64>, ApiError> {
    let until = match (
        data.get("until_ms"),
        data.get("duration_secs"),
        data.get("clear"),
    ) {
        (Some(Value::Null), None, None) | (None, None, Some(Value::Bool(true))) => return Ok(None),
        (Some(at), None, None) => at.as_i64(),
        (None, Some(seconds), None) => seconds
            .as_i64()
            .and_then(|secs| now.checked_add(secs.checked_mul(1_000)?)),
        _ => {
            return Err(refused(
                StatusCode::BAD_REQUEST,
                "use exactly one of until_ms, duration_secs or clear",
            ));
        }
    };
    // Any later moment that every client can hold exactly.
    until
        .filter(|at| *at > now && *at <= SAFE_INTEGER)
        .map(Some)
        .ok_or_else(|| {
            refused(
                StatusCode::BAD_REQUEST,
                "snooze requires a future timestamp or a positive duration in seconds",
            )
        })
}

/// Asks for a change of a form, and has the phones and the index follow what became of the
/// requests that ask for it ([`form_cards`]), as they follow a request's own actions.
pub(super) async fn change_form(
    app: &App,
    member: &Member,
    form_id: &str,
    want: Want,
) -> Result<Result<Done, Refused>, ApiError> {
    let agent_id = &member.record.agent_id;
    let view = member.agent.view();
    let requests = view.books.artifacts.requests_for(form_id);
    follow(app, agent_id, &requests, Step::BeforeAction).await;
    let done = member.agent.artifact(want).await;
    follow(app, agent_id, &requests, Step::AfterAction).await;
    Ok(done?)
}

/// The form's change stands whatever becomes of a banner, so a step that fails is only said.
async fn follow(app: &App, agent_id: &str, requests: &[String], step: Step) {
    for id in requests {
        if let Err(why) = app.fleet.decision_step(agent_id, id, step).await {
            app.fleet.unkept(DECISION_OWNER, &why.0);
        }
    }
}

async fn finish_action(
    app: &App,
    member: &Member,
    decision_id: String,
    want: Want,
    (on_behalf, side): (Option<String>, Side),
) -> Result<Value, ApiError> {
    let undo = matches!(want, Want::Undo { .. });
    let snooze = matches!(want, Want::Snooze { .. });
    let resolving = matches!(want, Want::Resolve { .. });
    let withdrawing = matches!(want, Want::Withdraw { .. });
    // Capture the intended recipients before the agent commits. If the
    // process stops between the two databases, startup checks the agent's
    // actual decision before sending any of the prepared dismissals.
    let agent_id = &member.record.agent_id;
    app.fleet
        .decision_step(agent_id, &decision_id, Step::BeforeAction)
        .await?;
    let result = ask_agent(member, want).await;
    let indexed = app
        .fleet
        .decision_step(agent_id, &decision_id, Step::AfterAction)
        .await;
    let done = result?;
    let (changed, delivery_pending) = (done.changed, done.delivery_pending);
    if !resolving && !undo && !snooze {
        // A card withdrawn or dismissed asks nothing any more: what the Host kept of it goes.
        crate::bound_privacy::let_go(app, &decision_id, changed).await;
    } else if resolving {
        // A card that asked whether an agent may read a bound agent: a yes lets it in.
        crate::bound_privacy::answered(
            app,
            &decision_id,
            &done.artifact,
            changed,
            on_behalf.as_deref(),
        )
        .await;
    }
    // A dismissal failure cannot suppress the effect of an answer that
    // already committed. A repeat of that answer will be unchanged.
    indexed?;
    let mut artifact = done.row(side);
    libraries::name_row(&app.fleet.directory(), &mut artifact);
    Ok(if undo {
        // Too late is a conflict like the others: `{"error": "too_late"}`.
        json!({ "artifact": artifact, "undone": changed })
    } else if snooze || withdrawing {
        json!({ "artifact": artifact, "changed": changed })
    } else {
        json!({
            "artifact": artifact,
            "changed": changed,
            "delivery_pending": delivery_pending,
        })
    })
}

/// A delivered card no longer has a timer to load its agent on restart.
/// The text match and the eventual action must both see the real book.
async fn decision_holder(
    app: &App,
    decision_id: &str,
    reader: Option<&crate::bound_privacy::Reader>,
) -> Result<(Arc<Member>, Arc<View>), ApiError> {
    let mut fleet = Fleet::holding(app, decision_id);
    if fleet.asker(decision_id).is_none()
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

mod spoken;
use spoken::spoken;

mod inbox_routes;
pub(super) use inbox_routes::{attention, updates_page};
