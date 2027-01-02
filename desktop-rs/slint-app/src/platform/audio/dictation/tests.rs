//! Drive the recording, response and notice turns independently, without
//! an audio device, event loop or network requests.

use super::*;
use clarp_core::artifact_summary::scope;
use clarp_core::audio::RecordingLease;
use clarp_core::org_client::Turn;
use clarp_engine::people::Remote;
use clarp_net::by_agent;

use crate::control::{acting, acting_for, commanded_by};

const CHAT: &str = "@peer/x";
const BASE: &str = "https://peer.invalid";

fn primary(id: &str) -> Route {
    static CLIENT: std::sync::OnceLock<MediaPairing> = std::sync::OnceLock::new();
    Route {
        primary: (!id.is_empty()).then(|| scope(id, "https://same.invalid", "fixture")),
        connection: CLIENT.get_or_init(pairing).clone(),
        unnamed: false,
        peer: None,
        agent: Some(DictationAgent::Id("agent-x".into())),
    }
}

// Use the real opaque client stamps. These engines never connect.
fn engine() -> Engine {
    Engine::new(clarp_engine::Config {
        base_url: BASE.into(),
        token: "fixture".into(),
        settings: clarp_core::settings::Settings::in_memory(),
        workspace_store: None,
        keyring: false,
        transcript_cache: None,
        form_events: None,
    }, || {}).unwrap()
}

fn pairing() -> MediaPairing {
    engine().media_pairing_for("").unwrap()
}

fn peer(stamp: &MediaPairing, credential: &str) -> Route {
    let mut route = primary("A");
    route.peer = Some(Peer {
        base: BASE.into(),
        scope: (!credential.is_empty()).then(|| scope("peer", BASE, credential)),
        pairing: stamp.clone(),
    });
    route
}

fn capture(d: &mut Dictations, session: &str, tag: &str, route: Route) {
    d.recording = tag.into();
    d.capture(session, Some(route));
    d.recording.clear();
}

fn ready(d: &mut Dictations, session: &str, tag: &str) {
    let mut notices = Vec::new();
    d.stage(tag, session, Stage::Ready(Transcript {
        text: "fixture".into(),
        trace: "trace".into(),
        transcription: "id".into(),
        hands_free: false,
    }), &mut notices);
    assert_eq!(notices, [Notice::Dictation(tag.into())]);
}

fn notice(d: &mut Dictations, tag: &str, route: Route) -> Option<String> {
    d.take(tag, |_| Some(route), |_, _| panic!("unexpected upload")).map(|said| said.target)
}

/// Whoever ends a recording sends it. Where it ends by itself, it is the
/// doing of whoever began it. One's own Host hears that, and an organization
/// also which agent it was.
#[test]
fn what_was_dictated_is_sent_by_whoever_ended_it() {
    let agent = Remote::Agent("agent-alice".into(), Turn::Owner);
    let does = |agents: bool, what: &mut dyn FnMut()| {
        if !agents {
            return what();
        }
        by_agent::acting(true, || commanded_by(agent.clone(), || { what(); Ok(()) })).unwrap();
    };
    for (begun, ended, sent) in [
        (true, Some(true), true), (true, Some(false), false), (false, Some(true), true),
        (false, Some(false), false), (true, None, true), (false, None, false),
    ] {
        let mut d = Dictations { recording: "one".into(), ..Default::default() };
        does(begun, &mut || d.capture("x", Some(primary("A"))));
        if let Some(ended) = ended {
            does(ended, &mut || d.end());
        }
        d.recording.clear();
        ready(&mut d, "x", "one");
        let said = d.take("one", |_| Some(primary("A")), |_, _| {}).unwrap();
        let sender = acting_for(said.by, || (acting(), by_agent::acts()));
        assert_eq!(sender, (sent.then(|| agent.clone()), sent), "begun by an agent: {begun}, ended by one: {ended:?}");
    }
}

#[test]
fn an_unidentified_engine_or_absent_peer_cannot_supply_a_destination() {
    let engine = engine();
    assert!(!Route::read(&engine, "x").unwrap().verified());
    assert!(Route::read(&engine, CHAT).is_none());
}

