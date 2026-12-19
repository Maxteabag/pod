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

async fn add_stale(member: &Member, action: &str) -> String {
    let plan_id = create_goal(member).await;
    let said = member
        .agent
        .goal(Ask::UserAct {
            plan_id: plan_id.clone(),
            revision: 0,
            action: action.into(),
            data: json!({"reason":"Waiting"}),
        })
        .await
        .unwrap();
    assert_eq!(said.exit, 0, "{}", said.stderr);
    plan_id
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

    async fn enable(&self) {
        self.http(
            "PATCH",
            "/modules/goals/janitors/goal_keeper",
            json!({"enabled":true}),
        )
        .await;
    }

    async fn exclude_owner(&self) {
        let path = "/janitors/clarp-goal-keeper";
        let cfg = self.http("GET", path, Value::Null).await;
        self.http(
            "POST",
            &format!("{path}/configure"),
            json!({
                "expected_revision": cfg["janitor"]["revision"],
                "scope": {"agent_ids": [], "exclude_agent_ids": [self.member.record.agent_id]}
            }),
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
    f.exclude_owner().await;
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

impl Fixture {
    fn references(&self) -> Vec<String> {
        let mut refs = Vec::new();
        for member in self.app.fleet.directory().all() {
            let view = member.agent.view();
            refs.extend(
                view.books
                    .artifacts
                    .artifacts()
                    .filter(|a| stale::is_card(a))
                    .map(|a| a.reference_id.clone()),
            );
        }
        refs.sort();
        refs
    }
}

#[tokio::test]
async fn newest_three_across_owners_then_only_one_replacement_after_reconciliation() {
    let f = Fixture::new("stale-global", "").await;
    let mut expected = Vec::new();
    for i in 1..10 {
        f.place.clock.advance_ms(1000);
        let owner = worker(&f.app, &format!("Worker {i}"), None).await;
        let plan = add_stale(&owner, if i == 9 { "block" } else { "pause" }).await;
        if i >= 7 {
            expected.push(format!("goal-stale:{plan}:r1"));
        }
    }
    f.place.clock.advance_ms(1000);
    f.act("pause").await;
    f.place.clock.advance_ms(DAY);
    f.enable().await;
    let fourth = expected.remove(0);
    expected.push(format!("goal-stale:{}:r1", f.plan));
    expected.sort();
    f.pass().await;
    assert_eq!(f.references(), expected);
    f.pass().await;
    assert_eq!(f.references(), expected);
    f.act("cancel").await;
    f.pass().await;
    assert_eq!(f.cards()[0]["decision"]["resolved_choice"], "withdrawn");
    assert_eq!(f.references(), expected);
    f.pass().await;
    expected.push(fourth);
    expected.sort();
    assert_eq!(f.references(), expected);
    assert_eq!(library::inbox(&f.app, true, false)["count"], 3);
}

#[tokio::test]
async fn pending_outside_keeper_scope_still_counts_against_global_limit() {
    let f = Fixture::new("stale-outside", "pause").await;
    f.card().await;
    f.exclude_owner().await;
    f.enable().await;
    for i in 1..=4 {
        let owner = worker(&f.app, &format!("Other {i}"), None).await;
        add_stale(&owner, "pause").await;
    }
    f.place.clock.advance_ms(DAY);
    f.pass().await;
    assert_eq!(f.references().len(), 3);
    assert_eq!(library::inbox(&f.app, true, false)["count"], 3);
}

#[tokio::test]
async fn five_goals_share_one_slot_even_when_snoozed() {
    let f = Fixture::new("stale-one", "pause").await;
    let mut newest = String::new();
    for _ in 1..5 {
        f.place.clock.advance_ms(1000);
        newest = add_stale(&f.member, "pause").await;
    }
    let card = f.card().await;
    assert_eq!(card["reference_id"], format!("goal-stale:{newest}:r1"));
    let id = card["decision"]["decision_id"].as_str().unwrap();
    f.http(
        "POST",
        &format!("/decisions/{id}/snooze"),
        json!({"duration_secs":86400}),
    )
    .await;
    f.pass().await;
    assert_eq!(f.cards().len(), 1);
}

#[tokio::test]
async fn excluded_owners_never_surface_paused_goals() {
    let f = Fixture::new("stale-excluded", "pause").await;
    for role in ["helper", "agent"] {
        let child = worker(&f.app, role, Some((&f.member.record.session, role))).await;
        assert!(child.record.parent_agent_id.is_some());
        add_stale(&child, "pause").await;
    }
    let keeper = f
        .app
        .fleet
        .directory()
        .janitor("clarp-goal-keeper")
        .unwrap()
        .clone();
    add_stale(&keeper, "pause").await;
    f.app
        .fleet
        .amend(
            f.member.record.session.clone(),
            crate::fleet::Amend::Archive(true),
        )
        .await
        .unwrap()
        .unwrap();
    f.enable().await;
    f.place.clock.advance_ms(2 * DAY);
    f.pass().await;
    assert!(f.references().is_empty());
}

#[tokio::test]
async fn fresh_pause_does_not_revive_an_idle_owner() {
    let f = Fixture::new("stale-inactive", "").await;
    f.place.clock.advance_ms(13 * DAY + 1);
    f.act("pause").await;
    f.enable().await;
    f.place.clock.advance_ms(DAY);
    assert!(f.app.clock.now_ms() - f.member.agent.view().last_activity_ms > 14 * DAY);
    f.pass().await;
    assert!(f.cards().is_empty());
}

#[tokio::test]
async fn stale_window_includes_day_fourteen_and_never_backfills_older_goals() {
    for age in [14 * DAY, 14 * DAY + 1, 20 * DAY] {
        let f = Fixture::new(&format!("stale-age-{age}"), "pause").await;
        f.place.clock.advance_ms(age);
        // Keep the owner recent independently of the pause timestamp.
        let now = f.app.clock.now_ms();
        use clarp_kernel::{
            conversation::Message,
            turn::{Admission, Origin},
        };
        f.member
            .agent
            .send(
                Message {
                    id: "u-recent".into(),
                    text: "Hello".into(),
                    origin: Origin::User,
                    ..Message::default()
                },
                Admission::Background,
            )
            .await
            .unwrap();
        assert_eq!(f.member.agent.view().last_activity_ms, now);
        f.enable().await;
        f.pass().await;
        assert_eq!(f.cards().len(), usize::from(age == 14 * DAY));
    }
}

#[tokio::test]
async fn withdrawn_and_archived_references_stay_spent_without_taking_a_slot() {
    for action in ["withdraw", "archive"] {
        let f = Fixture::new(&format!("stale-spent-{action}"), "pause").await;
        let card = f.card().await;
        if action == "withdraw" {
            let id = card["decision"]["decision_id"].as_str().unwrap();
            f.http(
                "POST",
                &format!("/decisions/{id}/withdraw"),
                json!({"session":f.member.record.session}),
            )
            .await;
            assert_eq!(f.cards()[0]["decision"]["resolved_choice"], "withdrawn");
        } else {
            let id = card["artifact_id"].as_str().unwrap();
            f.http(
                "POST",
                &format!("/artifacts/{id}/archive"),
                json!({"archived":true,"expected_updated_at":card["updated_at"]}),
            )
            .await;
            assert!(f.cards()[0]["archived_at"].is_number());
        }
        f.pass().await;
        f.pass().await;
        assert_eq!(f.goal()["revision"], 1);
        assert_eq!(f.references(), [format!("goal-stale:{}:r1", f.plan)]);
        let next = add_stale(&f.member, "pause").await;
        f.place.clock.advance_ms(DAY);
        f.pass().await;
        assert_eq!(f.cards().len(), 2);
        assert!(f.references().contains(&format!("goal-stale:{next}:r1")));
    }
}
