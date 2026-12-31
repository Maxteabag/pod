//! Actor-thread artifact settlement and mutation execution.

use super::*;
use crate::keeper::question;

fn kept(artifacts: &[Artifact]) -> Kept<'_> {
    Kept {
        artifacts,
        ..Kept::default()
    }
}

/// Closes the requests whose time ran out and tells every agent-bound end that still waits
/// to be told. Answers what the actor decided.
pub fn settle(actor: &mut Actor, now: i64) -> Result<Vec<Outputs>, ActorError> {
    let mut outs = Vec::new();
    let mut due = actor.artifacts().expired(now);
    due.extend(actor.artifacts().ended_snoozes(now));
    if !due.is_empty() {
        outs.push(actor.keep(&kept(&due), now)?);
    }
    if actor.moved().is_some() {
        return Ok(outs);
    }
    for decision_id in actor.artifacts().due_deliveries(now) {
        let Some(artifact) = actor.artifacts().of_decision(&decision_id).cloned() else {
            continue;
        };
        let (Some(prompt), Some(told)) = (
            decisions::delivery_prompt(&artifact),
            actor.artifacts().delivered(&decision_id, now),
        ) else {
            continue;
        };
        // An approval that was given or refused is said to the agent like anything said to
        // it. Every other end waits its turn, and is held with what a Stop holds.
        let approval = artifact.decision.as_ref().is_some_and(|decision| {
            decision.response_type == "approval"
                && matches!(decision.status.as_str(), "accepted" | "rejected")
        });
        let user_word = artifact.decision.as_ref().is_some_and(|decision| {
            clarp_kernel::user_word::is_user_word(
                "automation",
                &decision.resolved_by,
                &decision.status,
            )
        });
        let admission = if approval {
            Admission::Queue
        } else {
            Admission::Background
        };
        // Spoken when the app that answered asked for it, and not otherwise.
        let speak = artifact
            .decision
            .as_ref()
            .and_then(|decision| decision.delivery.as_ref())
            .is_some_and(|delivery| delivery.synthesize_audio);
        let message_id = artifact
            .decision
            .as_ref()
            .map_or_else(String::new, decisions::Decision::message_id);
        let message = Message {
            id: message_id,
            speak,
            text: prompt,
            origin: Origin::Trigger {
                name: "automation".to_string(),
            },
            trace_id: Some(ids::hex(8)),
            sender: None,
            client: None,
            ..Message::default()
        };
        let told = [told];
        let marks = clarp_actor::Marks {
            user_word,
            ..Default::default()
        };
        outs.push(
            actor
                .keep_with(&kept(&told), &message, admission, &marks, now)?
                .1,
        );
    }
    // What a user answered to a form is left for the form's agent the way a user leaves a
    // message for an agent that is busy: it waits its turn in the queue, where its user can
    // still take it back, and starts at once when the agent is free.
    for (artifact_id, submission_id) in actor.artifacts().untold_due(now) {
        let told = actor.artifacts().told(&artifact_id, &submission_id, now);
        let Some((form, prompt, spoken)) = told else {
            continue;
        };
        let message = Message {
            id: clarp_kernel::artifacts::forms::answer_row_id(&submission_id),
            speak: spoken,
            text: prompt,
            origin: Origin::User,
            trace_id: Some(ids::hex(8)),
            sender: None,
            client: None,
            ..Message::default()
        };
        let told = [form];
        let said = actor.keep_with(
            &kept(&told),
            &message,
            Admission::Later,
            &clarp_actor::Marks::default(),
            now,
        )?;
        outs.push(said.1);
    }
    Ok(outs)
}

