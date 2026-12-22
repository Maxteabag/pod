//! Push notification payload construction, live-ring dispatch, and target delivery.

use super::*;

/// Pushes a ring that begins to ring as an incoming call to the phones that are to have it,
/// one after the other, and says what became of it as the one who rang is told
/// (`apns.send_agent_ring_voip`). Without a key of the Host's own nothing is pushed.
pub(super) fn called(works: &Works, rung: &Rung) -> Value {
    if works.lockdown.is_active(works.clock.now_ms()) {
        return push::calls_counted(false, &[]);
    }
    let key = works.direct.key();
    let Some(key) = key.filter(|_| rung.calls_asked) else {
        return push::calls_counted(false, &[]);
    };
    let ring = &rung.ring;
    let said = push::Rung {
        ring_id: &ring.ring_id,
        session: &ring.session,
        persona: &ring.persona,
        reason: &ring.reason,
        expires_at: ring.expires_at,
        show_reason: rung.show_reason,
        server_instance_id: &works.server_id,
        ..push::Rung::default()
    };
    let payload = push::call(&said, &ring.conversation_mode);
    let collapse_id = push::ring_notification_id(&ring.ring_id);
    let push = clarp_kernel::direct_push::Push {
        payload: &payload,
        push_type: "voip",
        priority: "10",
        collapse_id: &collapse_id,
        expiration: Some(push::call_expires(ring.expires_at)),
    };
    let mut answers = Vec::new();
    for (token, environment) in &rung.calls {
        let pushed = works.direct.push(&key, (token, environment), &push);
        let answer = match works.runtime.block_on(pushed) {
            Ok((status, reason, _)) => {
                if status != 200 {
                    let reason = reason.as_str().unwrap_or("");
                    eprintln!(
                        "clarp-host: push ring {}: a phone was not rung ({status} {reason})",
                        ring.ring_id
                    );
                }
                Some(status)
            }
            Err(crate::direct::Unsent(why)) => {
                eprintln!(
                    "clarp-host: push ring {}: a phone was not rung: {why}",
                    ring.ring_id
                );
                None
            }
        };
        answers.push(answer);
    }
    push::calls_counted(true, &answers)
}

/// The payload of a job, and the name it goes by in what the Host says of it. `face` is
/// the face it shows of its agent, for the phone it goes to: an address, and whether it is
/// a picture of the agent's own.
pub(super) fn payload<'a>(job: &'a Job, server_id: &str, face: (&str, bool)) -> (Value, &'a str) {
    let (avatar_url, avatar_custom) = face;
    let (mut value, id): (Value, &str) = match job {
        Job::Turn(told, _) => {
            let mut payload = push::turn_done(&Told {
                persona: &told.persona,
                title: &told.title,
                session: &told.session,
                body: &told.preview,
                avatar_url,
                avatar_custom,
                notification_id: &told.notification_id,
                server_instance_id: server_id,
                needs_response: told.needs_response,
                event: told.event.id(),
                message_id: &told.message_id,
                agent_id: &told.agent_id,
                category: &told.category,
                title_loc: told.title_loc.as_ref(),
                body_loc: told.body_loc.as_ref(),
            });
            for (key, value) in &told.extra {
                payload[key.as_str()] = value.clone();
            }
            (payload, &told.notification_id)
        }
        Job::Request(asked) => (
            push::decision(&Asked {
                persona: &asked.persona,
                session: &asked.session,
                title: &asked.title,
                question: &asked.question,
                decision_id: &asked.decision_id,
                artifact_id: &asked.artifact_id,
                time_sensitive: asked.time_sensitive,
                text_input: asked.text_input,
                revision: asked.revision,
                expires_at: asked.expires_at,
                avatar_url,
                avatar_custom,
                server_instance_id: server_id,
                agent_id: &asked.agent_id,
                response_type: &asked.response_type,
                options: &asked.options,
                title_loc: asked.title_loc.as_ref(),
                body_loc: asked.body_loc.as_ref(),
            }),
            &asked.decision_id,
        ),
        Job::BadgeWake => (push::badge_wake(server_id), "badge-sync"),
        Job::Read(read) => (
            push::read(&read.session, server_id, &read.decision_id),
            &read.session,
        ),
        Job::Ring(rung, _) => (
            push::ring(&push::Rung {
                ring_id: &rung.ring.ring_id,
                state: &rung.ring.state,
                session: &rung.ring.session,
                persona: &rung.ring.persona,
                reason: &rung.ring.reason,
                opening_line: &rung.ring.opening_line,
                opening_audio_url: &rung.ring.opening_audio_url,
                expires_at: rung.ring.expires_at,
                kind: rung.kind,
                show_reason: rung.show_reason,
                avatar_url,
                avatar_custom,
                server_instance_id: server_id,
            }),
            &rung.ring.ring_id,
        ),
    };
    match job {
        Job::Turn(done, _) => stamp_order_event(done.order, &mut value),
        Job::Request(asked) => stamp_order_event(asked.order, &mut value),
        Job::Read(read) if read.decision_id.is_empty() => {
            if read.order_epoch.is_empty() {
                stamp_order_boundary(read.order, &mut value);
            } else {
                read.order.stamp_boundary(&read.order_epoch, &mut value);
            }
            if let Some(cursor) = read.chat_cursor {
                value["agent_id"] = serde_json::json!(read.agent_id);
                value["chat_cursor"] = serde_json::json!(cursor);
            }
        }
        _ => {}
    }
    (value, id)
}

