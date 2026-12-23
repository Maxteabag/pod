//! The front desk of a casual chat at the agent: an update on the running work is written only
//! while it is true, and what the user takes back leaves the queue in one step, with a plain
//! answer about what could not.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clarp_actor::conversation::Which;
use clarp_actor::{Action, Actor, AsSeen, Outputs, Profile, Progress, TakenOver, TookBack};
use clarp_backend::claude::Claude;
use clarp_codec::standard_set;
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk::{reply_id, work_id};
use clarp_kernel::turn::{Admission, FRONT_DESK, Origin, TurnId};
use clarp_ports::log::LogEngine;
use clarp_spool::{Entry as Line, Record, ShimEvent, SpoolWriter};
use clarp_store_mem::MemEngine;
use serde_json::{Value, json};

static DESKS: AtomicU64 = AtomicU64::new(0);

/// An agent of the user's, and the shim that runs its newest turn.
struct Desk {
    root: PathBuf,
    actor: Actor,
    shim: Option<SpoolWriter>,
    now_ms: i64,
}

impl Desk {
    /// The agent at work on the user's first message.
    fn at_work() -> Self {
        let n = DESKS.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("clarp-casual-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let profile = Profile {
            agent_id: "a1".to_string(),
            session: "shop".to_string(),
            conversation_id: "11111111-1111-4111-8111-111111111111".to_string(),
            dir: root.join("agents/a1"),
            run_dir: root.join("run"),
            cwd: root.join("work"),
            model: None,
            effort: None,
            told: None,
            tool_env: Vec::new(),
            stop_grace_ms: 3_000,
            keep_spools: true,
            accounts: clarp_kernel::recovery::Accounts::None,
            epoch: "epoch-test".to_string(),
            hides_coordination: false,
        };
        let log = MemEngine::new()
            .open(&profile.dir, standard_set("zstd").unwrap())
            .unwrap();
        let (actor, _) = Actor::open(profile, Arc::new(Claude::new()), log, 1_000).unwrap();
        let mut desk = Self {
            root,
            actor,
            shim: None,
            now_ms: 1_000,
        };
        desk.hands_over("first");
        assert_eq!(desk.actor.live_turn(), Some(TurnId(1)));
        desk
    }

    fn tick(&mut self) -> i64 {
        self.now_ms += 10;
        self.now_ms
    }

    fn carry_out(&mut self, out: Outputs) {
        for action in out.actions {
            if let Action::Launch(order) = action {
                self.shim = Some(SpoolWriter::create(&order.spool).unwrap());
                self.writes(Line::Shim(ShimEvent::Spawned { pid: 4_242 }));
                self.writes(Line::Shim(ShimEvent::InputOpen {
                    shim_pid: 4_241,
                    shim_start: "boot:1".to_string(),
                    tool_pid: 4_242,
                    tool_start: "boot:2".to_string(),
                    group: 4_242,
                    projects: self.root.join("projects"),
                }));
                self.says(json!({"type": "system", "subtype": "init", "session_id": "s-1"}));
            }
        }
    }

    fn writes(&mut self, entry: Line) {
        let t = self.tick();
        let shim = self.shim.as_mut().unwrap();
        shim.append(&Record { t, entry }).unwrap();
        let now = self.tick();
        let out = self.actor.spool_changed(now).unwrap();
        self.carry_out(out);
    }

    fn says(&mut self, line: Value) {
        self.writes(Line::Out(line.to_string()));
    }

    fn calls(&mut self, tool: &str) {
        let piece = |event: Value| json!({"type": "stream_event", "event": event});
        let id = format!("msg_{tool}");
        let block =
            json!({"type": "tool_use", "id": tool, "name": "Bash", "input": {"command": "ls"}});
        self.says(piece(
            json!({"type": "message_start", "message": {"id": id}}),
        ));
        self.says(json!({"type": "assistant", "message": {"id": id, "content": [block]}}));
        self.says(piece(json!({"type": "message_stop"})));
    }

    fn returns(&mut self, tool: &str) {
        let result = json!({"type": "tool_result", "tool_use_id": tool, "content": "ok"});
        self.says(json!({"type": "user", "message": {"role": "user", "content": [result]}}));
    }

