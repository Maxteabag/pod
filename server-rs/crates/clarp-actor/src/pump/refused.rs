//! A launch that was refused before the tool started: tried again, or the turn's end.

use super::super::*;

/// Settles the live turn whose tool was not started, for the reason `error`. True: the turn
/// waits to be launched again, and nothing more of this record counts.
pub(super) fn spawn_failed(
    refused: &mut Option<(TurnId, launch_refused::Refusals)>,
    turn_notes: (u64, u32),
    live: &mut LiveTurn,
    turn: TurnId,
    batch: &mut Batch<'_>,
    error: &str,
    t: i64,
) -> Result<bool, ActorError> {
    let reason = error.to_owned();
    let stopping = batch.agent().stopping().is_some();
    // Nothing was given to the tool: a call's opening is tried again a
    // few times with growing pauses, and then its caller is told why
    // (issue 769); any other turn as the Python Host tries a launch it
    // refused before anything was sent, or ended with its sender told
    // (R121).
    let mut said = None;
    // The agent's folder went between the Host's look and the launch:
    // the turn ends at once, as it would have before the launch. An
    // opening keeps its own rule: the folder may be back by its next try.
    let missing = failures::missing_folder(&reason);
    let folder = missing
        .filter(|_| !live.opening)
        .map(launch_refused::folder_missing_notice);
    if !stopping && folder.is_some() {
        said = folder;
    } else if !stopping {
        let after = if live.opening {
            match launch_refused::after_opening_refused(live.attempt) {
                launch_refused::Next::Wait { ms } => AfterRefusal::Wait {
                    until_ms: t.saturating_add(ms),
                },
                launch_refused::Next::End => AfterRefusal::End {
                    notice: launch_refused::opening_notice(live.attempt, &reason, missing),
                },
            }
        } else {
            after_refusal(refused, batch.agent(), turn, NO_TOOL, &reason, t)
        };
        match after {
            AfterRefusal::Wait { until_ms } => {
                let park = Command::TurnParked {
                    turn,
                    wait: Wait::Retry {
                        until_ms,
                        resume: false,
                    },
                    kind: failures::NOT_STARTED.into(),
                    reason: reason.clone(),
                };
                if batch.command(park, t).is_ok() {
                    live.over = true;
                    return Ok(true);
                }
            }
            AfterRefusal::End { notice } => said = Some(notice),
        }
    }
    let failed = batch
        .command(Command::StartFailed { turn, reason }, t)
        .is_ok();
    if failed && let Some(notice) = said {
        let told = never_run(turn, &live.message_id, notice, live.trace_id.clone());
        batch.item(written(&told, t)?);
    } else if failed
        && !stopping
        && let Some(marker) = failure_marker(Failure {
            joined: crate::turn_failures::user_steer(batch.agent(), batch.log(), turn)?,
            turn,
            message_id: &live.message_id,
            origin: &live.origin,
            kind: failures::NOT_STARTED,
            reason: error,
            model: live.launch_model.as_deref().unwrap_or(""),
            trace_id: live.trace_id.clone(),
            resets: None,
        })
    {
        batch.item(written(&marker, t)?);
    }
    if failed
        && let Some(end) = closing(
            batch,
            turn,
            &live.last_row,
            Facts {
                notes: notes_of(turn_notes, turn),
                ..live.facts()
            },
        )
    {
        batch.item(written(&end, t)?);
    }
    live.over = true;
    Ok(false)
}