#[test]
fn same_address_replacement_before_reply_or_after_queue_retires_the_recording() {
    for before_reply in [true, false] {
        let mut d = Dictations::default();
        capture(&mut d, "x", "one", primary("A"));
        d.stage("one", "x", Stage::Upload { wav: vec![1], id: "id".into() }, &mut vec![]);
        let mut posts = 0;
        d.take("one", |_| Some(primary("A")), |_, _| posts += 1);
        assert_eq!(posts, 1);
        if before_reply {
            let mut notices = vec![];
            d.observe(|_| Some(primary("B")), &[Change::ServerInfo], &mut notices);
            assert_eq!(notices, [Notice::Undelivered(String::new()), Notice::Changed], "nothing written down yet");
            assert!(d.posted("one").is_none());
        } else {
            ready(&mut d, "x", "one");
            // The engine changed without a corresponding audio endpoint change.
            assert_eq!(notice(&mut d, "one", primary("B")), None);
            assert!(d.undelivered.take().is_some_and(|words| !words.is_empty()), "a dropped dictation is reported with its words");
        }
        assert_eq!(notice(&mut d, "one", primary("A")), None);
        assert_eq!(d.requests.in_flight(), 0);
    }
}

#[test]
fn same_owner_waits_for_identification_and_checks_again_on_the_notice_turn() {
    let mut d = Dictations::default();
    capture(&mut d, "x", "first", primary("A"));
    capture(&mut d, "x", "second", primary("A"));
    for tag in ["second", "first"] {
        ready(&mut d, "x", tag);
        assert_eq!(notice(&mut d, tag, primary("")), None);
    }
    let mut notices = Vec::new();
    d.observe(|_| Some(primary("")), &[Change::Endpoint], &mut notices);
    assert!(notices.is_empty());
    assert_eq!(d.requests.for_session("x"), 2);
    for _ in 0..2 {
        d.observe(|_| Some(primary("A")), &[Change::ServerInfo], &mut notices);
    }
    assert_eq!(notices, [
        Notice::Dictation("second".into()), Notice::Dictation("first".into()), Notice::Changed,
    ]);
    assert_eq!(notice(&mut d, "second", primary("A")).as_deref(), Some("x"));
    assert_eq!(notice(&mut d, "second", primary("A")), None);
    assert_eq!(notice(&mut d, "first", primary("B")), None);
    assert_eq!(d.requests.in_flight(), 0);
}

#[test]
fn an_unnamed_host_cannot_transfer_a_result_to_another_connection() {
    let (a, b) = (pairing(), pairing());
    let unnamed = |p: &MediaPairing| Route {
        primary: Some(scope("", BASE, "fixture")),
        connection: p.clone(),
        unnamed: true,
        ..primary("")
    };
    let mut d = Dictations::default();
    for tag in ["first", "second"] {
        capture(&mut d, "x", tag, unnamed(&a));
        ready(&mut d, "x", tag);
    }
    assert_eq!(notice(&mut d, "first", unnamed(&a)).as_deref(), Some("x"));
    assert_eq!(notice(&mut d, "second", unnamed(&b)), None);
}

#[test]
fn a_qualified_name_cannot_authorize_a_rebuilt_repaired_or_rotated_peer() {
    let (a, b) = (pairing(), pairing());
    let mut changed_agent = peer(&a, "key");
    changed_agent.agent = Some(DictationAgent::Id("other".into()));
    let mut changed_primary = peer(&a, "key");
    changed_primary.primary = primary("B").primary;
    for now in [
        Some(peer(&b, "key")), Some(peer(&b, "")), Some(peer(&a, "rotated")),
        Some(changed_agent), Some(changed_primary), None,
    ] {
        let mut d = Dictations::default();
        capture(&mut d, CHAT, "one", peer(&a, "key"));
        ready(&mut d, CHAT, "one");
        assert!(d.take("one", |_| now, |_, _| unreachable!()).is_none());
        assert_eq!(d.requests.in_flight(), 0);
    }
    let mut d = Dictations::default();
    capture(&mut d, CHAT, "one", peer(&a, "key"));
    ready(&mut d, CHAT, "one");
    d.observe(|_| Some(peer(&a, "key")), &[Change::PeerRepaired(BASE.into())], &mut vec![]);
    assert_eq!(notice(&mut d, "one", peer(&a, "key")), None);
}

