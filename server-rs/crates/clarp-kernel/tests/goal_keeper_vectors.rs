//! What the Goal keeper makes of a goal's world, held to `tests/fixtures/goal-keeper-vectors.json`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use clarp_kernel::goals::keeper::{self, Activity, Event, Helper, Job, Open, Row, World};
use serde_json::{Value, json};

/// A step called done with nothing quoted is written neither as done nor as anything else: it is
/// told apart, for the model to be asked again.
#[test]
fn a_step_called_done_with_nothing_shown_is_not_given_another_status() {
    let plan = json!({
        "plan_id": "a:ship:01",
        "items": [
            { "item_id": "a:ship:01:probe", "status": "pending" },
            { "item_id": "a:ship:01:build", "status": "pending" },
            { "item_id": "a:ship:01:ship", "status": "pending" },
            { "item_id": "a:ship:01:plan", "status": "completed" },
        ],
    });
    let answer = json!({
        "steps": {
            "probe": { "status": "completed", "evidence": " ", "note": "It is said to be" },
            "build": { "status": "completed", "evidence": "PR 12 merged", "note": "" },
            "ship": { "status": "blocked", "evidence": "", "note": "Waits for a review" },
            "plan": { "status": "completed", "evidence": "", "note": "" },
        },
        "checkpoint": { "progress": "Built.", "next_work": "The review." },
        "ask_user": { "title": "Review?" }, "look_again_hours": 48,
    });
    let decided = keeper::decide(&plan, &answer);
    let step = |id: &str, status: &str, note: &str| {
        (
            format!("a:ship:01:{id}"),
            status.to_string(),
            note.to_string(),
        )
    };
    assert_eq!(decided.unshown, ["a:ship:01:probe"]);
    assert_eq!(
        decided.steps,
        [
            step("build", "completed", "Evidence: PR 12 merged"),
            step("ship", "blocked", "Waits for a review"),
        ]
    );
    assert_eq!(decided.ask_user, json!({ "title": "Review?" }));
    assert_eq!(decided.look_again_hours, Some(48.0));
    let bare = keeper::decide(&plan, &json!({}));
    assert_eq!(bare, keeper::Decided::default());
}

/// The clock only says when to look: after a day where nobody looked yet, else when the model
/// asked to.
#[test]
fn a_quiet_goal_is_looked_at_when_the_model_asked_for_it() {
    const HOUR: i64 = 3_600_000;
    let mut progress = json!({});
    let quiet = |progress: &Value, now: i64| keeper::quiet(progress, "p", 0, now);
    assert!(!quiet(&progress, 24 * HOUR - 1) && quiet(&progress, 24 * HOUR));
    for (asked, hours) in [
        (Some(72.0), 72),
        (None, 24),
        (Some(0.0), 1),
        (Some(9e9), 720),
    ] {
        keeper::look_again(&mut progress, "p", asked, 10 * HOUR);
        let at = (10 + hours) * HOUR;
        assert!(
            !quiet(&progress, at - 1) && quiet(&progress, at),
            "{asked:?}"
        );
    }
    // What was asked for goes with the goal.
    let watch = keeper::watch(&json!({}));
    let mut look = |_: &str, _: bool| Activity::default();
    keeper::due(&watch, &mut progress, 0, &[], &mut look, &mut |_| false);
    assert_eq!(progress["looks"], json!({}));
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/goal-keeper-vectors.json")).unwrap()
}

/// The world of a moment as the Host would give it: read from what the vectors hold of the
/// reference's database.
struct Given {
    status: String,
    created_at: i64,
    goal: Value,
    owner: String,
    owner_name: String,
    helpers: Vec<Helper>,
    rows: Vec<Row>,
    jobs: Vec<Job>,
    events: Vec<Event>,
    last_written: Option<i64>,
}

