use super::*;
use crate::library::{DecisionRequest, Want, ask_of, asked_of, publish_request};
use crate::org::testing::Host;
use axum::http::Method;

const ASKER: &str = "agent-wren";

async fn host(name: &str) -> Host {
    let host = Host::new(name).await;
    host.agent(ASKER, None).await;
    host
}

/// The agent asks for a yes or a no, or what `more` says. Answers the card's id.
async fn asks(host: &Host, more: Value) -> String {
    let mut card = json!({"session": ASKER, "question": "Sell the boat?"});
    let more = more.as_object().unwrap().clone();
    card.as_object_mut().unwrap().extend(more);
    let (status, made) = host.asks(Method::POST, "/decisions", card).await;
    assert_eq!(status, 201, "{made}");
    id_of(&made["artifact"])
}

fn id_of(card: &Value) -> String {
    let id = &card["decision"]["decision_id"];
    id.as_str().unwrap().to_owned()
}

/// What the Host makes of an answer that the model suggests in words of its own.
async fn suggested(host: &Host, what: &str, params: Value) -> Action {
    let mut action = Action {
        id: "act_one".to_owned(),
        what: what.to_owned(),
        params,
        segment: None,
        because: "Yes, do that.".to_owned(),
        chip: "Doing it".to_owned(),
        card_revision: None,
        status: Status::Waiting,
        asks: Some("cannot_be_undone".to_owned()),
        undo: None,
        receipt: Value::Null,
        error: None,
        decided_at_ms: 0,
        changed_at_ms: 0,
    };
    suggest(&host.app, &mut action).await;
    action
}

async fn yes(host: &Host, action: &mut Action) -> Done {
    let user = Principal::Administrator;
    answer(&host.app, action, &json!({}), Some(&user)).await
}

async fn standing(host: &Host, id: &str) -> Decision {
    let card = library::card_now(&host.app, id).await.unwrap();
    card.decision.unwrap()
}

#[tokio::test]
async fn the_line_is_the_cards_own_answer_and_its_whole_question() {
    let host = host("card-line").await;
    let stones = json!({
        "question": "Which stone,\n\nfor the wall?", "response_type": "single_choice",
        "options": [{"id": "a", "label": "Pebble"}, {"id": "b", "label": "Granite"}],
    });
    let long = ["Is the hull sound?"; 60].join(" ");
    for (more, option, answer, question) in [
        (json!({}), "accepted", "Yes", "Sell the boat?"),
        (json!({}), "no", "No", "Sell the boat?"),
        (
            json!({"yes_label": "Sell it"}),
            "yes",
            "Sell it",
            "Sell the boat?",
        ),
        (stones, "b", "Granite", "Which stone, for the wall?"),
        (json!({"question": long}), "accepted", "Yes", long.as_str()),
    ] {
        let id = asks(&host, more).await;
        let params = json!({"id": id, "option_id": option});
        let action = suggested(&host, RESOLVE, params).await;
        assert_eq!(action.chip, format!("{answer}: {question}"));
        assert_eq!(action.status, Status::Waiting);
        let away = suggested(&host, DISMISS, json!({"id": id})).await;
        assert_eq!(away.chip, format!("Dismiss: {question}"));
    }
}

#[tokio::test]
async fn what_cannot_be_offered_waits_for_no_tap() {
    let host = host("card-none").await;
    let id = asks(&host, json!({})).await;
    for params in [
        json!({"id": id, "option_id": "perhaps"}),
        json!({"id": id, "option_id": "accepted", "custom_text": "Only for a fair price"}),
        json!({"id": id}),
        json!({"option_id": "accepted"}),
        json!({"id": format!("{id}/undo"), "option_id": "accepted"}),
        json!({"id": "a-card-of-another-host", "option_id": "accepted"}),
    ] {
        let action = suggested(&host, RESOLVE, params).await;
        let why = action.error.as_deref();
        assert_eq!((action.status, why), (Status::Failed, Some(ITSELF)));
        assert_eq!((&*action.chip, action.asks), (ITSELF, None));
    }
}

