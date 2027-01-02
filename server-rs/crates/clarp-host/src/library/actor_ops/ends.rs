//! What the end of a live browser's card and an answer taken back write in the agent's books.

use super::*;

/// Ends the card of a live browser and tells its agent, in one write: an agent that waits for its
/// user is never left with a card that is over and no word of it, whatever stops the Host between
/// the two. Asked again it changes nothing and tells nothing. An agent that cancelled its own
/// handoff knows that it did, and is not told; nor is one that only has the card of a helper's.
/// `word`: what the agent is told, where it is.
pub(super) fn handoff_ended(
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
pub(super) fn reopened(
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
