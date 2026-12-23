//! What the Host does with a decision of the `ConversationDirector`, held against what the
//! model declared about it.
//!
//! The model reads the words: whether a message corrects the running work, whether an answer is
//! verified, what an acknowledgement promises. It says so in typed fields, and nothing here
//! looks at anybody's words. What these rules decide is that the Host never does something else
//! than what was declared: a correction stops the running work, an answer nobody verified goes
//! to the worker, and an acknowledgement of queued work never promises to come first.

use super::actions::{AckPromise, Basis, DirectorAction, DirectorDecision, PivotMode, UrgentKind};

/// Said for a stop when the model's own words were written for another decision.
pub(super) const STOPPED_ACK: &str =
    "Stopped. I'm looking at what you just sent before I do anything more.";
/// Said when a question goes to the worker and the model wrote no acknowledgement that fits.
pub(super) const CHECKING_ACK: &str =
    "I don't have a checked answer to that yet. I'll look into it and come back to you.";
/// Said for queued work when the model's acknowledgement did not declare that it comes after.
pub(super) const QUEUED_ACK: &str = "Got it. I'll take this when what I'm doing now is finished.";
/// Said for work that goes ahead of a turn the user knows nothing about.
pub(super) const NEXT_ACK: &str = "Got it. I'll take this up next.";
/// Said when a request the user took back could not simply be dropped.
pub(super) const NOT_TAKEN_BACK_ACK: &str =
    "I couldn't just drop that one, so I'll sort it out when I take up what you just sent.";

/// What the worker is doing as the decision is carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Running {
    /// The running turn is work for this chat, not another agent's hidden coordination.
    pub(super) for_the_chat: bool,
    pub(super) steerable: bool,
}

/// What is done about a user's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Settled {
    pub(super) action: DirectorAction,
    /// The mode the model chose, where the Host does another.
    pub(super) degraded_from: Option<&'static str>,
    /// The rule that changed the decision, for the trace.
    pub(super) because: Option<&'static str>,
}

/// Settles a decision about what the user just said. Where it goes to the worker, it goes in
/// the user's own words: nothing here writes any for them.
pub(super) fn settle_user(decision: DirectorDecision, running: Running) -> Settled {
    let DirectorDecision {
        action,
        corrects_running_work,
        basis,
        ack_promises,
        takes_back: _,
    } = decision;
    let comes_first = ack_promises == Some(AckPromise::BeforeCurrentWorkChangesAnything);
    let as_decided = |action| Settled {
        action,
        degraded_from: None,
        because: None,
    };
    let (mode, user_ack) = match action {
        DirectorAction::SteerOrPivot { mode, user_ack } => (mode, user_ack),
        // No work was asked for, and yet the running work is wrong.
        other if corrects_running_work && running.for_the_chat => {
            return Settled {
                action: stop_with(None),
                degraded_from: Some(other.name()),
                because: Some("correction_stops_the_running_work"),
            };
        }
        // Silence answers small talk and nothing else.
        DirectorAction::HoldSilent { .. } if basis == Some(Basis::Chitchat) => {
            return as_decided(action);
        }
        DirectorAction::ReplyNow { .. } | DirectorAction::SurfaceUrgent { .. }
            if basis.is_some_and(Basis::settles_a_message) =>
        {
            return as_decided(action);
        }
        other => {
            return Settled {
                degraded_from: Some(other.name()),
                action: DirectorAction::SteerOrPivot {
                    mode: PivotMode::WaitThenSwitch,
                    user_ack: Some(CHECKING_ACK.to_owned()),
                },
                because: Some("unverified_goes_to_the_worker"),
            };
        }
    };
    if mode == PivotMode::HardCancelAndRestart {
        if running.for_the_chat {
            return as_decided(DirectorAction::SteerOrPivot { mode, user_ack });
        }
        // Another agent's turn is not the user's to stop: it makes way for their work by
        // itself. Whatever the model wrote, it wrote about a stop there will not be.
        return Settled {
            action: DirectorAction::SteerOrPivot {
                mode: PivotMode::WaitThenSwitch,
                user_ack: Some(NEXT_ACK.to_owned()),
            },
            degraded_from: Some(mode.name()),
            because: Some("nothing_of_the_users_to_stop"),
        };
    }
    if running.for_the_chat && (corrects_running_work || comes_first) {
        return Settled {
            action: stop_with(user_ack.filter(|_| comes_first)),
            degraded_from: Some(mode.name()),
            because: Some(if corrects_running_work {
                "correction_stops_the_running_work"
            } else {
                "promised_to_come_first"
            }),
        };
    }
    if mode == PivotMode::Steer && running.steerable {
        return as_decided(DirectorAction::SteerOrPivot { mode, user_ack });
    }
    // It waits for the running work, or goes ahead of a turn the user has not been told of:
    // only words that were declared to say so are said.
    let (fitting, otherwise) = if running.for_the_chat {
        (AckPromise::AfterCurrentWork, QUEUED_ACK)
    } else {
        (AckPromise::NothingAboutOrder, NEXT_ACK)
    };
    let fits = ack_promises == Some(fitting);
    Settled {
        action: DirectorAction::SteerOrPivot {
            mode: PivotMode::WaitThenSwitch,
            user_ack: user_ack
                .filter(|ack| fits && !ack.trim().is_empty())
                .or_else(|| Some(otherwise.to_owned())),
        },
        degraded_from: (mode == PivotMode::Steer).then_some("steer"),
        because: None,
    }
}