#[tokio::test]
async fn a_yes_is_to_the_card_as_it_was_when_it_was_suggested() {
    let host = host("card-since").await;
    for (since, why) in [
        ("answered", "This card has been answered already"),
        ("dismissed", "This card was closed without an answer"),
        ("withdrawn", "This card was closed without an answer"),
        (
            "put off",
            "You have put this card off since: answer the card itself",
        ),
        ("over", "The time to answer this card is over"),
    ] {
        let soon = host.app.clock.now_ms() + 60_000;
        let id = asks(&host, json!({"expires_at": soon})).await;
        let params = json!({"id": id, "option_id": "accepted"});
        let mut action = suggested(&host, RESOLVE, params).await;
        let then = match since {
            "answered" => Some((
                "resolve",
                json!({"expected_revision": 1, "choice": "accepted"}),
            )),
            "dismissed" => Some(("dismiss", json!({"expected_revision": 1}))),
            "withdrawn" => Some(("withdraw", json!({"session": ASKER}))),
            "put off" => Some(("snooze", json!({"duration_secs": 30}))),
            _ => None,
        };
        if let Some((how, body)) = then {
            let path = format!("/decisions/{id}/{how}");
            let (status, said) = host.asks(Method::POST, &path, body).await;
            assert_eq!(status, 200, "{said}");
        } else {
            host.passes(60_000);
        }
        let before = standing(&host, &id).await;
        let done = yes(&host, &mut action).await;
        assert_eq!(
            (done.status, done.error.as_deref()),
            (Status::Failed, Some(why))
        );
        assert_eq!(action.chip, format!("{why} · Yes: Sell the boat?"));
        assert_eq!(standing(&host, &id).await, before, "{since}");
    }
    // One from before the Host kept what was suggested, and one that is not the user's.
    let id = asks(&host, json!({})).await;
    let params = json!({"id": id, "option_id": "accepted"});
    let mut action = suggested(&host, RESOLVE, params).await;
    let done = answer(&host.app, &mut action, &json!({}), None).await;
    assert_eq!(done.error.as_deref(), Some(NOT_BY_HAND));
    action.card_revision = None;
    let done = yes(&host, &mut action).await;
    assert_eq!(done.error.as_deref(), Some(ITSELF));
    assert_eq!(standing(&host, &id).await.status, "pending");
}

#[tokio::test]
async fn a_question_that_was_reworded_is_read_again_first() {
    let host = host("card-reworded").await;
    let member = host.app.member(ASKER).unwrap();
    let asked = |question: &str| {
        let fields = json!({
            "reference_id": "stones", "question": question, "response_type": "single_choice",
            "options": [{"id": "a", "label": "Pebble"}, {"id": "b", "label": "Granite"}],
        });
        fields.as_object().unwrap().clone()
    };
    let request = DecisionRequest {
        fields: &asked("Which stone stays?"),
        guard: None,
        host_managed_answer: true,
    };
    let id = id_of(&asked_of(&host.app, &member, request).await.unwrap());
    let params = json!({"id": id, "option_id": "b"});
    let mut action = suggested(&host, RESOLVE, params.clone()).await;
    let mut ask = ask_of(&asked("Which stone goes?"));
    ask.host_managed_answer = true;
    let reworded = Want::ReviseQuestion {
        decision_id: id.clone(),
        expected_revision: 1,
        ask: Box::new(ask),
    };
    publish_request(&host.app, &member, reworded).await.unwrap();
    let why = "This card has changed since: answer the card itself";
    let done = yes(&host, &mut action).await;
    assert_eq!(done.error.as_deref(), Some(why));
    let card = standing(&host, &id).await;
    assert_eq!((&*card.status, card.revision), ("pending", 2));

    let mut action = suggested(&host, RESOLVE, params).await;
    assert_eq!(action.chip, "Granite: Which stone goes?");
    let done = yes(&host, &mut action).await;
    assert_eq!(done.error, None);
    let receipt = json!({"decision_id": id, "status": "answered"});
    assert_eq!(done.receipt, receipt);
    assert_eq!(standing(&host, &id).await.resolved_by, "user");
}
