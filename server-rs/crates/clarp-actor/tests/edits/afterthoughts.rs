//! What the Host's checks told the user reaches the agent in the prompt of its next turn: once,
//! whoever asks for that turn, over a restart, and with nothing before it changed. What is about
//! an earlier turn is not written while the agent answers the user.

use clarp_actor::{Marks, Tap, Tapped, Way};
use clarp_kernel::conversation::Sender;

use super::*;

const BLOCK: &str = "<clarp-afterthoughts>";

fn tap(id: &str, text: &str) -> Tap {
    Tap {
        id: format!("proactive-second_thought-a1-{id}"),
        by: "second_thought".into(),
        text: text.into(),
        for_agent: String::new(),
        waits_for_the_answer: true,
        way: Way::Chat,
        lang: None,
    }
}

impl Chat {
    fn taps(&mut self, tap: &Tap) -> Tapped {
        let now = self.tick();
        let (tapped, out) = self.actor.tap(tap, now).unwrap();
        assert_eq!(out.changed.conversation, tapped == Tapped::Written);
        assert!(out.actions.is_empty(), "a tap starts no turn");
        tapped
    }

    fn restarts(&mut self) {
        let now = self.tick();
        self.actor = open(&self.engine, &self.profile, now);
    }

    /// One whole turn of the user's.
    fn turn(&mut self, id: &str, said: &str) {
        self.sends(&asked(&format!("u-{id}"), said));
        self.answers(id, "Noted.");
    }

    fn last(&self) -> &str {
        self.prompts.last().unwrap()
    }

    /// Another agent writes, unseen in the user's chat.
    fn agent_writes(&mut self, id: &str) {
        let message = Message {
            origin: Origin::Agent {
                agent_id: "a-lead".into(),
            },
            sender: Some(Sender {
                agent_id: "a-lead".into(),
                name: "Lead".into(),
                session: "lead".into(),
            }),
            ..asked(id, "Where are you?")
        };
        let marks = Marks {
            coordination: Some("a-lead".into()),
            trace_named: false,
            user_word: false,
            wait_for_turn: false,
            helper_receipt: None,
        };
        let now = self.tick();
        let sent = self
            .actor
            .send_marked(&message, Admission::Queue, None, &marks, now)
            .unwrap();
        self.carry_out(sent.unwrap().1);
    }
}

/// Scenario 1. The next turn is told, the one after it is not, and the chat shows the user's words
/// as they wrote them.
#[test]
fn a_note_is_told_in_the_next_turn_once() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    let note = tap("1", "On second thought: Sundays it leaves at nine.");
    assert_eq!(chat.taps(&note), Tapped::Written);
    assert_eq!(chat.taps(&note), Tapped::Again);
    chat.turn("2", "Book it.");
    chat.turn("3", "Thanks.");

    let told: Vec<usize> = chat
        .prompts
        .iter()
        .map(|prompt| prompt.matches(BLOCK).count())
        .collect();
    assert_eq!(told, [0, 1, 0], "{:?}", chat.prompts);
    assert!(chat.prompts[1].contains(
        "Message to the user (second thought). They have it as text in the chat:\nOn second thought"
    ));
    assert!(chat.prompts[1].ends_with("Book it."), "{}", chat.prompts[1]);
    assert!(chat.rows().iter().any(|row| {
        matches!(&row.entry, Entry::Message(message) if message.text == "Book it.")
    }));
}