/// Freeze ownership at submission; revalidate it when a queued ring is sent.
pub fn live_rows(
    directory: &crate::fleet::Directory,
    without: &[String],
    ring: &clarp_kernel::rings::Ring,
) -> Vec<(String, String)> {
    if ring.conversation_mode != "agent_live_v1" || ring.of_the_user().is_some() {
        return Vec::new();
    }
    directory
        .push
        .active()
        .filter(|row| {
            clarp_push::is_live_ring_eligible_row(
                &row.provider,
                &row.platform,
                &row.principal,
                directory.can_receive(&row.principal),
                without,
                &row.supported_conversation_modes,
            )
        })
        .map(|r| (r.token.clone(), r.principal.clone()))
        .collect()
}

/// Sends one job to every row of the register that is to have it. Answers what became of it.
pub(super) fn live_rings(rx: mpsc::Receiver<Rung>, works: &Works) {
    let mut queued = std::collections::VecDeque::<Rung>::new();
    let mut rings = clarp_kernel::fcm::LiveRings::default();
    while let Some(rung) = queued.pop_front().or_else(|| rx.recv().ok()) {
        queued.extend(rx.try_iter());
        if works.lockdown.is_active(works.clock.now_ms()) {
            continue;
        }
        if !works.android.configured() {
            continue;
        }
        // A ring that begins to ring reaches only phones the owner lets this agent ring; what
        // became of one goes to the phones it was pushed to ([`LiveRings::targets`]).
        if rung.kind == "ring" && !calls_on(works, &rung.ring.agent_id) {
            continue;
        }
        let current = live_rows(&works.fleet.directory(), &rung.without, &rung.ring);
        let rows = rung
            .live_rows
            .iter()
            .filter(|row| current.contains(row))
            .map(|(token, _)| token.clone())
            .collect();
        let later = queued
            .iter()
            .any(|next| next.ring.ring_id == rung.ring.ring_id);
        let targets = rings.targets(
            &rung.ring.ring_id,
            rung.kind,
            rung.ring.expires_at,
            works.clock.now_ms(),
            later,
            rows,
        );
        if !targets.is_empty() {
            deliver(
                works,
                &Job::Ring(Box::new(rung), None),
                Targets::Live(&targets),
            );
        }
    }
}

