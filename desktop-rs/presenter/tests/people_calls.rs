//! What is said of calls with teammates: while one goes on, when it is over,
//! and in the chat afterwards.

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{Call, Standing, StandingAnswer, parse_call};
use clarp_engine::people::{CallOver, CallStage, Them, Trouble, Whose};
use clarp_presenter::people::{CallLine, Shown, asked_for_call, call_kind, call_line, call_note, call_status, standing_choices, standing_note, transcribe_choices, transcribe_setting};
use serde_json::{Value, json};

const THEN: i64 = 1_767_225_600_000;

fn shown(stage: &CallStage) -> Shown<'_> {
    Shown { stage, name: "bob", organization: "org-alpha", outgoing: true, muted: false, them: Some(Them::default()), trouble: None }
}

fn said(stage: CallStage) -> (String, bool) {
    call_status(&shown(&stage))
}

fn over(why: CallOver) -> String {
    said(CallStage::Over(why)).0
}

#[test]
fn what_stands_under_the_name_says_how_far_it_is() {
    assert_eq!(said(CallStage::Asking), ("Calling…".into(), false));
    assert_eq!(said(CallStage::Ringing), ("Ringing…".into(), false));
    assert_eq!(said(CallStage::Connecting), ("Connecting…".into(), false));
    assert_eq!(said(CallStage::Talking), (String::new(), false), "the time says that all is well");
    assert_eq!(said(CallStage::Reconnecting(Whose::Mine)), ("Reconnecting…".into(), true));
    assert_eq!(said(CallStage::Reconnecting(Whose::Theirs)), ("bob is reconnecting…".into(), true));
}

#[test]
fn what_nobody_can_hear_or_see_is_said_while_they_talk() {
    let talking = CallStage::Talking;
    let base = shown(&talking);
    assert_eq!(call_status(&Shown { muted: true, ..base }), ("Microphone muted".into(), true));
    assert_eq!(call_status(&Shown { them: Some(Them { muted: true, ..Them::default() }), ..base }), ("bob is muted".into(), false));
    assert_eq!(call_status(&Shown { trouble: Some(Trouble::NoMicrophone), muted: true, ..base }), ("Your microphone is not available.".into(), true));
    assert_eq!(call_status(&Shown { trouble: Some(Trouble::NoSpeaker), ..base }), ("Your speaker is not available.".into(), true));
    assert_eq!(call_status(&Shown { trouble: Some(Trouble::NoCamera), ..base }), ("Your camera is not available.".into(), true));
}

#[test]
fn how_it_ended_is_said_in_words() {
    assert_eq!(over(CallOver::HungUp), "Call ended");
    assert_eq!(over(CallOver::Declined), "bob declined");
    assert_eq!(over(CallOver::NotAnswered), "No answer");
    assert_eq!(over(CallOver::Elsewhere), "You answered on another device.");
    assert_eq!(over(CallOver::Lost), "The connection was lost");
    assert_eq!(over(CallOver::NotConnected), "The call could not connect");
    assert_eq!(over(CallOver::Security), "Ended for security: the call was opened twice");
    assert_eq!(over(CallOver::Removed), "One of you is no longer in org-alpha");
    assert_eq!(over(CallOver::NoEngine), "Calls don’t work on this computer.");
    assert!(!over(CallOver::SignedOut).is_empty());
    assert_eq!(over(CallOver::Refused("This person is in another call.".into())), "This person is in another call.");
    assert!(said(CallStage::Over(CallOver::Lost)).1 && !said(CallStage::Over(CallOver::HungUp)).1, "only what went wrong is marked");
}

/// The other person does not know whose agent that is.
#[test]
fn an_agent_that_asked_for_a_call_is_named_to_both() {
    assert_eq!(asked_for_call("agent-alice", "alice", true), "“agent-alice” asked for this call");
    assert_eq!(asked_for_call("agent-alice", "alice", false), "alice’s agent “agent-alice” asked for this call");
}

#[test]
fn somebody_who_rings_is_said_to_call_with_sound_or_pictures() {
    assert_eq!((call_kind(false), call_kind(true)), ("Audio call".into(), "Video call".into()));
}

// ---- in the chat

fn user(name: &str) -> UserId {
    UserId::new(&format!("usr_{name}")).unwrap()
}

/// bob called alice, and `more` came of it.
fn call(more: Value) -> Call {
    let mut call = json!({
        "call_id": "call_first", "room_id": "room_alice_bob", "media": "audio", "state": "ended", "caller_user_id": "usr_bob",
        "callee_user_id": "usr_alice", "created_at": THEN, "expires_at": THEN + 45_000, "revision": 3, "transcript_state": "off",
    });
    call.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    parse_call(json!({"call": call}).as_object().unwrap()).unwrap()
}

fn line(more: Value, me: &str) -> Option<String> {
    call_line(&call(more), &user(me)).map(|line| line.text)
}

