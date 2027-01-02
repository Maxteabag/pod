//! Calls between two people against the examples the organization's server
//! checks itself with (`fixtures/org/calls-v1`).

use clarp_core::chat_key::UserId;
use clarp_core::json::Object;
use clarp_core::org_client::{
    Call, CallConsent, CallEnd, CallId, CallNews, CallState, InCall, OrgApiBuilder, OrgApiRequest, OrgEvent, OrgFailure,
    RoomId, Standing, TranscriptState, TranscriptWhy, parse_call, parse_call_answer, parse_calls, parse_direct_chats,
    parse_healthz, parse_org_event, parse_peer_card, parse_standing, parse_transcript,
};
use clarp_core::sse::SseMessage;
use clarp_core::ui_text::is_sentence;
use serde_json::{Value, json};
use url::Url;

const BASE: &str = "https://alpha.example.test";
const TOKEN: &str = "pod_at_example";
/// The first moment of 2026: every time in the examples.
const THEN: i64 = 1_767_225_600_000;

fn directory() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/org/calls-v1")
}

fn example(name: &str) -> Value {
    let path = directory().join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

/// What the server answers in an example.
fn answer(name: &str) -> Object {
    example(name)["response"]["body"].as_object().unwrap().clone()
}

fn refused(name: &str) -> OrgFailure {
    let example = example(name);
    let status = example["response"]["status"].as_u64().unwrap() as u16;
    OrgFailure::read(status, &example["response"]["body"].to_string())
}

fn event(name: &str) -> SseMessage {
    let example = example(name);
    SseMessage {
        event: example["event"].as_str().unwrap().to_owned(),
        data: example["data"].as_object().unwrap().clone(),
        ..SseMessage::default()
    }
}

fn user(id: &str) -> UserId {
    UserId::new(id).unwrap()
}

fn room() -> RoomId {
    RoomId::new("room_alice_bob").unwrap()
}

fn call_id(id: &str) -> CallId {
    CallId::new(id).unwrap()
}

/// The call in an example's answer.
#[track_caller]
fn call(name: &str) -> Call {
    parse_call(&answer(name)).unwrap_or_else(|| panic!("{name} has no call"))
}

/// The same call, with some fields of it changed.
#[track_caller]
fn changed(name: &str, change: impl FnOnce(&mut Object)) -> Option<Call> {
    let mut body = answer(name);
    change(body["call"].as_object_mut().unwrap());
    parse_call(&body)
}

fn address(url: &str) -> (String, Vec<(String, String)>) {
    let url = Url::parse(url).unwrap();
    assert!(url.as_str().starts_with(BASE), "{url}");
    (url.path().to_owned(), url.query_pairs().into_owned().collect())
}

#[track_caller]
fn same(name: &str, request: &OrgApiRequest) {
    let example = example(name);
    let wanted = &example["request"];
    assert_eq!(request.method, wanted["method"], "{name}: method");
    assert_eq!(address(&request.url), address(&format!("{BASE}{}", wanted["path"].as_str().unwrap())), "{name}: address");
    assert_eq!(request.body.as_ref(), wanted.get("body"), "{name}: body");
    let access: Vec<_> = request.headers.iter().filter(|(header, _)| header == "Authorization").map(|(_, value)| value.clone()).collect();
    let wanted = if example["as"] == "nobody" { Vec::new() } else { vec![format!("Bearer {TOKEN}")] };
    assert_eq!(access, wanted, "{name}: access");
}

#[test]
fn every_request_is_one_the_server_knows() {
    let api = OrgApiBuilder::new(BASE, TOKEN);
    let (room, first) = (room(), call_id("call_first"));

    same("call-start", &api.start_call(&room, true, "example-1", None));
    same("call-start-by-agent", &api.start_call(&room, false, "example-3", Some("agent-alice")));
    same("call-crossed", &api.start_call(&room, false, "example-5", None));
    same("call-answer", &api.answer_call(&first));
    same("call-decline", &api.decline_call(&call_id("call_second")));
    same("call-cancel", &api.cancel_call(&call_id("call_third")));
    same("call-end", &api.end_call(&first, false));
    same("call-end-replaced", &api.end_call(&call_id("call_sixth"), true));
    same("call-join", &api.join_call(&first));
    same("call-active", &api.call(&first));
    same("calls", &api.calls(&room, None, 0));
    let more = api.calls(&room, Some(THEN), 20);
    assert_eq!(address(&more.url), ("/v1/rooms/room_alice_bob/calls".into(), vec![("before".into(), THEN.to_string()), ("limit".into(), "20".into())]));

    same("call-consent-yes", &api.consent(&first, InCall::Yes));
    same("call-consent-withdrawn", &api.consent(&call_id("call_fifth"), InCall::Withdrawn));
    assert_eq!(api.consent(&first, InCall::No).body, Some(json!({"answer": "no"})));
    same("call-sign", &api.sign(&first, true));
    assert_eq!(api.sign(&first, false).body, Some(json!({"shown": false})));

    same("transcription-consent", &api.standing());
    same("transcription-consent-answer", &api.answer_standing(Standing::Always, 2));
    assert_eq!(api.answer_standing(Standing::Off, 2).body, Some(json!({"answer": "off", "text_version": 2})));

    same("call-transcript", &api.transcript(&first));
    same("call-transcript-delete", &api.delete_transcript(&first));
}

#[test]
fn an_organization_says_whether_it_has_calls() {
    let abilities = parse_peer_card(&answer("peer-card")).abilities();
    assert!(abilities.calls && abilities.transcripts);
}

#[test]
fn a_call_rings_connects_and_ends() {
    let rings = call("call-ringing");
    assert_eq!((rings.state, rings.rings, rings.video, rings.revision), (CallState::Ringing, true, true, 1));
    assert_eq!((&rings.id, &rings.room), (&call_id("call_first"), &room()));
    assert_eq!((&rings.caller, &rings.callee), (&user("usr_alice"), &user("usr_bob")));
    assert_eq!((rings.created_ms, rings.expires_ms, rings.answered_ms), (THEN, THEN + 45_000, None));
    assert_eq!(rings.other(&user("usr_bob")), &user("usr_alice"));
    assert_eq!(rings.other(&user("usr_alice")), &user("usr_bob"));
    assert!(!rings.state.is_over());
    // It does not ring for whoever calls.
    assert!(!call("call-start").rings);

    let active = call("call-active");
    assert_eq!((active.state, active.active_ms), (CallState::Active, Some(THEN)));
    let bob = active.person(&user("usr_bob")).unwrap();
    assert!(bob.connected && bob.was_in);
    let waits = call("call-answer");
    assert_eq!(waits.state, CallState::Connecting);
    assert!(waits.people.iter().all(|one| !one.connected && !one.was_in));

    for (name, state, end) in [
        ("call-ended", CallState::Ended, Some(CallEnd::HangUp)),
        ("call-end-replaced", CallState::Ended, Some(CallEnd::Security)),
        ("call-decline", CallState::Declined, None),
        ("call-cancel", CallState::Cancelled, None),
        ("call-missed", CallState::Missed, None),
    ] {
        let over = call(name);
        assert_eq!((over.state, over.end, over.ended_ms), (state, end, Some(THEN)), "{name}");
        assert!(over.state.is_over(), "{name}");
    }
    for (word, end) in [
        ("connection_lost", CallEnd::ConnectionLost),
        ("person_removed", CallEnd::PersonRemoved),
        ("no_media", CallEnd::NoMedia),
        ("server_lost", CallEnd::ServerLost),
        ("solar_flare", CallEnd::Other),
    ] {
        let over = changed("call-ended", |call| { call.insert("end_reason".into(), json!(word)); }).unwrap();
        assert_eq!(over.end, Some(end), "{word}");
    }
}

/// What the app does not understand it does not ring for, and does not take
/// for a call that goes on.
#[test]
fn a_call_in_a_state_nobody_knows_is_no_call() {
    for word in ["parked", ""] {
        assert!(changed("call-ringing", |call| { call.insert("state".into(), json!(word)); }).is_none(), "{word}");
    }
    assert!(changed("call-ringing", |call| { call.remove("call_id"); }).is_none());
    assert!(changed("call-ringing", |call| { call.remove("callee_user_id"); }).is_none());
    assert!(parse_call(&Object::new()).is_none());
}

#[test]
fn whoever_starts_or_answers_gets_a_way_in() {
    let started = parse_call_answer(&answer("call-start")).unwrap();
    assert!(!started.crossed);
    let way_in = started.way_in.unwrap();
    assert_eq!((way_in.url(), way_in.token(), way_in.expires_ms), ("wss://calls.example.test", "join_token_example", THEN + 60_000));

    // Both called at the same moment: this one has the other's call.
    let crossed = parse_call_answer(&answer("call-crossed")).unwrap();
    assert!(crossed.crossed && crossed.way_in.is_some());
    assert_eq!((crossed.call.state, &crossed.call.caller), (CallState::Connecting, &user("usr_alice")));
    assert!(parse_call_answer(&answer("call-decline")).unwrap().way_in.is_none());

    // Another kind of media server is none that this app can enter.
    let mut other = answer("call-start");
    other["join"]["provider"] = json!("carrier-pigeon");
    assert!(parse_call_answer(&other).unwrap().way_in.is_none());
    other["join"] = json!({"provider": "livekit", "url": "ws://calls.example.test", "token": "join_token_example"});
    assert!(parse_call_answer(&other).unwrap().way_in.is_none(), "never in cleartext over a network");
    other["join"]["url"] = json!("ws://127.0.0.1:7880");
    assert!(parse_call_answer(&other).unwrap().way_in.is_some(), "a server on this computer");
}

/// Both people are told when it was an agent that asked for a call.
#[test]
fn an_agent_that_asked_for_a_call_is_named() {
    let asked = call("call-start-by-agent");
    assert_eq!((asked.asked_by(), call("call-start").asked_by()), (Some("agent-alice"), None));
    let older = changed("call-start", |call| { call.remove("started_by_agent"); }).unwrap();
    assert_eq!(older.asked_by(), None, "an older organization does not say it");
    assert!(!format!("{asked:?}").contains("agent-alice"), "{asked:?}");
    let over = changed("call-start-by-agent", |call| call["state"] = json!("missed")).unwrap();
    assert_eq!(Call::restore(&over.saved().unwrap()).unwrap().asked_by(), Some("agent-alice"));
}

/// What lets somebody into a call, and who it is with, never ends up in a
/// message or a log.
#[test]
fn a_way_in_is_told_to_nobody() {
    let started = parse_call_answer(&answer("call-start")).unwrap();
    for told in [format!("{started:?}"), format!("{:?}", started.way_in), format!("{:?}", started.call.id)] {
        for secret in ["join_token_example", "calls.example.test", "alice", "bob", "call_first"] {
            assert!(!told.contains(secret), "{told}");
        }
    }
    let written = parse_transcript(&answer("call-transcript")).unwrap();
    let told = format!("{written:?}");
    assert!(!told.contains("Friday") && !told.contains("alice"), "{told}");
}

#[test]
fn everybody_hears_of_a_change_and_asks_for_the_rest() {
    let OrgEvent::Call(news) = parse_org_event(&event("event-call-updated-ringing"), "org_alpha").unwrap() else { panic!() };
    let wanted = CallNews {
        room: room(),
        call: call_id("call_first"),
        state: Some(CallState::Ringing),
        video: true,
        caller: user("usr_alice"),
        expires_ms: THEN + 45_000,
        transcript: TranscriptState::Off,
        revision: 1,
    };
    assert_eq!(news, wanted);
    for (name, state, transcript, revision) in [
        ("connecting", CallState::Connecting, TranscriptState::Off, 2),
        ("active", CallState::Active, TranscriptState::Off, 4),
        ("recording", CallState::Active, TranscriptState::Recording, 9),
        ("ended", CallState::Ended, TranscriptState::Processing, 12),
        ("transcript-ready", CallState::Ended, TranscriptState::Ready, 13),
    ] {
        let Some(OrgEvent::Call(news)) = parse_org_event(&event(&format!("event-call-updated-{name}")), "org_alpha") else { panic!("{name}") };
        assert_eq!((news.state, news.transcript, news.revision), (Some(state), transcript, revision), "{name}");
    }
    // One of another organization is nobody's business here.
    assert!(parse_org_event(&event("event-call-updated-ringing"), "org_beta").is_none());

    // Whoever opens the app while it rings finds it in the list of chats.
    let chats = parse_direct_chats(&answer("dms-ringing"));
    assert_eq!(chats[0].active_call, Some(wanted));
    let Some(OrgEvent::ArtifactGone(gone)) = parse_org_event(&event("event-artifact-deleted"), "org_alpha") else { panic!() };
    assert_eq!(gone, "art_transcript");
}

#[test]
fn a_yes_is_only_what_the_server_calls_yes() {
    let of = |name: &str, who: &str| call(name).person(&user(who)).unwrap().consent;
    assert_eq!(of("call-active", "usr_alice"), CallConsent::Unasked);
    assert_eq!(of("call-consent-yes", "usr_alice"), CallConsent::Yes);
    assert_eq!(of("call-consent-yes", "usr_bob"), CallConsent::Unasked);
    assert_eq!(of("call-consent-withdrawn", "usr_bob"), CallConsent::Withdrawn);
    for word in [json!("YES"), json!("perhaps"), json!(true), Value::Null] {
        let call = changed("call-consent-both", |call| call["people"][0]["consent"] = word.clone()).unwrap();
        assert_eq!(call.person(&user("usr_alice")).unwrap().consent, CallConsent::Unasked, "{word}");
    }
}

#[test]
fn a_call_says_whether_it_is_written_down() {
    let of = |name: &str| { let call = call(name); (call.transcript.state, call.transcript.why) };
    assert_eq!(of("call-active"), (TranscriptState::Off, None));
    assert_eq!(of("call-consent-both"), (TranscriptState::Waiting, Some(TranscriptWhy::WaitingForSign)));
    assert_eq!(of("call-consent-withdrawn"), (TranscriptState::Off, Some(TranscriptWhy::Withdrawn)));
    assert_eq!(of("call-end-replaced"), (TranscriptState::Off, Some(TranscriptWhy::SignNotShown)));
    assert_eq!(of("call-end"), (TranscriptState::Processing, None));
    assert_eq!(of("call-transcript-delete"), (TranscriptState::Deleted, None));
    let ready = call("call-ended");
    assert_eq!(ready.transcript.artifact.as_deref(), Some("art_transcript"));
    assert!(ready.transcript.available);
    assert!(ready.person(&user("usr_bob")).unwrap().sign_shown && !call("call-sign").person(&user("usr_bob")).unwrap().sign_shown);

    for (word, why) in [
        ("declined", TranscriptWhy::Declined),
        ("unavailable", TranscriptWhy::Unavailable),
        ("waiting_for_scribe", TranscriptWhy::WaitingForScribe),
        ("waiting_for_transcriber", TranscriptWhy::WaitingForTranscriber),
        ("transcriber_unavailable", TranscriptWhy::TranscriberUnavailable),
        ("recording_lost", TranscriptWhy::RecordingLost),
    ] {
        let call = changed("call-active", |call| { call.insert("transcript_detail".into(), json!(word)); }).unwrap();
        assert_eq!(call.transcript.why, Some(why), "{word}");
    }
    // A word from a later server is none to show a sign for, or to confirm one.
    for word in ["RECORDING", "listening", ""] {
        let call = changed("call-active", |call| { call.insert("transcript_state".into(), json!(word)); }).unwrap();
        assert_eq!(call.transcript.state, TranscriptState::Off, "{word}");
    }
    let without = changed("call-active", |call| call["transcription"] = json!({"available": false, "reason": "turned_off", "locality": null})).unwrap();
    assert!(!without.transcript.available);
}

/// Once the call is over, and for as long as there is no text of it, whatever
/// that waits for.
#[test]
fn what_was_recorded_waits_from_the_end_of_the_call_until_there_is_a_text() {
    let waits = |name: &str, state: &str, why: Value| {
        let call = changed(name, |call| {
            call.insert("transcript_state".into(), json!(state));
            call.insert("transcript_detail".into(), why.clone());
        });
        call.unwrap().waits_for_text()
    };
    for why in [Value::Null, json!("waiting_for_transcriber"), json!("transcriber_unavailable"), json!("a later word")] {
        assert!(waits("call-ended", "processing", why.clone()), "{why}");
        assert!(!waits("call-active", "processing", why.clone()), "{why}: the two still talk");
    }
    for state in ["off", "waiting", "recording", "ready", "partial", "failed", "deleted"] {
        assert!(!waits("call-ended", state, Value::Null), "{state}");
    }
}

/// A chat is read without its organization too, and its calls with it. One
/// that went on is over by then, and how is not known here.
#[test]
fn a_call_that_is_over_is_kept_as_it_was() {
    for name in ["call-ended", "call-missed", "call-decline"] {
        let over = call(name);
        assert_eq!(Call::restore(&over.saved().unwrap()), Some(over), "{name}");
    }
    for name in ["call-start", "call-active"] {
        assert_eq!(call(name).saved(), None, "{name}");
    }
    for odd in [json!(null), json!({}), json!({"call_id": "call_first"}), json!("call")] {
        assert_eq!(Call::restore(&odd), None, "{odd}");
    }
}

/// No answer counts as no, and so does a yes to a text that is not the
/// current. A no needs no text, and stays one when there is another.
#[test]
fn a_standing_answer_holds_for_the_text_it_was_given_to() {
    let of = |name: &str| parse_standing(&answer(name)).unwrap();
    let given = of("transcription-consent");
    assert_eq!((given.answer, given.text, given.available), (Some(Standing::Always), 2, true));
    for same in ["transcription-consent-answer", "transcription-consent-joined"] {
        assert_eq!(of(same), given, "{same}");
    }
    assert_eq!(of("transcription-consent-unanswered").answer, None);
    let nothing_to_ask = of("transcription-consent-unavailable");
    assert_eq!((nothing_to_ask.answer, nothing_to_ask.available, nothing_to_ask.guest), (None, false, false));

    let with = |change: Value| {
        let mut body = answer("transcription-consent");
        body.extend(change.as_object().unwrap().clone());
        parse_standing(&body).unwrap()
    };
    let older = |answer| with(json!({"answer": answer, "text_version": 1, "current_text_version": 2}));
    assert_eq!((older("always").answer, older("ask").answer, older("always").text), (None, None, 2));
    assert_eq!(older("off").answer, Some(Standing::Off));
    assert_eq!(with(json!({"answer": "ask"})).answer, Some(Standing::Ask));
    assert_eq!(with(json!({"answer": "off"})).answer, Some(Standing::Off));
    for word in [json!("ALWAYS"), json!("sure"), json!(1)] {
        assert_eq!(with(json!({"answer": word})).answer, None, "{word}");
    }
    assert!(parse_standing(&Object::new()).is_none(), "an answer of something else");
    let guest = with(json!({"answer": null, "available": false, "reason": "not_for_guests"}));
    assert!(guest.guest && !guest.available && !given.guest);
}

/// Whoever joins agrees to the text that stands above the button. Its number
/// goes along only when it was shown.
#[test]
fn whoever_joins_says_which_text_they_read() {
    let health = |more: Value| {
        let mut body = json!({"ok": true, "org_id": "org_alpha", "org_name": "org-alpha", "version": "1"});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        parse_healthz(body.as_object().unwrap()).call_text
    };
    assert_eq!(health(json!({"transcription": {"text_version": 2, "locality": "local"}})), Some(2));
    assert_eq!(health(json!({})), None, "calls there do not become text");
    assert_eq!(health(json!({"transcription": {"text_version": "2"}})), None);
    assert_eq!(parse_healthz(&answer("health")).call_text, Some(2));
    let nobody = OrgApiBuilder::new(BASE, "");
    same("health", &nobody.healthz());
    same("auth-join-agreed", &nobody.join_invite("code_erin", "erin phone", None, Some(2)));
    let body = |agreed| nobody.join_invite("code_erin", "erin desktop", None, agreed).body.unwrap();
    assert_eq!(body(Some(2)), json!({"code": "code_erin", "device_name": "erin desktop", "device_kind": "app", "transcription_text_version": 2}));
    assert_eq!(body(None), json!({"code": "code_erin", "device_name": "erin desktop", "device_kind": "app"}));
}

/// An answer is kept with the number of the text, so another text needs
/// another number.
#[test]
fn the_text_about_calls_is_the_one_with_this_number() {
    let shown = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../slint-app/ui/calls/text.slint")).unwrap();
    let text = "Calls in this organization are turned into text. Both people in a call can read it, and so can the agents they allow. \
                The speech engine is the organization’s own or a service that it chooses. By joining you agree to this. \
                You can turn it off for yourself later in Account.";
    assert_eq!(clarp_core::people::CALL_TEXT, 2);
    assert!(shown.contains(&format!("@tr(\"{text}\")")), "another text has another number, in every app and at the organization");
}

#[test]
fn a_call_is_found_again_by_the_note_this_computer_kept() {
    let id = call_id("call_first");
    assert_eq!(CallId::restore(&id.saved()), Some(id.clone()));
    assert_eq!(CallId::restore(&json!({"call": ""})), None);
    assert_eq!(CallId::restore(&json!(null)), None);
    assert!(!format!("{id:?}").contains("call_first"));
}

#[test]
fn a_chats_calls_come_newest_first() {
    let page = parse_calls(&answer("calls"));
    assert_eq!((page.calls.len(), page.next), (1, None));
    assert_eq!(page.calls[0], call("call-ended"));
    let mut more = answer("calls");
    // The server counts back by time.
    more.insert("next_before".into(), json!(THEN));
    assert_eq!(parse_calls(&more).next, Some(THEN));
}

#[test]
fn what_was_said_is_read_with_who_said_it_and_when() {
    let written = parse_transcript(&answer("call-transcript")).unwrap();
    assert_eq!((&written.call, written.started_ms, written.duration_ms), (&call_id("call_first"), THEN, 720_000));
    let said: Vec<_> = written.said.iter().map(|one| (written.name(&one.speaker), one.start_ms, one.end_ms, one.text.as_str())).collect();
    assert_eq!(said, [
        (Some("alice"), 3_000, 5_200, "Shall we ship on Friday?"),
        (Some("bob"), 7_000, 9_400, "Yes, if the migration test is green."),
    ]);
    assert_eq!(written.gaps.len(), 1);
    assert_eq!((written.gaps[0].start_ms, written.gaps[0].end_ms), (250_000, 272_000));
    // Another form of it is none that this app reads.
    let mut other = answer("call-transcript");
    other.insert("schema".into(), json!("pod.call-transcript/2"));
    assert!(parse_transcript(&other).is_none());
}

#[test]
fn every_refusal_is_said_in_words() {
    for name in [
        "call-start-busy", "call-start-already", "call-start-too-many", "calls-unavailable", "call-over", "call-not-found",
        "call-answered-elsewhere", "call-forbidden", "call-person-required", "call-consent-off", "call-consent-unanswered",
        "call-transcript-deleted", "transcript-fixed", "transcription-consent-outdated", "transcription-consent-person-required",
    ] {
        let failure = refused(name);
        let said = failure.sentence();
        assert!(is_sentence(&said), "{name}: {said}");
        for not_ours in ["_", "bob", "error", "409"] {
            assert!(!said.contains(not_ours), "{name}: {said}");
        }
    }
    // Who it is with is not said: that is theirs to tell.
    assert_eq!(refused("call-start-busy").sentence(), "This person is in another call.");
    assert!(refused("call-over").ends_call() && refused("call-not-found").ends_call() && refused("call-forbidden").ends_call());
    assert!(!refused("call-start-busy").ends_call() && !OrgFailure::Unreachable.ends_call());
}
