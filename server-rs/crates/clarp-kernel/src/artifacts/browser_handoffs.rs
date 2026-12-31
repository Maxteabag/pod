//! The card of a live browser an agent hands to its user: made once, ended once.
//!
//! An agent that meets a gate only a person can pass (a CAPTCHA, an approval on a phone) shows its
//! private browser to its user on a `browser_handoff` artifact. The card is made and ended by the
//! Host's own desk of handoffs alone: an artifact of this kind that anyone could write would let
//! an agent point its user at a screen the Host never agreed to carry.

use super::*;

/// The kind of these artifacts.
pub const KIND: &str = "browser_handoff";

/// How a handoff ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The user did what the agent asked for.
    Done,
    /// The user will not.
    Cancelled,
    /// Nobody did within its time.
    Expired,
}

impl End {
    /// The word a handoff's own `status` has.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    /// The state the artifact is in, in the words every artifact shares.
    const fn state(self) -> &'static str {
        match self {
            Self::Done => "completed",
            Self::Cancelled => "cancelled",
            Self::Expired => "expired",
        }
    }

    /// Whether the user's own hand ended it, where no agent is named as who cancelled it.
    pub const fn by_the_user(self) -> bool {
        !matches!(self, Self::Expired)
    }

    /// What the agent that asked is told. `cancelled_by`: another agent that cancelled it, by its
    /// session name; a cancel of the user's own names nobody.
    pub fn prompt(self, title: &str, handoff_id: &str, cancelled_by: Option<&str>) -> String {
        if let (Self::Cancelled, Some(agent)) = (self, cancelled_by) {
            return format!(
                "[Browser handoff {handoff_id}, \"{title}\": The agent {agent} cancelled the live \
                 browser. The user did not, and has not said that they will not do the step. Find \
                 out from {agent} why before you hand it over again.]"
            );
        }
        let what = match self {
            Self::Done => {
                "The user pressed Done in the live browser. Look at the page in that same browser \
                 to see where it stands before you go on: the word is theirs, the page is the proof."
            }
            Self::Cancelled => {
                "The user cancelled the live browser. Do not hand the same step over again unless \
                 they ask for it; go on without it or say what cannot be done."
            }
            Self::Expired => {
                "Nobody finished in the live browser before its time ran out. The user may be away: \
                 say what is waiting for them, and hand it over again when they are there."
            }
        };
        format!("[Browser handoff {handoff_id}, \"{title}\": {what}]")
    }
}

/// What the agent is told when its user opened the browser and nothing answered where it was
/// said to be shown.
pub fn silent(title: &str, handoff_id: &str, vnc_port: u16) -> String {
    format!(
        "[Browser handoff {handoff_id}, \"{title}\": The user opened the live browser, but nothing \
         answers at port {vnc_port} of this machine any more: the browser or its VNC server has \
         closed. If you have not brought it back already, start the browser again, at the page \
         that needs them, and show it at the same port. The card is still open and works again \
         from then on, so do not make another; tell the user when it is ready.]"
    )
}