#[test]
fn replacement_while_waiting_drops_only_the_affected_upload() {
    let a = pairing();
    let mut d = Dictations::default();
    for (tag, target, route) in [("one", CHAT, peer(&a, "key")), ("two", "x", primary("A"))] {
        capture(&mut d, target, tag, route);
        d.stage(tag, target, Stage::Upload { wav: vec![1], id: tag.into() }, &mut vec![]);
    }
    let mut suspended = peer(&a, "key");
    suspended.primary = None;
    assert_eq!(notice(&mut d, "one", suspended), None);
    assert_eq!(notice(&mut d, "two", primary("")), None);
    let mut notices = Vec::new();
    d.observe(|s| Some(if s == CHAT { peer(&a, "new") } else { primary("A") }),
        &[Change::ServerInfo, Change::Roster], &mut notices);
    assert_eq!(notices, [Notice::Dictation("two".into()), Notice::Undelivered(String::new()), Notice::Changed]);
    assert_eq!(notice(&mut d, "one", peer(&a, "key")), None);
    assert_eq!(d.requests.for_session(CHAT), 0);
    let mut uploads = 0;
    d.take("two", |_| Some(primary("A")), |_, _| uploads += 1);
    assert_eq!(uploads, 1);
    ready(&mut d, "x", "two");
    assert_eq!(notice(&mut d, "two", primary("A")).as_deref(), Some("x"));
    assert_eq!(d.requests.in_flight(), 0);
}

#[test]
fn live_fallback_waits_for_the_same_peer_and_preserves_the_original_id() {
    let a = pairing();
    let mut d = Dictations::default();
    capture(&mut d, CHAT, "live", peer(&a, "key"));
    // A stopped live request releases its count before falling back.
    d.requests.start("live", CHAT);
    assert_eq!(d.requests.finish("live").as_deref(), Some(CHAT));
    d.stage("live", CHAT, Stage::Upload { wav: vec![3, 4], id: "original".into() }, &mut vec![]);
    assert_eq!(notice(&mut d, "live", peer(&a, "")), None);
    let mut notices = vec![];
    d.observe(|_| Some(peer(&a, "key")), &[Change::Roster], &mut notices);
    assert_eq!(notices, [Notice::Dictation("live".into()), Notice::Changed]);
    let mut uploads = Vec::new();
    for _ in 0..2 {
        d.take("live", |_| Some(peer(&a, "key")), |wav, id| uploads.push((wav, id.to_owned())));
    }
    assert_eq!(uploads, [(vec![3, 4], "original".to_owned())]);
    assert_eq!(d.posted("live"), Some((CHAT.into(), "original".into())));
    ready(&mut d, CHAT, "live");
    assert_eq!(notice(&mut d, "live", peer(&a, "key")).as_deref(), Some(CHAT));
    assert_eq!(d.requests.in_flight(), 0);
}

#[test]
fn cancellation_and_unverified_capture_cannot_adopt_a_future_route() {
    let mut d = Dictations::default();
    capture(&mut d, "x", "unknown", primary(""));
    assert!(d.pending.is_empty());
    capture(&mut d, "x", "old", primary("A"));
    ready(&mut d, "x", "old");
    assert_eq!(notice(&mut d, "old", primary("")), None);
    d.recording = "active".into();
    d.capture("x", Some(primary("A")));
    assert!(d.cancel_session("x"));
    assert_eq!(d.pending.len(), 1);
    assert_eq!(notice(&mut d, "old", primary("A")), None);
    ready(&mut d, "x", "active");
    let mut notices = Vec::new();
    d.stage("active", "x", Stage::Upload { wav: vec![1], id: "duplicate".into() }, &mut notices);
    assert!(notices.is_empty());
    assert!(d.clear(&mut vec![]));
    assert_eq!(notice(&mut d, "active", primary("A")), None);
    assert_eq!(d.requests.in_flight(), 0);
}

#[test]
fn a_verified_recording_can_wait_but_cannot_continue_on_a_new_route() {
    let mut d = Dictations { recording: "active".into(), ..Default::default() };
    d.capture("x", None);
    assert!(!d.capturing());
    d.capture("x", Some(primary("A")));
    assert!(d.capturing());
    let mut notices = Vec::new();
    d.observe(|_| Some(primary("")), &[Change::Endpoint], &mut notices);
    assert!(d.capturing());
    d.observe(|_| Some(primary("B")), &[Change::ServerInfo], &mut notices);
    assert!(!d.capturing());
    d.observe(|_| Some(primary("A")), &[Change::ServerInfo], &mut notices);
    assert!(!d.capturing());
}

#[test]
fn a_dictation_the_microphone_cut_short_says_so_when_it_is_delivered() {
    for cut in [true, false] {
        let mut d = Dictations::default();
        capture(&mut d, "x", "one", primary("A"));
        if cut {
            d.cut_short("one");
        }
        ready(&mut d, "x", "one");
        let said = d.take("one", |_| Some(primary("A")), |_, _| unreachable!()).unwrap();
        assert_eq!(said.to_draft, cut);
    }
}