/// What a provider has cached stays good: the turn is started as it would have been without the
/// note, and its prompt is the same but for the block at its head.
#[test]
fn a_told_turn_differs_from_an_untold_one_in_nothing_but_its_own_prompt() {
    let mut with = Chat::new();
    let mut without = Chat::new();
    for chat in [&mut with, &mut without] {
        chat.turn("1", "When does the ferry leave?");
    }
    with.taps(&tap("1", "On second thought: Sundays it leaves at nine."));
    without.tick();
    for chat in [&mut with, &mut without] {
        chat.turn("2", "Book it.");
    }
    let args = |chat: &Chat| -> Vec<String> {
        let root = chat.root.to_string_lossy();
        let args = chat.launched[1].iter();
        args.map(|arg| arg.replace(root.as_ref(), "ROOT")).collect()
    };
    assert_eq!(args(&with), args(&without));
    assert_eq!(with.prompts[0], without.prompts[0]);
    let (told, untold) = (&with.prompts[1], &without.prompts[1]);
    assert!(told.contains(BLOCK) && !untold.contains(BLOCK));
    let (_, after) = told.split_once("</clarp-afterthoughts>").unwrap();
    assert!(after.ends_with(untold.as_str()), "{told}\n---\n{untold}");
}

/// Scenario 2. The words the user read are told, as the newest edit has them.
#[test]
fn an_edited_reply_is_told_as_it_reads_now() {
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    chat.answers("a", "One file.");
    let reply = chat.actor.correctable(TurnId(1)).unwrap().unwrap().id;
    assert!(chat.edits(1, &reply, "Two files.", "counted again"));
    assert!(chat.edits(1, &reply, "Three files.", "one was hidden"));
    chat.turn("2", "Which is newest?");
    let told = chat.last();
    assert_eq!(told.matches(BLOCK).count(), 1, "{told}");
    assert!(told.contains("Three files.") && told.contains("one was hidden"));
    assert!(!told.contains("Two files."), "{told}");
    chat.turn("3", "Thanks.");
    assert!(!chat.last().contains(BLOCK));
}

/// What a check told the agent alone comes with the words the user has, marked as unseen by them,
/// over a restart. No row of the chat has it.
#[test]
fn what_is_for_the_agent_alone_reaches_it_and_no_row() {
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    chat.answers("a", "One file.");
    let reply = chat.actor.correctable(TurnId(1)).unwrap().unwrap().id;
    assert!(chat.edits(1, &reply, "Two files.", "counted again"));
    chat.taps(&Tap {
        for_agent: "ALONE: steer the helper `files`.".into(),
        ..tap("1", "On second thought: I'll check the third too.")
    });
    chat.restarts();
    let rows = format!("{:?}", chat.rows());
    assert!(rows.contains("Two files.") && rows.contains("the third too"));
    assert!(!rows.contains("ALONE"), "{rows}");
    chat.turn("2", "Go on.");
    let told = chat.last();
    let marked = "(For you alone; the user has not seen this:)\nALONE: ";
    assert!(
        told.contains(&format!("Two files.\n{marked}counted again, in /srv/files")),
        "{told}"
    );
    assert!(
        told.contains(&format!(
            "the third too.\n{marked}steer the helper `files`."
        )),
        "{told}"
    );
    chat.turn("3", "Thanks.");
    assert!(!chat.last().contains("ALONE"), "{}", chat.last());
}

/// Scenario 3. What piled up is one block, in the order the user got it.
#[test]
fn what_piled_up_while_the_agent_was_idle_is_told_in_one_block() {
    let mut chat = Chat::new();
    chat.sends(&asked("u-1", "How many files?"));
    chat.answers("a", "One file.");
    let reply = chat.actor.correctable(TurnId(1)).unwrap().unwrap().id;
    assert!(chat.edits(1, &reply, "FIRST: two files.", "counted again"));
    chat.taps(&tap("1", "SECOND: one of them is empty."));
    let sweep = Tap {
        by: "lingering".into(),
        ..tap("2", "THIRD: the folder is not backed up.")
    };
    chat.taps(&sweep);
    chat.turn("2", "Go on.");
    let told = chat.last();
    assert_eq!(told.matches(BLOCK).count(), 1, "{told}");
    let at = |words: &str| told.find(words).unwrap();
    assert!(at("FIRST:") < at("SECOND:") && at("SECOND:") < at("THIRD:"));
    assert!(at("THIRD:") < at("Go on."), "{told}");
}