/// Revalidate after a slow previous device and on every retry. A session
/// can be reused by a different agent. A newer read can cover a queued reply.
fn still_eligible(
    directory: &crate::fleet::Directory,
    job: &Job,
    now: i64,
    arbiter_approved: bool,
) -> bool {
    if let Job::Read(read) = job {
        return !directory
            .cursors
            .get(&read.agent_id)
            .is_some_and(|row| row.supersedes(read));
    }
    let (session, agent_id, event) = match job {
        Job::Turn(done, _)
            if done.unread || matches!(done.event, Event::JobDone | Event::HelperReport) =>
        {
            let covered = done
                .extra
                .get("chat_cursor")
                .and_then(|cursor| cursor["latest"].as_u64())
                .is_some_and(|latest| {
                    directory
                        .cursors
                        .get(&done.agent_id)
                        .is_some_and(|row| row.cursor.read_through >= latest)
                });
            if covered {
                return false;
            }
            (&done.session, &done.agent_id, done.event)
        }
        Job::Request(asked) => (&asked.session, &asked.agent_id, Event::NeedsYou),
        _ => return true,
    };
    let Some(member) = directory.by_id(agent_id) else {
        return false;
    };
    let record = &member.record;
    if record.session != *session
        || record.is_quiet()
        || record.is_helper()
        || record.muted
        || record.active_snoozed_until(now).is_some()
        || (!arbiter_approved && !crate::notify_settings::alerts(directory, event, record, now))
    {
        return false;
    }
    if let Job::Request(asked) = job {
        // The pusher can be blocked by a different phone while the fleet
        // commits a read. Consult the published order before every send.
        if directory.cursors.get(agent_id).is_some_and(|row| {
            row.opened_since(asked.order)
                || asked
                    .issued
                    .as_ref()
                    .is_some_and(|issue| row.covers_issue(issue))
        }) || (record.bound() && asked.body_loc.is_none())
        {
            return false;
        }
        return member
            .agent
            .view()
            .books
            .artifacts
            .of_decision(&asked.decision_id)
            .and_then(|a| a.decision.as_ref())
            .is_some_and(|d| waits((&d.status, d.revision, d.expires_at), asked.revision, now));
    }
    if let Job::Turn(done, _) = job
        && done.unread
        && record.bound()
        && !done
            .body_loc
            .as_ref()
            .is_some_and(|loc| loc.key == "notify.body.answered" || loc.key == WITHHELD_FAILURE)
    {
        return false;
    }
    true
}

#[derive(Clone, Copy)]
pub(super) enum Targets<'a> {
    Apple(&'a mpsc::Sender<Dispatch>, Option<&'a retry::Ticket>),
    Android(&'a [retry::Ticket], &'a mpsc::Sender<Dispatch>),
    Live(&'a [String]),
}

impl<'a> Targets<'a> {
    /// The per-phone attempt travels with an Android registration even
    /// if its address changes while this conversation was queued.
    fn retry_for(
        self,
        row: &PushRow,
    ) -> Option<(&'a mpsc::Sender<Dispatch>, Option<&'a retry::Ticket>)> {
        match self {
            Self::Apple(timers, prior) => Some((timers, prior)),
            Self::Android(tickets, timers) => tickets
                .iter()
                .find(|ticket| ticket.targets(row))
                .map(|ticket| (timers, Some(ticket))),
            Self::Live(_) => None,
        }
    }
}

