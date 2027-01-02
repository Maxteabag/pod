//! On whose word an agent makes a link, and hands on to an organization what came by one: on its
//! user's, in a turn in which they wrote to it, for as long as that runs. What an agent's tool sent
//! or asked for stands as the user's where it names no agent, and is not their word.

use clarp_kernel::artifacts::forms::answer_row_id;
use clarp_kernel::front_desk;

use super::*;
use crate::share_links::agents::whose_turn;

const OTHER: &str = "agent-bob";
const SUBMITTED: &str = "submission-of-the-form";

/// Whether what this agent does now is on its user's word.
async fn is_on_its_users_word(host: &Host, session: &str) -> bool {
    let token = host.turn_of(session).await;
    let (member, is_theirs) = whose_turn(&host.app, Some(&token)).await.unwrap();
    assert_eq!(member.record.session, session);
    is_theirs
}

#[tokio::test]
async fn it_is_while_the_turn_runs_that_its_user_wrote_to_it_in() {
    let host = Host::new("word-runs").await;
    host.agent(AGENT, None).await;
    host.turns_run().await;
    assert!(is_on_its_users_word(&host, AGENT).await);
    // It may wait for a tool, a job or a card, for as long as that takes.
    host.passes(3 * 86_400_000);
    assert!(is_on_its_users_word(&host, AGENT).await);
    host.turns_end().await;
    assert!(!is_on_its_users_word(&host, AGENT).await);
}

/// Who asks: the user, an agent's tool that does not say in whose turn, or another agent in its own.
#[derive(Clone, Copy, Debug)]
enum By {
    User,
    ATool,
    AnAgent,
}

impl By {
    async fn asks(self, host: &Host, path: &str, body: Value) -> Value {
        done(match self {
            Self::User => host.asks(Method::POST, path, body).await,
            Self::ATool => host.nobody_asks(Method::POST, path, body).await,
            Self::AnAgent => host.agent_asks(OTHER, Method::POST, path, body).await,
        })
    }

    /// Has this turn begin and run, in the name of a new agent, and says whether what the agent
    /// does in it is on its user's word. `sends` answers the message that begins it.
    async fn begins(self, host: &Host, name: &str, sends: impl AsyncFn(&str) -> String) -> bool {
        host.agent(name, None).await;
        host.turns_run().await;
        let message = sends(name).await;
        host.works_on(name, &message).await;
        let is_theirs = is_on_its_users_word(host, name).await;
        host.turns_end().await;
        is_theirs
    }
}

fn message(session: &str, more: Value) -> Value {
    let mut body = json!({ "session": session, "text": "Go on.", "client_msg_id": "one" });
    let more = more.as_object().unwrap().clone();
    body.as_object_mut().unwrap().extend(more);
    body
}

#[tokio::test]
async fn what_an_agents_tool_sends_is_not_its_users_word() {
    for by in [By::User, By::ATool] {
        let host = Host::new(&format!("word-sends-{by:?}")).await;
        let is_theirs = matches!(by, By::User);
        for (name, more) in [
            ("agent-plain", json!({})),
            ("agent-oracle", json!({ "origin": "oracle" })),
            ("agent-waits", json!({ "queue_if_busy": true })),
        ] {
            let sends = async |session: &str| {
                by.asks(&host, "/send", message(session, more.clone()))
                    .await;
                "u-one".to_owned()
            };
            assert_eq!(by.begins(&host, name, sends).await, is_theirs, "{name}");
        }
    }
}

