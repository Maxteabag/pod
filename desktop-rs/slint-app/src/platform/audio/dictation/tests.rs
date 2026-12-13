//! Drive the recording, response and notice turns independently, without
//! an audio device, event loop or network requests.

use super::*;
use clarp_core::artifact_summary::scope;

const CHAT: &str = "@peer/x";
const BASE: &str = "https://peer.invalid";

fn primary(id: &str) -> Route {
    Route {
        primary: (!id.is_empty()).then(|| scope(id, "https://same.invalid", "fixture")),
        unnamed: None,
        peer: None,
        agent: "agent-x".into(),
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

fn peer(stamp: &MediaPairing, credential: &str, epoch: u64) -> Route {
    let mut route = primary("A");
    route.peer = Some(Peer {
        base: BASE.into(),
        scope: (!credential.is_empty()).then(|| scope("peer", BASE, credential)),
        pairing: stamp.clone(),
        live_epoch: epoch,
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
    d.take(tag, |_| Some(route), |_, _| panic!("unexpected upload")).map(|(target, _)| target)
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
            d.observe(|_| Some(primary("B")), &[Change::ServerInfo], &mut vec![]);
            assert!(d.posted("one").is_none());
        } else {
            ready(&mut d, "x", "one");
            // The engine changed without a corresponding audio endpoint change.
            assert_eq!(notice(&mut d, "one", primary("B")), None);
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
        unnamed: Some(p.clone()),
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
    let mut changed_agent = peer(&a, "key", 1);
    changed_agent.agent = "other".into();
    let mut changed_primary = peer(&a, "key", 1);
    changed_primary.primary = primary("B").primary;
    for now in [
        Some(peer(&b, "key", 1)), Some(peer(&b, "", 0)), Some(peer(&a, "rotated", 1)),
        Some(changed_agent), Some(changed_primary), None,
    ] {
        let mut d = Dictations::default();
        capture(&mut d, CHAT, "one", peer(&a, "key", 1));
        ready(&mut d, CHAT, "one");
        assert!(d.take("one", |_| now, |_, _| unreachable!()).is_none());
        assert_eq!(d.requests.in_flight(), 0);
    }
    let mut d = Dictations::default();
    capture(&mut d, CHAT, "one", peer(&a, "key", 1));
    ready(&mut d, CHAT, "one");
    d.observe(|_| Some(peer(&a, "key", 1)), &[Change::PeerRepaired(BASE.into())], &mut vec![]);
    assert_eq!(notice(&mut d, "one", peer(&a, "key", 1)), None);
}

#[test]
fn replacement_while_waiting_drops_only_the_affected_upload() {
    let a = pairing();
    let mut d = Dictations::default();
    for (tag, target, route) in [("one", CHAT, peer(&a, "key", 1)), ("two", "x", primary("A"))] {
        capture(&mut d, target, tag, route);
        d.stage(tag, target, Stage::Upload { wav: vec![1], id: tag.into() }, &mut vec![]);
    }
    let mut suspended = peer(&a, "key", 1);
    suspended.primary = None;
    assert_eq!(notice(&mut d, "one", suspended), None);
    assert_eq!(notice(&mut d, "two", primary("")), None);
    let mut notices = Vec::new();
    d.observe(|s| Some(if s == CHAT { peer(&a, "new", 1) } else { primary("A") }),
        &[Change::ServerInfo, Change::Roster], &mut notices);
    assert_eq!(notices, [Notice::Dictation("two".into()), Notice::Changed]);
    assert_eq!(notice(&mut d, "one", peer(&a, "key", 1)), None);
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
    let (a, reconnect) = (pairing(), pairing());
    let mut d = Dictations::default();
    capture(&mut d, CHAT, "live", peer(&a, "key", 1));
    // A stopped live request releases its count before falling back.
    d.requests.start("live", CHAT);
    assert_eq!(d.requests.finish("live").as_deref(), Some(CHAT));
    d.stage("live", CHAT, Stage::Upload { wav: vec![3, 4], id: "original".into() }, &mut vec![]);
    d.observe(|_| Some(peer(&reconnect, "", 1)), &[Change::Roster], &mut vec![]);
    assert_eq!(notice(&mut d, "live", peer(&reconnect, "", 1)), None);
    let mut notices = vec![];
    d.observe(|_| Some(peer(&reconnect, "key", 2)), &[Change::Roster], &mut notices);
    assert_eq!(notices, [Notice::Dictation("live".into()), Notice::Changed]);
    let mut uploads = Vec::new();
    for _ in 0..2 {
        d.take("live", |_| Some(peer(&reconnect, "key", 2)), |wav, id| uploads.push((wav, id.to_owned())));
    }
    assert_eq!(uploads, [(vec![3, 4], "original".to_owned())]);
    assert_eq!(d.posted("live"), Some((CHAT.into(), "original".into())));
    ready(&mut d, CHAT, "live");
    assert_eq!(notice(&mut d, "live", peer(&reconnect, "key", 2)).as_deref(), Some(CHAT));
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
    assert!(d.clear());
    assert_eq!(notice(&mut d, "active", primary("A")), None);
    assert_eq!(d.requests.in_flight(), 0);
}

#[test]
fn a_verified_recording_can_wait_but_cannot_continue_on_a_new_route() {
    let mut d = Dictations::default();
    d.recording = "active".into();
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