#[test]
fn a_call_is_one_line_in_the_chat() {
    let talked = json!({"active_at": THEN + 5_000, "ended_at": THEN + 5_000 + 754_000});
    assert_eq!(line(talked.clone(), "alice").as_deref(), Some("Audio call, 12 min"));
    let mut film = talked;
    film["media"] = json!("video");
    assert_eq!(line(film, "alice").as_deref(), Some("Video call, 12 min"));
    assert_eq!(line(json!({"state": "missed"}), "alice").as_deref(), Some("Missed call"));
    assert_eq!(line(json!({"state": "cancelled", "media": "video"}), "alice").as_deref(), Some("Missed video call"));
    assert_eq!(line(json!({"state": "missed"}), "bob").as_deref(), Some("Audio call, no answer"), "for the one who called");
    assert_eq!(line(json!({"state": "cancelled"}), "bob").as_deref(), Some("Audio call, no answer"));
    assert_eq!(line(json!({"state": "declined"}), "alice").as_deref(), Some("Audio call, declined"));
    assert_eq!(line(json!({"state": "failed", "end_reason": "no_media"}), "alice").as_deref(), Some("Audio call, not connected"));
    assert_eq!(line(json!({"state": "active", "active_at": THEN}), "alice").as_deref(), Some("Audio call, in progress"));
    assert_eq!(line(json!({"state": "ringing"}), "alice"), None, "what rings is said elsewhere");
}

fn text(state: &str, detail: Value) -> CallLine {
    call_line(&call(json!({"transcript_state": state, "transcript_detail": detail, "transcript_artifact_id": if matches!(state, "ready" | "partial") { json!("art_transcript") } else { Value::Null }})), &user("alice")).unwrap()
}

#[test]
fn what_became_of_its_transcript_stands_below_it() {
    assert_eq!(text("off", Value::Null).transcript, None);
    assert_eq!(text("processing", Value::Null).transcript.as_deref(), Some("Writing the transcript…"));
    assert_eq!(text("processing", json!("waiting_for_transcriber")).transcript.as_deref(), Some("The transcript is delayed"));
    assert_eq!(text("failed", Value::Null).transcript.as_deref(), Some("There is no transcript: it could not be written"));
    assert_eq!(text("deleted", Value::Null).transcript.as_deref(), Some("Transcript deleted"));
    let ready = text("ready", Value::Null);
    assert_eq!((ready.transcript, ready.artifact.as_deref()), (None, Some("art_transcript")), "the card says it");
    let partial = text("partial", Value::Null);
    assert_eq!((partial.transcript.as_deref(), partial.artifact.as_deref()), (Some("Transcript with gaps"), Some("art_transcript")));
}

// ---- having it written down

#[test]
fn nobody_is_named_for_a_no() {
    assert_eq!(call_note(clarp_core::people::Note::NotTranscribed, "bob"), "Not transcribed");
    assert_eq!(call_note(clarp_core::people::Note::Undecided, "bob"), "Not transcribed. You can turn it on under Organization.");
    assert_eq!(call_note(clarp_core::people::Note::UntilTheirSign, "bob"), "Not transcribed until bob sees the sign too");
}

fn standing(answer: Option<Standing>, available: bool, text: i64) -> StandingAnswer {
    StandingAnswer { answer, text, available, guest: false }
}

fn choices(standing: &StandingAnswer) -> Vec<(String, bool)> {
    standing_choices(standing).into_iter().map(|choice| (choice.label, choice.current)).collect()
}

/// Nothing is chosen for somebody who has not answered. To be asked each time
/// is there only for whoever chose it once.
#[test]
fn what_the_person_answered_for_all_calls_is_there_to_be_changed() {
    assert_eq!(choices(&standing(None, true, 2)), [("Not answered yet".into(), true), ("On for my calls".into(), false), ("Off".into(), false)]);
    assert_eq!(choices(&standing(Some(Standing::Always), true, 2)), [("On for my calls".into(), true), ("Off".into(), false)]);
    assert_eq!(choices(&standing(Some(Standing::Off), true, 2)), [("On for my calls".into(), false), ("Off".into(), true)]);
    assert_eq!(choices(&standing(Some(Standing::Ask), true, 2)), [("On for my calls".into(), false), ("Ask in each call".into(), true), ("Off".into(), false)]);
    assert!(choices(&standing(None, false, 2)).is_empty(), "nothing is written down there");
}

/// To say yes somebody has to read what to. To say no, nothing.
#[test]
fn whoever_cannot_read_the_newest_text_can_still_turn_it_off() {
    assert_eq!(choices(&standing(None, true, 3)), [("Not answered yet".into(), true), ("Off".into(), false)]);
    assert_eq!(choices(&standing(Some(Standing::Always), true, 3)), [("On for my calls".into(), true), ("Off".into(), false)], "as another device has it");
    assert_eq!(choices(&standing(Some(Standing::Off), true, 3)), [("Off".into(), true)]);
}

#[test]
fn a_chat_can_differ_from_what_holds_for_all_calls() {
    use clarp_core::org_client::Transcribe::{Always, Ask, Default, Never};
    for setting in [Default, Always, Ask, Never] {
        let choices = transcribe_choices(setting);
        let current: Vec<_> = choices.iter().filter(|choice| choice.current).map(|choice| transcribe_setting(choice.value)).collect();
        assert_eq!(current, [setting]);
    }
    assert_eq!(transcribe_choices(Default).into_iter().map(|choice| choice.label).collect::<Vec<_>>(), ["As for all my calls", "On", "Ask in each call", "Off"]);
    assert_eq!(transcribe_setting("anything else"), Ask, "which is no yes");
}

#[test]
fn where_there_is_nothing_to_choose_it_says_why() {
    assert_eq!(standing_note(&standing(None, true, 2), "org-alpha"), None);
    assert_eq!(standing_note(&standing(None, false, 2), "org-alpha").as_deref(), Some("Calls at org-alpha are not transcribed."));
    assert_eq!(standing_note(&standing(None, true, 3), "org-alpha").as_deref(), Some("What this means has changed. Update Pod to read it and turn it on."));
}
