//! What artifacts were comes along when their agent moves to another Host (feature
//! `artifact_history`).

use super::artifact_versions::{files_of, history, made, numbers, one, png, restored, wav};
use super::audio_artifacts::{TOKEN, upload};
use super::*;

/// Has an agent move from one Host to another, as its owner runs it, and answers what it said.
fn moved(from: &Host, place: &Place, to: &Host, session: &str) -> String {
    let moved = place
        .host_command()
        .args(["import", "--from", &from.address, "--session", session])
        .args(["--host", &to.address])
        .env("CLARP_HOST_TOKEN", TOKEN)
        .env("CLARP_SOURCE_TOKEN", TOKEN)
        .ended();
    let why = String::from_utf8_lossy(&moved.stderr);
    assert!(moved.status.success(), "{why}");
    String::from_utf8_lossy(&moved.stdout).into_owned()
}

/// Takes away the one kept file these words are in.
fn loses(place: &Place, words: &str) {
    let folders = std::fs::read_dir(place.root.join("data/media")).unwrap();
    let files = folders.flat_map(|folder| std::fs::read_dir(folder.unwrap().path()).unwrap());
    let holds = |path: &PathBuf| {
        let bytes = std::fs::read(path).unwrap();
        bytes
            .windows(words.len())
            .any(|part| part == words.as_bytes())
    };
    let found: Vec<PathBuf> = files
        .map(|file| file.unwrap().path())
        .filter(holds)
        .collect();
    assert_eq!(found.len(), 1, "{words}: {found:?}");
    std::fs::remove_file(&found[0]).unwrap();
}

#[test]
fn an_agent_that_moves_brings_what_its_artifacts_were_and_goes_on_with_them() {
    let (old_place, new_place) = (Place::new("versions-from"), Place::new("versions-to"));
    let old = old_place.start_with_token(TOKEN);
    let session = old.new_agent("Mover");
    let file = |name: &str, mime: &str, bytes: &[u8]| {
        let asset = upload(&old, &session, name, mime, bytes);
        json!({ "url": asset["url"], "mime_type": asset["mime_type"], "file_name": name })
    };
    // Texts that a list of artifacts leaves out, because they are long.
    let long = |word: &str| format!("# {word}\n\n{}", format!("More of {word}.\n").repeat(600));
    let words = |word: &str| json!({ "content": long(word) });
    let report = |word: &str| {
        let version = word.replace(' ', "-");
        json!({ "content": format!("<pre>{}</pre>", long(word)), "version": version, "read_only": true })
    };
    let paper = |word: &str| {
        let bytes = format!("%PDF-1.7 {word}");
        file(&format!("{word}.pdf"), "application/pdf", bytes.as_bytes())
    };
    // A book whose chapters have files of their own, and a picture each.
    let tracks: Vec<Value> = (1..=4)
        .map(|at| file(&format!("part-{at}.wav"), "audio/x-wav", &wav(1, at)))
        .collect();
    let cover = file("cover.png", "image/png", &png("cover"));
    let chapter = |at: usize, track: usize| {
        json!({ "title": format!("Chapter {at}"), "start_ms": 0, "duration_ms": 1_000,
                "url": tracks[track]["url"], "thumbnail_url": cover["url"] })
    };
    let book = |last: usize| {
        let mut book = tracks[0].clone();
        book["chapters"] = json!([chapter(1, 0), chapter(2, 1), chapter(3, last)]);
        book
    };
    let whole = [
        (
            "notes",
            "document",
            vec![words("one"), words("two"), words("three")],
        ),
        (
            "findings",
            "html_form",
            vec![report("first"), report("second")],
        ),
        ("book", "audio", vec![book(2), book(3)]),
        ("paper", "file", vec![paper("draft"), paper("final")]),
    ];
    // And two of which the Host itself loses something.
    let torn = [
        (
            "torn",
            "document",
            vec![words("a torn draft"), words("a whole one")],
        ),
        ("gone", "html_form", vec![report("a lost page")]),
    ];
    for (id, kind, payloads) in whole.iter().chain(&torn) {
        made(
            &old,
            &json!({ "session": session, "artifact_id": id, "type": kind, "title": "Work",
                     "payload": payloads[0], "version_label": "v1" }),
        );
        for (at, payload) in payloads.iter().enumerate().skip(1) {
            let change = json!({ "payload": payload, "version_label": format!("v{}", at + 1) });
            let changed = old.ask("PATCH", &format!("/artifacts/{id}"), Some(&change));
            assert_eq!(changed.0, 200, "{id}: {}", changed.1);
        }
    }
    old.kill();
    loses(&old_place, "a torn draft");
    loses(&old_place, "a lost page");
    let (old, new) = (
        old_place.start_with_token(TOKEN),
        new_place.start_with_token(TOKEN),
    );

    let told = moved(&old, &new_place, &new, &session);
    let lost = format!(
        "2 versions of its artifacts could not be brought: the Host at {} does not have their \
         content any more.\n",
        old.address
    );
    assert!(
        told.contains(&lost) && !told.contains("did not arrive"),
        "{told}"
    );
    for (id, _, payloads) in &whole {
        let path = format!("/artifacts/{id}");
        assert_eq!(
            new.get(&path)["artifact"],
            old.get(&path)["artifact"],
            "{id}"
        );
        let rows = history(&new, id);
        assert_eq!(
            (rows.len(), &rows),
            (payloads.len(), &history(&old, id)),
            "{id}"
        );
        for number in numbers(&rows) {
            let (here, there) = (one(&new, id, number), one(&old, id, number));
            assert_eq!(here, there, "{id} {number}");
            let mut files = (Vec::new(), Vec::new());
            files_of(&new, &here["payload"], &mut files.0);
            files_of(&old, &there["payload"], &mut files.1);
            assert!(files.0 == files.1, "{id} {number}");
        }
    }
    assert_eq!(numbers(&history(&new, "torn")), [2]);
    let gone = new.get("/artifacts/gone")["artifact"].clone();
    assert_eq!(
        (&gone["content"], &gone["content_missing"]),
        (&json!(""), &json!(true))
    );

    // It goes on here: what was there comes back with its files, and its chapters are its own.
    let back = restored(&new, "book", 1)["artifact"].clone();
    assert_eq!(
        back["chapters"],
        one(&new, "book", 1)["payload"]["chapters"]
    );
    assert_eq!(back["chapters"][2]["url"], tracks[2]["url"]);
    let change = json!({ "payload": book(3), "version_label": "v4" });
    let changed = new.ask("PATCH", "/artifacts/book", Some(&change));
    assert_eq!(changed.0, 200, "{}", changed.1);
    assert_eq!(numbers(&history(&new, "book")), [4, 3, 2, 1]);
    let back = restored(&new, "paper", 1)["artifact"].clone();
    assert_eq!(back["payload"]["file_name"], "draft.pdf");

    // Its owner sees what is kept for the sake of earlier versions alone: a part of the book, and
    // the final paper.
    let (_, out, err) = tool(
        &new,
        &new_place.root,
        None,
        &["pod-admin", "doctor", "--json"],
    );
    let doctor: Value = serde_json::from_str(&out).unwrap_or_else(|why| panic!("{why}: {err}"));
    let kept = &doctor["disk"]["artifact_history"];
    let alone = wav(1, 3).len() + "%PDF-1.7 final".len();
    assert_eq!(kept["earlier_files_bytes"], alone, "{kept}");
    assert!(kept["bytes"].as_u64().unwrap() > 40_000, "{kept}");
}