fn given(of: &Value) -> Given {
    let rows = of["rows"].as_array().unwrap().iter().map(|row| {
        let mut row = row.clone();
        // The cards of a row's tools, where it has a list of them.
        let tools = row["tools_json"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok());
        row["tools"] = tools.filter(Value::is_array).unwrap_or_else(|| json!([]));
        serde_json::from_value::<Row>(row).unwrap()
    });
    let persona = of["owner"]["persona"]
        .as_str()
        .filter(|persona| !persona.is_empty());
    Given {
        status: of["goal"]["status"].as_str().unwrap().to_string(),
        created_at: of["goal"]["created_at"].as_i64().unwrap(),
        goal: of["goal"]["goal"].clone(),
        owner: of["owner"]["agent_id"].as_str().unwrap().to_string(),
        owner_name: persona
            .or(of["owner"]["session"].as_str())
            .unwrap()
            .to_string(),
        helpers: serde_json::from_value(of["helpers"].clone()).unwrap(),
        rows: rows.collect(),
        jobs: serde_json::from_value(of["jobs"].clone()).unwrap(),
        events: serde_json::from_value(of["events"].clone()).unwrap(),
        last_written: of["last_written"].as_i64(),
    }
}

impl Given {
    fn world(&self) -> World<'_> {
        World {
            status: &self.status,
            created_at: self.created_at,
            goal: &self.goal,
            owner: &self.owner,
            owner_name: &self.owner_name,
            helpers: &self.helpers,
            rows: &self.rows,
            jobs: &self.jobs,
            events: &self.events,
            last_written: self.last_written,
        }
    }
}

