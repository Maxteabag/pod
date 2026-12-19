//! The real keeper pass, actor, ledger, attention inbox and decision HTTP handler,
//! with a manual clock and an isolated in-memory fleet.
use super::*;
use crate::library;
use crate::unkept::at_the_port::{Place, place};
use axum::{body::Body, extract::ConnectInfo, http::Request};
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

impl Fixture {
    async fn new(name: &str, state: &str) -> Self {
        let place = place(name);
        let mut app = place.app().await;
        Arc::make_mut(&mut app.config).auth_token = "goal-test-owner".into();
        crate::janitors::install(&app, &[ROLE.into()])
            .await
            .unwrap();
        let made = app
            .fleet
            .create(CreateAgentRequest {
                name: "Worker".into(),
                backend: Some("scripted".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .unwrap();
        let member = app.member(&made.session).unwrap();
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
        let plan = serde_json::from_str::<Value>(&created.stdout).unwrap()["plan_id"]
            .as_str()
            .unwrap()
            .to_owned();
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

    async fn enable(&self) {
        self.http(
            "PATCH",
            "/modules/goals/janitors/goal_keeper",
            json!({"enabled":true}),
        )
        .await;
    }

    async fn pass(&self) {
        run_loop::pass(&self.app, &mut HashMap::new(), Duration::from_secs(15)).await;
    }

    fn cards(&self) -> Vec<Value> {
        let view = self.member.agent.view();
        view.books
            .artifacts
            .artifacts()
            .filter(|a| stale::is_card(a))
            .map(|a| a.public("", &view.books.goals, self.app.clock.now_ms()))
            .collect()
    }

    async fn card(&self) -> Value {
        self.enable().await;
        self.place.clock.advance_ms(DAY);
        self.pass().await;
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

#[tokio::test]
async fn paused_threshold_scope_and_native_card() {
    let f = Fixture::new("stale-threshold", "pause").await;
    f.place.clock.advance_ms(DAY - 1);
    f.enable().await;
    f.pass().await;
    assert!(f.cards().is_empty());
    f.place.clock.advance_ms(1);
    f.pass().await;
    f.pass().await;
    let cards = f.cards();
    assert_eq!(cards.len(), 1);
    let card = &cards[0];
    assert_eq!(card["type"], "question");
    assert_eq!(card["reference_id"], format!("goal-stale:{}:r1", f.plan));
    assert_eq!(
        card["payload"][stale::KEY],
        json!({"plan_id":f.plan,"revision":1,"status":"paused"})
    );
    let d = &card["decision"];
    assert_eq!(d["allow_custom_text"], true);
    assert_eq!(d["response_type"], "single_choice");
    assert_eq!(
        d["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["resume", "complete", "cancel"]
    );
    for part in [
        "Ship changes",
        "paused",
        "24 hours",
        "1/2 steps done",
        "User stopped this agent",
        "What would you like to do with it?",
    ] {
        assert!(d["question"].as_str().unwrap().contains(part), "{d}");
    }
    let inbox = f
        .http("GET", "/attention?decision_format=2", Value::Null)
        .await;
    assert_eq!(inbox["items"][0]["decision_id"], d["decision_id"]);
    let id = d["decision_id"].as_str().unwrap();
    let snoozed = f
        .http(
            "POST",
            &format!("/decisions/{id}/snooze"),
            json!({"duration_secs":86400}),
        )
        .await;
    f.pass().await;
    assert_eq!(f.cards().len(), 1);
    assert_eq!(library::inbox(&f.app, true, false)["count"], 0);
    f.http(
        "POST",
        &format!("/decisions/{id}/dismiss"),
        json!({"expected_revision":snoozed["artifact"]["decision"]["revision"]}),
    )
    .await;
    f.pass().await;
    assert_eq!(f.cards().len(), 1);
    assert_eq!(library::inbox(&f.app, true, false)["count"], 0);
}

#[tokio::test]
async fn disabled_or_excluded_keeper_never_asks() {
    let f = Fixture::new("stale-disabled", "pause").await;
    f.place.clock.advance_ms(9 * DAY);
    f.pass().await;
    assert!(f.cards().is_empty());
    let path = "/janitors/clarp-goal-keeper";
    let cfg = f.http("GET", path, Value::Null).await;
    f.http(
        "POST",
        &format!("{path}/configure"),
        json!({"expected_revision":cfg["janitor"]["revision"],
      "scope":{"agent_ids":[],"exclude_agent_ids":[f.member.record.agent_id]}}),
    )
    .await;
    f.enable().await;
    f.pass().await;
    assert!(f.cards().is_empty());
}

#[tokio::test]
async fn stalled_active_goal_uses_original_idle_rule_once() {
    let f = Fixture::new("stale-idle", "").await;
    f.enable().await;
    f.place.clock.advance_ms(DAY);
    f.pass().await;
    assert!(f.cards().is_empty());
    f.place.clock.advance_ms(2 * DAY);
    f.pass().await;
    f.pass().await;
    let cards = f.cards();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["payload"][stale::KEY]["status"], "stalled");
    assert!(
        cards[0]["decision"]["question"]
            .as_str()
            .unwrap()
            .contains("3 days")
    );
    f.answer(&cards[0], json!({"option_id":"resume"}), 0).await;
    assert_eq!(f.goal()["revision"], 1);
    assert_eq!(f.goal()["status"], "active");
    f.pass().await;
    assert_eq!(f.cards().len(), 1);
}

#[tokio::test]
async fn explicit_block_is_stalled_after_one_day() {
    let f = Fixture::new("stale-block", "block").await;
    let card = f.card().await;
    assert_eq!(card["payload"][stale::KEY]["status"], "stalled");
    f.answer(&card, json!({"option_id":"resume"}), 0).await;
    assert_eq!(f.goal()["status"], "active");
}

#[tokio::test]
async fn preset_answers_are_immediate_user_actions_without_delivery() {
    for (action, status) in [
        ("cancel", "cancelled"),
        ("complete", "completed"),
        ("resume", "active"),
    ] {
        let f = Fixture::new(&format!("stale-{action}"), "pause").await;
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
        assert_eq!(library::inbox(&f.app, true, false)["count"], 0);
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
async fn free_text_reaches_the_owner_and_does_not_repeat() {
    let f = Fixture::new("stale-custom", "pause").await;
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
    f.pass().await;
    assert_eq!(f.cards().len(), 1);
}

#[tokio::test]
async fn obsolete_questions_are_withdrawn_and_late_taps_are_harmless() {
    for action in ["cancel", "resume"] {
        let f = Fixture::new(&format!("stale-external-{action}"), "pause").await;
        let card = f.card().await;
        f.act(action).await;
        f.pass().await;
        assert_eq!(f.cards()[0]["decision"]["resolved_choice"], "withdrawn");
        assert_eq!(library::inbox(&f.app, true, false)["count"], 0);
        assert_eq!(
            f.answer(&card, json!({"option_id":"complete"}), 0).await["changed"],
            false
        );
        assert_eq!(f.goal()["revision"], 2);
    }
}

#[tokio::test]
async fn revision_race_before_reconciliation_never_overrides_owner() {
    let f = Fixture::new("stale-race", "pause").await;
    let card = f.card().await;
    f.act("resume").await;
    f.answer(&card, json!({"option_id":"cancel"}), 0).await;
    assert_eq!(f.goal()["status"], "active");
    assert_eq!(f.goal()["revision"], 2);
    assert_eq!(library::inbox(&f.app, true, false)["count"], 0);
}

#[tokio::test]
async fn persisted_stall_marker_needs_a_full_day() {
    let f = Fixture::new("stale-marker", "").await;
    let at = f.app.clock.now_ms();
    let said = f
        .member
        .agent
        .goal(Ask::Keeper {
            plan_id: f.plan.clone(),
            written: Box::new(Written {
                seen_revision: 0,
                steps: vec![],
                progress: rules::stall_line(at, "provider error"),
                next_work: "Check provider".into(),
                model: "rule".into(),
                source_refs: vec![],
                through_ms: at,
                through_event: 0,
                janitor_agent_id: "clarp-goal-keeper".into(),
            }),
        })
        .await
        .unwrap();
    assert_eq!(said.exit, 0);
    f.enable().await;
    f.place.clock.advance_ms(DAY - 1);
    f.pass().await;
    assert!(f.cards().is_empty());
    f.place.clock.advance_ms(1);
    f.pass().await;
    f.pass().await;
    assert_eq!(f.cards().len(), 1);
    assert_eq!(f.cards()[0]["payload"][stale::KEY]["status"], "stalled");
}