#[test]
fn a_reverified_peer_waits_for_its_agent_and_checks_again_at_delivery() {
    let a = pairing();
    let pending = || Route { agent: Some(DictationAgent::Pending), ..peer(&a, "key") };
    let mut d = Dictations::default();
    capture(&mut d, CHAT, "unverified", pending());
    assert!(d.pending.is_empty());
    for tag in ["same", "changed", "missing"] {
        capture(&mut d, CHAT, tag, peer(&a, "key"));
        ready(&mut d, CHAT, tag);
        assert_eq!(notice(&mut d, tag, pending()), None);
    }
    let mut notices = Vec::new();
    d.observe(|_| Some(pending()), &[Change::ServerInfo], &mut notices);
    assert!(notices.is_empty());
    assert_eq!(d.requests.for_session(CHAT), 3);
    d.observe(|_| Some(peer(&a, "key")), &[Change::Roster], &mut notices);
    assert_eq!(notices, [
        Notice::Dictation("same".into()), Notice::Dictation("changed".into()),
        Notice::Dictation("missing".into()), Notice::Changed,
    ]);
    let changed = Route { agent: Some(DictationAgent::Id("agent-y".into())), ..peer(&a, "key") };
    assert_eq!(notice(&mut d, "changed", changed), None);
    assert!(d.take("missing", |_| None, |_, _| unreachable!()).is_none());
    assert_eq!(notice(&mut d, "same", peer(&a, "key")).as_deref(), Some(CHAT));
    assert_eq!(d.requests.in_flight(), 0);
    assert!(d.pending.is_empty());
}

/// A recorder without a sound device or a network.
fn audio(engine: &Engine, path: &std::path::Path) -> Audio {
    use crate::platform::audio_output::Unavailable;
    Audio {
        speech_rate: clarp_core::audio::PLAYBACK_RATE,
        auto_play: true,
        player: Default::default(),
        coordinator: None,
        remote: Default::default(),
        output: Box::new(Unavailable),
        output_generation: 0,
        api: clarp_net::ApiClient::new(engine.runtime(), |_| unreachable!()),
        base: None,
        token: String::new(),
        download_tag: String::new(),
        next_tag: 0,
        dictations: Dictations::default(),
        lease: RecordingLease::new(Some(path.to_owned())),
        capture: None,
        recording: false,
        recording_session: String::new(),
        live_path: None,
        live: Default::default(),
        notices: vec![],
        media: None,
        ended: None,
        retrying: false,
    }
}

#[test]
fn an_early_final_releases_only_its_own_lease_before_a_roster_refresh() {
    use crate::platform::live_dictation::LiveOutcome;
    use clarp_core::transcription::LiveFinal;

    let engine = engine();
    let route = || Route { connection: engine.media_pairing_for("").unwrap(), ..primary("A") };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mic");
    let mut audio = audio(&engine, &path);
    let commit = |text: &str| LiveOutcome::Committed {
        target_session: "x".into(),
        result: LiveFinal {
            text: text.into(), language: String::new(), engine: String::new(),
            trace_id: "trace".into(), transcription_id: "original".into(),
        },
    };
    for (tag, text) in [("words", "  hello  "), ("empty", "  ")] {
        capture(&mut audio.dictations, "x", "older", route());
        assert!(audio.lease.acquire("x"));
        audio.recording = true;
        audio.recording_session = "x".into();
        audio.dictations.recording = tag.into();
        audio.dictations.capture("x", Some(route()));
        audio.apply_live_outcome("older", commit("late"));
        assert!(audio.lease.active() && audio.recording() && audio.dictations.capturing());
        assert_eq!(notice(&mut audio.dictations, "older", route()).as_deref(), Some("x"));
        audio.notices.clear();
        audio.apply_live_outcome(tag, commit(text));
        assert!(!audio.recording() && audio.recording_target().is_empty());
        assert!(audio.dictations.recording.is_empty());
        assert!(!audio.lease.active());
        assert!(RecordingLease::new(Some(path.clone())).acquire("other"));
        audio.recheck_dictations(&engine, &[Change::Roster]);
        audio.stop_recording();
        let errors = audio.notices.iter().filter(|notice| matches!(notice, Notice::Error(_))).count();
        assert_eq!(errors, usize::from(tag == "empty"), "only silence is mentioned");
        if tag == "words" {
            assert_eq!(audio.notices, [Notice::Dictation(tag.into()), Notice::Changed]);
            let said = audio.dictations.take(tag, |_| Some(route()), |_, _| unreachable!()).unwrap();
            let Said::Words(result) = said.what else { panic!("words") };
            assert_eq!((said.target.as_str(), result.text.as_str(), result.transcription.as_str()), ("x", "hello", "original"));
        } else {
            assert!(matches!(audio.notices[..], [Notice::Error(_), Notice::Changed]));
        }
        assert!(audio.dictations.pending.is_empty());
        assert_eq!(audio.transcriptions_in_flight(), 0);
    }
}