#[test]
fn a_goals_world_is_read_whole() {
    let vectors = vectors();
    let system = vectors["system"].as_str().unwrap();
    let (mut looks, mut triggers, mut lines) = (0, 0, 0);
    for scenario in vectors["scenarios"].as_array().unwrap() {
        for step in scenario["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step.get("given").is_some())
        {
            let what = format!("{}: {}", scenario["name"], step["what"]);
            let of = &step["given"];
            let held = given(of);
            let world = held.world();
            let now = of["now"].as_i64().unwrap();
            let full = step["full"].as_bool().unwrap();

            // Where the update reads from.
            let (since_ms, since_event) = keeper::cursor(&held.goal, held.created_at, now, full);
            assert_eq!(json!([since_ms, since_event]), step["cursor"], "{what}");
            let whole = keeper::cursor(&held.goal, held.created_at, now, true);
            assert_eq!(json!([whole.0, whole.1]), step["cursor_whole"], "{what}");
            let catch_up = keeper::needs_catch_up(&held.goal, &held.status, held.created_at, now);
            assert_eq!(json!(catch_up), step["needs_catch_up"], "{what}");

            // Which of the agents the owner made are the goal's helpers.
            let children = of["children"].as_array().unwrap().iter();
            let chosen: Vec<&str> = children
                .filter(|child| {
                    let deleted = child["deleted"].as_i64().unwrap() != 0;
                    keeper::is_helper(
                        child["created_at"].as_i64().unwrap(),
                        deleted,
                        held.created_at,
                    )
                })
                .take(keeper::HELPERS_MOST)
                .map(|child| child["agent_id"].as_str().unwrap())
                .collect();
            let theirs: Vec<&str> = held
                .helpers
                .iter()
                .map(|helper| helper.agent_id.as_str())
                .collect();
            assert_eq!(chosen, theirs, "{what}: the helpers");

            // What happened since.
            let seen = keeper::activity(&world, since_ms, since_event);
            let ours = json!({
                "triggers": seen.triggers, "status_change": seen.status_change, "newest_ms": seen.newest_ms,
                "newest_event": seen.newest_event, "any_messages": seen.any_messages,
            });
            assert_eq!(ours, step["activity"], "{what}");
            triggers += seen.triggers.len();

            // What was said, and the sheet of facts.
            let (said, refs) = keeper::delta(&world, since_ms, now.max(seen.newest_ms));
            assert_eq!(said, step["delta"]["text"].as_str().unwrap(), "{what}");
            assert_eq!(json!(refs), step["delta"]["refs"], "{what}");
            lines += refs.len();
            let (sheet, job_refs) = keeper::fact_sheet(&world, now);
            assert_eq!(sheet, step["sheet"]["sheet"], "{what}");
            assert_eq!(
                sheet.to_string(),
                step["sheet"]["sheet"].to_string(),
                "{what}, as text"
            );
            assert_eq!(json!(job_refs), step["sheet"]["refs"], "{what}");

            // The whole record. What the model is told before it is held by the evals.
            let prompt = keeper::prompt(&of["plan"], &sheet, &said);
            let record = step["prompt"].as_str().unwrap().strip_prefix(system);
            assert!(record.is_some());
            assert_eq!(prompt.strip_prefix(keeper::SYSTEM), record, "{what}");
            looks += 1;
        }
    }
    assert_eq!(looks, 41);
    assert!(
        triggers > 40 && lines > 60,
        "{triggers} triggers, {lines} lines"
    );
}

#[test]
fn what_a_model_answered_is_taken_as_it_was_given() {
    let vectors = vectors();
    let mut decided = 0;
    for scenario in vectors["scenarios"].as_array().unwrap() {
        for step in scenario["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|step| step["what"] == "decide")
        {
            let taken = keeper::decide(&step["plan"], &step["answer"]);
            let steps: serde_json::Map<String, Value> = taken
                .steps
                .into_iter()
                .map(|(item_id, status, note)| (item_id, json!({ "status": status, "note": note })))
                .collect();
            let ours = json!({
                "steps": steps, "unshown": taken.unshown,
                "progress": taken.progress, "next_work": taken.next_work,
            });
            assert_eq!(ours, step["decided"], "{}", step["answer"]);
            assert_eq!(
                ours.to_string(),
                step["decided"].to_string(),
                "{}, as text",
                step["answer"]
            );
            decided += 1;
        }
    }
    assert_eq!(decided, 6);
}

#[test]
fn what_a_keeper_watches_is_read_off_its_attachments() {
    let vectors = vectors();
    let watched = vectors["watched"].as_array().unwrap();
    for row in watched {
        let ours = keeper::watch(&row["config"]);
        let sweep = ours.sweep.as_ref().map_or(
            Value::Null,
            |(cron, zone)| json!({ "cron": cron, "timezone": zone }),
        );
        let ours = json!({
            "owner_turns": ours.owner_turns, "goal_activity": ours.goal_activity, "fold_ms": ours.fold_ms,
            "sweep": sweep, "progress_attachment": ours.progress_attachment,
        });
        assert_eq!(ours, row["watch"], "{}", row["config"]);
    }
    assert_eq!(watched.len(), 5);
}

#[test]
fn when_a_goal_is_due_and_how_an_update_is_settled() {
    let vectors = vectors();
    let (mut asked, mut ready, mut looked_at, mut settled, mut named) = (0, 0, 0, 0, 0);
    for scenario in vectors["scenarios"].as_array().unwrap() {
        for step in scenario["steps"].as_array().unwrap() {
            match step["what"].as_str().unwrap() {
                "due" => {
                    let what = step["note"].as_str().unwrap();
                    let watch = keeper::watch(&step["config"]);
                    let now = step["now"].as_i64().unwrap();
                    let open: Vec<Open<'_>> = step["open"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|goal| Open {
                            plan_id: goal["plan_id"].as_str().unwrap(),
                            needs_catch_up: goal["catch_up"].as_bool().unwrap(),
                        })
                        .collect();
                    let looked = &step["looked"];
                    let mut looks = Vec::new();
                    let mut look = |plan_id: &str, full: bool| -> Activity {
                        let found = &looked[plan_id];
                        assert_eq!(
                            json!(full),
                            found["full"],
                            "{what}: {plan_id} read whole or not"
                        );
                        looks.push(plan_id.to_string());
                        Activity {
                            triggers: serde_json::from_value(found["triggers"].clone()).unwrap(),
                            status_change: found["status_change"].as_bool().unwrap(),
                            any_messages: found["any_messages"].as_bool().unwrap(),
                            ..Activity::default()
                        }
                    };
                    let mut quiets = Vec::new();
                    let mut quiet = |plan_id: &str| -> bool {
                        quiets.push(plan_id.to_string());
                        looked[plan_id]["quiet"]
                            .as_bool()
                            .expect("a goal nothing happened to is asked about in a sweep")
                    };
                    let mut progress = step["before"].clone();
                    let ours =
                        keeper::due(&watch, &mut progress, now, &open, &mut look, &mut quiet);
                    assert_eq!(json!(ours), step["ready"], "{what}");
                    assert_eq!(progress, step["after"], "{what}");
                    assert_eq!(
                        progress.to_string(),
                        step["after"].to_string(),
                        "{what}, as text"
                    );
                    // Every goal the reference looked at was looked at, and no other; the same
                    // for the goals it asked of whether it is time to look at them.
                    let theirs = looked.as_object().unwrap();
                    assert_eq!(looks.len(), theirs.len(), "{what}: {looks:?}");
                    let asked_of = theirs
                        .values()
                        .filter(|found| found.get("quiet").is_some())
                        .count();
                    assert_eq!(quiets.len(), asked_of, "{what}: {quiets:?}");
                    asked += 1;
                    ready += ours.len();
                    looked_at += looks.len();
                }
                "settle" => {
                    let mut progress = step["before"].clone();
                    let (plan, outcome) = (
                        step["plan"].as_str().unwrap(),
                        step["outcome"].as_str().unwrap(),
                    );
                    keeper::settle(
                        &mut progress,
                        plan,
                        outcome,
                        step["now"].as_i64().unwrap(),
                        step["error"].as_str().unwrap(),
                    );
                    assert_eq!(progress, step["after"], "{outcome}");
                    assert_eq!(
                        progress.to_string(),
                        step["after"].to_string(),
                        "{outcome}, as text"
                    );
                    settled += 1;
                }
                "request_id" => {
                    let config = &step["config"];
                    let plans: Vec<String> = serde_json::from_value(step["plans"].clone()).unwrap();
                    let ours = keeper::request_id(
                        config["agent_id"].as_str().unwrap(),
                        config["generation"].as_i64().unwrap(),
                        &plans,
                        step["now"].as_i64().unwrap(),
                    );
                    assert_eq!(ours, step["id"].as_str().unwrap());
                    named += 1;
                }
                _ => {}
            }
        }
    }
    assert_eq!(
        (asked, ready, looked_at, settled, named),
        (27, 27, 44, 11, 3)
    );
}