/// Scenario 4. While the agent answers the user, what is about an earlier turn is not written;
/// once the answer is there it is, after it. A sweep is about no turn and does not wait.
#[test]
fn a_note_of_an_earlier_turn_does_not_go_ahead_of_an_answer_that_is_on_its_way() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    let note = tap("1", "On second thought: Sundays it leaves at nine.");
    chat.sends(&asked("u-2", "Book it."));
    assert!(chat.actor.answers_the_user().unwrap());
    assert_eq!(chat.taps(&note), Tapped::Answering);
    let sweep = Tap {
        waits_for_the_answer: false,
        ..tap("sweep", "The harbour moved.")
    };
    assert_eq!(chat.taps(&sweep), Tapped::Written);
    assert!(chat.rows().iter().all(|row| row.entry.id() != note.id));

    chat.answers("2", "Booked.");
    assert!(!chat.actor.answers_the_user().unwrap());
    assert_eq!(chat.taps(&note), Tapped::Written);
    let rows = chat.rows();
    let at = |id: &str| rows.iter().position(|row| row.entry.id() == id).unwrap();
    assert!(at("r-2") < at(&note.id), "{rows:?}");
}

/// Scenario 6. What is untold, and what was told, is known after a restart.
#[test]
fn a_restart_forgets_nothing_and_tells_nothing_twice() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    chat.taps(&tap("1", "On second thought: Sundays it leaves at nine."));
    chat.restarts();
    chat.turn("2", "Book it.");
    assert_eq!(chat.last().matches(BLOCK).count(), 1, "{}", chat.last());
    chat.restarts();
    chat.turn("3", "Thanks.");
    assert!(!chat.last().contains(BLOCK), "{}", chat.last());
}

/// Scenario 6. A turn for another agent, which the user does not see, holds no note back, and is
/// told like any other; the user's turn after it is not told again.
#[test]
fn a_hidden_turn_for_another_agent_holds_nothing_back_and_is_told() {
    let mut chat = Chat::new();
    chat.profile.hides_coordination = true;
    chat.restarts();
    chat.turn("1", "When does the ferry leave?");
    chat.agent_writes("u-a1");
    assert!(!chat.actor.answers_the_user().unwrap());
    let note = tap("1", "On second thought: Sundays it leaves at nine.");
    assert_eq!(chat.taps(&note), Tapped::Written);
    chat.answers("a1", "On it.");
    chat.agent_writes("u-a2");
    assert_eq!(chat.last().matches(BLOCK).count(), 1, "{}", chat.last());
    chat.answers("a2", "Still on it.");
    chat.turn("2", "Book it.");
    assert!(!chat.last().contains(BLOCK), "{}", chat.last());
    // The user who writes behind such a turn waits for an answer.
    chat.agent_writes("u-a3");
    chat.sends(&asked("u-3", "And back?"));
    assert!(chat.actor.answers_the_user().unwrap());
}

/// Scenario 6. A message that is answered aloud is told too, and the block says that it is not to
/// be read out and has no words for the ear.
#[test]
fn a_spoken_turn_is_told_and_given_nothing_to_say_aloud() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    chat.taps(&tap("1", "On second thought: Sundays it leaves at nine."));
    chat.sends(&Message {
        speak: true,
        ..asked("u-2", "Book it.")
    });
    let told = chat.last();
    let block = told.split(BLOCK).nth(1).unwrap();
    let block = block.split("</clarp-afterthoughts>").next().unwrap();
    assert!(block.contains("Sundays it leaves at nine."), "{told}");
    assert!(block.contains("is background for you: do not repeat it"));
    assert!(!block.contains("<speak>"), "{told}");
}

