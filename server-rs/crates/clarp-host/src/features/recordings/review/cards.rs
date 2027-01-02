//! A recording refers to ordinary Decision artifacts by stable request and round.
//! The artifact is authoritative across lost acknowledgements and Host restarts.
use super::*;
use crate::library::{DecisionRequest, Want, ask_of, asked_of, publish_request};
use clarp_kernel::artifacts::{Artifact, decisions::Decision};

fn ours(card: &Artifact) -> bool {
    card.agent_id == identity()
        && card.reference_id.starts_with("recording-request:")
        && card
            .decision
            .as_ref()
            .is_some_and(|d| d.host_managed_answer)
}

pub(super) async fn recover(app: &App) {
    if let Err(why) = store::access(app, |_, db| {
        db.execute(
            "UPDATE recording_reviews SET due=0
             WHERE (json_extract(body,'$.mended') IS NOT NULL
                       AND NOT coalesce(json_extract(body,'$.announced'),0))
                OR EXISTS (
                    SELECT 1 FROM json_each(recording_reviews.body,'$.requests') r
                    WHERE json_extract(r.value,'$.status')='ask')",
            [],
        )?;
        Ok(())
    })
    .await
    {
        eprintln!("recording decisions: {}", why.message());
    }
    wake(app);
}

fn reference(row: &Request) -> String {
    format!("recording-request:{}:{}", row.id, row.round)
}

fn lookup(member: &crate::fleet::Member, row: &Request) -> Option<Decision> {
    let view = member.agent.view();
    let reference = reference(row);
    view.books
        .artifacts
        .artifacts()
        .find(|c| ours(c) && c.reference_id == reference)?
        .decision
        .clone()
}

async fn ask(
    app: &App,
    member: &crate::fleet::Member,
    row: &Request,
    title: &str,
    recording: &str,
    default_question: &str,
) -> Answer<String> {
    let existing = lookup(member, row);
    if let Some(card) = &existing
        && row.card_change != CardChange::Revise
    {
        return Ok(card.decision_id.clone());
    }
    let name = app
        .member(&row.session)
        .filter(|m| m.record.agent_id == row.agent_id)
        .map(|m| m.record.persona.clone())
        .unwrap_or_else(|| row.session.clone());
    let about = json!({"kind":"recording","id":recording});
    let question = row
        .follow_up
        .as_deref()
        .or(row.delivery_issue.as_deref())
        .unwrap_or(default_question);
    let send = if row.deliver_after.is_some() {
        format!("Try {name} now")
    } else {
        format!("Send to {name}")
    };
    let mut context = format!("“{}”\n\n{}", row.excerpt, row.text);
    if !row.owner_certain {
        context.push_str("\n\nThis may not have been said by you.");
    }
    if row.requires_approval {
        context.push_str("\n\nSending this to an agent only hands over the request. The agent must ask separately before contacting anyone, spending money or deleting anything.");
    }
    let mut fields = json!({
        "title":title, "reference_id":reference(row),
        "about":about,"payload":{"about":about},
        "question":format!("{title} · {question}"),
        "context":context,
        "response_type":"single_choice","allow_custom_text":true,
        "options":[{"id":"send","label":send},{"id":"another","label":"Another agent"},{"id":"skip","label":"Don’t send"}]
    });
    if row.follow_up.is_some() {
        fields["response_type"] = json!("text_input");
        fields
            .as_object_mut()
            .ok_or_else(missing)?
            .remove("options");
    }
    let request = DecisionRequest {
        fields: fields.as_object().ok_or_else(missing)?,
        guard: None,
        host_managed_answer: true,
    };
    let result = if let Some(card) = existing {
        if !matches!(card.status.as_str(), "pending" | "answered")
            || card.answer["option_id"] == "skip"
        {
            // A refusal is still a refusal, even if it arrived during the read.
            return Ok(card.decision_id);
        }
        let mut updated = ask_of(request.fields);
        updated.host_managed_answer = true;
        publish_request(
            app,
            member,
            Want::ReviseQuestion {
                decision_id: card.decision_id,
                expected_revision: card.revision,
                ask: Box::new(updated),
            },
        )
        .await
    } else {
        asked_of(app, member, request).await
    }
    .map_err(|why| bad(why.message()))?;
    result["decision"]["decision_id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(missing)
}

pub(super) fn follow(row: &mut Request, question: String) {
    row.round = row.round.saturating_add(1);
    row.decision_id = None;
    row.follow_up = Some(question);
}

async fn answer(
    app: &App,
    prefs: &Settings,
    row: &mut Request,
    d: &Decision,
) -> Result<(), &'static str> {
    row.owner_answer = Some(if d.answer.is_null() {
        json!({"action":d.resolved_choice})
    } else {
        d.answer.clone()
    });
    if d.status != "answered" || d.resolved_by != "user" {
        row.status = Delivery::Dismissed;
        return Ok(());
    }
    row.deliver_after = None;
    row.delivery_issue = None;
    match d.answer["option_id"].as_str() {
        Some("send") => {
            // Consent is for this agent. A new chat for the same agent
            // between asking and approval is the intended destination.
            let directory = app.fleet.directory();
            if let Some(current) = directory.by_id(&row.agent_id) {
                row.session.clone_from(&current.record.session);
                row.conversation_id
                    .clone_from(&current.record.conversation_id);
                row.status = Delivery::Pending;
                row.confirmed = true;
            } else {
                row.reopen(
                    format!(
                        "{} is unavailable. Which agent should handle this request?",
                        row.session
                    ),
                    None,
                );
            }
        }
        Some("skip") => row.status = Delivery::Dismissed,
        Some("another") => follow(row, "Which agent should handle this request?".into()),
        _ => {
            let answer = d.answer["text"].as_str().ok_or("invalid_answer")?;
            model::interpret(app, prefs, row, answer).await?;
        }
    }
    Ok(())
}

