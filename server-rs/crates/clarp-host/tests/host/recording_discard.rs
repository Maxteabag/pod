//! `DELETE /recordings/sessions/{id}`: a take the user threw away, already streamed in part.
use super::*;

const OWNER: &str = "recordings-owner";

fn put_chunk(host: &Host, id: &str, seq: u32, bytes: &[u8]) -> Fetched {
    let path = format!("/recordings/sessions/{id}/chunks/{seq}");
    fetch(host, OWNER, "PUT", &path, &[], bytes)
}

fn open_session(host: &Host, client_id: &str) -> String {
    let (code, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": client_id, "title": "Private thought"})),
    );
    assert_eq!(code, 201, "{session}");
    session["id"].as_str().unwrap().to_string()
}

#[test]
fn a_discarded_session_is_deleted_and_never_offered_for_recovery() {
    let place = Place::new("recordings-discard");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(
        info["contract"]["features"]["recording_session_discard"],
        315
    );
    let kept = open_session(&host, "kept");
    let id = open_session(&host, "thrown-away");
    for session in [&kept, &id] {
        for seq in 0..2 {
            let put = put_chunk(&host, session, seq, b"spoken words");
            assert_eq!(put.status, 200, "{}", put.text());
        }
    }
    let recordings = place.root.join("data/recordings");
    let chunks = recordings.join("chunks");
    assert!(chunks.join(&id).join("seg_00001.m4a").is_file());
    let leftover = recordings.join("leftover").join(&id);
    std::fs::create_dir_all(&leftover).unwrap();
    std::fs::write(leftover.join("seg_00000.m4a"), b"spoken words").unwrap();

    let path = format!("/recordings/sessions/{id}");
    assert_eq!(host.ask_as("", "DELETE", &path, None).0, 401);
    // Again, and for one the Host never had: the same answer.
    for _ in 0..2 {
        let (code, gone) = host.ask("DELETE", &path, None);
        assert_eq!(code, 200, "{gone}");
        assert_eq!(gone, json!({"ok": true, "id": id, "status": "discarded"}));
    }
    let (code, unknown) = host.ask("DELETE", "/recordings/sessions/rec_unknown", None);
    assert_eq!((code, &unknown["ok"]), (200, &json!(true)), "{unknown}");

    assert!(!chunks.join(&id).exists());
    assert!(!leftover.exists());
    let offered = host.get("/recordings/sessions");
    assert_eq!(offered["total"], 1, "{offered}");
    assert_eq!(offered["sessions"][0]["id"], kept);
    assert_eq!(offered["sessions"][0]["received_seqs"], json!([0, 1]));

    // What was still on its way is refused and leaves nothing behind.
    assert_eq!(put_chunk(&host, &id, 2, b"late words").status, 410);
    assert!(!chunks.join(&id).exists());
    let finalize = json!({"recover": true});
    let (code, _) = host.ask("POST", &format!("{path}/finalize"), Some(&finalize));
    assert_eq!(code, 410);
    assert_eq!(host.ask("GET", &path, None).0, 410);
    let again = json!({"client_id": "thrown-away"});
    assert_eq!(
        host.ask("POST", "/recordings/sessions", Some(&again)).0,
        410
    );

    // A stop between the discard and the removal of its files is made up for at the next start.
    host.kill();
    std::fs::create_dir_all(chunks.join(&id)).unwrap();
    std::fs::write(chunks.join(&id).join("seg_00000.m4a"), b"spoken words").unwrap();
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/recordings/sessions")["total"], 1);
    assert!(!chunks.join(&id).exists());
    assert!(chunks.join(&kept).join("seg_00000.m4a").is_file());
}

#[test]
fn a_discard_finds_the_session_by_its_client_id_and_leaves_a_saved_recording_alone() {
    let place = Place::new("recordings-discard-keys");
    let host = place.start_with_token(OWNER);
    // The device never got the answer to its create.
    let id = open_session(&host, "answer-lost");
    let (code, gone) = host.ask("DELETE", "/recordings/sessions/answer-lost", None);
    assert_eq!((code, &gone["id"]), (200, &json!(id)), "{gone}");
    assert_eq!(host.get("/recordings/sessions")["total"], 0);

    let saved = open_session(&host, "saved");
    assert_eq!(put_chunk(&host, &saved, 0, b"kept words").status, 200);
    let path = format!("/recordings/sessions/{saved}");
    let one = json!({"total_chunks": 1});
    let (code, recording) = host.ask("POST", &format!("{path}/finalize"), Some(&one));
    assert_eq!(code, 200, "{recording}");
    let (code, answer) = host.ask("DELETE", &path, None);
    assert_eq!(code, 200, "{answer}");
    assert_eq!(answer["status"], "finalized");
    assert_eq!(answer["recording_id"], recording["id"]);
    let file = recording["file_path"].as_str().unwrap();
    assert_eq!(std::fs::read(file).unwrap(), b"kept words");
}

#[test]
fn a_discarded_call_leaves_neither_audio_nor_what_was_said_of_it() {
    let place = Place::new("recordings-discard-call");
    let host = place.start_with_token(OWNER);
    let (code, session) = host.ask(
        "POST",
        "/recordings/sessions",
        Some(&json!({"client_id": "call", "kind": "call", "call": {"call_id": "call-1"}})),
    );
    assert_eq!(code, 201, "{session}");
    let id = session["id"].as_str().unwrap();
    assert_eq!(put_chunk(&host, id, 0, b"spoken words").status, 200);
    let path = format!("/recordings/sessions/{id}");
    assert_eq!(host.ask("DELETE", &path, None).0, 200);
    assert_eq!(host.get("/recordings/sessions?kind=all")["total"], 0);
    assert!(!place.root.join("data/recordings/chunks").join(id).exists());
    host.kill();
    let db = rusqlite::Connection::open(place.root.join("data/recordings.sqlite")).unwrap();
    let context: Option<String> = db
        .query_row("SELECT context_json FROM recording_sessions", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(context, None);
}