/// A command of the tool's own is one only as the whole prompt: the turn after it is told.
#[test]
fn a_command_of_the_tools_own_stays_whole_and_the_next_turn_is_told() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    chat.taps(&tap("1", "On second thought: Sundays it leaves at nine."));
    chat.turn("2", "/context");
    assert!(!chat.last().contains(BLOCK), "{}", chat.last());
    chat.turn("3", "Book it.");
    assert_eq!(chat.last().matches(BLOCK).count(), 1, "{}", chat.last());
}

/// In a call a note is said in the agent's voice too, once: in the same append as its row, after
/// what the agent had to say already, as one line at a time is. Its next turn is told as ever.
#[test]
fn a_note_in_a_call_is_a_line_of_that_call_after_those_that_wait() {
    let mut chat = Chat::new();
    let aloud = Message {
        speak: true,
        ..asked("u-1", "When does the ferry leave?")
    };
    chat.sends(&aloud);
    chat.answers("1", "<speak>At half past eight.</speak>");
    let note = Tap {
        way: Way::Aloud {
            call_id: "gcl_1".into(),
            again: 0,
        },
        lang: Some("no".into()),
        for_agent: "The timetable is in /srv/ferry.".into(),
        ..tap("1", "On second thought, **on Sundays** it leaves at nine.")
    };
    let now = chat.tick();
    let (tapped, out) = chat.actor.tap(&note, now).unwrap();
    assert_eq!(tapped, Tapped::Written);
    assert!(out.changed.speech && out.changed.conversation);
    assert_eq!(chat.taps(&note), Tapped::Again);
    chat.restarts();

    let now = chat.tick();
    let first = chat.actor.claim_line(now).unwrap().unwrap();
    assert_eq!(
        (first.text.as_str(), &first.call_id),
        ("At half past eight.", &None)
    );
    // Nothing is said over it.
    assert!(chat.actor.claim_line(now).unwrap().is_none());
    chat.actor
        .line_ended(&first.id, None, Err("no engine"), now)
        .unwrap();
    let second = chat.actor.claim_line(now).unwrap().unwrap();
    assert_eq!(second.call_id.as_deref(), Some("gcl_1"));
    assert_eq!(second.lang.as_deref(), Some("no"));
    assert_eq!(
        second.text,
        "On second thought, on Sundays it leaves at nine."
    );
    assert!(chat.actor.line_answers_owner(&second));
    assert!(chat.actor.claim_line(now).unwrap().is_none());

    chat.turn("2", "Book it.");
    assert!(chat.last().contains("on Sundays"), "{}", chat.last());
    assert!(chat.last().contains("in /srv/ferry"), "{}", chat.last());
    assert_eq!(chat.last().matches(BLOCK).count(), 1);
}

/// What is left for the agent to say is in no row and no clip. Its next turn is told so, once, and
/// until then it can be taken back.
#[test]
fn what_is_left_for_the_next_answer_is_told_to_the_agent_alone() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    let before = chat.rows().len();
    let left = Tap {
        way: Way::NextAnswer,
        for_agent: "The timetable is in /srv/ferry.".into(),
        ..tap("1", "On Sundays it leaves at nine.")
    };
    let now = chat.tick();
    let (tapped, out) = chat.actor.tap(&left, now).unwrap();
    assert_eq!(tapped, Tapped::Written);
    assert!(!out.changed.conversation && !out.changed.speech);
    assert_eq!(chat.rows().len(), before);
    chat.restarts();
    assert!(chat.actor.take_back_tap(&left.id, now).unwrap().0);
    assert!(!chat.actor.take_back_tap(&left.id, now).unwrap().0);
    chat.turn("2", "Book it.");
    assert!(!chat.last().contains(BLOCK), "{}", chat.last());

    chat.actor.tap(&left, now).unwrap();
    chat.turn("3", "On Sunday, that is.");
    let told = chat.last();
    assert!(told.contains("Not said to the user yet (second thought)"));
    assert!(told.contains("On Sundays it leaves at nine."), "{told}");
    assert!(told.contains("in /srv/ferry"), "{told}");
    // It was told: it is the agent's to say now, and not told again.
    assert!(!chat.actor.take_back_tap(&left.id, now).unwrap().0);
    chat.turn("4", "Thanks.");
    assert!(!chat.last().contains(BLOCK), "{}", chat.last());
}