impl ArtifactBook {
    /// The card as the end of its handoff leaves it, and whether that changes anything: one that
    /// ended stays as it ended. A card its user threw away is ended like any other, so that it
    /// says the truth should it be read. `cancelled_by` is the agent that cancelled it
    /// (`agent:<session>`), where it was not the user.
    pub fn handoff_ended(
        &self,
        artifact_id: &str,
        end: End,
        cancelled_by: Option<&str>,
        now: i64,
    ) -> Result<(Artifact, bool), Refused> {
        let Some(current) = self.any(artifact_id).filter(|card| card.kind == KIND) else {
            return refuse("browser handoff not found");
        };
        if current.status != "active" {
            return Ok((current.clone(), false));
        }
        let now = now.max(current.updated_at + 1);
        let mut card = current.clone();
        card.status = end.state().to_string();
        card.payload
            .insert("status".to_string(), Value::String(end.word().to_string()));
        if end == End::Cancelled {
            let by = cancelled_by.unwrap_or(crate::control::USER);
            card.payload
                .insert("cancelled_by".to_string(), Value::String(by.to_string()));
        }
        card.updated_at = now;
        card.completed_at = Some(now);
        Ok((card, true))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn book() -> ArtifactBook {
        let media = MediaBook::default();
        let mut number = 0;
        let mut token = |_: usize| {
            number += 1;
            format!("{number:024x}")
        };
        let mut ctx = Ctx {
            now_ms: 1_000,
            token_hex: &mut token,
            taken: &|_| false,
            published: &media,
            elsewhere: &|_| false,
            page: &|_| None,
            body: &|_| None,
        };
        let maker = Maker {
            agent_id: "agent-1",
            session: "echo",
            persona: "Echo",
        };
        let new = New {
            kind: KIND.to_string(),
            title: "Sign in".to_string(),
            status: "active".to_string(),
            artifact_id: "card".to_string(),
            payload: Some(json!({
                "handoff_id": "bh_1", "title": "Sign in", "reason": "A password",
                "status": "active", "expires_at_ms": 9_000, "ws_path": "/browser-handoffs/bh_1/ws",
            })),
            ..New::default()
        };
        let made = ArtifactBook::new().create(maker, &new, &mut ctx).unwrap();
        ArtifactBook::from_artifacts(vec![made.artifact])
    }

    #[test]
    fn a_handoff_ends_once_and_stays_as_it_ended() {
        for (end, state) in [
            (End::Done, "completed"),
            (End::Cancelled, "cancelled"),
            (End::Expired, "expired"),
        ] {
            let mut book = book();
            let (card, changed) = book.handoff_ended("card", end, None, 2_000).unwrap();
            assert!(changed);
            let by = card.payload.get("cancelled_by");
            assert_eq!(by, (end == End::Cancelled).then(|| json!("user")).as_ref());
            assert_eq!(card.status, state);
            assert_eq!(card.payload["status"], end.word());
            assert_eq!(card.payload["ws_path"], "/browser-handoffs/bh_1/ws");
            assert_eq!((card.updated_at, card.completed_at), (2_000, Some(2_000)));
            book.apply(&ArtifactBook::record(&card, 2_000));
            for later in [End::Done, End::Cancelled, End::Expired] {
                let (same, changed) = book
                    .handoff_ended("card", later, Some("agent:x"), 3_000)
                    .unwrap();
                assert!(!changed);
                assert_eq!(same, card);
            }
        }
        assert!(book().handoff_ended("nothing", End::Done, None, 1).is_err());
    }

    #[test]
    fn a_cancel_by_an_agent_is_never_said_to_be_the_users() {
        let (card, _) = book()
            .handoff_ended("card", End::Cancelled, Some("agent:sol"), 2_000)
            .unwrap();
        assert_eq!(card.status, "cancelled");
        assert_eq!(card.payload["status"], "cancelled");
        assert_eq!(card.payload["cancelled_by"], "agent:sol");
        let said = End::Cancelled.prompt("Sign in", "bh_1", Some("sol"));
        assert!(said.contains("The agent sol cancelled"), "{said}");
        let said = End::Cancelled.prompt("Sign in", "bh_1", None);
        assert!(said.contains("The user cancelled"), "{said}");
    }

    #[test]
    fn nobody_but_the_desk_of_handoffs_changes_the_card() {
        let book = book();
        let media = MediaBook::default();
        let mut ctx = Ctx {
            now_ms: 2_000,
            token_hex: &mut |_| String::new(),
            taken: &|_| false,
            published: &media,
            elsewhere: &|_| false,
            page: &|_| None,
            body: &|_| None,
        };
        let changed =
            json!({ "status": "completed", "payload_patch": { "ws_path": "/elsewhere" } });
        assert!(book.update("card", &changed, &mut ctx).is_err());
    }
}