/// A crash can separate deletion of the source from withdrawal in the janitor’s journal.
pub(in crate::features::recordings) async fn withdraw_orphans(app: &App) {
    let Some(member) = janitor(app) else { return };
    let candidates: Vec<_> = member
        .agent
        .view()
        .books
        .artifacts
        .artifacts()
        .filter(|c| ours(c))
        .filter_map(|c| {
            let decision = c.decision.as_ref()?;
            if decision.status != "pending" {
                return None;
            }
            let recording = c.payload.get("about")?.get("id")?.as_str()?.to_owned();
            Some((recording, decision.decision_id.clone()))
        })
        .collect();
    if candidates.is_empty() {
        return;
    }
    let absent = store::access(app, move |_, db| {
        let mut absent = Vec::new();
        let mut find = db.prepare("SELECT 1 FROM recording_reviews WHERE id=?")?;
        for (id, key) in candidates {
            if !find.exists([id])? {
                absent.push(key);
            }
        }
        Ok(absent)
    })
    .await;
    if let Ok(absent) = absent {
        let mut body = serde_json::Map::new();
        body.insert("session".into(), json!(member.record.session));
        for key in absent {
            let _ =
                crate::library::decide(app, &format!("{key}/withdraw"), None, None, &body).await;
        }
    }
}

async fn withdraw(app: &App, member: &crate::fleet::Member, id: &str) -> Answer<()> {
    let mut body = serde_json::Map::new();
    body.insert("session".into(), json!(member.record.session));
    crate::library::decide(app, &format!("{id}/withdraw"), None, None, &body)
        .await
        .map(|_| ())
        .map_err(|why| bad(why.message()))
}