// ---- to a teammate

/// How the window names a teammate's chat.
const BOB: &str = "teammate:0";

/// Only the computer that writes it down.
fn own(id: &str) -> Route {
    Route { agent: None, ..primary(id) }
}

fn upload(d: &mut Dictations, tag: &str, wav: &[u8]) {
    d.stage(tag, BOB, Stage::Upload { wav: wav.to_vec(), id: tag.into() }, &mut vec![]);
}

fn sound(said: Option<Delivery>) -> (Vec<u8>, bool) {
    let said = said.expect("it is delivered");
    assert_eq!(said.target, BOB);
    let Said::Sound(wav) = said.what else { panic!("the recording itself") };
    (wav, said.to_draft)
}

#[test]
fn ones_own_computer_writes_down_what_is_said_to_a_teammate() {
    let engine = engine();
    let route = Route::read(&engine, BOB).expect("it has an address and a key");
    assert!(route.agent.is_none() && route.peer.is_none() && !route.verified(), "nothing has answered there yet");

    let mut d = Dictations::default();
    capture(&mut d, BOB, "one", own("A"));
    upload(&mut d, "one", &[1, 2]);
    let mut posted = Vec::new();
    assert!(d.take("one", |_| Some(own("A")), |wav, id| posted.push((wav, id.to_owned()))).is_none());
    assert_eq!(posted, [(vec![1, 2], "one".to_owned())]);
    ready(&mut d, BOB, "one");
    let said = d.take("one", |_| Some(own("A")), |_, _| unreachable!()).unwrap();
    assert_eq!((said.target.as_str(), said.to_draft), (BOB, false));
    assert!(matches!(said.what, Said::Words(words) if words.text == "fixture"));
    assert_eq!(d.requests.in_flight(), 0);
}

#[test]
fn without_a_computer_a_teammate_gets_the_recording_itself() {
    for route in [None, Some(own(""))] {
        let mut d = Dictations { recording: "active".into(), ..Default::default() };
        d.capture("x", None);
        assert!(!d.capturing(), "an agent can only read");
        d.capture(BOB, route);
        assert!(d.capturing() && !d.written_down());
        d.recording.clear();
        upload(&mut d, "active", &[7]);
        assert_eq!(sound(d.take("active", |_| None, |_, _| panic!("there is no computer"))), (vec![7], false));
        assert_eq!(d.requests.in_flight(), 0);
        assert!(d.pending.is_empty());
    }
}