/// Settles a message that takes back a request which did not leave the queue, and is not what
/// runs now either: it was done already, or the queue could not be changed. The model's words
/// say it is dropped, so none of them are used, and the worker gets the message.
pub(super) fn settle_not_taken_back(decision: DirectorDecision, running: Running) -> Settled {
    let (chosen, stops) = match &decision.action {
        DirectorAction::SteerOrPivot { mode, .. } => {
            (mode.name(), *mode == PivotMode::HardCancelAndRestart)
        }
        other => (other.name(), false),
    };
    let stops = stops
        || decision.corrects_running_work
        || decision.ack_promises == Some(AckPromise::BeforeCurrentWorkChangesAnything);
    Settled {
        action: if stops && running.for_the_chat {
            stop_with(None)
        } else {
            DirectorAction::SteerOrPivot {
                mode: PivotMode::WaitThenSwitch,
                user_ack: Some(NOT_TAKEN_BACK_ACK.to_owned()),
            }
        },
        degraded_from: Some(chosen),
        because: Some("not_taken_back"),
    }
}

fn stop_with(ack: Option<String>) -> DirectorAction {
    DirectorAction::SteerOrPivot {
        mode: PivotMode::HardCancelAndRestart,
        user_ack: ack
            .filter(|ack| !ack.trim().is_empty())
            .or_else(|| Some(STOPPED_ACK.to_owned())),
    }
}

