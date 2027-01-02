use clarp_kernel::agent::Command;
use clarp_kernel::steering::Join;
use clarp_kernel::turn::{Admission, Origin};

use super::{owner_msg, room_msg_epoch, test_actor};
use crate::{GoesFirst, TakenOver};

#[test]
fn org_room_turn_making_way_for_owner_leaves_nothing_else_waiting() {
    let mut actor = test_actor("room-made-way");
    actor
        .send(
            &room_msg_epoch("u-org-room-made-way", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let (owner_sent, _) = actor
        .send(
            &owner_msg("u-owner-urgent", "Urgent question"),
            Admission::Queue,
            1_020,
        )
        .unwrap();
    let owner_turn = owner_sent.turn.unwrap();

    let goes = actor.owner_goes_first(&Origin::User).unwrap();
    assert!(matches!(
        goes,
        Some(GoesFirst {
            note: None,
            coordination: None
        })
    ));

    let (taken, goes_after, _) = actor.take_over(owner_turn, "user", 1_030).unwrap();
    assert_eq!(taken, TakenOver::Done);
    assert!(matches!(
        goes_after,
        Some(GoesFirst {
            note: None,
            coordination: None
        })
    ));
    assert_eq!(
        actor.status().waiting,
        vec![owner_turn],
        "only the owner's message may wait after an org room turn makes way"
    );
    assert!(actor.recorder.log().find("u-made-way-1").unwrap().is_none());
}

#[test]
fn org_room_turn_with_lost_process_leaves_nothing_waiting() {
    let mut actor = test_actor("room-lost-process");
    let (bob_sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-lost", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let bob_turn = bob_sent.turn.unwrap();
    actor
        .recorder
        .handle(Command::TurnStarted { turn: bob_turn }, 1_015)
        .unwrap();

    let out = actor.shim_gone(bob_turn, 1, 1_050).unwrap();
    assert!(
        out.cut_short.is_none(),
        "lost org room process must not emit a cut-short continuation note"
    );
    assert!(actor.status().live.is_none());
    assert!(actor.status().waiting.is_empty());
    assert!(
        actor
            .recorder
            .log()
            .find("u-cut-short-1")
            .unwrap()
            .is_none()
    );
}

#[test]
fn org_room_turn_lost_after_owner_steer_excludes_teammate_words_from_cut_short() {
    let mut actor = test_actor("room-lost-with-owner-steer");
    let (bob_sent, _) = actor
        .send(
            &room_msg_epoch("u-org-room-lost-steer", "e1"),
            Admission::Background,
            1_010,
        )
        .unwrap();
    let bob_turn = bob_sent.turn.unwrap();
    let (owner_sent, _) = actor
        .send(
            &owner_msg("u-owner-steered-lost", "Check my flights"),
            Admission::Queue,
            1_020,
        )
        .unwrap();
    let owner_turn = owner_sent.turn.unwrap();
    let mut batch = actor.recorder.batch();
    batch
        .command(Command::TurnStarted { turn: bob_turn }, 1_025)
        .unwrap();
    batch
        .command(
            Command::Join {
                turn: owner_turn,
                join: Join {
                    into: bob_turn,
                    uuid: "steer-lost-1".to_string(),
                    recovery: None,
                    together: false,
                },
            },
            1_030,
        )
        .unwrap();
    batch
        .command(Command::JoinRead { turn: owner_turn }, 1_035)
        .unwrap();
    batch.commit().unwrap();

    let out = actor.shim_gone(bob_turn, 1, 1_050).unwrap();
    let cut = out
        .cut_short
        .expect("owner's steered message must not be lost when the process dies");
    assert!(cut.note.text.contains("Check my flights"));
    assert!(
        !cut.note.text.contains("Bob asks something"),
        "cut-short note must not re-run teammate words: {}",
        cut.note.text
    );
}
