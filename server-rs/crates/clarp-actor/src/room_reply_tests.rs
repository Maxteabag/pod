#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::sync::Arc;

use clarp_backend::claude::Claude;
use clarp_kernel::agent::{AgentEvent, Command};
use clarp_kernel::conversation::{Entry, Message, Reply, TurnEnd};
use clarp_kernel::journal::kind;
use clarp_kernel::recovery;
use clarp_kernel::steering::Join;
use clarp_kernel::turn::{Admission, Origin, RunOutcome, TurnId, Wait};
use clarp_ports::log::{LogEngine, NewItem};
use serde_json::json;

use crate::{Action, Actor, Outputs, Profile, RoomReply};

fn test_profile(tag: &str) -> Profile {
    let dir = std::env::temp_dir().join(format!("clarp-room-reply-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Profile {
        agent_id: "a1".to_string(),
        session: "agent-alice".to_string(),
        conversation_id: "conv-1".to_string(),
        dir: dir.clone(),
        run_dir: dir.join("run"),
        cwd: dir,
        model: None,
        effort: None,
        told: None,
        tool_env: Vec::new(),
        stop_grace_ms: 1_000,
        keep_spools: false,
        accounts: recovery::Accounts::default(),
        epoch: "e1".to_string(),
        hides_coordination: false,
    }
}

fn test_actor(tag: &str) -> Actor {
    let engine = clarp_store_mem::MemEngine::new();
    open_at(
        &engine,
        Path::new("/agents/room-reply"),
        &test_profile(tag),
        "e1",
        1_000,
    )
    .0
}

fn open_at(
    engine: &clarp_store_mem::MemEngine,
    path: &Path,
    profile: &Profile,
    epoch: &str,
    at: i64,
) -> (Actor, Outputs) {
    let mut p = profile.clone();
    p.epoch = epoch.to_string();
    let log = engine
        .open(path, clarp_codec::standard_set("zstd").unwrap())
        .unwrap();
    Actor::open(p, Arc::new(Claude::new()), log, at).unwrap()
}

fn turn_end(turn: u64, status: &str, closes: &str, ended_at_ms: i64) -> Entry {
    let end: TurnEnd = serde_json::from_value(json!({
        "id": format!("t-{turn}"),
        "turn": turn,
        "closes": closes,
        "status": status,
        "ended_at_ms": ended_at_ms,
        "tool_count": 0,
    }))
    .unwrap();
    Entry::TurnEnd(end)
}

fn room_msg(id: &str) -> Message {
    Message {
        id: id.to_string(),
        text: "Bob asks something".to_string(),
        origin: Origin::Trigger {
            name: "automation".to_string(),
        },
        unminted: true,
        ..Message::default()
    }
}

fn room_msg_epoch(id: &str, epoch: &str) -> Message {
    let mut msg = room_msg(id);
    msg.host_epoch = Some(epoch.to_string());
    msg
}

fn owner_msg(id: &str, text: &str) -> Message {
    Message {
        id: id.to_string(),
        text: text.to_string(),
        origin: Origin::User,
        in_person: true,
        ..Message::default()
    }
}

fn append_entry(actor: &mut Actor, entry: &Entry, at: i64) {
    let item = entry.to_item(at).unwrap();
    let mut batch = actor.recorder.batch();
    batch.item(item);
    batch.commit().unwrap();
}

fn append_joined(actor: &mut Actor, joined_turn: TurnId, into: TurnId, at: i64) {
    let event = AgentEvent::Joined {
        turn: joined_turn,
        join: Join {
            into,
            uuid: format!("uuid-{}", joined_turn.0),
            recovery: None,
            together: false,
        },
    };
    let item = NewItem::new(kind::AGENT_EVENT, at, serde_json::to_vec(&event).unwrap())
        .in_turn(joined_turn.0);
    let mut batch = actor.recorder.batch();
    batch.item(item);
    batch.commit().unwrap();
}

fn park_for_account(actor: &mut Actor, turn: TurnId, at: i64) {
    let mut batch = actor.recorder.batch();
    batch
        .command(
            Command::TurnParked {
                turn,
                wait: Wait::account(at + 60_000),
                kind: "usage_limit".to_string(),
                reason: "usage limit".to_string(),
            },
            at,
        )
        .unwrap();
    batch.commit().unwrap();
}

fn launches(out: &Outputs) -> Vec<TurnId> {
    out.actions
        .iter()
        .filter_map(|action| match action {
            Action::Launch(order) => Some(order.turn),
            _ => None,
        })
        .collect()
}

fn launch_prompts(out: &Outputs) -> Vec<(TurnId, String)> {
    out.actions
        .iter()
        .filter_map(|action| match action {
            Action::Launch(order) => {
                let prompt = std::fs::read_to_string(&order.stdin_file).unwrap_or_default();
                Some((order.turn, prompt))
            }
            _ => None,
        })
        .collect()
}

fn steer_owner_into_and_park(
    actor: &mut Actor,
    bob_turn: TurnId,
    owner_id: &str,
    owner_text: &str,
    at: i64,
) {
    let (owner_sent, _) = actor
        .send(&owner_msg(owner_id, owner_text), Admission::Queue, at)
        .unwrap();
    let owner_turn = owner_sent.turn.unwrap();
    let mut batch = actor.recorder.batch();
    batch
        .command(Command::TurnStarted { turn: bob_turn }, at + 5)
        .unwrap();
    batch
        .command(
            Command::Join {
                turn: owner_turn,
                join: Join {
                    into: bob_turn,
                    uuid: format!("steer-{owner_id}"),
                    recovery: None,
                    together: false,
                },
            },
            at + 10,
        )
        .unwrap();
    batch
        .command(Command::JoinRead { turn: owner_turn }, at + 15)
        .unwrap();
    batch
        .command(
            Command::TurnParked {
                turn: bob_turn,
                wait: Wait::account(at + 60_000),
                kind: "usage_limit".to_string(),
                reason: "usage limit".to_string(),
            },
            at + 20,
        )
        .unwrap();
    batch.commit().unwrap();
}

#[test]
fn clean_completed_turn_returns_clean_reply() {
    let mut actor = test_actor("clean");
    let (sent, _) = actor
        .send(&room_msg("u-room-1"), Admission::Background, 10)
        .unwrap();
    let turn = sent.turn.unwrap().0;
    let reply = Entry::Reply(Reply {
        id: "r-1".to_string(),
        turn,
        text: "Answer for Bob".to_string(),
        ..Reply::default()
    });
    append_entry(&mut actor, &reply, 20);
    let end = turn_end(turn, "completed", "r-1", 30);
    append_entry(&mut actor, &end, 30);

    assert_eq!(
        actor.room_reply("u-room-1").unwrap(),
        RoomReply::Clean("Answer for Bob".to_string())
    );
}

#[test]
fn steered_owner_message_never_leaks_private_answer_into_room() {
    let mut actor = test_actor("steer-no-reply");
    let (sent, _) = actor
        .send(&room_msg("u-room-2"), Admission::Background, 10)
        .unwrap();
    let turn = sent.turn.unwrap();

    let tool_reply = Entry::Reply(Reply {
        id: "r-tool".to_string(),
        turn: turn.0,
        text: "Checking files...".to_string(),
        tools: vec!["tc-1".to_string()],
        ..Reply::default()
    });
    append_entry(&mut actor, &tool_reply, 15);
    append_joined(&mut actor, TurnId(2), turn, 25);

    let private_reply = Entry::Reply(Reply {
        id: "r-private".to_string(),
        turn: turn.0,
        text: "Your doctor wrote your lab results are private.".to_string(),
        ..Reply::default()
    });
    append_entry(&mut actor, &private_reply, 30);
    let end = turn_end(turn.0, "completed", "r-private", 40);
    append_entry(&mut actor, &end, 40);

    assert_eq!(
        actor.room_reply("u-room-2").unwrap(),
        RoomReply::Joined { before_other: None }
    );
}

#[test]
fn steered_owner_message_preserves_clean_reply_written_before_join() {
    let mut actor = test_actor("steer-prior-reply");
    let (sent, _) = actor
        .send(&room_msg("u-room-3"), Admission::Background, 10)
        .unwrap();
    let turn = sent.turn.unwrap();

    let pre_reply = Entry::Reply(Reply {
        id: "r-bob".to_string(),
        turn: turn.0,
        text: "Safe answer for Bob".to_string(),
        ..Reply::default()
    });
    append_entry(&mut actor, &pre_reply, 15);
    append_joined(&mut actor, TurnId(2), turn, 25);

    let private_reply = Entry::Reply(Reply {
        id: "r-private-2".to_string(),
        turn: turn.0,
        text: "Doctor note secret".to_string(),
        ..Reply::default()
    });
    append_entry(&mut actor, &private_reply, 30);
    let end = turn_end(turn.0, "completed", "r-private-2", 40);
    append_entry(&mut actor, &end, 40);

    assert_eq!(
        actor.room_reply("u-room-3").unwrap(),
        RoomReply::Joined {
            before_other: Some("Safe answer for Bob".to_string()),
        }
    );
}

#[test]
fn interrupted_and_waiting_turns_report_status_and_turn_id() {
    let mut actor = test_actor("interrupted");
    let (first, _) = actor
        .send(&room_msg("u-room-4"), Admission::Background, 10)
        .unwrap();
    let turn1 = first.turn.unwrap();
    let (second, _) = actor
        .send(&room_msg("u-room-5"), Admission::Background, 15)
        .unwrap();
    let turn2 = second.turn.unwrap();
    assert_eq!(actor.waiting_turn_for("u-room-5").unwrap(), Some(turn2));
    assert_eq!(
        actor.room_reply("u-room-5").unwrap(),
        RoomReply::Waits(turn2)
    );
    let end = turn_end(turn1.0, "interrupted", "", 25);
    append_entry(&mut actor, &end, 25);
    assert_eq!(
        actor.room_reply("u-room-4").unwrap(),
        RoomReply::Interrupted {
            status: "interrupted".to_string(),
            detail: String::new(),
        }
    );
}

#[test]
fn reopening_actor_withdraws_queued_org_room_turn_and_notes_owner() {
    let engine = clarp_store_mem::MemEngine::new();
    let path = Path::new("/agents/room-restart");
    let profile = test_profile("restart");
    let (mut actor, _) = open_at(&engine, path, &profile, "e1", 1_000);

    // Owner turn is running; teammate full-access room message waits behind it.
    actor
        .send(
            &owner_msg("u-owner-busy", "Working..."),
            Admission::Background,
            1_010,
        )
        .unwrap();
    actor
        .send(
            &room_msg_epoch("u-org-room-abc", "e1"),
            Admission::Background,
            1_020,
        )
        .unwrap();
    assert!(actor.waiting_turn_for("u-org-room-abc").unwrap().is_some());
    drop(actor);

    // Same-epoch reopen (dormant wake): Host waiter is still alive, so turn stays queued.
    let (same_epoch, _) = open_at(&engine, path, &profile, "e1", 1_500);
    assert!(
        same_epoch
            .waiting_turn_for("u-org-room-abc")
            .unwrap()
            .is_some()
    );
    drop(same_epoch);

    // Simulated Host restart: reopen actor on the same log under a new Host epoch.
    let (reopened, _) = open_at(&engine, path, &profile, "e2", 2_000);
    assert_eq!(reopened.waiting_turn_for("u-org-room-abc").unwrap(), None);
    assert_eq!(
        reopened.room_reply("u-org-room-abc").unwrap(),
        RoomReply::Gone
    );
    let note = reopened
        .recorder
        .log()
        .find("said:org-room-abc")
        .unwrap()
        .expect("restart note written");
    let Some(Entry::Notice(notice)) = Entry::from_item(&note).unwrap() else {
        panic!("expected notice");
    };
    assert_eq!(
        notice.said.as_ref().unwrap()["key"],
        json!("org.room_not_posted")
    );
    assert_eq!(
        notice.said.as_ref().unwrap()["params"]["reason"],
        json!("restart")
    );
}

#[test]
fn parked_org_room_turn_cancelled_on_withdraw_and_account_back_never_relaunches() {
    let mut actor = test_actor("parked-same-host");
    let (sent, first_out) = actor
        .send(
            &room_msg_epoch("u-org-room-parked", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let turn = sent.turn.unwrap();
    assert_eq!(launches(&first_out), vec![turn]);
    park_for_account(&mut actor, turn, 1_020);

    let (was, cancel_out) = actor
        .withdraw_message("u-org-room-parked", None, "org-room", 1_050)
        .unwrap();
    assert!(was);
    assert!(launches(&cancel_out).is_empty());
    assert!(actor.status().live.is_none());
    assert!(!actor.status().paused);

    // Account returns: Bob's cancelled turn must not launch a second time.
    let retry_out = actor.login_changed(1_060).unwrap();
    assert!(launches(&retry_out).is_empty());

    // Owner's next message runs immediately without being held.
    let (owner_sent, owner_out) = actor
        .send(&owner_msg("u-owner-next", "Hi"), Admission::Queue, 1_070)
        .unwrap();
    assert_eq!(launches(&owner_out), vec![owner_sent.turn.unwrap()]);
}

#[test]
fn reopening_parked_org_room_turn_cancels_and_account_back_never_relaunches() {
    let engine = clarp_store_mem::MemEngine::new();
    let path = Path::new("/agents/room-parked-restart");
    let profile = test_profile("parked-restart");
    let (mut actor, _) = open_at(&engine, path, &profile, "e1", 1_000);

    let (sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-parked2", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    park_for_account(&mut actor, sent.turn.unwrap(), 1_020);
    drop(actor);

    let (mut reopened, open_out) = open_at(&engine, path, &profile, "e2", 2_000);
    assert!(launches(&open_out).is_empty());
    assert!(reopened.status().live.is_none());
    assert!(!reopened.status().paused);
    assert!(
        reopened
            .recorder
            .log()
            .find("said:org-room-parked2")
            .unwrap()
            .is_some()
    );

    // Account returns after restart: zero relaunches of Bob's turn.
    let retry_out = reopened.login_changed(2_050).unwrap();
    assert!(launches(&retry_out).is_empty());

    // Owner's next message launches cleanly.
    let (owner_sent, owner_out) = reopened
        .send(&owner_msg("u-owner-after", "Go"), Admission::Queue, 2_060)
        .unwrap();
    assert_eq!(launches(&owner_out), vec![owner_sent.turn.unwrap()]);
}

#[test]
fn reopening_unlaunched_starting_org_room_turn_cancels_with_no_launch() {
    let engine = clarp_store_mem::MemEngine::new();
    let path = Path::new("/agents/room-starting-restart");
    let profile = test_profile("starting-restart");
    let (mut actor, _) = open_at(&engine, path, &profile, "e1", 1_000);

    // Enters Turn::Starting; no spool file is written on disk.
    actor
        .send(
            &room_msg_epoch("u-org-room-starting", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    assert!(actor.status().live.is_some());
    drop(actor);

    let (reopened, open_out) = open_at(&engine, path, &profile, "e2", 2_000);
    assert!(
        launches(&open_out).is_empty(),
        "unlaunched Starting org-room turn must not launch on reopen"
    );
    assert!(reopened.status().live.is_none());
    assert!(!reopened.status().paused);
    assert!(
        reopened
            .recorder
            .log()
            .find("said:org-room-starting")
            .unwrap()
            .is_some()
    );
}

#[test]
fn reopening_multiple_waiting_org_room_turns_before_owner_emits_single_owner_launch() {
    let engine = clarp_store_mem::MemEngine::new();
    let path = Path::new("/agents/room-multi-waiting");
    let profile = test_profile("multi-waiting");
    let (mut actor, _) = open_at(&engine, path, &profile, "e1", 1_000);

    // Hold transit so no turn starts live and [bob1, bob2, owner] all wait in the mailbox.
    actor.hold_for_transit(true, 1_005).unwrap();
    actor
        .send(
            &room_msg_epoch("u-org-room-b1", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    actor
        .send(
            &room_msg_epoch("u-org-room-b2", "e1"),
            Admission::Background,
            1_020,
        )
        .unwrap();
    let (owner_sent, _) = actor
        .send(&owner_msg("u-owner-third", "Mine"), Admission::Queue, 1_030)
        .unwrap();
    let owner_turn = owner_sent.turn.unwrap();
    assert!(actor.status().live.is_none());
    drop(actor);

    // Reopen under a new Host epoch: both of Bob's are withdrawn without launching anything yet.
    let (mut reopened, open_out) = open_at(&engine, path, &profile, "e2", 2_000);
    assert!(launches(&open_out).is_empty());
    assert_eq!(reopened.waiting_turn_for("u-org-room-b1").unwrap(), None);
    assert_eq!(reopened.waiting_turn_for("u-org-room-b2").unwrap(), None);
    assert_eq!(
        reopened.waiting_turn_for("u-owner-third").unwrap(),
        Some(owner_turn)
    );
    assert!(
        reopened
            .recorder
            .log()
            .find("said:org-room-b1")
            .unwrap()
            .is_some()
    );
    assert!(
        reopened
            .recorder
            .log()
            .find("said:org-room-b2")
            .unwrap()
            .is_some()
    );

    // Releasing transit emits exactly one Launch, for the owner's turn.
    let run_out = reopened.hold_for_transit(false, 2_010).unwrap();
    assert_eq!(launches(&run_out), vec![owner_turn]);
}

#[test]
fn withdraw_message_cancels_held_starting_turn_without_pausing() {
    let mut actor = test_actor("held-starting");
    let (sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-held", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let turn = sent.turn.unwrap();
    actor.held_for_an_account(true, 1_020);

    let (was, _) = actor
        .withdraw_message("u-org-room-held", Some(turn), "org-room", 1_050)
        .unwrap();
    assert!(was);
    assert!(actor.status().live.is_none());
    assert!(!actor.status().paused);

    let (owner_sent, owner_out) = actor
        .send(&owner_msg("u-owner-go", "Run"), Admission::Queue, 1_060)
        .unwrap();
    assert_eq!(launches(&owner_out), vec![owner_sent.turn.unwrap()]);
}

#[test]
fn parked_org_room_turn_with_steered_owner_message_requeues_only_owner_on_withdraw() {
    let mut actor = test_actor("parked-steered-same-host");
    let (bob_sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-steer-park", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let bob_turn = bob_sent.turn.unwrap();
    steer_owner_into_and_park(
        &mut actor,
        bob_turn,
        "u-owner-steered-1",
        "Private doctor follow-up",
        1_020,
    );
    // Owner writes a correction while the room turn is parked: earlier M1 must still precede M2.
    actor
        .send(
            &owner_msg("u-owner-waiting-2", "Never mind, do X instead"),
            Admission::Queue,
            1_045,
        )
        .unwrap();

    let (was, cancel_out) = actor
        .withdraw_message("u-org-room-steer-park", None, "org-room", 1_050)
        .unwrap();
    assert!(was);
    assert!(!actor.status().paused);

    let started = launch_prompts(&cancel_out);
    assert_eq!(started.len(), 1);
    assert_ne!(started[0].0, bob_turn);
    assert!(started[0].1.contains("Private doctor follow-up"));
    assert!(!started[0].1.contains("Never mind, do X instead"));
    assert!(!started[0].1.contains("Bob asks something"));
    assert!(
        actor
            .waiting_turn_for("u-owner-waiting-2")
            .unwrap()
            .is_some()
    );

    // After M1 finishes, M2 runs next in order without Bob's words.
    let ended = Command::TurnEnded {
        turn: started[0].0,
        outcome: RunOutcome::Completed,
    };
    let effects = actor.recorder.handle(ended, 1_055).unwrap();
    let mut next_out = Outputs::default();
    actor.carry_out(effects, &mut next_out, 1_055).unwrap();
    let next = launch_prompts(&next_out);
    assert_eq!(next.len(), 1);
    assert!(next[0].1.contains("Never mind, do X instead"));
    assert!(!next[0].1.contains("Bob asks something"));

    let retry_out = actor.login_changed(1_060).unwrap();
    assert!(launches(&retry_out).is_empty());
}

#[path = "room_reply_cut_short_tests.rs"]
mod cut_short;

#[test]
fn reopening_parked_org_room_turn_with_steered_owner_message_requeues_only_owner() {
    let engine = clarp_store_mem::MemEngine::new();
    let path = Path::new("/agents/room-steer-park-restart");
    let profile = test_profile("parked-steered-restart");
    let (mut actor, _) = open_at(&engine, path, &profile, "e1", 1_000);

    let (bob_sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-steer-restart", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let bob_turn = bob_sent.turn.unwrap();
    steer_owner_into_and_park(
        &mut actor,
        bob_turn,
        "u-owner-steered-2",
        "Private tax question",
        1_020,
    );
    drop(actor);

    let (mut reopened, open_out) = open_at(&engine, path, &profile, "e2", 2_000);
    assert!(launches(&open_out).is_empty());
    assert!(reopened.status().live.is_none());
    assert!(!reopened.status().paused);

    let note = reopened
        .recorder
        .log()
        .find("said:org-room-steer-restart")
        .unwrap()
        .expect("restart note written");
    let Some(Entry::Notice(notice)) = Entry::from_item(&note).unwrap() else {
        panic!("expected notice");
    };
    assert!(
        notice.text.contains("did not go on"),
        "parked turn after attempt 1 should say did not go on: {}",
        notice.text
    );

    // Releasing transit launches ONLY the owner's steered message, without Bob's words.
    let run_out = reopened.hold_for_transit(false, 2_010).unwrap();
    let started = launch_prompts(&run_out);
    assert_eq!(started.len(), 1);
    assert_ne!(started[0].0, bob_turn);
    assert!(started[0].1.contains("Private tax question"));
    assert!(!started[0].1.contains("Bob asks something"));

    let retry_out = reopened.login_changed(2_020).unwrap();
    assert!(launches(&retry_out).is_empty());
}

#[test]
fn held_second_attempt_starting_turn_with_steered_owner_message_requeues_only_owner() {
    let mut actor = test_actor("held-second-attempt");
    let (bob_sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-attempt2", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let bob_turn = bob_sent.turn.unwrap();
    steer_owner_into_and_park(
        &mut actor,
        bob_turn,
        "u-owner-steered-3",
        "Private legal question",
        1_020,
    );

    // Retry puts Bob's turn into attempt 2 Turn::Starting while held for an account.
    let _ = actor.login_changed(1_050).unwrap();
    actor.held_for_an_account(true, 1_055);

    let (was, cancel_out) = actor
        .withdraw_message("u-org-room-attempt2", Some(bob_turn), "org-room", 1_060)
        .unwrap();
    assert!(was);
    assert!(!actor.status().paused);
    let started = launch_prompts(&cancel_out);
    assert_eq!(started.len(), 1);
    assert_ne!(started[0].0, bob_turn);
    assert!(started[0].1.contains("Private legal question"));
    assert!(!started[0].1.contains("Bob asks something"));
}
