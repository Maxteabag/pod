//! A reply corrected in place before its user saw it: its row changes where it stands, every
//! version before is kept word for word, and it is refused as soon as the agent's own log says
//! that the user may know the reply.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clarp_actor::conversation::{Versioned, Which};
use clarp_actor::{Action, Actor, Correction, Outputs, Profile};
use clarp_backend::claude::Claude;
use clarp_codec::standard_set;
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::turn::{Admission, Origin, TurnId};
use clarp_ports::log::LogEngine;
use clarp_spool::{Entry as Line, Record, ShimEvent, SpoolWriter};
use clarp_store_mem::MemEngine;
use serde_json::{Value, json};

#[path = "edits/afterthoughts.rs"]
mod afterthoughts;

static CHATS: AtomicU64 = AtomicU64::new(0);

/// A chat of the user's with one agent.
struct Chat {
    root: PathBuf,
    engine: MemEngine,
    profile: Profile,
    actor: Actor,
    shim: Option<SpoolWriter>,
    prompts: Vec<String>,
    /// The arguments of each launch.
    launched: Vec<Vec<String>>,
    now_ms: i64,
}

impl Chat {
    fn new() -> Self {
        let n = CHATS.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("clarp-edits-{}-{n}", std::process::id()));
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
        let engine = MemEngine::new();
        let actor = open(&engine, &profile, 1_000);
        Self {
            root,
            engine,
            profile,
            actor,
            shim: None,
            prompts: Vec::new(),
            launched: Vec::new(),
            now_ms: 1_000,
        }
    }

    fn tick(&mut self) -> i64 {
        self.now_ms += 10;
        self.now_ms
    }

    fn carry_out(&mut self, out: Outputs) {
        for action in out.actions {
            if let Action::Launch(order) = action {
                let sent = std::fs::read_to_string(&order.stdin_file).unwrap();
                let sent: Value = serde_json::from_str(&sent).unwrap();
                let prompt = &sent["message"]["content"][0]["text"];
                self.prompts.push(prompt.as_str().unwrap().to_owned());
                self.launched.push(order.args.clone());
                self.shim = Some(SpoolWriter::create(&order.spool).unwrap());
                self.writes(Line::Shim(ShimEvent::Spawned { pid: 4_242 }));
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

    fn sends(&mut self, message: &Message) {
        let now = self.tick();
        let (_, out) = self.actor.send(message, Admission::Queue, now).unwrap();
        self.carry_out(out);
    }

    fn answers(&mut self, id: &str, text: &str) {
        let content = [json!({"type": "text", "text": text})];
        let message = json!({"id": format!("msg_{id}"), "role": "assistant", "content": content});
        self.says(json!({"type": "assistant", "message": message}));
        self.says(
            json!({"type": "result", "subtype": "success", "is_error": false,
            "result": text}),
        );
        self.writes(Line::Shim(ShimEvent::Exited {
            code: Some(0),
            signal: None,
        }));
        assert_eq!(self.actor.live_turn(), None);
    }

    /// Has the newest turn's reply read otherwise.
    fn edits(&mut self, turn: u64, reply: &str, text: &str, reason: &str) -> bool {
        let correction = Correction {
            reply: reply.to_owned(),
            text: text.to_owned(),
            reason: reason.to_owned(),
            for_agent: format!("ALONE: {reason}, in /srv/files"),
        };
        let now = self.tick();
        let (written, out) = self
            .actor
            .edit_reply(TurnId(turn), &correction, now)
            .unwrap();
        assert_eq!(out.changed.conversation, written);
        written
    }

    fn rows(&self) -> Vec<Versioned> {
        self.actor.tail_of(100, Which::All).unwrap().entries
    }

    fn row(&self, id: &str) -> Versioned {
        let mut rows = self.rows();
        rows.retain(|row| row.entry.id() == id);
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows.remove(0)
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn open(engine: &MemEngine, profile: &Profile, now_ms: i64) -> Actor {
    let log = engine
        .open(&profile.dir, standard_set("zstd").unwrap())
        .unwrap();
    let claude = Arc::new(Claude::new());
    Actor::open(profile.clone(), claude, log, now_ms).unwrap().0
}

fn asked(id: &str, text: &str) -> Message {
    Message {
        id: id.to_string(),
        text: text.to_string(),
        origin: Origin::User,
        ..Message::default()
    }
}

fn text(row: &Versioned) -> &str {
    match &row.entry {
        Entry::Reply(reply) => &reply.text,
        other => panic!("no reply: {other:?}"),
    }
}

#[test]
fn an_edited_reply_changes_where_it_stands_and_keeps_every_version_before_word_for_word() {
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    chat.answers("a", "One  file.\n");
    let before = chat.actor.correctable(TurnId(1)).unwrap().unwrap();
    let (rows, was) = (chat.rows(), chat.row(&before.id));
    assert!(was.edit.is_none());
    assert_eq!(text(&was), before.text);
    let head = chat.actor.after(0, 100).unwrap().head_revision;

    assert!(chat.edits(1, &before.id, " Two files. ", " counted again "));
    let row = chat.row(&before.id);
    assert_eq!(text(&row), "Two files.");
    let edit = row.edit.clone().unwrap();
    assert_eq!(edit.edited_at_ms, chat.now_ms);
    assert_eq!(edit.history.len(), 1);
    assert_eq!(edit.history[0].text, before.text);
    assert_eq!(edit.history[0].reason, "counted again");
    assert_eq!(edit.history[0].edited_at_ms, edit.edited_at_ms);

    // It is no row of its own, and the row stands where it stood, at the time it was said.
    let ids = |rows: &[Versioned]| -> Vec<String> {
        rows.iter().map(|row| row.entry.id().to_owned()).collect()
    };
    assert_eq!(ids(&chat.rows()), ids(&rows));
    assert_eq!(row.ts_ms, was.ts_ms);
    // A reader that had it all is given that row again, and nothing else.
    let newer = chat.actor.after(head, 100).unwrap();
    assert_eq!(ids(&newer.entries), [before.id.as_str()]);
    assert_eq!(text(&newer.entries[0]), "Two files.");
    assert!(row.revision > was.revision && newer.head_revision > head);

    // Edited once more: what was said first is still there.
    assert!(chat.edits(1, &before.id, "Three files.", "one was hidden"));
    let edit = chat.row(&before.id).edit.unwrap();
    let versions: Vec<&str> = edit.history.iter().map(|was| was.text.as_str()).collect();
    assert_eq!(versions, [before.text.as_str(), "Two files."]);
    assert_eq!(edit.history[0].reason, "counted again");
    assert_eq!(edit.history[1].reason, "one was hidden");

    // And after the Host went away.
    let row = chat.row(&before.id);
    chat.actor = open(&chat.engine, &chat.profile, chat.now_ms + 10);
    let again = chat.row(&before.id);
    assert_eq!((text(&again), &again.edit), ("Three files.", &row.edit));
}

#[test]
fn a_reply_is_not_edited_for_nothing_nor_for_another_turn_or_reply() {
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    assert_eq!(chat.actor.correctable(TurnId(1)).unwrap(), None, "it runs");
    chat.answers("a", "One file.");
    let reply = chat.actor.correctable(TurnId(1)).unwrap().unwrap().id;
    assert!(!chat.edits(1, &reply, "  ", "r"));
    assert!(!chat.edits(1, &reply, " One file. ", "r"));
    assert!(!chat.edits(1, "r-other", "Two files.", "r"));
    assert!(!chat.edits(2, &reply, "Two files.", "r"));
    assert!(chat.row(&reply).edit.is_none());
}

/// Whatever says that the user may know the reply leaves it as it was.
#[test]
fn a_reply_the_user_may_know_is_left_as_it_was() {
    // They wrote on, also where that waits or was answered since.
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    chat.answers("a", "One file.");
    let reply = chat.actor.correctable(TurnId(1)).unwrap().unwrap().id;
    chat.sends(&asked("u-2", "And folders?"));
    assert!(!chat.edits(1, &reply, "Two files.", "r"));
    chat.answers("b", "None.");
    assert!(!chat.edits(1, &reply, "Two files.", "r"));
    assert_eq!(text(&chat.row(&reply)), "One file.");
    // The newest one still may be.
    let newest = chat.actor.correctable(TurnId(2)).unwrap().unwrap();
    assert_eq!(newest.text, "None.");

    // It had words for the ear, which may have been heard.
    let mut chat = Chat::new();
    chat.sends(&Message {
        speak: true,
        ..asked("u-1", "How many files?")
    });
    chat.answers("a", "Counting. <speak>One file.</speak>");
    assert_eq!(chat.actor.correctable(TurnId(1)).unwrap(), None);

    // It was said in a call.
    let mut chat = Chat::new();
    chat.sends(&Message {
        call: Some("call-1".into()),
        ..asked("u-1", "How many files?")
    });
    chat.answers("a", "One file.");
    assert_eq!(chat.actor.correctable(TurnId(1)).unwrap(), None);

    // Another agent asked, not the user.
    let mut chat = Chat::new();
    chat.sends(&Message {
        origin: Origin::Agent {
            agent_id: "a2".into(),
        },
        ..asked("u-1", "How many files?")
    });
    chat.answers("a", "One file.");
    assert_eq!(chat.actor.correctable(TurnId(1)).unwrap(), None);
}

/// The tool's own record has the words it wrote: it is told what its user reads instead, once.
#[test]
fn the_agent_is_told_in_its_next_turn_how_its_reply_reads_now() {
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    chat.answers("a", "One file.");
    let reply = chat.actor.correctable(TurnId(1)).unwrap().unwrap().id;
    assert!(chat.edits(1, &reply, "Two files, a and b.", "counted again"));
    chat.sends(&asked("u-2", "Which is newer?"));
    chat.answers("b", "The second.");
    chat.sends(&asked("u-3", "Thanks."));
    chat.answers("c", "Gladly.");
    let told: Vec<bool> = chat
        .prompts
        .iter()
        .map(|prompt| prompt.contains("<clarp-afterthoughts>"))
        .collect();
    assert_eq!(told, [false, true, false], "{:?}", chat.prompts);
    for said in ["Two files, a and b.", "counted again", "Which is newer?"] {
        assert!(
            chat.prompts[1].contains(said),
            "{said}: {}",
            chat.prompts[1]
        );
    }
    // The user's own message is shown as they wrote it.
    let shown = chat.rows();
    assert!(shown.iter().any(|row| {
        matches!(&row.entry, Entry::Message(message) if message.text == "Which is newer?")
    }));
}