/// What a check on long-running work comes to: an update for the user, or why there is none.
pub(super) fn settle_progress(
    decision: DirectorDecision,
) -> Result<(String, UrgentKind), (&'static str, String)> {
    match decision.action {
        DirectorAction::SurfaceUrgent { text, kind } => {
            if decision.basis.is_some_and(Basis::is_news) {
                Ok((text, kind))
            } else {
                Err(("progress_held_not_news", text))
            }
        }
        DirectorAction::HoldSilent { reason } => Err(("progress_hold_silent", reason)),
        // Nobody asked anything, and a check never touches the worker.
        other => Err(("progress_ignored_action", other.name().to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN_WORK: Running = Running {
        for_the_chat: true,
        steerable: false,
    };

    fn decided(action: DirectorAction) -> DirectorDecision {
        DirectorDecision {
            action,
            corrects_running_work: false,
            basis: None,
            ack_promises: None,
            takes_back: Vec::new(),
        }
    }

    fn pivot(mode: PivotMode, ack: &str) -> DirectorAction {
        DirectorAction::SteerOrPivot {
            mode,
            user_ack: Some(ack.into()),
        }
    }

    fn reply(text: &str) -> DirectorAction {
        DirectorAction::ReplyNow { text: text.into() }
    }

    /// The mode and the acknowledgement of what was settled.
    fn work(settled: &Settled) -> (PivotMode, &str) {
        match &settled.action {
            DirectorAction::SteerOrPivot { mode, user_ack } => {
                (*mode, user_ack.as_deref().unwrap_or(""))
            }
            other => panic!("no work was settled: {other:?}"),
        }
    }

    #[test]
    fn a_correction_always_stops_the_running_work_whatever_was_chosen_for_it() {
        for action in [
            pivot(PivotMode::WaitThenSwitch, "I'll check it before any edits."),
            pivot(PivotMode::Steer, "Adding that now."),
            reply("What did you mean?"),
            DirectorAction::HoldSilent {
                reason: "unclear".into(),
            },
        ] {
            for steerable in [false, true] {
                let settled = settle_user(
                    DirectorDecision {
                        corrects_running_work: true,
                        basis: Some(Basis::Verified),
                        ..decided(action.clone())
                    },
                    Running {
                        steerable,
                        ..OWN_WORK
                    },
                );
                let (mode, ack) = work(&settled);
                assert_eq!(mode, PivotMode::HardCancelAndRestart, "{action:?}");
                assert_eq!(ack, STOPPED_ACK, "words for another decision are not said");
                assert_eq!(settled.because, Some("correction_stops_the_running_work"));
            }
        }
    }

    #[test]
    fn a_promise_to_come_first_is_kept_by_stopping_and_never_said_of_queued_work() {
        let promise = "I'll check it before making any edits.";
        let settled = settle_user(
            DirectorDecision {
                ack_promises: Some(AckPromise::BeforeCurrentWorkChangesAnything),
                ..decided(pivot(PivotMode::WaitThenSwitch, promise))
            },
            OWN_WORK,
        );
        assert_eq!(work(&settled).0, PivotMode::HardCancelAndRestart);
        assert_eq!(work(&settled).1, promise);

        // Undeclared, or declared to promise nothing, the words are the Host's.
        for ack_promises in [None, Some(AckPromise::NothingAboutOrder)] {
            let settled = settle_user(
                DirectorDecision {
                    ack_promises,
                    ..decided(pivot(PivotMode::WaitThenSwitch, promise))
                },
                OWN_WORK,
            );
            assert_eq!(work(&settled).0, PivotMode::WaitThenSwitch);
            assert_eq!(work(&settled).1, QUEUED_ACK);
        }
        let own_words = settle_user(
            DirectorDecision {
                ack_promises: Some(AckPromise::AfterCurrentWork),
                ..decided(pivot(PivotMode::WaitThenSwitch, "Sure, once this is done."))
            },
            OWN_WORK,
        );
        assert_eq!(work(&own_words).1, "Sure, once this is done.");
    }

    #[test]
    fn a_message_that_goes_ahead_of_a_hidden_turn_is_not_said_to_wait() {
        let hidden = Running {
            for_the_chat: false,
            steerable: false,
        };
        for (ack_promises, said) in [
            (Some(AckPromise::AfterCurrentWork), NEXT_ACK),
            (None, NEXT_ACK),
            (Some(AckPromise::NothingAboutOrder), "I'll find out."),
        ] {
            let settled = settle_user(
                DirectorDecision {
                    ack_promises,
                    ..decided(pivot(PivotMode::WaitThenSwitch, "I'll find out."))
                },
                hidden,
            );
            assert_eq!(work(&settled).0, PivotMode::WaitThenSwitch);
            assert_eq!(work(&settled).1, said);
        }
    }

    #[test]
    fn a_turn_that_is_not_the_users_is_never_stopped_nor_said_to_be() {
        let hidden = Running {
            for_the_chat: false,
            steerable: false,
        };
        let stop = pivot(PivotMode::HardCancelAndRestart, "Stopped that. On it now.");
        for ack_promises in [
            None,
            Some(AckPromise::NothingAboutOrder),
            Some(AckPromise::BeforeCurrentWorkChangesAnything),
        ] {
            for corrects_running_work in [false, true] {
                let settled = settle_user(
                    DirectorDecision {
                        ack_promises,
                        corrects_running_work,
                        ..decided(stop.clone())
                    },
                    hidden,
                );
                assert_eq!(work(&settled), (PivotMode::WaitThenSwitch, NEXT_ACK));
                assert_eq!(settled.degraded_from, Some("hard_cancel_and_restart"));
            }
        }
        let own = settle_user(decided(stop), OWN_WORK);
        assert_eq!(work(&own).0, PivotMode::HardCancelAndRestart);
    }

    #[test]
    fn a_request_that_was_not_taken_back_is_neither_said_to_be_nor_a_reason_to_stop() {
        for action in [
            reply("Dropped it."),
            pivot(
                PivotMode::WaitThenSwitch,
                "Dropped it, the rest comes next.",
            ),
        ] {
            let settled = settle_not_taken_back(decided(action), OWN_WORK);
            assert_eq!(
                work(&settled),
                (PivotMode::WaitThenSwitch, NOT_TAKEN_BACK_ACK)
            );
        }
        // Where the running work itself is wrong it is stopped for that, in the Host's words.
        let also_wrong = DirectorDecision {
            corrects_running_work: true,
            ..decided(reply("Dropped it."))
        };
        let settled = settle_not_taken_back(also_wrong, OWN_WORK);
        assert_eq!(
            work(&settled),
            (PivotMode::HardCancelAndRestart, STOPPED_ACK)
        );
    }

    #[test]
    fn a_steer_the_worker_cannot_take_waits_and_says_so() {
        let steer = decided(pivot(PivotMode::Steer, "Adding it right now."));
        let waits = settle_user(steer.clone(), OWN_WORK);
        assert_eq!(work(&waits).0, PivotMode::WaitThenSwitch);
        assert_eq!(work(&waits).1, QUEUED_ACK);
        assert_eq!(waits.degraded_from, Some("steer"));

        let goes_in = settle_user(
            steer,
            Running {
                steerable: true,
                ..OWN_WORK
            },
        );
        assert_eq!(work(&goes_in).0, PivotMode::Steer);
        assert_eq!(work(&goes_in).1, "Adding it right now.");
    }

    #[test]
    fn an_answer_nobody_verified_goes_to_the_worker() {
        for basis in [None, Some(Basis::Unverified), Some(Basis::StillLooking)] {
            for action in [
                reply("Which feature do you mean?"),
                DirectorAction::HoldSilent {
                    reason: "not in the thread".into(),
                },
            ] {
                let settled = settle_user(
                    DirectorDecision {
                        basis,
                        ..decided(action)
                    },
                    OWN_WORK,
                );
                let (mode, ack) = work(&settled);
                assert_eq!(mode, PivotMode::WaitThenSwitch);
                assert_eq!(ack, CHECKING_ACK);
            }
        }
        for basis in [Basis::Verified, Basis::Chitchat, Basis::GeneralAdvice] {
            let settled = settle_user(
                DirectorDecision {
                    basis: Some(basis),
                    ..decided(reply("On batch 8."))
                },
                OWN_WORK,
            );
            assert_eq!(settled.action, reply("On batch 8."));
            // Said of a silence, a basis settles nothing but small talk.
            let silent = settle_user(
                DirectorDecision {
                    basis: Some(basis),
                    ..decided(DirectorAction::HoldSilent {
                        reason: "nothing to add".into(),
                    })
                },
                OWN_WORK,
            );
            assert_eq!(silent.because.is_none(), basis == Basis::Chitchat);
        }
    }

    #[test]
    fn progress_is_told_only_when_it_is_declared_to_be_news() {
        let update = |basis| {
            settle_progress(DirectorDecision {
                basis,
                ..decided(DirectorAction::SurfaceUrgent {
                    text: "All 14 tests pass.".into(),
                    kind: UrgentKind::Milestone,
                })
            })
        };
        for basis in [
            Basis::FinishedChange,
            Basis::VerifiedResult,
            Basis::NeedsTheUser,
        ] {
            assert_eq!(
                update(Some(basis)),
                Ok(("All 14 tests pass.".to_owned(), UrgentKind::Milestone))
            );
        }
        for basis in [None, Some(Basis::StillLooking), Some(Basis::Unverified)] {
            assert_eq!(
                update(basis).map_err(|why| why.0),
                Err("progress_held_not_news")
            );
        }
        for action in [
            reply("No such table: messages."),
            pivot(PivotMode::HardCancelAndRestart, "Stopping."),
        ] {
            assert_eq!(
                settle_progress(DirectorDecision {
                    basis: Some(Basis::Verified),
                    ..decided(action)
                })
                .map_err(|why| why.0),
                Err("progress_ignored_action")
            );
        }
    }
}
