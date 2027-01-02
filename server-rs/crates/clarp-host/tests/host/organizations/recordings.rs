//! The recording of a call, as it is played and saved on the computer of one of the two.

use std::path::Path;

use super::*;

const CHAT: &str = "room-chat";

/// Every file under a folder that has these bytes in it.
fn holding(folder: &Path, bytes: &[u8]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(holding(&path, bytes));
        } else if let Ok(kept) = std::fs::read(&path)
            && kept.windows(bytes.len()).any(|part| part == bytes)
        {
            found.push(path);
        }
    }
    found
}

#[test]
fn a_recording_is_played_in_parts_and_saved_and_the_host_keeps_no_copy() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("recordings-play");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    alpha.person("bob", "member");
    alpha.chat(CHAT, ["usr-alice", "usr-bob"]);
    alice.agent("agent-alice", Some(ALPHA));
    alpha.lets_in(CHAT, "usr-alice", "agent-alice");
    let open = ["pod-admin", "org", "dm", "open", "--with", "usr-bob"];
    alice.run("agent-alice", &open).done();
    let sound = "canary-voices of both of them in one file";
    let call = alpha.recorded(CHAT, &["usr-alice", "usr-bob"], sound);

    let path = format!("/orgs/{ALPHA}/calls/{call}/recording");
    let asks = |method: &str, path: &str, headers: &[(&str, &str)]| {
        fetch(alice.host(), OWNER, method, path, headers, b"")
    };
    let whole = asks("GET", &path, &[]);
    assert_eq!((whole.status, whole.text().as_str()), (200, sound));
    let etag = format!("\"{call}\"");
    for (name, value) in [
        ("content-type", "audio/flac"),
        ("content-disposition", "attachment"),
        ("cache-control", "private, no-store"),
        ("x-content-type-options", "nosniff"),
        ("etag", etag.as_str()),
    ] {
        assert_eq!(whole.header(name), value, "{name}");
    }
    let part = asks("GET", &path, &[("Range", "bytes=7-12")]);
    assert_eq!((part.status, part.text().as_str()), (206, "voices"));
    let of = format!("bytes 7-12/{}", sound.len());
    assert_eq!(part.header("content-range"), of);
    assert_eq!(asks("GET", &path, &[("Range", "bytes=900-")]).status, 416);
    let one = asks("GET", &format!("{path}?speaker=usr-bob"), &[]);
    assert_eq!(one.text(), "usr-bob alone");
    let nobody = asks("GET", &format!("{path}?speaker=usr-carol"), &[]);
    assert_eq!(nobody.status, 400, "{}", nobody.text());
    let head = asks("HEAD", &path, &[]);
    assert_eq!((head.status, head.body.len()), (200, 0));

    // An agent that reads their chat saves it where it works, and both voices by themselves.
    let saved = alice.place.root.join("call.flac");
    let to = saved.to_str().unwrap();
    let save = [
        "pod-admin",
        "org",
        "call",
        "recording",
        "--call",
        &call,
        "--output",
        to,
    ];
    let came = alice.run("agent-alice", &save);
    assert_eq!(came.exit, 0, "{came:?}");
    assert_eq!(
        came.out["files"][0]["content_type"], "audio/flac",
        "{came:?}"
    );
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), sound);
    let bobs = [&save[..], &["--speaker", "usr-bob", "--force"]].concat();
    assert_eq!(alice.run("agent-alice", &bobs).exit, 0);
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), "usr-bob alone");
    let kept = holding(&alice.place.root.join("data"), b"canary-voices");
    assert_eq!(kept, Vec::<PathBuf>::new());

    // It writes the call down from a file, in pieces, and reads it again.
    let pieces = alice.place.root.join("call.json");
    let said = json!({ "segments": [{ "speaker": "usr-bob", "start_ms": 0, "end_ms": 900,
        "text": "On Friday." }] });
    std::fs::write(&pieces, said.to_string()).unwrap();
    let file = pieces.to_str().unwrap();
    let add = [
        "pod-admin",
        "org",
        "call",
        "add-transcript",
        "--call",
        &call,
        "--file",
        file,
    ];
    let added = alice.run("agent-alice", &add).done();
    assert_eq!(added["call"]["transcript_state"], "ready", "{added}");
    let read = ["pod-admin", "org", "call", "transcript", "--call", &call];
    let read = alice.run("agent-alice", &read).done();
    assert!(
        read["content"].as_str().unwrap().contains("On Friday."),
        "{read}"
    );

    // Told to in their own chat with it, it deletes the recording. Nobody has it then.
    let delete = [
        "pod-admin",
        "org",
        "call",
        "delete-recording",
        "--call",
        &call,
    ];
    let gone = alice.run("agent-alice", &delete).done();
    assert_eq!(gone["call"]["recording"]["state"], "deleted", "{gone}");
    assert_eq!(asks("GET", &path, &[]).status, 410);
    let late = alice.run("agent-alice", &bobs);
    assert!(
        late.exit == 1 && format!("{late:?}").contains("it was deleted"),
        "{late:?}"
    );
}