/// The user's own words again, at the word of whoever asks for that, now or at a time.
#[tokio::test]
async fn a_message_sent_again_at_the_word_of_an_agents_tool_is_not_its_users_word() {
    for by in [By::User, By::ATool] {
        let host = Host::new(&format!("word-again-{by:?}")).await;
        let is_theirs = matches!(by, By::User);
        for (name, later) in [("agent-now", false), ("agent-later", true)] {
            let sends = async |session: &str| {
                // It is sent, and its turn fails.
                host.turns_end().await;
                let first = message(session, json!({}));
                done(host.asks(Method::POST, "/send", first).await);
                host.works_on(session, "u-one").await;
                host.turns_run().await;
                let mut again = json!({ "session": session, "message_id": "u-one" });
                if later {
                    again["at_ms"] = json!(now(&host) + 60_000);
                }
                by.asks(&host, "/turn-retry", again).await;
                host.passes(60_001);
                crate::turn_retry::run_due(&host.app).await;
                "u-retry-u-one".to_owned()
            };
            assert_eq!(by.begins(&host, name, sends).await, is_theirs, "{name}");
        }
    }
}

#[tokio::test]
async fn what_an_agents_tool_answers_or_remarks_is_not_its_users_word() {
    for by in [By::User, By::ATool] {
        let host = Host::new(&format!("word-answers-{by:?}")).await;
        let is_theirs = matches!(by, By::User);
        let answers = async |session: &str| {
            let form = json!({
                "session": session, "type": "html_form", "title": "Who may read it?",
                "payload": {
                    "content": "<p>Who may read it?</p>", "version": "1",
                    "answer_schema": {
                        "type": "object", "properties": { "who": { "type": "string" } },
                    },
                },
            });
            let form = done(host.asks(Method::POST, "/artifacts", form).await);
            let id = form["artifact"]["artifact_id"].as_str().unwrap();
            let given = json!({
                "version": "1", "submission_id": SUBMITTED, "answers": { "who": "Everybody" },
            });
            by.asks(&host, &format!("/artifacts/{id}/submit"), given)
                .await;
            answer_row_id(SUBMITTED)
        };
        assert_eq!(
            by.begins(&host, "agent-asks", answers).await,
            is_theirs,
            "a form"
        );
        let remarks = async |session: &str| {
            let path = format!("/agents/{session}/diff-comments");
            let comments = json!([{ "path": "plan.md", "line": 1, "body": "Share it." }]);
            let said = by.asks(&host, &path, json!({ "comments": comments })).await;
            said["message_id"].as_str().unwrap().to_owned()
        };
        assert_eq!(
            by.begins(&host, "agent-reviewed", remarks).await,
            is_theirs,
            "remarks"
        );
    }
}

/// What its user has the Oracle hand to an agent is on their word.
#[tokio::test]
async fn what_an_agent_has_the_oracle_hand_on_is_not_its_users_word() {
    for by in [By::User, By::ATool, By::AnAgent] {
        let host = Host::new(&format!("word-oracle-{by:?}")).await;
        host.agent(OTHER, None).await;
        let sends = async |session: &str| {
            let work = json!({
                "delegation_id": "delegation-one", "session": session, "request": "Share it.",
            });
            by.asks(&host, "/oracle/delegations", work).await;
            Message::filed("oracle-delegation-one").0
        };
        let is_theirs = matches!(by, By::User);
        assert_eq!(by.begins(&host, AGENT, sends).await, is_theirs, "{by:?}");
    }
}

/// In Conversation view the front desk takes what the user writes to an agent at work, and hands it
/// on word for word.
#[tokio::test]
async fn what_the_front_desk_hands_on_is_the_word_of_whoever_wrote_it() {
    let host = Host::new("word-handed-on").await;
    host.agent(AGENT, None).await;
    let member = host.app.member(AGENT).unwrap();
    for by_a_tool in [false, true] {
        let written = Message {
            id: format!("u-written-{by_a_tool}"),
            text: "Share it with Bob.".to_owned(),
            by_a_tool,
            ..Message::default()
        };
        host.turns_run().await;
        let handed_on = front_desk::handover(&written);
        host.began(AGENT, &member, handed_on).await;
        assert_eq!(is_on_its_users_word(&host, AGENT).await, !by_a_tool);
        host.turns_end().await;
    }
}