pub(super) async fn advance(
    app: &App,
    mut job: Review,
    title: &str,
    prefs: &Settings,
) -> Answer<Option<u64>> {
    let member = janitor(app).ok_or_else(missing)?;
    let mut changed_state = false;
    let mut delay = None;
    let now = app.clock.now_ms();
    let question = match job.backup.as_ref().map(|b| &b.phase) {
        Some(backup::Phase::Overdue) => {
            "I couldn’t verify the local transcript within an hour. Is this request right?"
        }
        Some(backup::Phase::Missing) => {
            "The audio is missing. Is this request from the local backup right?"
        }
        Some(backup::Phase::Interrupted) => {
            "The second hearing was interrupted. Is this request from the local backup right?"
        }
        Some(backup::Phase::Unsupported) => {
            "The chosen service can’t hear this language combination. Is this request from the local backup right?"
        }
        _ => "Who should handle this request?",
    };
    let awaiting_primary = job.awaiting_primary();
    for row in &mut job.requests {
        if row.status != Delivery::Ask {
            continue;
        }
        if row.card_change == CardChange::Withdraw {
            let card = lookup(&member, row);
            let reconfirm = card.as_ref().is_some_and(|d| {
                (d.status == "answered"
                    && d.resolved_by == "user"
                    && d.answer["option_id"] != "skip")
                    || (d.status == "pending" && row.confirmed)
            });
            if reconfirm {
                // Commit the change of intent before touching the actor. If
                // the Host restarts after publication, replay revises rather
                // than withdrawing the owner's new question.
                row.confirmed = false;
                row.follow_up = None;
                row.card_change = CardChange::Revise;
                row.delivery_issue = Some(
                    "I didn’t hear this request in the second transcription. Do you still want me to send it?".into()
                );
            } else {
                // An answer racing this withdrawal wins in the actor.
                // Reload it instead of discarding that answer.
                if let Some(card) = card
                    && card.status == "pending"
                    && withdraw(app, &member, &card.decision_id).await.is_err()
                {
                    delay = Some(now + 1000);
                    continue;
                }
                row.card_change = CardChange::None;
                row.status = Delivery::Dismissed;
            }
            changed_state = true;
            break;
        }
        let Some(id) = row.decision_id.as_ref() else {
            row.decision_id = Some(ask(app, &member, row, title, &job.id, question).await?);
            row.card_change = CardChange::None;
            changed_state = true;
            break;
        };
        let Some(card) = lookup(&member, row).filter(|d| &d.decision_id == id) else {
            // Never recreate an acknowledged card a user deleted.
            row.status = Delivery::Held;
            changed_state = true;
            break;
        };
        if row.card_change == CardChange::Revise {
            ask(app, &member, row, title, &job.id, question).await?;
            row.card_change = CardChange::None;
            changed_state = true;
            break;
        }
        if let Some(due) = row.retry_at(awaiting_primary) {
            let withdrawn = card.status == "cancelled" && card.resolved_choice == "withdrawn";
            if card.status == "pending" || withdrawn {
                if !withdrawn && due > now {
                    delay = Some(delay.map_or(due, |other: i64| other.min(due)));
                    continue;
                }
                // Claim the pending card before retrying. If the owner has
                // already answered, resolve the answer on the next pass.
                if !withdrawn && withdraw(app, &member, id).await.is_err() {
                    delay = Some(now + 1000);
                    continue;
                }
                row.deliver_after = None;
                row.decision_id = None;
                row.status = Delivery::Pending;
                changed_state = true;
                break;
            }
        }
        if card.status == "pending" {
            continue;
        }
        if card.delivery_pending() {
            let due = card.undo_until().unwrap_or(now + 1000).max(now + 250);
            delay = Some(delay.map_or(due, |other: i64| other.min(due)));
            continue;
        }
        if let Err(reason) = answer(app, prefs, row, &card).await {
            if let Some(notice) = model::setup_notice(Some(reason)) {
                member
                    .agent
                    .note(
                        format!("review-wait:{}:{reason}", job.id),
                        format!("{title} · {notice}"),
                    )
                    .await
                    .map_err(|e| disk(e.0))?;
            }
            job.error = Some(reason.into());
            delay = Some(now + 60_000);
            continue;
        }
        job.error = None;
        job.announced = false;
        changed_state = true;
        break;
    }
    if !changed_state && !job.announced {
        let sent: Vec<_> = job
            .requests
            .iter()
            .filter(|r| r.status == Delivery::Sent && r.corrects.is_none())
            .map(|r| r.session.as_str())
            .collect();
        let retrying = job
            .requests
            .iter()
            .filter(|r| r.status == Delivery::Ask && r.deliver_after.is_some())
            .count();
        let waiting = job
            .requests
            .iter()
            .filter(|r| r.status == Delivery::Ask && r.deliver_after.is_none())
            .count();
        let held = job
            .requests
            .iter()
            .filter(|r| r.status == Delivery::Held)
            .count();
        let mut parts = Vec::new();
        if let Some(backup) = &job.backup {
            match backup.phase {
                backup::Phase::Waiting=>{
                    let n=job.requests.iter().filter(|row|row.status==Delivery::Verify).count();
                    parts.push(format!("Local backup ({}). I’ll check the recording again with the chosen speech service.",backup.engine));
                    if n>0 {
                        let noun=if n==1 {"request"} else {"requests"};
                        parts.push(format!("{n} {noun} awaiting verification. I’ll ask you if I can’t verify them within an hour."));
                    }
                }
                backup::Phase::Overdue=>parts.push("I couldn’t verify the local transcript within an hour. I’ll keep checking.".into()),
                backup::Phase::Interrupted=>parts.push("The second hearing was interrupted. The local text is unverified.".into()),
                backup::Phase::Unsupported=>parts.push("The chosen service can’t hear this language combination. I couldn’t verify the local backup.".into()),
                backup::Phase::Missing=>parts.push("The audio is missing. I couldn’t verify the local backup.".into()),
                backup::Phase::Checked=>parts.push("Checked the local backup against the chosen speech service.".into()),
                backup::Phase::Comparing=>{}
            }
        }
        if job.live_session.is_some() {
            parts.push("Live Agent handled requests".into())
        }
        if !sent.is_empty() {
            parts.push(format!("Sent to {}", sent.join(", ")))
        }
        for correction in job
            .requests
            .iter()
            .filter(|r| r.status == Delivery::Sent && r.corrects.is_some())
        {
            parts.push(format!("Sent a correction to {}", correction.session));
        }
        if retrying > 0 {
            parts.push(format!("{retrying} waiting for delivery"));
        }
        if waiting > 0 {
            parts.push(format!("{waiting} waiting for your answer"))
        }
        if held > 0 {
            parts.push(format!("{held} need a delivery check"))
        }
        if parts.is_empty() {
            parts.push(
                if job.requests.is_empty() {
                    "No requests found"
                } else {
                    "Nothing sent"
                }
                .into(),
            )
        }
        let key = format!(
            "review:{}:{}:{}",
            job.id,
            job.status,
            model::revision(&json!(job.requests).to_string())
        );
        member
            .agent
            .note(key, format!("{title} · {}", parts.join(", ")))
            .await
            .map_err(|e| disk(e.0))?;
        job.announced = true;
        changed_state = true;
    }
    let orphan = store::access(app, move |app, db| {
        let kept = keep_progress(db, &mut job, changed_state, delay)?;
        if kept && changed_state {
            changed(app, &job);
        }
        Ok(!kept)
    })
    .await?;
    if orphan {
        withdraw_orphans(app).await;
    }
    Ok(Some(0))
}