#[test]
fn a_keeper_is_told_only_of_what_it_watches() {
    let seen = || Activity {
        triggers: vec![
            (10, "owner turn end".to_string()),
            (20, "helper message".to_string()),
            (30, "goal pause".to_string()),
        ],
        status_change: true,
        newest_ms: 30,
        newest_event: 4,
        any_messages: true,
    };
    let watch = |owner_turns, goal_activity| {
        keeper::watch(&json!({ "attachments": [
        { "attachment_id": "a", "enabled": owner_turns, "trigger_version": 1, "trigger_id": "agent-work-completed" },
        { "attachment_id": "b", "enabled": goal_activity, "trigger_version": 1, "trigger_id": "goal-activity-observed" },
    ] }))
    };
    let labels = |found: &Activity| -> Vec<String> {
        found
            .triggers
            .iter()
            .map(|(_, what)| what.clone())
            .collect()
    };
    let turns_only = keeper::watched(seen(), &watch(true, false));
    assert_eq!(labels(&turns_only), ["owner turn end"]);
    assert!(!turns_only.status_change && turns_only.any_messages);
    let around_only = keeper::watched(seen(), &watch(false, true));
    assert_eq!(labels(&around_only), ["helper message", "goal pause"]);
    assert!(around_only.status_change);
    assert_eq!(keeper::watched(seen(), &watch(true, true)), seen());
}