pub(super) fn deliver(works: &Works, job: &Job, targets: Targets<'_>) -> Counted {
    if works.lockdown.is_active(works.clock.now_ms()) {
        return Counted::default();
    }
    let (mode, key) = works.direct.alert_settings();
    let relay = works.relay.as_deref();
    let routes = || {
        Routes::new(
            &mode,
            relay.is_some(),
            relay.is_some_and(Relay::has_credential),
            key.is_some(),
        )
    };
    let android = !matches!(targets, Targets::Apple(..)) && works.android.configured();
    if !routes().enabled() && !android {
        return Counted::default();
    }
    let directory = works.fleet.directory();
    let now = works.clock.now_ms();
    let (_, name) = payload(job, &works.server_id, ("", false));
    // The agent it is about: what the address of its own picture carries, when it has one,
    // and the picture this Host ships for it. A push for nobody by name shows no face.
    let (session, persona) = match job {
        Job::Turn(told, _) => (told.session.as_str(), told.persona.as_str()),
        Job::Request(asked) => (asked.session.as_str(), asked.persona.as_str()),
        Job::Ring(rung, _) => (rung.ring.session.as_str(), rung.ring.persona.as_str()),
        Job::Read(read) => (read.session.as_str(), ""),
        Job::BadgeWake => ("", ""),
    };
    let about = directory.by_session(session).map(|member| &member.record);
    let own = about.and_then(|record| record.avatar.as_deref());
    let own = own.map(clarp_kernel::personas::version);
    let agent_id = about.map_or("", |record| record.agent_id.as_str());
    let shipped = match about {
        Some(record) if !persona.trim().is_empty() => {
            works.faces.of(&record.persona, &record.backend)
        }
        _ => String::new(),
    };
    let face_for = |row: &PushRow| -> Option<(String, bool)> {
        if persona.trim().is_empty() {
            return None;
        }
        let signed_by = (works.secret.as_str(), now / 1_000);
        clarp_kernel::portraits::face_for_push(&row.base_url, (agent_id, own), &shipped, signed_by)
    };
    let mut counted = Counted {
        enabled: true,
        ..Counted::default()
    };
    // A revoked device's rows are stopped when it is revoked; this is for any that outlived
    // that. Phones that are reached through another push service are not reached yet.
    let left_out = |row: &PushRow| match job {
        Job::Ring(rung, _) => !row.principal.is_empty() && rung.without.contains(&row.principal),
        _ => false,
    };
    let mut rows: std::collections::VecDeque<&PushRow> = directory
        .push
        .alert_routes()
        .filter(|row| directory.can_receive(&row.principal))
        .filter(|row| match targets {
            Targets::Apple(_, ticket) => {
                routes().enabled()
                    && ticket.is_none_or(|t| t.targets(row))
                    && row.provider != "fcm"
                    && (!matches!(job, Job::BadgeWake | Job::Read(_)) || row.platform == "ios")
            }
            Targets::Android(named, _) => {
                android && row.provider == "fcm" && named.iter().any(|ticket| ticket.targets(row))
            }
            Targets::Live(named) => android && row.provider == "fcm" && named.contains(&row.token),
        })
        .filter(|row| !left_out(row))
        .collect();
    if rows.is_empty() {
        return counted;
    }
    // Evaluate user-facing candidate pushes (Turn / Request) through the stateless
    // Frontier Attention Arbiter. Badge wakes, silent read clears, and live rings
    // remain 100% deterministic transport physics.
    let mut arbiter_approved = false;
    let mut arbiter_urgent = false;
    let mut history_key = String::new();
    let candidate_meta = match job {
        Job::Turn(told, _) => Some((
            told.event,
            if !told.agent_id.is_empty() {
                told.agent_id.as_str()
            } else {
                agent_id
            },
            told.preview.clone(),
            false,
            None,
        )),
        Job::Request(asked) => {
            let preview = if asked.title.is_empty() {
                asked.question.clone()
            } else if asked.question.is_empty() {
                asked.title.clone()
            } else {
                format!("{}: {}", asked.title, asked.question)
            };
            let age =
                (asked.order.seq > 0).then(|| now.saturating_sub(asked.order.at_ms).max(0) / 1_000);
            Some((
                Event::NeedsYou,
                if !asked.agent_id.is_empty() {
                    asked.agent_id.as_str()
                } else {
                    agent_id
                },
                preview,
                asked.response_type == "approval" || asked.time_sensitive,
                age,
            ))
        }
        Job::Ring(..) | Job::BadgeWake | Job::Read(_) => None,
    };
    if let Some((event, agent, preview, is_explicit_approval_gate, decision_age_secs)) =
        candidate_meta
    {
        let hard_muted = about.is_some_and(|record| {
            record.muted
                || record.is_quiet()
                || record.is_helper()
                || record.active_snoozed_until(now).is_some()
        });
        if hard_muted {
            eprintln!("clarp-host: push {name}: not sent, agent is muted/quiet/snoozed");
            return counted;
        }
        let settings = Settings::stored(directory.setting(clarp_kernel::notify_events::KEY));
        let static_alert_on = settings.alerts(event, agent, false, true);
        let desk_active = works
            .desks
            .lock()
            .is_ok_and(|desks| desks.active(now, &|owner| directory.can_receive(owner)));
        let last_read_age_secs = directory
            .cursors
            .get(agent)
            .and_then(|row| row.last_read_at_ms())
            .map(|at| now.saturating_sub(at).max(0) / 1_000);
        let agent_key = if !agent.is_empty() { agent } else { session };
        history_key = agent_key.to_string();
        let (recent_pushes_10m, recent_agent_pushes_10m) = works
            .push_history
            .lock()
            .map(|mut h| h.counts(agent_key, now))
            .unwrap_or((0, 0));
        let is_janitor = about.is_some_and(|r| r.is_janitor)
            || event == Event::Account
            || directory.janitor(agent).is_some();
        let agent_name = if !persona.trim().is_empty() {
            persona.to_string()
        } else if !session.trim().is_empty() {
            session.to_string()
        } else {
            agent.to_string()
        };
        let candidate = attention_arbiter::Candidate {
            event_kind: event.id().to_string(),
            agent_name,
            agent_id: agent.to_string(),
            session: session.to_string(),
            message_preview: attention_arbiter::clip_preview(&preview),
            desk_active,
            last_read_age_secs,
            active_voice_call: works.calls.has_active_call(),
            local_time_hhmm: attention_arbiter::local_time_hhmm(now),
            recent_pushes_10m,
            recent_agent_pushes_10m,
            is_janitor,
            static_alert_on,
            is_explicit_approval_gate,
            decision_age_secs,
        };
        let agent_backend = about.map(|r| r.backend.as_str());
        let agent_model = about.map(|r| r.model.as_str()).filter(|m| !m.is_empty());
        let verdict =
            attention_arbiter::evaluate(works, &directory, &candidate, agent_backend, agent_model);
        if !verdict.decision.pushes() {
            eprintln!(
                "clarp-host: push {name}: {} by attention arbiter ({:?}: {})",
                verdict.decision.as_str(),
                verdict.source,
                verdict.reasoning
            );
            return counted;
        }
        arbiter_approved = true;
        arbiter_urgent = verdict.decision.is_urgent();
    }
    let (mut sent, mut failed, mut disabled) = (0, 0, 0);
    while let Some(original) = rows.pop_front() {
        let current = works.fleet.directory();
        if !current.can_receive(&original.principal) {
            continue;
        }
        // A registration may change behind a slow send to a different phone.
        // Use the current address for this pairing, never the new owner of
        // its old token. A live ring has a separate frozen target list.
        let recipient = retry::Ticket::new(original, 0);
        let Some(row) = current.push.alert_routes().find(|row| {
            recipient.targets(row)
                && (row.token == original.token || !matches!(targets, Targets::Live(_)))
        }) else {
            continue;
        };
        if !still_eligible(&current, job, works.clock.now_ms(), arbiter_approved) {
            break;
        }
        // Bind, grant verification and FCM authentication may all block.
        // Recheck the exact route and policy at the point of submission.
        let still_current = || {
            let latest = works.fleet.directory();
            !works.lockdown.is_active(works.clock.now_ms())
                && latest.can_receive(&row.principal)
                && latest.push.current(&row.token, row.registration)
                && latest.push.row(&row.token).is_some_and(|r| {
                    r.grant_only == row.grant_only
                        && r.disabled_at == row.disabled_at
                        && r.push_grant == row.push_grant
                })
                && still_eligible(&latest, job, works.clock.now_ms(), arbiter_approved)
        };
        if row.grant_only {
            if !matches!(mode.as_str(), "relay" | "auto") || row.push_grant.is_empty() {
                continue;
            }
            let Some(relay) = relay else { continue };
            if row.disabled_at.is_some() {
                // Keep the dead address disabled. A new alert may follow
                // another pairing's renewal through the grant alone.
                use crate::relay::GrantBinding;
                let binding = relay.check_grant(&row.push_grant);
                if !still_current() {
                    rows.push_front(original);
                    continue;
                }
                match binding {
                    GrantBinding::Active => {}
                    GrantBinding::Empty => continue,
                    GrantBinding::Revoked => {
                        works.fleet.pushed(row, Pushed::GrantRevoked);
                        continue;
                    }
                    GrantBinding::Unavailable(wait) => {
                        if let Some((jobs, prior)) = targets.retry_for(row) {
                            retry::schedule(jobs, prior, works, job, row, wait);
                        }
                        continue;
                    }
                }
            }
        }
        // The face is fetched from where this phone reaches the Host.
        let face = face_for(row);
        let face = face
            .as_ref()
            .map_or(("", false), |(address, own)| (address.as_str(), *own));
        let (mut payload, _) = payload(job, &works.server_id, face);
        if arbiter_urgent {
            attention_arbiter::elevate_urgent_payload(&mut payload);
        }
        if matches!(targets, Targets::Live(_)) {
            payload["conversation_mode"] = serde_json::json!("agent_live_v1");
        }
        let background = matches!(job, Job::BadgeWake | Job::Read(_));
        if row.provider != "fcm" && !background && !clarp_push::payload::fit_alert(&mut payload) {
            failed += 1;
            eprintln!("clarp-host: push {name}: alert routing exceeds the payload limit");
            continue;
        }
        let collapse_id = match job {
            Job::BadgeWake => clarp_push::BADGE_SYNC_COLLAPSE_ID.into(),
            Job::Read(read) => push::read_collapse_id(
                &works.server_id,
                &read.agent_id,
                &read.session,
                &read.decision_id,
                payload["order_epoch"].as_str().unwrap_or_default(),
            ),
            _ => push::collapse_id(&payload),
        };
        let meta = clarp_push::frame_meta(background, collapse_id);
        let push = Push {
            payload: &payload,
            collapse_id: &meta.collapse_id,
            push_type: meta.push_type.as_str(),
            priority: meta.priority.as_str(),
        };
        let mut retry_after = None;
        let mut grant_binding = None;
        let delivery = if row.provider == "fcm" {
            let original_agent = match job {
                Job::Read(read) if !read.agent_id.is_empty() => read.agent_id.as_str(),
                _ => agent_id,
            };
            let mut context = serde_json::json!({"agent_id":original_agent});
            if let Job::Turn(told, _) = job {
                context["badge"] = serde_json::json!(told.badge);
                context["unread"] = serde_json::json!(told.unread);
            }
            clarp_kernel::alert_routes::Delivery {
                outcome: if retry::ordered(job) {
                    let Some((result, wait)) =
                        works
                            .android
                            .chat(&row.token, &push, &context, still_current)
                    else {
                        // No message was accepted. Resolve only this pairing
                        // again, including its address and desk policy.
                        rows.push_front(original);
                        continue;
                    };
                    retry_after = wait;
                    result
                } else {
                    works.android.push(
                        &row.token,
                        &payload,
                        &context,
                        meta.priority.as_str(),
                        &meta.collapse_id,
                        false,
                    )
                },
                grant_revoked: false,
            }
        } else {
            let mut stale = false;
            let mut current = || {
                stale = !still_current();
                !stale
            };
            // A renewed grant no longer vouches for our local token.
            let mut route = if row.grant_only {
                routes().grant_only()
            } else {
                routes()
            };
            let delivered = route.send(!row.push_grant.is_empty(), |path| {
                if !current() {
                    return Outcome::NoPath;
                }
                match path {
                    Path::Grant => relay.map_or(Outcome::NoPath, |relay| {
                        let attempt = relay.to_grant(&row.push_grant, &push);
                        grant_binding = attempt.grant_binding;
                        attempt.alert(&mut retry_after)
                    }),
                    Path::Account => relay.map_or(Outcome::NoPath, |relay| {
                        relay
                            .to_token(&row.token, &row.environment, &push, &mut current)
                            .alert(&mut retry_after)
                    }),
                    Path::Direct => key.as_ref().map_or(Outcome::NoPath, |key| {
                        // A safe fallback supersedes the earlier relay failure.
                        retry_after = None;
                        let request = clarp_kernel::direct_push::Push {
                            push_type: push.push_type,
                            payload: push.payload,
                            priority: push.priority,
                            collapse_id: push.collapse_id,
                            expiration: None,
                        };
                        match works.runtime.block_on(works.direct.push_with_wait(
                            key,
                            (&row.token, &row.environment),
                            &request,
                        )) {
                            Ok((200, _, _, _)) => Outcome::Sent,
                            Ok((status, reason, _, wait)) => {
                                let reason = reason.as_str().unwrap_or("");
                                retry_after = crate::relay::provider_retry(status, reason)
                                    .map(|minimum| minimum.max(wait));
                                if status == 410
                                    || clarp_kernel::direct_push::GONE_FOR_GOOD.contains(&reason)
                                {
                                    Outcome::Dead(reason.to_string())
                                } else {
                                    Outcome::Refused {
                                        status,
                                        reason: reason.to_string(),
                                    }
                                }
                            }
                            Err(crate::direct::Unsent(why)) => Outcome::Down(why),
                        }
                    }),
                }
            });
            if stale {
                // No accepted attempt preceded this check. Rebuild the
                // notification only for the original pairing.
                rows.push_front(original);
                continue;
            }
            delivered
        };
        if let Some(bound) = grant_binding {
            works.fleet.pushed(row, Pushed::GrantOnly { bound });
        }
        if delivery.grant_revoked {
            works.fleet.pushed(row, Pushed::GrantRevoked);
        }
        if let Some(wait) = retry_after
            && let Some((jobs, prior)) = targets.retry_for(row)
            && retry::schedule(jobs, prior, works, job, row, wait)
        {
            eprintln!("clarp-host: push {name}: retry scheduled for one registration");
            continue;
        }
        let shown = clarp_push::token_preview(&row.token);
        match delivery.outcome {
            Outcome::Sent => {
                sent += 1;
                if row.grant_only && row.disabled_at.is_some() {
                    works.fleet.pushed(row, Pushed::GrantOnly { bound: true });
                }
                works.fleet.pushed(row, Pushed::Sent);
            }
            Outcome::Dead(why) => {
                disabled += 1;
                eprintln!("clarp-host: push {name}: token {shown}… is gone ({why})");
                if grant_binding.is_none() {
                    works.fleet.pushed(row, Pushed::Dead);
                }
            }
            Outcome::GrantRevoked => {
                disabled += 1;
                eprintln!(
                    "clarp-host: push {name}: the phone of token {shown}… took its grant back"
                );
                works.fleet.pushed(row, Pushed::Dead);
            }
            Outcome::Refused { status, reason } => {
                failed += 1;
                eprintln!(
                    "clarp-host: push {name}: refused for token {shown}… ({status} {reason})"
                );
            }
            Outcome::Down(why) => {
                failed += 1;
                eprintln!("clarp-host: push {name}: not sent to token {shown}…: {why}");
            }
            Outcome::NoPath => {
                failed += 1;
                eprintln!(
                    "clarp-host: push {name}: no way to token {shown}…: it gave no grant and \
                     this Host has no credential at the relay"
                );
            }
        }
    }
    if sent > 0
        && !history_key.is_empty()
        && let Ok(mut history) = works.push_history.lock()
    {
        history.record(&history_key, works.clock.now_ms());
    }
    eprintln!("clarp-host: push {name}: sent {sent}, failed {failed}, disabled {disabled}");
    (counted.sent, counted.failed, counted.disabled) = (sent, failed, disabled);
    counted
}
