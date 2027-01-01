//! The keeper's question through the real actor, ledger, attention inbox and decision HTTP
//! handler, with a manual clock and an isolated in-memory fleet.
use super::*;
use crate::library;
use crate::unkept::at_the_port::{Place, place};
use axum::{body::Body, extract::ConnectInfo, http::Request};
use clarp_kernel::artifacts::shared::Side;
use clarp_protocol::requests::CreateAgentRequest;
use std::net::SocketAddr;
use tower::ServiceExt;

const DAY: i64 = 86_400_000;

struct Fixture {
    app: App,
    member: Arc<Member>,
    plan: String,
    place: Place,
}

async fn worker(app: &App, name: &str, parent: Option<(&str, &str)>) -> Arc<Member> {
    let made = app
        .fleet
        .create(CreateAgentRequest {
            name: name.into(),
            backend: Some("scripted".into()),
            parent: parent.map(|(session, _)| session.into()),
            role: parent.map(|(_, role)| role.into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .unwrap();
    app.member(&made.session).unwrap()
}

async fn create_goal(member: &Member) -> String {
    let created = member
        .agent
        .goal(Ask::Create {
            session: member.record.session.clone(),
            alias: "ship".into(),
            title: "Ship changes".into(),
            items: json!([{"title":"Plan","status":"completed"},{"title":"Verify"}]),
            goal: Some(json!({"criteria":["Verified"],"limits":"Local only"})),
        })
        .await
        .unwrap();
    assert_eq!(created.exit, 0, "{}", created.stderr);
    serde_json::from_str::<Value>(&created.stdout).unwrap()["plan_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

impl Fixture {
    async fn new(name: &str, state: &str) -> Self {
        let place = place(name);
        let mut app = place.app().await;
        Arc::make_mut(&mut app.config).auth_token = "goal-test-owner".into();
        crate::janitors::install(&app, &[ROLE.into()])
            .await
            .unwrap();
        let member = worker(&app, "Worker", None).await;
        let plan = create_goal(&member).await;
        let fixture = Self {
            app,
            member,
            plan,
            place,
        };
        if !state.is_empty() {
            fixture.act(state).await;
        }
        fixture
    }

    async fn act(&self, action: &str) {
        let said = self
            .member
            .agent
            .goal(Ask::UserAct {
                plan_id: self.plan.clone(),
                revision: self.goal()["revision"].as_i64().unwrap(),
                action: action.into(),
                data: json!({"reason":"User stopped this agent"}),
            })
            .await
            .unwrap();
        assert_eq!(said.exit, 0, "{}", said.stderr);
    }

    fn goal(&self) -> Value {
        self.member
            .agent
            .view()
            .books
            .goals
            .get(&self.plan, self.app.clock.now_ms())
            .unwrap()
    }

    async fn http(&self, method: &str, path: &str, data: Value) -> Value {
        let bytes = serde_json::to_vec(&data).unwrap();
        let reply = crate::edge::router(self.app.clone())
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("host", "127.0.0.1:7690")
                    .header("authorization", "Bearer goal-test-owner")
                    .header("content-type", "application/json")
                    .header("content-length", bytes.len())
                    .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))))
                    .body(Body::from(bytes))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = reply.status();
        let bytes = axum::body::to_bytes(reply.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert!(
            status.is_success(),
            "{path} {status} {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Takes back what no longer fits its goal, as every pass of the keeper begins.
    async fn reconcile(&self) {
        question::reconcile(&self.app, &self.member, self.app.clock.now_ms()).await;
    }

    /// Puts the question before the user, about the goal as it is now.
    async fn ask(&self) -> Result<(), String> {
        let goal = self.goal();
        let about = (
            goal["revision"].as_i64().unwrap(),
            goal["status"].as_str().unwrap(),
        );
        self.ask_about(about).await
    }

    async fn ask_about(&self, (revision, status): (i64, &str)) -> Result<(), String> {
        let card = question::drafted(&written()).unwrap().unwrap();
        question::publish(
            &self.app,
            &self.member,
            (&self.plan, revision, status),
            card,
        )
        .await
    }

    fn cards(&self) -> Vec<Value> {
        let view = self.member.agent.view();
        view.books
            .artifacts
            .artifacts()
            .filter(|a| question::is_card(a))
            .map(|a| a.public("", &view.books.goals, self.app.clock.now_ms()))
            .collect()
    }

    async fn card(&self) -> Value {
        self.ask().await.unwrap();
        let cards = self.cards();
        assert_eq!(cards.len(), 1);
        cards[0].clone()
    }

    async fn answer(&self, card: &Value, answer: Value, undo: i64) -> Value {
        let d = &card["decision"];
        self.http(
            "POST",
            &format!("/decisions/{}/resolve", d["decision_id"].as_str().unwrap()),
            json!({"expected_revision":d["revision"],"answer":answer,"undo_ms":undo}),
        )
        .await
    }
}

/// A card as the model writes it.
fn written() -> Value {
    json!({
        "title": "Ship changes: go on?",
        "question": "The changes are ready but for the verification. Shall Worker go on?",
        "options": [
            {"id": "resume", "label": "Verify them", "description": "Worker runs the checks"},
            {"id": "complete", "label": "They are done"},
            {"id": "cancel", "label": "Drop it"},
        ],
    })
}

#[test]
fn a_card_is_taken_as_written_or_refused_with_what_is_wrong() {
    assert!(question::drafted(&Value::Null).unwrap().is_none());
    let card = question::drafted(&written()).unwrap().unwrap();
    assert_eq!(card.title, "Ship changes: go on?");
    assert_eq!(card.question, written()["question"]);
    assert_eq!(card.options.unwrap(), written()["options"]);
    let wrong = |change: fn(&mut Value)| {
        let mut card = written();
        change(&mut card);
        question::drafted(&card).unwrap_err()
    };
    for (said, change) in [
        (
            "title is missing",
            (|c| c["title"] = json!(" ")) as fn(&mut Value),
        ),
        ("question is missing", |c| c["question"] = Value::Null),
        ("1 buttons", |c| {
            c["options"] = json!([{"id": "resume", "label": "Go on"}])
        }),
        ("0 buttons", |c| c["options"] = json!("resume")),
        ("different ones", |c| {
            c["options"][1]["id"] = json!("resume")
        }),
        ("different ones", |c| c["options"][1]["id"] = json!("pause")),
        ("81 characters", |c| {
            c["options"][0]["label"] = json!("x".repeat(81))
        }),
    ] {
        let why = wrong(change);
        assert!(why.contains(said), "{why}");
    }
}

#[tokio::test]
async fn the_models_words_reach_the_user_on_a_native_card() {
    let f = Fixture::new("question-card", "pause").await;
    let card = f.card().await;
    assert_eq!(card["type"], "question");
    assert_eq!(card["reference_id"], format!("goal-stale:{}:r1", f.plan));
    assert_eq!(
        card["payload"][question::KEY],
        json!({"plan_id":f.plan,"revision":1,"status":"paused"})
    );
    let d = &card["decision"];
    assert_eq!(d["question"], written()["question"]);
    assert_eq!(d["allow_custom_text"], true);
    assert_eq!(d["response_type"], "single_choice");
    assert_eq!(d["options"][0]["label"], "Verify them");
    let inbox = f
        .http("GET", "/attention?decision_format=2", Value::Null)
        .await;
    assert_eq!(inbox["items"][0]["decision_id"], d["decision_id"]);
}

#[tokio::test]
async fn a_goal_has_one_open_card_and_the_model_is_told_of_every_one() {
    let f = Fixture::new("question-once", "pause").await;
    let earlier = || {
        let view = f.member.agent.view();
        question::earlier(&view.books.artifacts, &f.plan, f.app.clock.now_ms())
    };
    let waiting = || question::waiting(&f.app.fleet.directory(), f.app.clock.now_ms());
    assert!(earlier().is_empty());
    let card = f.card().await;
    assert_eq!(waiting(), 1);
    assert!(earlier()[0]["answer"].as_str().unwrap().contains("open"));
    // A snoozed card is still open.
    let id = card["decision"]["decision_id"].as_str().unwrap();
    let path = format!("/decisions/{id}/snooze");
    f.http("POST", &path, json!({"duration_secs":86400})).await;
    f.ask().await.unwrap_err();
    assert_eq!(f.cards().len(), 1);

    let open = f.cards()[0].clone();
    f.answer(&open, json!({"text":"Not before Friday"}), 0)
        .await;
    f.place.clock.advance_ms(2 * DAY);
    assert_eq!(waiting(), 0);
    assert_eq!(earlier()[0]["answer"], "Not before Friday");
    assert_eq!(earlier()[0]["asked_hours_ago"], 48);
    assert_eq!(earlier()[0]["question"], written()["question"]);
    // Whether the answer settles it is the model's to judge: a new card can be asked.
    f.ask().await.unwrap();
    assert_eq!(f.cards().len(), 2);
    assert_eq!(earlier().len(), 2);
}

/// Whoever looks at the chat next is told of the card, and of what became of it.
#[tokio::test]
async fn the_other_janitors_are_told_what_the_user_was_shown() {
    use crate::janitors::reading;
    let f = Fixture::new("question-told", "pause").await;
    let asked_at = f.app.clock.now_ms();
    let told = |since: i64| {
        let view = f.member.agent.view();
        let (book, now) = (&view.books.artifacts, f.app.clock.now_ms());
        let said = reading::brought_said(book, since, now);
        (reading::brought(book, since, now), said)
    };
    assert_eq!(told(asked_at), (Vec::new(), Vec::new()));
    let card = f.card().await;
    f.place.clock.advance_ms(120_000);
    let (brought, said) = told(asked_at);
    let expected = json!([{
        "kind": "question about a goal", "title": "Ship changes: go on?",
        "says": written()["question"], "minutes_ago": 2, "status": "open",
    }]);
    assert_eq!(json!(brought), expected);
    assert!(said[0].starts_with("[2 min ago] The user was shown a question about a goal, open"));
    // One that is still open is told of for as long as it is, but is no news.
    let later = told(asked_at + 60_000);
    assert_eq!((later.0.len(), later.1.len()), (1, 0));

    f.answer(&card, json!({"text":"Not before Friday"}), 0)
        .await;
    assert_eq!(told(asked_at).0[0]["status"], "answered");
    f.place.clock.advance_ms(DAY);
    assert!(told(f.app.clock.now_ms() - 1_000).0.is_empty());
}

#[tokio::test]
async fn an_active_or_blocked_goal_is_resumed_by_the_answer() {
    for state in ["", "block"] {
        let f = Fixture::new(&format!("question-stalled-{state}"), state).await;
        let card = f.card().await;
        assert_eq!(card["payload"][question::KEY]["status"], "stalled");
        f.answer(&card, json!({"option_id":"resume"}), 0).await;
        assert_eq!(f.goal()["status"], "active");
    }
}

#[tokio::test]
async fn a_card_about_a_goal_that_changed_meanwhile_is_not_shown() {
    let f = Fixture::new("question-moved", "pause").await;
    f.act("resume").await;
    f.ask_about((1, "paused")).await.unwrap_err();
    f.act("cancel").await;
    f.ask().await.unwrap_err();
    assert!(f.cards().is_empty());
}

#[tokio::test]
async fn preset_answers_are_immediate_user_actions_without_delivery() {
    for (action, status) in [
        ("cancel", "cancelled"),
        ("complete", "completed"),
        ("resume", "active"),
    ] {
        let f = Fixture::new(&format!("question-{action}"), "pause").await;
        let card = f.card().await;
        let before = f.member.agent.view().status.head_revision;
        let answer = json!({"option_id":action});
        let done = f.answer(&card, answer.clone(), 5000).await;
        assert_eq!(done["changed"], true);
        assert_eq!(done["delivery_pending"], false);
        assert_eq!(done["artifact"]["decision"]["delivery_pending"], false);
        assert_eq!(f.answer(&card, answer, 0).await["changed"], false);
        assert_eq!(f.goal()["status"], status);
        assert_eq!(f.goal()["revision"], 2);
        let view = f.member.agent.view();
        assert_eq!(view.status.head_revision, before);
        assert_eq!(view.status.queue_depth, 0);
        assert_eq!(
            view.books.artifacts.of_plan(&f.plan).unwrap().status,
            status
        );
        assert_eq!(library::inbox(&f.app, Side::Owner, true, false)["count"], 0);
        let (events, _) = f
            .member
            .agent
            .goal_events(f.plan.clone(), 0, 100)
            .await
            .unwrap();
        assert_eq!(events.last().unwrap().actor_kind, "user");
        if action == "complete" {
            assert_eq!(f.goal()["goal"]["criteria"][0]["evidence"], "");
            assert_eq!(f.goal()["items"][1]["status"], "pending");
        }
    }
}

#[tokio::test]
async fn free_text_reaches_the_owner_and_changes_no_goal() {
    let f = Fixture::new("question-custom", "pause").await;
    let card = f.card().await;
    f.answer(&card, json!({"text":"Keep paused until Friday"}), 0)
        .await;
    let id = card["decision"]["decision_id"].as_str().unwrap();
    let row = f
        .member
        .agent
        .row(format!("u-decision-{id}"))
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(row.entry,Entry::Message(m) if m.text.contains("Keep paused until Friday")));
    assert_eq!(f.goal()["status"], "paused");
}

#[tokio::test]
async fn obsolete_questions_are_withdrawn_and_late_taps_are_harmless() {
    for action in ["cancel", "resume"] {
        let f = Fixture::new(&format!("question-external-{action}"), "pause").await;
        let card = f.card().await;
        f.act(action).await;
        f.reconcile().await;
        assert_eq!(f.cards()[0]["decision"]["resolved_choice"], "withdrawn");
        assert_eq!(library::inbox(&f.app, Side::Owner, true, false)["count"], 0);
        assert_eq!(
            f.answer(&card, json!({"option_id":"complete"}), 0).await["changed"],
            false
        );
        assert_eq!(f.goal()["revision"], 2);
    }
}

#[tokio::test]
async fn revision_race_before_reconciliation_never_overrides_owner() {
    let f = Fixture::new("question-race", "pause").await;
    let card = f.card().await;
    f.act("resume").await;
    f.answer(&card, json!({"option_id":"cancel"}), 0).await;
    assert_eq!(f.goal()["status"], "active");
    assert_eq!(f.goal()["revision"], 2);
    assert_eq!(library::inbox(&f.app, Side::Owner, true, false)["count"], 0);
}

#[tokio::test]
async fn a_helper_and_an_archived_agent_ask_the_user_nothing() {
    let f = Fixture::new("question-excluded", "pause").await;
    assert!(question::eligible(&f.member.record));
    for role in ["helper", "agent"] {
        let child = worker(&f.app, role, Some((&f.member.record.session, role))).await;
        assert!(child.record.parent_agent_id.is_some());
        assert!(!question::eligible(&child.record));
    }
    let directory = f.app.fleet.directory();
    let keeper = directory.janitor("clarp-goal-keeper").unwrap();
    assert!(!question::eligible(&keeper.record));
    let session = f.member.record.session.clone();
    let archive = crate::fleet::Amend::Archive(true);
    f.app.fleet.amend(session, archive).await.unwrap().unwrap();
    let archived = f.app.member(&f.member.record.session).unwrap();
    assert!(!question::eligible(&archived.record));
}

#[tokio::test]
async fn a_janitors_decision_counts_once_until_snoozed_or_closed_and_never_rings() {
    let f = Fixture::new("janitor-card", "").await;
    let directory = f.app.fleet.directory();
    let keeper = directory.janitor("clarp-goal-keeper").unwrap();
    let owner = &keeper.record.agent_id;
    let mut events = f.app.hub.subscribe(None).1;
    let about = json!({"kind":"recording","id":"rec_42"});
    let data = json!({"question":"Keep the garden notes?", "about":about});
    let card = library::asked_of(&f.app, keeper, data.as_object().unwrap())
        .await
        .unwrap();
    assert!(library::decision_notice(&directory, &card, None, f.app.clock.now_ms()).is_none());
    let id = card["decision"]["decision_id"].as_str().unwrap();
    let mut check = async |expected: usize| {
        let attention = f
            .http("GET", "/attention?decision_format=2", Value::Null)
            .await;
        let inbox = f
            .http(
                "GET",
                "/attention/inbox?representation=summary-v1",
                Value::Null,
            )
            .await;
        assert_eq!(attention["count"], expected);
        // Check the live count delivered to subscribers as well as the HTTP snapshot.
        let count = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap();
                let row: Value = serde_json::from_str(&event.json).unwrap();
                if row["type"] == "attention-updated" {
                    break row["attention_count"].as_u64();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(count, Some(expected as u64));
        assert!(!library::badge(&f.app).contains(owner));
        let rows = inbox["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["agent_id"] == *owner)
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), expected);
        if expected == 1 {
            assert_eq!(attention["items"][0]["about"], about);
            assert_eq!(attention["items"][0]["session"], keeper.record.session);
            assert_eq!(rows[0]["attention_bucket"], "decision");
            assert_eq!(rows[0]["decision"]["decision_id"], id);
            assert_eq!(rows[0]["decision"]["about"], about);
        }
    };
    check(1).await;
    let snooze = format!("/decisions/{id}/snooze");
    f.http("POST", &snooze, json!({"duration_secs":3600})).await;
    check(0).await;
    let restored = f.http("POST", &snooze, json!({"clear":true})).await;
    check(1).await;
    f.http(
        "POST",
        &format!("/decisions/{id}/resolve"),
        json!({"choice":"accepted", "expected_revision":restored["artifact"]["decision"]["revision"]}),
    )
    .await;
    check(0).await;
}
