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

/// Settles a decision about what the user just said (`said`, in their words).
pub(super) fn settle_user(decision: DirectorDecision, said: &str, running: Running) -> Settled {
    let DirectorDecision {
        action,
        corrects_running_work,
        basis,
        ack_promises,
    } = decision;
    let comes_first = ack_promises == Some(AckPromise::BeforeCurrentWorkChangesAnything);
    let as_decided = |action| Settled {
        action,
        degraded_from: None,
        because: None,
    };
    let (mode, updated_brief, user_ack) = match action {
        DirectorAction::SteerOrPivot {
            mode,
            updated_brief,
            user_ack,
        } => (mode, updated_brief, user_ack),
        // No work was asked for, and yet the running work is wrong.
        other if corrects_running_work && running.for_the_chat => {
            return Settled {
                action: stop_for(said, None, None),
                degraded_from: Some(other.name()),
                because: Some("correction_stops_the_running_work"),
            };
        }
        other if basis.is_some_and(Basis::settles_a_message) => return as_decided(other),
        other => {
            return Settled {
                degraded_from: Some(other.name()),
                action: DirectorAction::SteerOrPivot {
                    mode: PivotMode::WaitThenSwitch,
                    updated_brief: format!(
                        "The user asked this in the chat, and it has no checked answer yet. Find \
                         out and answer them:\n\n{said}"
                    ),
                    user_ack: Some(CHECKING_ACK.to_owned()),
                },
                because: Some("unverified_goes_to_the_worker"),
            };
        }
    };
    if mode == PivotMode::HardCancelAndRestart {
        return as_decided(DirectorAction::SteerOrPivot {
            mode,
            updated_brief,
            user_ack,
        });
    }
    if running.for_the_chat && (corrects_running_work || comes_first) {
        return Settled {
            action: stop_for(said, Some(&updated_brief), user_ack.filter(|_| comes_first)),
            degraded_from: Some(mode.name()),
            because: Some(if corrects_running_work {
                "correction_stops_the_running_work"
            } else {
                "promised_to_come_first"
            }),
        };
    }
    if mode == PivotMode::Steer && running.steerable {
        return as_decided(DirectorAction::SteerOrPivot {
            mode,
            updated_brief,
            user_ack,
        });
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
            updated_brief,
            user_ack: user_ack
                .filter(|ack| fits && !ack.trim().is_empty())
                .or_else(|| Some(otherwise.to_owned())),
        },
        degraded_from: (mode == PivotMode::Steer).then_some("steer"),
        because: None,
    }
}

fn stop_for(said: &str, reading: Option<&str>, ack: Option<String>) -> DirectorAction {
    let mut updated_brief = format!(
        "The user sent this while you were working, and it takes back or corrects that work, so \
         the work was stopped:\n\n{said}\n\nLook at what they sent, and at what was already \
         changed, before you change anything more."
    );
    if let Some(reading) = reading {
        updated_brief.push_str("\n\nHow the front desk read it: ");
        updated_brief.push_str(reading);
    }
    DirectorAction::SteerOrPivot {
        mode: PivotMode::HardCancelAndRestart,
        updated_brief,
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
        }
    }

    fn pivot(mode: PivotMode, ack: &str) -> DirectorAction {
        DirectorAction::SteerOrPivot {
            mode,
            updated_brief: "Look at the new screenshot.".into(),
            user_ack: Some(ack.into()),
        }
    }

    fn reply(text: &str) -> DirectorAction {
        DirectorAction::ReplyNow { text: text.into() }
    }

    /// The mode, the brief and the acknowledgement of what was settled.
    fn work(settled: &Settled) -> (PivotMode, &str, &str) {
        match &settled.action {
            DirectorAction::SteerOrPivot {
                mode,
                updated_brief,
                user_ack,
            } => (*mode, updated_brief, user_ack.as_deref().unwrap_or("")),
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
                    "Oops /srv/shot.jpg",
                    Running {
                        steerable,
                        ..OWN_WORK
                    },
                );
                let (mode, brief, ack) = work(&settled);
                assert_eq!(mode, PivotMode::HardCancelAndRestart, "{action:?}");
                assert!(brief.contains("Oops /srv/shot.jpg"), "{brief}");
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
            "see this",
            OWN_WORK,
        );
        assert_eq!(work(&settled).0, PivotMode::HardCancelAndRestart);
        assert_eq!(work(&settled).2, promise);

        // Undeclared, or declared to promise nothing, the words are the Host's.
        for ack_promises in [None, Some(AckPromise::NothingAboutOrder)] {
            let settled = settle_user(
                DirectorDecision {
                    ack_promises,
                    ..decided(pivot(PivotMode::WaitThenSwitch, promise))
                },
                "see this",
                OWN_WORK,
            );
            assert_eq!(work(&settled).0, PivotMode::WaitThenSwitch);
            assert_eq!(work(&settled).2, QUEUED_ACK);
        }
        let own_words = settle_user(
            DirectorDecision {
                ack_promises: Some(AckPromise::AfterCurrentWork),
                ..decided(pivot(PivotMode::WaitThenSwitch, "Sure, once this is done."))
            },
            "also the README",
            OWN_WORK,
        );
        assert_eq!(work(&own_words).2, "Sure, once this is done.");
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
                "why did it lose a row?",
                hidden,
            );
            assert_eq!(work(&settled).0, PivotMode::WaitThenSwitch);
            assert_eq!(work(&settled).2, said);
        }
    }

    #[test]
    fn a_steer_the_worker_cannot_take_waits_and_says_so() {
        let steer = decided(pivot(PivotMode::Steer, "Adding it right now."));
        let waits = settle_user(steer.clone(), "and the logs", OWN_WORK);
        assert_eq!(work(&waits).0, PivotMode::WaitThenSwitch);
        assert_eq!(work(&waits).2, QUEUED_ACK);
        assert_eq!(waits.degraded_from, Some("steer"));

        let goes_in = settle_user(
            steer,
            "and the logs",
            Running {
                steerable: true,
                ..OWN_WORK
            },
        );
        assert_eq!(work(&goes_in).0, PivotMode::Steer);
        assert_eq!(work(&goes_in).2, "Adding it right now.");
    }

    #[test]
    fn an_answer_nobody_verified_goes_to_the_worker_in_the_users_words() {
        let question = "How does it «silently pull»? A LLM?";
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
                    question,
                    OWN_WORK,
                );
                let (mode, brief, ack) = work(&settled);
                assert_eq!(mode, PivotMode::WaitThenSwitch);
                assert!(brief.contains(question));
                assert_eq!(ack, CHECKING_ACK);
            }
        }
        for basis in [Basis::Verified, Basis::Chitchat, Basis::GeneralAdvice] {
            let settled = settle_user(
                DirectorDecision {
                    basis: Some(basis),
                    ..decided(reply("On batch 8."))
                },
                question,
                OWN_WORK,
            );
            assert_eq!(settled.action, reply("On batch 8."));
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