/// What was said to an agent is dropped with the computer it was for. A
/// teammate is somewhere else, and can hear what nobody wrote down.
#[test]
fn nothing_said_to_a_teammate_is_lost_with_the_computer_that_writes_it_down() {
    type Way<'a> = &'a dyn Fn(&mut Dictations, &mut Vec<Notice>);
    let other = |d: &mut Dictations, notices: &mut Vec<Notice>| d.observe(|_| Some(own("B")), &[Change::ServerInfo], notices);
    let none = |d: &mut Dictations, notices: &mut Vec<Notice>| d.observe(|_| None, &[Change::ServerInfo], notices);
    let cleared = |d: &mut Dictations, notices: &mut Vec<Notice>| assert!(!d.clear(notices), "nothing is dropped");
    let ways: [Way<'_>; 3] = [&other, &none, &cleared];
    for leave in ways {
        let mut d = Dictations::default();
        for tag in ["ready", "posted", "stopped", "speaking"] {
            capture(&mut d, BOB, tag, own("A"));
        }
        d.recording = "speaking".into();
        ready(&mut d, BOB, "ready");
        for tag in ["posted", "stopped"] {
            upload(&mut d, tag, tag.as_bytes());
        }
        d.take("posted", |_| Some(own("A")), |_, _| {});

        let mut notices = Vec::new();
        leave(&mut d, &mut notices);
        let mut told: Vec<_> = notices.iter().filter(|notice| matches!(notice, Notice::Dictation(_))).collect();
        told.sort_by_key(|notice| format!("{notice:?}"));
        assert_eq!(told, [&Notice::Dictation("posted".into()), &Notice::Dictation("stopped".into())]);
        assert!(!notices.iter().any(|notice| matches!(notice, Notice::Undelivered(_))), "{notices:?}");

        assert!(d.capturing() && !d.written_down(), "the person is still speaking");
        let nobody = |_: Vec<u8>, _: &str| panic!("the other computer is not asked");
        assert!(matches!(d.take("ready", |_| Some(own("B")), nobody).unwrap().what, Said::Words(_)));
        assert_eq!(sound(d.take("stopped", |_| Some(own("B")), nobody)), (b"stopped".to_vec(), false));
        // Words were expected of this one, so the person looks at it first.
        assert_eq!(sound(d.take("posted", |_| Some(own("B")), nobody)), (b"posted".to_vec(), true));
        assert_eq!(d.requests.in_flight(), 0);
    }
}

/// It was written down as it was spoken, and waited for its last words.
#[test]
fn a_recording_for_a_teammate_outlives_the_words_that_do_not_come() {
    for (who, stays) in [(BOB, true), ("x", false)] {
        let mut d = Dictations::default();
        capture(&mut d, who, "live", own("A"));
        d.requests.start("live", who);
        d.given_up("live", vec![5]);
        let mut notices = Vec::new();
        assert_eq!(d.clear(&mut notices), !stays, "only what an agent was told goes with its computer");
        assert_eq!(notices, if stays { vec![Notice::Dictation("live".into())] } else { vec![] });
        let said = d.take("live", |_| None, |_, _| panic!("there is no computer"));
        assert_eq!(said.is_some(), stays);
        if stays {
            assert_eq!(sound(said), (vec![5], true), "words were expected, so the person looks at it first");
        }
        assert_eq!(d.requests.in_flight(), 0);
    }
}

#[test]
fn a_computer_that_is_away_when_the_person_stops_is_not_waited_for() {
    let mut d = Dictations::default();
    capture(&mut d, BOB, "one", own("A"));
    d.observe(|_| Some(own("")), &[Change::Connection], &mut vec![]);
    upload(&mut d, "one", &[3]);
    assert_eq!(sound(d.take("one", |_| Some(own("")), |_, _| unreachable!())), (vec![3], false));
}

#[test]
fn a_recording_that_could_not_be_written_down_waits_with_the_draft() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    let mut audio = audio(&engine, &dir.path().join("mic"));
    capture(&mut audio.dictations, BOB, "one", own("A"));
    upload(&mut audio.dictations, "one", &[9]);
    audio.dictations.take("one", |_| Some(own("A")), |_, _| {});
    audio.transcribed("one", Err("It has no speech model.".into()));
    assert_eq!(audio.notices, [
        Notice::Error("It has no speech model.".into()), Notice::Dictation("one".into()), Notice::Changed,
    ]);
    assert_eq!(sound(audio.dictations.take("one", |_| Some(own("A")), |_, _| panic!("it was asked"))), (vec![9], true));
    assert_eq!(audio.transcriptions_in_flight(), 0);
}

#[test]
fn another_computer_ends_what_is_said_to_an_agent_and_not_to_a_teammate() {
    let engine = engine();
    let dir = tempfile::tempdir().unwrap();
    for (target, route, stays) in [("x", primary("A"), false), (BOB, own("A"), true)] {
        let mut audio = audio(&engine, &dir.path().join("mic"));
        assert!(audio.lease.acquire(target));
        audio.recording = true;
        audio.recording_session = target.into();
        audio.dictations.recording = "one".into();
        audio.dictations.capture(target, Some(route));
        audio.base = Some("http://127.0.0.1:9".parse().unwrap());
        audio.set_endpoint(None, "");
        assert_eq!((audio.recording(), audio.dictations.capturing(), audio.lease.active()), (stays, stays, stays), "{target}");
        assert_eq!(audio.notices.iter().any(|notice| matches!(notice, Notice::Undelivered(_))), !stays);
    }
}

#[test]
fn cancelling_throws_away_what_was_said_to_a_teammate_too() {
    let mut d = Dictations::default();
    capture(&mut d, BOB, "one", own("A"));
    upload(&mut d, "one", &[1]);
    d.take("one", |_| Some(own("A")), |_, _| {});
    assert!(d.cancel_session(BOB));
    assert!(d.pending.is_empty() && d.posted("one").is_none());
    assert_eq!(d.requests.in_flight(), 0);
}
