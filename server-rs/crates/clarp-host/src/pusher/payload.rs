//! Push notification payload construction and live-ring dispatch.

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
        // Asked before each phone: the one before it may have taken its whole time.
        if super::rings::over(works, rung) {
            break;
        }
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
