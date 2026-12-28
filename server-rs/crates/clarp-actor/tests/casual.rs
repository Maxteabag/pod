//! The front desk of a chat at the agent: what it says of the running work is written only while
//! it is true, what the user takes back leaves the queue in one step, with a plain answer about
//! what could not, and no word of the user's is lost, also when the Host goes away.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clarp_actor::conversation::Which;
use clarp_actor::fork::FORK_ENV;
use clarp_actor::{
    Action, Actor, AsSeen, DeskReply, Marks, Outputs, Profile, Progress, TakenOver, TookBack,
};
use clarp_backend::claude::Claude;
use clarp_codec::standard_set;
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk::{reply_id, work_id};
use clarp_kernel::journal::kind;
use clarp_kernel::turn::{Admission, FRONT_DESK, Origin, TurnId};
use clarp_ports::log::{LogEngine, NewItem};
use clarp_spool::{Entry as Line, Record, ShimEvent, SpoolWriter};
use clarp_store_mem::MemEngine;
use serde_json::{Value, json};

static DESKS: AtomicU64 = AtomicU64::new(0);

/// An agent of the user's, and the shim that runs its newest turn.
struct Desk {
    root: PathBuf,
    engine: MemEngine,
    profile: Profile,
    actor: Actor,
    shim: Option<SpoolWriter>,
    /// What the newest turn was asked.
    prompt: String,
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
            model: Some("synthetic-model".to_string()),
            effort: Some("medium".to_string()),
            told: None,
            tool_env: Vec::new(),
            stop_grace_ms: 3_000,
            keep_spools: true,
            accounts: clarp_kernel::recovery::Accounts::None,
            epoch: "epoch-test".to_string(),
            hides_coordination: false,
        };
        let engine = MemEngine::new();
        let log = engine
            .open(&profile.dir, standard_set("zstd").unwrap())
            .unwrap();
        let claude = Arc::new(Claude::new());
        let (actor, _) = Actor::open(profile.clone(), claude, log, 1_000).unwrap();
        let mut desk = Self {
            root,
            engine,
            profile,
            actor,
            shim: None,
            prompt: String::new(),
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
                self.prompt = std::fs::read_to_string(&order.stdin_file).unwrap();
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

    /// The agent is opened again, by the Host whose run has this name.
    fn reopens(&mut self, epoch: &str) {
        self.profile.epoch = epoch.to_string();
        let codecs = standard_set("zstd").unwrap();
        let log = self.engine.open(&self.profile.dir, codecs).unwrap();
        let claude = Arc::new(Claude::new());
        let now = self.tick();
        let (actor, out) = Actor::open(self.profile.clone(), claude, log, now).unwrap();
        self.actor = actor;
        self.carry_out(out);
    }

    /// The user writes while the front desk serves the chat.
    fn user_writes(&mut self, id: &str, text: &str) {
        let words = Message {
            id: id.into(),
            text: text.into(),
            ..Message::default()
        };
        let now = self.tick();
        let admitted = self.actor.admit_casual_message(&words, false, now).unwrap();
        assert!(admitted.unwrap().0);
    }

    fn answers(&mut self, id: &str, text: &str, decides: &[&str], beside: Option<u64>) -> Progress {
        let said = DeskReply {
            id: reply_id(id),
            text: text.into(),
            decides: decides.iter().map(|id| (*id).to_owned()).collect(),
            beside: beside.map(TurnId),
            ..DeskReply::default()
        };
        let now = self.tick();
        self.actor.desk_reply(&said, now).unwrap().0
    }

    fn waiting(&self) -> Vec<(String, String)> {
        let queue = self.actor.queue().unwrap();
        let of = |item: clarp_actor::Waiting| (item.message_id, item.text);
        queue.into_iter().map(of).collect()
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
        let marks = Marks {
            user_word: true,
            wait_for_turn: true,
            ..Marks::default()
        };
        let now = self.tick();
        let sent = self
            .actor
            .send_marked(&message, Admission::Queue, None, &marks, now);
        self.carry_out(sent.unwrap().unwrap().1);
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
    desk.user_writes("u-stop", "stop that");
    assert_eq!(
        desk.update("director-progress-1-c", &seen),
        Progress::Stale("newer_visible_message")
    );
    let seen = desk.as_seen();
    assert_eq!(desk.answers("u-stop", "Ok.", &[], None), Progress::Said);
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

#[test]
fn an_answer_beside_a_turn_is_said_only_while_it_runs_and_to_the_users_last_words() {
    let mut desk = Desk::at_work();
    desk.user_writes("u-1", "is it read-only?");
    desk.user_writes("u-2", "the export I mean");
    let stale = |why| Progress::Stale(why);
    assert_eq!(
        desk.answers("u-1", "Yes.", &["u-1"], Some(1)),
        stale("newer_visible_message"),
        "it knows nothing of what they said last"
    );
    let both = ["u-1", "u-2"];
    assert_eq!(desk.answers("u-2", "Yes.", &both, Some(1)), Progress::Said);

    desk.user_writes("u-3", "and the import?");
    desk.finishes();
    let late = desk.answers("u-3", "That too.", &["u-3"], Some(1));
    assert_eq!(late, stale("turn_ended"), "the worker is free to answer");
    // It was not said, so it is not dealt with.
    desk.reopens("epoch-next");
    assert_eq!(desk.actor.live_turn(), Some(TurnId(2)));
    assert!(desk.prompt.contains("and the import?"), "{}", desk.prompt);
}

#[test]
fn an_answer_is_not_said_below_words_it_knows_nothing_of() {
    let mut desk = Desk::at_work();
    let says = |desk: &mut Desk, id: &str, seen: u64| {
        let said = DeskReply {
            id: reply_id(id),
            text: "Not yet.".into(),
            decides: vec![id.to_owned()],
            beside: Some(TurnId(1)),
            seen: Some(seen),
            ..DeskReply::default()
        };
        let now = desk.tick();
        desk.actor.desk_reply(&said, now).unwrap().0
    };
    desk.user_writes("u-1", "is it done?");
    let seen = desk.as_seen().head_revision;
    let now = desk.tick();
    let noted = desk.actor.leave_note(1, "note-a1-1", "It is done.", now);
    noted.unwrap();
    let stale = Progress::Stale("newer_visible_reply");
    assert_eq!(says(&mut desk, "u-1", seen), stale, "the worker told them");
    assert_eq!(desk.actor.undecided(), ["u-1"], "it is judged again");

    let seen = desk.as_seen().head_revision;
    let update = desk.answers("progress-1-2", "Half of it is done.", &[], None);
    assert_eq!(update, Progress::Said);
    assert_eq!(says(&mut desk, "u-1", seen), stale, "the front desk did");
    let seen = desk.as_seen().head_revision;
    assert_eq!(says(&mut desk, "u-1", seen), Progress::Said);
}

#[test]
fn what_is_said_of_a_stop_comes_before_the_worker_is_over_with_it_or_not_at_all() {
    let mut desk = Desk::at_work();
    desk.user_writes("u-1", "oops, stop");
    desk.finishes();
    desk.hands_over("u-1");
    let says = |desk: &mut Desk, id: &str| {
        let said = DeskReply {
            id: id.into(),
            text: "It had ended already.".into(),
            ahead_of: vec!["u-1".into()],
            ..DeskReply::default()
        };
        let now = desk.tick();
        desk.actor.desk_reply(&said, now).unwrap().0
    };
    assert_eq!(says(&mut desk, "director-early"), Progress::Said);
    desk.finishes();
    let late = says(&mut desk, "director-late");
    assert_eq!(late, Progress::Stale("over_meanwhile"));

    let mut desk = Desk::at_work();
    desk.user_writes("u-1", "oops, stop");
    desk.finishes();
    desk.hands_over("u-1");
    desk.writes(Line::Shim(ShimEvent::Exited {
        code: Some(1),
        signal: None,
    }));
    let late = says(&mut desk, "director-late");
    let failed = Progress::Stale("over_meanwhile");
    assert_eq!(late, failed, "nobody is at work on it any more");
}

#[test]
fn what_nobody_had_decided_about_when_the_host_went_is_the_workers_in_the_order_it_was_sent() {
    let mut desk = Desk::at_work();
    for (id, text) in [("u-1", "why?"), ("u-2", "no: blue"), ("u-3", "and larger")] {
        desk.user_writes(id, text);
    }
    assert_eq!(
        desk.answers("u-1", "The sale.", &["u-1"], None),
        Progress::Said
    );
    desk.reopens("epoch-test");
    assert_eq!(desk.waiting(), [], "its front desk still has them");
    desk.hands_over("u-2");
    assert_eq!(desk.actor.undecided(), ["u-3"], "that settles it");
    desk.reopens("epoch-next");
    let ids =
        |desk: &Desk| -> Vec<String> { desk.waiting().into_iter().map(|(id, _)| id).collect() };
    assert_eq!(ids(&desk), [work_id("u-2"), work_id("u-3")]);
    desk.reopens("epoch-after-that");
    assert_eq!(ids(&desk), [work_id("u-2"), work_id("u-3")], "once");

    desk.finishes();
    assert_eq!(desk.waiting(), [], "one turn reads both");
    assert!(desk.prompt.contains("and larger"), "{}", desk.prompt);
}

#[test]
fn messages_for_a_worker_that_does_nothing_are_one_turns() {
    let mut desk = Desk::at_work();
    desk.user_writes("u-1", "the job broke");
    desk.user_writes("u-2", "what happened?");
    desk.finishes();
    assert_eq!(desk.actor.live_turn(), None);
    desk.reopens("epoch-next");
    assert_eq!(desk.waiting(), []);
    let at = |desk: &Desk, words: &str| desk.prompt.rfind(words).unwrap();
    assert!(at(&desk, "the job broke") < at(&desk, "what happened?"));
    desk.finishes();

    let words = [
        ("u-3", "how large?"),
        ("u-4", "make it blue"),
        ("u-5", "and larger"),
    ];
    let messages = words.map(|(id, text)| {
        desk.user_writes(id, text);
        Message {
            id: id.into(),
            text: text.into(),
            ..Message::default()
        }
    });
    desk.answers("u-3", "Two metres.", &["u-3"], None);
    let now = desk.tick();
    let (done, out) = desk.actor.hand_over_together(&messages, now).unwrap();
    desk.carry_out(out);
    assert!(done && at(&desk, "make it blue") < at(&desk, "and larger"));
    let answered = desk.actor.became_of("u-3").unwrap();
    assert_eq!(answered, None, "it was answered, and is not asked again");
    let again = desk.actor.hand_over_together(&messages, now).unwrap();
    assert!(!again.0, "a turn runs");
}

#[test]
fn undecided_messages_go_with_the_queue_when_the_agent_moves_or_starts_again() {
    let mut desk = Desk::at_work();
    desk.user_writes("u-1", "make it blue");
    let to = clarp_kernel::agent_moves::Target {
        host: "another".into(),
        id: "a2".into(),
    };
    let now = desk.tick();
    desk.actor.set_move(Some(to), None, now).unwrap();
    assert!(desk.actor.undecided().is_empty());
    assert_eq!(desk.waiting()[0].0, work_id("u-1"));
    // An answer that was on its way is not said as well.
    let late = desk.answers("u-1", "Blue it is.", &["u-1"], Some(1));
    assert_eq!(late, Progress::Stale("handed_over_meanwhile"));

    let mut desk = Desk::at_work();
    desk.user_writes("u-1", "make it blue");
    desk.finishes();
    let now = desk.tick();
    let (begun, out) = desk.actor.start_again(now).unwrap();
    desk.carry_out(out);
    assert!(begun && desk.prompt.contains("make it blue"));
    let page = desk.actor.tail(10).unwrap();
    let ids: Vec<&str> = page.entries.iter().map(|row| row.entry.id()).collect();
    assert!(ids.contains(&"u-1"), "their own words are in it: {ids:?}");
}

/// The record an older Host kept of a fork that answered beside the agent's own turn.
#[test]
fn what_an_older_hosts_fork_left_is_told_and_what_it_did_not_answer_is_the_agents() {
    let mut desk = Desk::at_work();
    let mut log = desk
        .engine
        .open(&desk.profile.dir, standard_set("zstd").unwrap())
        .unwrap();
    let (mut asked, mut rows) = (Vec::new(), Vec::new());
    for (turn, id, text, stage, replied) in [
        (
            7,
            "u-1",
            "is it read-only?",
            "answered",
            "Yes, only for reading.",
        ),
        (8, "u-2", "then use option B", "running", ""),
    ] {
        let words = Message {
            id: id.into(),
            text: text.into(),
            ..Message::default()
        };
        let waited = serde_json::to_vec(&words).unwrap();
        let waited = NewItem::new(kind::WAITING, 1_400, waited).in_turn(turn);
        let row = Entry::Message(words).to_item(1_500).unwrap().in_turn(turn);
        let session = NewItem::new(kind::FORK, 1_500, b"null".to_vec());
        // The record has where it waited; it entered the chat when the fork read it.
        let seq = log.append(&[waited]).unwrap();
        rows.extend([row, session.keyed(format!("fork-turn-{turn}"))]);
        asked.push(
            json!({"turn": turn, "message_seq": seq, "stage": stage, "read": true,
                          "replied": replied}),
        );
    }
    log.append(&rows).unwrap();
    let record = json!({"from": 1, "session": null, "asked": asked, "state": "open"});
    let record = NewItem::new(kind::FORK, 1_500, record.to_string().into_bytes());
    log.append(&[record.keyed(kind::FORK_LANE.to_owned())])
        .unwrap();
    drop(log);
    desk.reopens("epoch-next");
    let waits = || vec![(work_id("u-2"), "then use option B".to_owned())];
    assert_eq!(desk.waiting(), waits());
    desk.reopens("epoch-after-that");
    assert_eq!(desk.waiting(), waits(), "once");
    // An agent that is on another computer is still opened, and moves back.
    let to = clarp_kernel::agent_moves::Target {
        host: "another".into(),
        id: "a2".into(),
    };
    for to in [Some(to), None] {
        let now = desk.tick();
        desk.actor.set_move(to, None, now).unwrap();
        desk.reopens("epoch-moved");
    }
    assert_eq!(desk.waiting(), waits());
    desk.finishes();
    for words in [
        "is it read-only?",
        "in your name: Yes, only for reading.",
        "then use option B",
    ] {
        assert!(desk.prompt.contains(words), "{words} in {}", desk.prompt);
    }
}

#[test]
fn the_worker_is_told_long_words_whole() {
    let mut desk = Desk::at_work();
    let long = |what: &str| -> String { (0..4_000).map(|n| format!("{what}{n} ")).collect() };
    let (asked, answer) = (long("ask"), long("say"));
    assert!(asked.len() > 25_000 && answer.len() > 25_000);
    desk.user_writes("u-long", &asked);
    desk.answers("u-long", &answer, &["u-long"], Some(1));
    // Also far behind what is said since: no turn of the user's ever finished.
    for n in 0..700 {
        assert_eq!(
            desk.answers(&format!("progress-1-{n}"), "Going on.", &[], None),
            Progress::Said
        );
    }
    desk.writes(Line::Shim(ShimEvent::Exited {
        code: Some(1),
        signal: None,
    }));
    desk.hands_over("next");
    assert!(desk.prompt.contains(asked.trim()));
    assert!(desk.prompt.contains(answer.trim()));
}

#[test]
fn a_question_is_asked_of_a_copy_of_the_session_that_can_only_read_and_keeps_nothing() {
    let desk = Desk::at_work();
    let asked = desk.actor.reading("what now?".to_string(), true).unwrap();
    let args = &asked.launch.args;
    let after = |flag: &str| {
        let at = args.iter().position(|arg| arg == flag)?;
        args.get(at + 1).map(String::as_str)
    };
    assert!(asked.of_session);
    assert_eq!(after("--resume"), Some("s-1"));
    assert!(args.iter().any(|arg| arg == "--fork-session"), "{args:?}");
    assert!(args.iter().any(|arg| arg == "--no-session-persistence"));
    let settings = args.iter().find(|arg| arg.contains("PreToolUse")).unwrap();
    assert!(settings.contains("^(?!(Read|Glob|Grep)$)"), "{settings}");
    assert_eq!(after("--model"), Some("synthetic-model"));
    assert_eq!(after("--effort"), Some("medium"));
    let env = &asked.launch.env;
    assert!(env.contains(&(FORK_ENV.to_string(), "1".to_string())));

    // It is no turn of the agent's: the one that runs is untouched.
    assert_eq!(desk.actor.live_turn(), Some(TurnId(1)));
    let fresh = desk.actor.reading("what now?".to_string(), false).unwrap();
    assert!(!fresh.of_session);
    assert!(!fresh.launch.args.iter().any(|arg| arg == "--resume"));
}