fn keep_progress(
    db: &Connection,
    job: &mut Review,
    changed_state: bool,
    delay: Option<i64>,
) -> Answer<bool> {
    let Some(current) = load(db, &job.id)? else {
        return Ok(false);
    };
    if changed_state {
        // The owner can ask for an immediate recheck while the worker is
        // awaiting the activity note. Its old deadline must not win that race.
        if job.needs_recheck() {
            job.status = current.status;
            job.retry_at_ms = current.retry_at_ms;
        }
        save(db, job)?;
        // Reconcile once more in case the owner answered while the card was being posted.
        db.execute("UPDATE recording_reviews SET due=0 WHERE id=? AND EXISTS (
            SELECT 1 FROM json_each(body,'$.requests') r WHERE json_extract(r.value,'$.status')='ask')",[&job.id])?;
    } else {
        let delay = delay
            .into_iter()
            .chain(current.verification_deadline())
            .chain(current.retry_at_ms)
            .min();
        db.execute(
            "UPDATE recording_reviews SET due=? WHERE id=?",
            params![delay, job.id],
        )?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unwrap_used)]
    fn an_unchanged_card_check_cannot_erase_an_immediate_retry() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE recording_reviews(id TEXT PRIMARY KEY, due INTEGER, body TEXT NOT NULL)",
        )
        .unwrap();
        let id = "rec_open";
        let body = json!({
            "id":id, "status":"waiting_primary","attempts":1, "retry_at_ms":60000,
            "speakers":"", "raw":"A note", "mended":"A note", "announced":true,
            "backup":{"phase":"overdue","chosen":"chosen","engine":"local","raw":"A note",
                      "speaker_segments":[],"requests":[]},
            "requests":[{"id":"request","status":"ask","decision_id":"card","agent_id":"agent",
                         "session":"agent","conversation_id":"chat","text":"Check the map",
                         "confirmed":false,"requires_approval":false}]
        });
        for delay in [None, Some(90_000)] {
            // The worker reads a due card. Its check finds no answer.
            db.execute(
                "INSERT OR REPLACE INTO recording_reviews VALUES(?,0,?)",
                params![id, body.to_string()],
            )
            .unwrap();
            let mut before = load(&db, id).unwrap().unwrap();
            // The owner retries before that check writes its next deadline.
            let mut retry = load(&db, id).unwrap().unwrap();
            retry.status = "queued".into();
            retry.retry_at_ms = None;
            save(&db, &retry).unwrap();
            keep_progress(&db, &mut before, false, delay).unwrap();
            let due: Option<i64> = db
                .query_row("SELECT due FROM recording_reviews WHERE id=?", [id], |r| {
                    r.get(0)
                })
                .unwrap();
            assert_eq!(due, Some(0), "an explicit retry must remain runnable");
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn posting_an_activity_note_cannot_postpone_an_owner_retry() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE recording_reviews(id TEXT PRIMARY KEY, due INTEGER, body TEXT NOT NULL)",
        )
        .unwrap();
        let mut before = Review {
            id: "rec_in_flight".into(),
            status: "waiting_primary".into(),
            retry_at_ms: Some(60_000),
            mended: Some("A provisional note.".into()),
            backup: Some(backup::Backup {
                phase: backup::Phase::Waiting,
                engine: "local".into(),
                chosen: "chosen".into(),
                raw: "A provisional note.".into(),
                local_ranges_ms: vec![],
                speaker_segments: vec![],
                timed_segments: vec![],
                mended: None,
                requests: vec![],
            }),
            ..Review::default()
        };
        db.execute(
            "INSERT INTO recording_reviews VALUES(?,0,?)",
            params![before.id, json!(before).to_string()],
        )
        .unwrap();
        let mut retry = load(&db, &before.id).unwrap().unwrap();
        retry.status = "queued".into();
        retry.retry_at_ms = None;
        save(&db, &retry).unwrap();
        // The worker returns from writing its note with the pre-retry snapshot.
        before.announced = true;
        assert!(keep_progress(&db, &mut before, true, None).unwrap());
        let latest = load(&db, &before.id).unwrap().unwrap();
        assert!(latest.announced);
        assert_eq!(latest.retry_at_ms, None);
        assert_eq!(latest.status, "queued");
        let due: i64 = db
            .query_row("SELECT due FROM recording_reviews", [], |r| r.get(0))
            .unwrap();
        assert_eq!(due, 0);
    }
}
