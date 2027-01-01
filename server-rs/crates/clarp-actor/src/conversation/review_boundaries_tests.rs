use super::*;
use clarp_kernel::front_desk;

#[test]
fn a_front_desk_answer_and_progress_belong_to_the_original_question() {
    let mut recorder = open();
    let turn = start(&mut recorder);
    let mark = recorder.conversation_seq() * REVISION_STEP;
    let direct = front_desk::reply_id("u-ask");
    let progress = front_desk::reply_id(&format!("progress-{}-{mark}", turn.0));
    for id in [&direct, &progress] {
        say(&mut recorder, TurnId(0), id, &[], &[]);
    }
    let page = after(
        recorder.log(),
        mark,
        &[],
        span(&recorder),
        10,
        Which::Review,
    )
    .unwrap();
    for id in [&direct, &progress] {
        let reply = page
            .entries
            .iter()
            .find(|row| row.entry.id() == id.as_str())
            .unwrap();
        assert!(reply.revision > mark);
        let (source, sent) = reply.prompt.unwrap();
        assert!(source <= mark);
        assert_eq!(sent, 100);
    }
}

#[test]
fn a_handover_keeps_the_original_send_time_across_a_privacy_change() {
    let mut recorder = open();
    let turn = start(&mut recorder);
    let mark = recorder.conversation_seq() * REVISION_STEP;
    end(&mut recorder, turn, "u-ask");
    let message = front_desk::handover(&Message {
        id: "u-ask".into(),
        ..Message::default()
    });
    let work = accept_from(&mut recorder, &message.id, 500, message.origin);
    recorder
        .handle(Command::TurnStarted { turn: work }, 510)
        .unwrap();
    say(&mut recorder, work, "after-handover", &[], &[]);
    let page = after(
        recorder.log(),
        mark,
        &[],
        span(&recorder),
        20,
        Which::Review,
    )
    .unwrap();
    let answer = page
        .entries
        .iter()
        .find(|row| row.entry.id() == "after-handover")
        .unwrap();
    let (position, at) = answer.prompt.unwrap();
    assert!(position <= mark);
    assert_eq!(at, 100);
}

#[test]
fn a_joint_answer_retains_the_earlier_question_too() {
    let mut recorder = open();
    let turn = start(&mut recorder);
    read_in(&mut recorder, turn, "u-more");
    let reply = Entry::Reply(Reply {
        id: front_desk::reply_id("u-more"),
        turn: 0,
        text: "Both".into(),
        ..Default::default()
    });
    let mut item = reply.to_item(600).unwrap();
    crate::front_desk::attach_questions(&mut item, &["u-ask".into(), "u-more".into()]).unwrap();
    let mut batch = recorder.batch();
    batch.item(item);
    batch.commit().unwrap();
    let page = tail(recorder.log(), &[], span(&recorder), 10, Which::Review).unwrap();
    let response = page
        .entries
        .iter()
        .find(|row| row.entry.id() == "director-u-more")
        .unwrap();
    assert!(response.joined_prompts.iter().any(|(_, time)| *time == 100));
}

#[test]
fn dashboard_uses_the_original_task_for_both_the_question_and_its_answer() {
    for (id, allowed) in [
        ("u-task-goal-123", true),
        ("u-schedule-456", true),
        ("u-clarp-admin-123", true),
        ("u-org-asked-123", false),
        ("u-unknown", false),
    ] {
        let mut recorder = open();
        let turn = accept_from(
            &mut recorder,
            id,
            100,
            Origin::Trigger {
                name: "automation".into(),
            },
        );
        recorder.handle(Command::TurnStarted { turn }, 110).unwrap();
        say(&mut recorder, turn, "answer", &[], &[]);
        let page = tail(recorder.log(), &[], span(&recorder), 10, Which::Dashboard).unwrap();
        for key in [id, "answer"] {
            let row = page
                .entries
                .iter()
                .find(|row| row.entry.id() == key)
                .unwrap();
            assert_eq!(row.dashboard_origin.is_some(), allowed, "{id} {key}");
        }
    }
}