/// A page as it is kept, whole. On a thread that may wait for the disk.
pub(crate) fn kept_page(pages: &dyn Blobs, page: &Page) -> Option<String> {
    let most = usize::try_from(page.bytes).ok()?;
    let bytes = pages.read(&page.blob(), 0, most.checked_add(1)?).ok()?;
    if bytes.len() != most || format!("{:x}", Sha256::digest(&bytes)) != page.sha256 {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The payload a revision kept, whole. On a thread that may wait for the disk.
pub(crate) fn kept_body(bodies: &dyn Blobs, body: &Blob) -> Option<Map<String, Value>> {
    let most = usize::try_from(body.size).ok()?;
    let bytes = bodies.read(&body.name(), 0, most.checked_add(1)?).ok()?;
    if Blob::of(&bytes) != *body {
        return None;
    }
    history::payload_of(&bytes)
}

/// Who makes a change that is asked for, and what is known of it.
fn change_of(want: &Want) -> Change<'_> {
    let (by, restored_from, published) = match want {
        Want::Story(_, _, by) | Want::Create { by, .. } | Want::SpecPublish(_, by) => {
            (by, None, true)
        }
        Want::Update { edit, .. } => (&edit.by, None, edit.published),
        Want::Restore { edit, revision, .. } => (&edit.by, Some(*revision), true),
        // The others change nothing of what an artifact says.
        _ => (&Author::Unknown, None, false),
    };
    Change {
        by,
        restored_from,
        published,
        page: None,
    }
}

/// Writes down what a change makes of the artifact's history, and answers the rows for the log.
/// What a revision said is kept before the log names it: no row is ever about bytes that are not
/// there.
fn chronicled(
    actor: &Actor,
    artifact: &mut Artifact,
    change: &Change<'_>,
    blobs: &dyn Blobs,
) -> Result<Vec<RevisionRecord>, ActorError> {
    let read = |page: &Page| kept_page(blobs, page);
    let book = actor.artifacts();
    kept_revisions(book.chronicle(artifact, change, actor.media(), &read), blobs)
}

/// Keeps what these revisions said, and answers their rows for the log.
pub(crate) fn kept_revisions(
    fresh: Vec<Fresh>,
    blobs: &dyn Blobs,
) -> Result<Vec<RevisionRecord>, ActorError> {
    let kept = |Fresh { record, body }: Fresh| {
        let put = blobs.put(&record.revision.body.name(), &body);
        put.map_err(|error| ActorError::Io(format!("a revision was not kept: {error}")))?;
        Ok(record)
    };
    fresh.into_iter().map(kept).collect()
}

/// Carries out what is asked of an agent's artifacts. On the agent's own thread. `pages` is
/// where the pages of reports are kept, and what every revision said.
pub fn carry_out(
    actor: &mut Actor,
    record: &AgentRecord,
    want: &Want,
    now: i64,
    pages: &dyn Blobs,
) -> Result<Carried, ActorError> {
    // What ran out is closed before anything is answered about it.
    let mut outs = settle(actor, now)?;
    match want {
        Want::Undo {
            decision_id,
            expected_revision,
        } => {
            let planned = actor
                .artifacts()
                .undo(decision_id, *expected_revision, now)
                .map(|undo| match undo {
                    decisions::Undo::Open(artifact) => (artifact, false, None),
                    decisions::Undo::Reopened { artifact, queued } => (artifact, true, queued),
                });
            return reopened(actor, record, planned, outs, now);
        }
        Want::TakeBack {
            artifact_id,
            submission_id,
        } => {
            let planned = actor
                .artifacts()
                .take_back(artifact_id, submission_id, now)
                .map(|taken| match taken {
                    forms::Taken::Gone(form) => (form, false, None),
                    forms::Taken::Back { form, queued } => (form, true, queued),
                });
            return reopened(actor, record, planned, outs, now);
        }
        Want::EndHandoff {
            artifact_id,
            handoff_id,
            end,
            cancelled_by,
            title,
            tells,
        } => {
            let ended = handoffs::Ended {
                title,
                handoff_id,
                end: *end,
                cancelled_by: cancelled_by.as_deref(),
            };
            let word = tells.then(|| ended.word_for(&record.session)).flatten();
            return handoff_ended(actor, record, (artifact_id, ended), word, outs, now);
        }
        Want::Linked {
            artifact_id,
            linked,
            texts,
        } => {
            let told = (artifact_id.as_str(), linked.as_ref(), texts.as_slice());
            return became_there(actor, record, told, pages, outs, now);
        }
        _ => {}
    }
    let maker = Maker {
        agent_id: &record.agent_id,
        session: &record.session,
        persona: &record.persona,
    };
    let mut receipt = None;
    let decided = {
        let (book, published) = (actor.artifacts(), actor.media());
        let page = |page: &Page| kept_page(pages, page);
        let body = |body: &Blob| kept_body(pages, body);
        let made =
            |made: Result<Made, Refused>| made.map(|made| (made.artifact, made.changed, made.page));
        let changed = |changed: Result<(Artifact, bool), Refused>| {
            changed.map(|(artifact, changed)| (artifact, changed, None))
        };
        match want {
            Want::Story(new, guard, _) => {
                let blocked = if record.conversation_id != guard.conversation
                    || actor.moved().is_some()
                    || !StoryGuard::eligible(record)
                {
                    Some("source_changed")
                } else {
                    StoryGuard::blocked(book, &new.reference_id, now, stories_a_day())
                };
                if let Some(reason) = blocked {
                    Err(Refused {
                        why: Why::Value,
                        message: reason.to_owned(),
                    })
                } else {
                    let mut ctx = Ctx {
                        now_ms: now,
                        token_hex: &mut ids::hex,
                        taken: &|id| book.any(id).is_some(),
                        published,
                        elsewhere: &|_| false,
                        page: &page,
                        body: &body,
                    };
                    made(book.create(maker, new, &mut ctx))
                }
            }
            Want::Create {
                new,
                by,
                taken_elsewhere,
                live_elsewhere,
            } => {
                let mut ctx = Ctx {
                    now_ms: now,
                    token_hex: &mut ids::hex,
                    taken: &|id| *taken_elsewhere || book.any(id).is_some(),
                    published,
                    elsewhere: &|_| *live_elsewhere,
                    page: &page,
                    body: &body,
                };
                let read = sides::ground(book, new.artifact_id.trim(), by);
                made(read.create(maker, new, &mut ctx))
            }
            Want::Request(ask, _) | Want::GoalQuestion(ask) => {
                // Close the gap between the observer's last read and this actor command.
                let source_changed = match want {
                    Want::Request(_, Some(guard)) => {
                        record.conversation_id != guard.conversation
                            || actor.head_revision() != guard.head
                            || actor.queue_state().revision != guard.queue_revision
                            || actor.moved().is_some()
                            || guard.covered(book, &ask.reference_id, now)
                            || DecisionGuard::form_settled(book, ask, now)
                    }
                    Want::GoalQuestion(_) => !question::can_ask(actor, record, ask, now),
                    _ => false,
                };
                if source_changed {
                    return Ok(Carried {
                        said: Err(Refused {
                            why: Why::Value,
                            message: "decision source changed".to_owned(),
                        }),
                        outs,
                        taken_back: None,
                    });
                }
                let mut ctx = Ctx {
                    now_ms: now,
                    token_hex: &mut ids::hex,
                    taken: &|id| book.any(id).is_some(),
                    published,
                    elsewhere: &|_| false,
                    page: &page,
                    body: &body,
                };
                changed(book.ask(maker, ask, &mut ctx).and_then(|artifact| {
                    // An ordinary request cannot designate itself as a Host action.
                    if !matches!(want, Want::GoalQuestion(_))
                        && artifact.payload.contains_key(question::KEY)
                    {
                        return Err(Refused {
                            why: Why::Value,
                            message: "reserved goal decision payload".into(),
                        });
                    }
                    Ok((artifact, true))
                }))
            }
            Want::CheckNativeAction {
                artifact_id,
                revision,
            } => {
                let valid = book.get(artifact_id).is_some_and(|artifact| {
                    artifact.kind == clarp_artifacts::native_ui::KIND
                        && artifact.payload.get("revision").and_then(Value::as_u64)
                            == Some(*revision)
                });
                let said = if valid {
                    Ok(Done {
                        artifact: Value::Null,
                        shown: None,
                        changed: false,
                        delivery_pending: false,
                        receipt: None,
                    })
                } else {
                    Err(Refused {
                        why: Why::Value,
                        message: "native UI revision conflict".to_owned(),
                    })
                };
                return Ok(Carried {
                    said,
                    outs,
                    taken_back: None,
                });
            }
            Want::MoveLibrary {
                artifact_id,
                library_id,
            } => book
                .any(artifact_id)
                .ok_or_else(|| Refused {
                    why: Why::Value,
                    message: "artifact not found".to_owned(),
                })
                .map(|current| {
                    let mut artifact = current.clone();
                    let changed = artifact.effective_library_id() != *library_id;
                    if changed {
                        artifact.library_id.clone_from(library_id);
                        artifact.updated_at = now.max(current.updated_at.saturating_add(1));
                    }
                    (artifact, changed, None)
                }),
            Want::Update {
                artifact_id,
                data,
                edit,
            } => {
                let mut ctx = Ctx {
                    now_ms: now,
                    token_hex: &mut ids::hex,
                    taken: &|id| book.any(id).is_some(),
                    published,
                    elsewhere: &|_| false,
                    page: &page,
                    body: &body,
                };
                let read = sides::ground(book, artifact_id, &edit.by);
                let next = read
                    .still_at(artifact_id, edit.expected)
                    .and_then(|()| read.update(artifact_id, data, &mut ctx));
                made(next.map(|next| match edit.published {
                    true => read.unless_said(next),
                    false => next,
                }))
            }
            Want::Restore {
                artifact_id,
                revision,
                edit,
            } => {
                let mut ctx = Ctx {
                    now_ms: now,
                    token_hex: &mut ids::hex,
                    taken: &|id| book.any(id).is_some(),
                    published,
                    elsewhere: &|_| false,
                    page: &page,
                    body: &body,
                };
                changed(book.restored(artifact_id, *revision, edit.expected, &mut ctx))
            }
            Want::Resolve {
                decision_id,
                expected_revision,
                choice,
                answer,
                on_behalf_session,
                designated,
                verified,
                known,
                synthesize_audio,
                hold_ms,
            } => {
                let given = Given {
                    expected_revision: *expected_revision,
                    choice: choice.as_ref(),
                    answer: answer.as_ref(),
                    synthesize_audio: *synthesize_audio,
                    hold_ms: *hold_ms,
                };
                let by = OnBehalf {
                    session: on_behalf_session.as_deref(),
                    designated,
                    verified,
                };
                if let Some(card) = book.of_decision(decision_id)
                    && question::withdrawn(card)
                {
                    Ok((card.clone(), false, None))
                } else {
                    changed(book.resolve(decision_id, &given, &by, &|_| *known, now))
                }
            }
            Want::Dismiss {
                decision_id,
                expected_revision,
            } => changed(book.dismiss(decision_id, *expected_revision, now)),
            // Carried out above, where the agent's queue can be changed.
            Want::Undo { .. }
            | Want::TakeBack { .. }
            | Want::EndHandoff { .. }
            | Want::Linked { .. } => Err(Refused {
                why: Why::Value,
                message: "this is carried out apart".to_string(),
            }),
            Want::Snooze {
                decision_id,
                until,
                expected_revision,
            } => changed(book.snooze(decision_id, *until, *expected_revision, now)),
            Want::Withdraw {
                decision_id,
                session,
            } => changed(book.withdraw(decision_id, session, now)),
            Want::Archive {
                artifact_id,
                archived,
                expected_updated_at,
            } => changed(book.archive(artifact_id, *archived, *expected_updated_at, now)),
            Want::Discard {
                artifact_id,
                expected_updated_at,
            } => changed(book.discard(artifact_id, *expected_updated_at, now)),
            Want::Pin {
                artifact_id,
                pinned,
            } => changed(book.pin(artifact_id, *pinned, now)),
            // Answers that came before under their id are answered as they were: two that
            // were sent at once come here one after the other.
            Want::Submit { artifact_id, sent } => match book.submission(&sent.submission_id) {
                Some((form, before)) => before.again(&form.artifact_id, sent).map(|said| {
                    receipt = Some(said);
                    (form.clone(), false, None)
                }),
                None => book.submitted(artifact_id, sent, now).map(|(form, said)| {
                    receipt = Some(said);
                    (form, true, None)
                }),
            },
            Want::SpecPublish(asked, _) => {
                let mut ctx = Ctx {
                    now_ms: now,
                    token_hex: &mut ids::hex,
                    taken: &|id| book.any(id).is_some(),
                    published,
                    elsewhere: &|_| false,
                    page: &page,
                    body: &body,
                };
                // What is only checked is checked where it is asked, and never comes here.
                book.spec_published(maker, asked, &mut ctx)
                    .and_then(|made| {
                        made.ok_or_else(|| spec::Refusal::new("not_open", "").refused())
                    })
                    .map(|made| (made, true, None))
            }
            Want::SpecSubmit {
                artifact_id,
                data,
                elsewhere,
                capable,
                hold_ms,
            } => {
                let elsewhere = elsewhere
                    .as_deref()
                    .map(|(id, before)| (id.as_str(), before));
                let catalog = book
                    .get(artifact_id)
                    .filter(|form| form.kind == spec::KIND)
                    .ok_or_else(|| spec::Refusal::new("not_open", "").refused())
                    .and_then(|form| {
                        if !capable.allows(form) {
                            return Err(spec::Refusal::new("client_contract", "").refused());
                        }
                        Catalog::embedded_version(render_spec::version(form)).map_err(|_| {
                            spec::Refusal::new(spec::CATALOG_UNAVAILABLE, "").refused()
                        })
                    });
                catalog
                    .and_then(|catalog| {
                        book.spec_submitted(&catalog, artifact_id, data, elsewhere, *hold_ms, now)
                    })
                    .map(|(form, said, changed)| {
                        receipt = Some(said);
                        (form, changed, None)
                    })
            }
        }
    };
    let (mut artifact, changed, page) = match decided {
        Ok(decided) => decided,
        Err(refused) => {
            return Ok(Carried {
                said: Err(refused),
                outs,
                taken_back: None,
            });
        }
    };
    let change = change_of(want);
    let mut texts: Vec<(Page, String)> = page.into_iter().collect();
    // What is restored has both its sides already.
    if changed && change.restored_from.is_none() {
        let read = |page: &Page| kept_page(pages, page);
        let made = (artifact, texts.pop());
        (artifact, texts) =
            sides::both(actor.artifacts(), made.0, made.1, change.by, &read, now);
    }
    keep_pages(pages, &texts)?;
    let mut revisions = Vec::new();
    if changed {
        let one = match texts.as_slice() {
            [(page, content)] if artifact.page.as_ref() == Some(page) => Some(content.as_str()),
            _ => None,
        };
        let change = Change {
            page: one,
            ..change
        };
        revisions = chronicled(actor, &mut artifact, &change, pages)?;
    }
    if changed {
        if matches!(want, Want::Resolve { .. }) && question::is_card(&artifact) {
            match question::resolve(actor, record, &mut artifact, now)? {
                Ok(out) => outs.push(out),
                Err(why) => {
                    return Ok(Carried {
                        said: Err(why),
                        outs,
                        taken_back: None,
                    });
                }
            }
        } else {
            // A form and the request that asks for it change in one append.
            let book = actor.artifacts();
            let with: Vec<Artifact> = match want {
                Want::Request(..) => book.brought_back(&artifact, now).into_iter().collect(),
                Want::Submit { .. }
                | Want::Update { .. }
                | Want::Restore { .. }
                | Want::Discard { .. } => {
                    book.requests_after(&artifact, now)
                }
                _ => Vec::new(),
            };
            let all = [vec![artifact.clone()], with].concat();
            let written = Kept {
                revisions: &revisions,
                ..kept(&all)
            };
            outs.push(actor.keep(&written, now)?);
        }
    }
    // The artifact is shown as the change left it; then an answer is told to its agent.
    let mut done = Done::of(&artifact, record, actor.goals(), now);
    outs.extend(settle(actor, now)?);
    let delivery_pending = actor
        .artifacts()
        .any(&artifact.artifact_id)
        .and_then(|artifact| artifact.decision.as_ref())
        .is_some_and(decisions::Decision::delivery_pending);
    (done.changed, done.delivery_pending, done.receipt) = (changed, delivery_pending, receipt);
    Ok(Carried {
        said: Ok(done),
        outs,
        taken_back: None,
    })
}

/// Keeps the pages of reports before anything that names them is written: what the log says of a
/// report never names a page that is not there.
fn keep_pages(blobs: &dyn Blobs, texts: &[(Page, String)]) -> Result<(), ActorError> {
    for (named, content) in texts {
        blobs
            .put(&named.blob(), content.as_bytes())
            .map_err(|error| ActorError::Io(format!("a report's page was not kept: {error}")))?;
    }
    Ok(())
}

/// Writes down what became of an artifact in the organization it is shared with, in one append:
/// what others made there, the numbers revisions have there, and how the two stand now.
fn became_there(
    actor: &mut Actor,
    record: &AgentRecord,
    (artifact_id, linked, texts): (&str, &Linked, &[(Page, String)]),
    blobs: &dyn Blobs,
    mut outs: Vec<Outputs>,
    now: i64,
) -> Result<Carried, ActorError> {
    let read = |page: &Page| {
        let new = texts.iter().find(|(new, _)| new == page);
        new.map(|(_, text)| text.clone()).or_else(|| kept_page(blobs, page))
    };
    let book = actor.artifacts();
    let written = book.linked(artifact_id, linked, now, actor.media(), &read);
    let written = match written {
        Ok(written) => written,
        Err(refused) => {
            return Ok(Carried {
                said: Err(refused),
                outs,
                taken_back: None,
            });
        }
    };
    let changed = book.get(artifact_id) != Some(&written.artifact) || written.marked.is_some();
    if changed {
        keep_pages(blobs, texts)?;
        let mut revisions = kept_revisions(written.fresh, blobs)?;
        revisions.extend(written.marked);
        let artifacts = [written.artifact.clone()];
        let news = Kept {
            revisions: &revisions,
            ..kept(&artifacts)
        };
        outs.push(actor.keep(&news, now)?);
    }
    let done = Done::of(&written.artifact, record, actor.goals(), now);
    Ok(Carried {
        said: Ok(Done { changed, ..done }),
        outs,
        taken_back: None,
    })
}

/// Ends the card of a live browser and tells its agent, in one write: an agent that waits for its
/// user is never left with a card that is over and no word of it, whatever stops the Host between
/// the two. Asked again it changes nothing and tells nothing. An agent that cancelled its own
/// handoff knows that it did, and is not told; nor is one that only has the card of a helper's.
/// `word`: what the agent is told, where it is.
fn handoff_ended(
    actor: &mut Actor,
    record: &AgentRecord,
    (artifact_id, ended): (&str, handoffs::Ended<'_>),
    word: Option<(Message, Admission, clarp_actor::Marks)>,
    mut outs: Vec<Outputs>,
    now: i64,
) -> Result<Carried, ActorError> {
    let planned = actor
        .artifacts()
        .handoff_ended(artifact_id, ended.end, ended.cancelled_by, now);
    let (card, changed) = match planned {
        Ok(ended) => ended,
        Err(refused) => {
            return Ok(Carried {
                said: Err(refused),
                outs,
                taken_back: None,
            });
        }
    };
    if changed {
        let all = [card.clone()];
        // An agent that moved to another Host is spoken to there; its card here still ends.
        match word.filter(|_| actor.moved().is_none()) {
            None => outs.push(actor.keep(&kept(&all), now)?),
            Some((message, admission, marks)) => {
                let said = actor.keep_with(&kept(&all), &message, admission, &marks, now)?;
                outs.push(said.1);
            }
        }
    }
    Ok(Carried {
        said: Ok(Done {
            changed,
            ..Done::of(&card, record, actor.goals(), now)
        }),
        outs,
        taken_back: None,
    })
}

/// An answer taken back, as it was planned on the agent's books: the artifact open again,
/// whether that changes anything, and the message the answer became where it is in the
/// agent's queue. That message is taken out of the queue first; once it no longer waits
/// there, the agent has the answer and it is too late. On the agent's own thread, so that
/// nothing starts in between.
fn reopened(
    actor: &mut Actor,
    record: &AgentRecord,
    planned: Result<(Artifact, bool, Option<String>), Refused>,
    mut outs: Vec<Outputs>,
    now: i64,
) -> Result<Carried, ActorError> {
    let (artifact, changed, queued) = match planned {
        Ok(planned) => planned,
        Err(refused) => {
            return Ok(Carried {
                said: Err(refused),
                outs,
                taken_back: None,
            });
        }
    };
    let requests = actor.artifacts().requests_after(&artifact, now);
    let all = [vec![artifact.clone()], requests].concat();
    let records = kept(&all);
    let mut taken_back = None;
    if let Some(message_id) = queued {
        let waiting = actor
            .queue()?
            .into_iter()
            .find(|w| w.message_id == message_id);
        if let Some(waiting) = waiting {
            let (withdrawn, out) = actor.withdraw_with(&records, waiting.turn, "user", now)?;
            if withdrawn {
                outs.push(out);
                taken_back = Some(waiting);
            }
        }
        if taken_back.is_none() {
            return Ok(Carried {
                said: Err(Refused {
                    why: Why::Value,
                    message: decisions::TOO_LATE.to_string(),
                }),
                outs,
                taken_back: None,
            });
        }
    } else if changed {
        outs.push(actor.keep(&records, now)?);
    }
    Ok(Carried {
        said: Ok(Done {
            changed,
            ..Done::of(&artifact, record, actor.goals(), now)
        }),
        outs,
        taken_back,
    })
}