/// A note the user's own words cut off was never heard, and the agent is told just that, with what
/// the phone measured. Said again, it is a new clip under the row that stands.
#[test]
fn a_note_that_was_not_heard_is_told_as_unheard_and_can_be_said_again() {
    let mut chat = Chat::new();
    chat.turn("1", "When does the ferry leave?");
    let aloud = |again| Tap {
        way: Way::Aloud {
            call_id: "gcl_1".into(),
            again,
        },
        ..tap("1", "On Sundays it leaves at nine.")
    };
    assert_eq!(chat.taps(&aloud(0)), Tapped::Written);
    let rows = chat.rows().len();
    let says = |chat: &mut Chat, clip: u64| {
        let now = chat.tick();
        let line = chat.actor.claim_line(now).unwrap().unwrap();
        chat.actor
            .line_begun(
                &line.id,
                (clip, "a.mp3"),
                ("engine", "voice"),
                Some(clip),
                now,
            )
            .unwrap();
        chat.actor
            .line_ended(
                &line.id,
                Some(clip),
                Ok(clarp_kernel::spoken::Said {
                    bytes: 9,
                    provider: "engine",
                    voice: "voice",
                }),
                now,
            )
            .unwrap();
        line.id
    };
    let first = says(&mut chat, 7);
    let now = chat.tick();
    let cut = |line: &clarp_kernel::spoken::Line| {
        (line.clip_id == Some(7)).then(|| line.played("play-fail", Some("interrupted")))
    };
    assert!(chat.actor.mirror_playback(cut, now).unwrap());

    assert_eq!(chat.taps(&aloud(0)), Tapped::Again);
    let (tapped, out) = chat.actor.tap(&aloud(1), now).unwrap();
    assert_eq!(tapped, Tapped::Written);
    assert!(out.changed.speech && !out.changed.conversation);
    assert_eq!(chat.rows().len(), rows, "its row stands");
    assert_eq!(chat.taps(&aloud(1)), Tapped::Again);
    assert_ne!(says(&mut chat, 8), first);

    let measured = clarp_kernel::fluid::Heard {
        clip_id: Some(8),
        text: "On Sundays it leaves at nine.".into(),
        ..Default::default()
    };
    chat.sends(&Message {
        fluid: Some(clarp_kernel::fluid::Fluid {
            heard: vec![measured],
            ..Default::default()
        }),
        ..asked("u-2", "Book it.")
    });
    chat.answers("2", "Booked.");
    let told = chat.last();
    let block = told.split("</clarp-afterthoughts>").next().unwrap();
    assert!(
        block.contains("never played: they have not heard it"),
        "{told}"
    );
    assert!(block.contains("- Not played: \"On Sundays"), "{told}");
    assert!(!told.contains("The user has what is below"), "{told}");
}

/// A note that is being played when the user's words come is ahead of the agent's answer: it is told
/// not to say it as well. One no app said anything of for ten minutes was not heard.
#[test]
fn a_note_that_still_plays_is_not_to_be_said_again() {
    for (later_ms, told) in [
        (0, "before your answer is: do not say it again"),
        (11 * 60 * 1_000, "so they have not heard all of it"),
    ] {
        let mut chat = Chat::new();
        chat.turn("1", "When does the ferry leave?");
        let aloud = Tap {
            way: Way::Aloud {
                call_id: "gcl_1".into(),
                again: 0,
            },
            ..tap("1", "On Sundays it leaves at nine.")
        };
        assert_eq!(chat.taps(&aloud), Tapped::Written);
        chat.now_ms += later_ms;
        chat.turn("2", "Book it.");
        assert!(chat.last().contains(told), "{}", chat.last());
    }
}