    fn finishes(&mut self) {
        self.says(
            json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "Done."}),
        );
        self.writes(Line::Shim(ShimEvent::Exited {
            code: Some(0),
            signal: None,
        }));
    }

    /// The front desk hands the worker the user's message with this id.
    fn hands_over(&mut self, id: &str) {
        let message = Message {
            id: work_id(id),
            text: format!("do {id}"),
            trace_id: Some(format!("tr-{id}")),
            origin: Origin::Trigger {
                name: FRONT_DESK.to_string(),
            },
            ..Message::default()
        };
        let now = self.tick();
        let (_, out) = self.actor.send(&message, Admission::Queue, now).unwrap();
        self.carry_out(out);
    }

    fn as_seen(&self) -> AsSeen {
        let status = self.actor.status();
        let live = status.live.unwrap();
        AsSeen {
            turn: live.turn,
            tools: live.tools.iter().map(|tool| tool.id.clone()).collect(),
            head_revision: status.head_revision,
        }
    }

    fn update(&mut self, id: &str, seen: &AsSeen) -> Progress {
        let now = self.tick();
        let (told, _) = self
            .actor
            .casual_progress(id, "Half of it is done.", None, seen, now)
            .unwrap();
        let page = self.actor.tail_of(100, Which::All).unwrap();
        let written = page
            .entries
            .iter()
            .any(|row| matches!(&row.entry, Entry::Reply(reply) if reply.id == id));
        assert_eq!(written, told == Progress::Said, "{told:?}");
        told
    }

    fn takes_back(&mut self, ids: &[&str]) -> (Vec<String>, Option<TurnId>, bool) {
        let took = self.tries_to_take_back(ids);
        assert_eq!(took.refused, None);
        let out = took.out.into_iter().map(|item| item.message_id).collect();
        (out, took.in_work, took.too_late)
    }

    fn tries_to_take_back(&mut self, ids: &[&str]) -> TookBack {
        let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
        let now = self.tick();
        let (took, out) = self.actor.take_back(&ids, FRONT_DESK, now).unwrap();
        self.carry_out(out);
        took
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn an_update_is_written_only_while_the_work_and_the_chat_stand_as_it_saw_them() {
    let mut desk = Desk::at_work();
    desk.calls("tests");
    let seen = desk.as_seen();
    assert_eq!(seen.tools, ["tests"]);
    // What the worker does besides makes it no less true.
    desk.calls("lint");
    desk.returns("lint");
    assert_eq!(desk.update("director-progress-1-a", &seen), Progress::Said);
    assert_eq!(
        desk.update("director-progress-1-b", &seen),
        Progress::Stale("newer_visible_message"),
        "the update before it was the last thing said"
    );

    let seen = desk.as_seen();
    let now = desk.tick();
    let words = Message {
        id: "u-stop".into(),
        text: "stop that".into(),
        ..Message::default()
    };
    let admitted = desk.actor.admit_casual_message(&words, false, now).unwrap();
    assert!(admitted.unwrap().0);
    assert_eq!(
        desk.update("director-progress-1-c", &seen),
        Progress::Stale("newer_visible_message")
    );
    let seen = desk.as_seen();
    let now = desk.tick();
    let answer = reply_id("u-stop");
    desk.actor.casual_reply(&answer, "Ok.", None, now).unwrap();
    assert_eq!(
        desk.update("director-progress-1-d", &seen),
        Progress::Stale("newer_visible_message")
    );

    let seen = desk.as_seen();
    desk.returns("tests");
    assert_eq!(
        desk.update("director-progress-1-e", &seen),
        Progress::Stale("running_tool_exited")
    );
    let seen = desk.as_seen();
    desk.finishes();
    assert_eq!(
        desk.update("director-progress-1-f", &seen),
        Progress::Stale("turn_ended")
    );
}

#[test]
fn what_is_taken_back_leaves_the_queue_and_what_is_not_is_told_apart() {
    let mut desk = Desk::at_work();
    for id in ["readme", "changelog", "icon"] {
        desk.hands_over(id);
    }
    assert_eq!(
        desk.takes_back(&["readme", "icon"]),
        (vec![work_id("readme"), work_id("icon")], None, false)
    );
    assert_eq!(
        desk.takes_back(&["readme"]),
        (vec![], None, false),
        "it is out already"
    );
    assert_eq!(
        desk.takes_back(&["first", "changelog"]),
        (vec![work_id("changelog")], Some(TurnId(1)), false),
        "the running turn is about the first"
    );

    // Once its turn is over a request is no running work, whatever runs then.
    desk.finishes();
    desk.hands_over("next");
    assert_eq!(desk.actor.live_turn().map(|turn| turn.0), Some(5));
    assert_eq!(desk.takes_back(&["first"]), (vec![], None, true));
}

#[test]
fn a_request_given_to_the_running_turn_is_that_turns_and_one_still_waiting_is_not() {
    let mut desk = Desk::at_work();
    desk.hands_over("wish");
    let waiting = desk.actor.queue().unwrap();
    let now = desk.tick();
    let (steered, _) = desk
        .actor
        .steer_waiting(waiting[0].turn, true, now)
        .unwrap();
    assert_eq!(steered, clarp_actor::Steered::Done);
    // Its tool has not said yet that it read it: the queue refuses to let it go, and it is the
    // running turn that has it.
    let took = desk.tries_to_take_back(&["wish"]);
    assert_eq!((took.out.len(), took.in_work), (0, Some(TurnId(1))));
    assert_eq!(took.refused, None);
}

#[test]
fn the_running_turn_is_stopped_only_if_it_is_the_one_that_was_meant() {
    let mut desk = Desk::at_work();
    let takes_over = |desk: &mut Desk, running| {
        let now = desk.tick();
        let taken = desk
            .actor
            .take_over_first(TurnId(running), FRONT_DESK, now)
            .unwrap();
        taken.0
    };
    assert_eq!(takes_over(&mut desk, 1), TakenOver::NotWaiting);
    desk.finishes();
    desk.hands_over("second");
    desk.hands_over("third");
    assert_eq!(desk.actor.live_turn(), Some(TurnId(2)));
    assert_eq!(takes_over(&mut desk, 1), TakenOver::NoTurn);
    assert!(!desk.actor.status().live.unwrap().stopping);
    let seen = desk.as_seen();
    assert_eq!(takes_over(&mut desk, 2), TakenOver::Done);
    assert!(desk.actor.status().live.unwrap().stopping);
    assert_eq!(
        desk.update("director-progress-2-a", &seen),
        Progress::Stale("turn_stopping")
    );
}
