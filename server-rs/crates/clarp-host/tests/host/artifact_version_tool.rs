//! A new version of what an agent published, from its own command line (`publish-version`,
//! `history`, `restore`): one command is one revision or none, a refused one leaves nothing
//! behind, and every kind that is made of a file or of words has the same command.

use super::agent_capabilities::{Scene, scene};
use super::artifact_versions::{files_of, film, history, made, numbers, one, png, wav};
use super::audio_artifacts::upload;
use super::*;

const TOOL: &str = "pod-agent-artifacts";

/// An agent in its turn, and the folder its commands are called in.
struct Desk {
    place: Place,
    at: Scene,
}

impl Desk {
    fn new(name: &str) -> Self {
        let place = Place::new(name);
        let at = scene(&place);
        Self { place, at }
    }

    fn file(&self, name: &str, bytes: impl AsRef<[u8]>) {
        std::fs::write(self.place.root.join(name), bytes).unwrap();
    }

    fn json(&self, name: &str, value: &Value) {
        self.file(name, value.to_string());
    }

    fn said(&self, args: &[&str]) -> Value {
        self.at.said(&self.place, &[&[TOOL], args].concat())
    }

    /// What a command that must not work says.
    fn refused(&self, args: &[&str]) -> String {
        let (code, out, err) = self.at.tool(&self.place, &[&[TOOL], args].concat());
        assert_ne!(code, 0, "{args:?}: {out}{err}");
        format!("{out}{err}")
    }

    /// An artifact of this agent's own, made by its command.
    fn create(&self, kind: &str, id: &str, payload: &Value, label: &str) -> Value {
        let payload = payload.to_string();
        let open = &self.at.open;
        self.said(&[
            "create",
            open,
            kind,
            "Work",
            "The first",
            &payload,
            "--artifact-id",
            id,
            "--version-label",
            label,
        ])
    }

    /// A file of this agent's, published, as a payload names it.
    fn published(&self, name: &str, mime: &str, bytes: &[u8]) -> Value {
        let asset = upload(&self.at.host, &self.at.open, name, mime, bytes);
        json!({ "url": asset["url"], "mime_type": asset["mime_type"], "file_name": name })
    }

    /// How many files the Host has of what was published, histories and pages apart.
    fn uploads(&self) -> usize {
        fn under(dir: &std::path::Path) -> usize {
            let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
            entries
                .map(|entry| match entry.path() {
                    path if path.is_dir() => under(&path),
                    path => {
                        let name = path.to_string_lossy().into_owned();
                        usize::from(!name.ends_with(".revision.json") && !name.ends_with(".html"))
                    }
                })
                .sum()
        }
        under(&self.place.root.join("data/media"))
    }
}

#[test]
fn a_new_recording_goes_into_the_same_artifact_and_a_refused_one_leaves_nothing() {
    let desk = Desk::new("version-recording");
    let host = &desk.at.host;
    let mut talk = desk.published("talk.wav", "audio/x-wav", &wav(4, 1));
    talk["chapters"] = json!([
        { "title": "Opening", "start_ms": 0, "end_ms": 2_000 },
        { "title": "The end", "start_ms": 2_000, "end_ms": 4_000 }
    ]);
    talk["transcript"] = json!("We meet on Friday.");
    let first = desk.create("audio", "talk", &talk, "v1");
    assert_eq!(
        (&first["duration_ms"], &first["version_label"]),
        (&json!(4_000), &json!("v1"))
    );

    // A shorter one does not have what the chapters name. Nothing of it is kept.
    desk.file("short.wav", wav(2, 2));
    desk.file("cover.png", png("cover"));
    let files = desk.uploads();
    let short = ["publish-version", "talk", "--file", "short.wav"];
    let why = desk.refused(&[&short[..], &["--cover", "cover.png"]].concat());
    assert!(why.contains("The end") && !why.contains("Opening"), "{why}");
    assert_eq!((desk.uploads(), history(host, "talk").len()), (files, 1));

    // With chapters of its own it is one revision, whatever it brings.
    desk.json(
        "chapters.json",
        &json!([{ "title": "All of it", "start_ms": 0, "end_ms": 2_000 }]),
    );
    let whole = [
        &short[..],
        &[
            "--chapters",
            "chapters.json",
            "--cover",
            "cover.png",
            "--summary",
            "Shorter",
        ],
        &["--version-label", "v2", "--expected-revision", "1"],
    ]
    .concat();
    let answer = desk.said(&whole);
    assert_eq!(answer["changed"], true, "{answer}");
    assert!(answer.get("chapters_kept").is_none(), "{answer}");
    // What was said in the one before is not said in this one.
    assert_eq!(answer["transcript_dropped"], true, "{answer}");
    assert!(
        answer["artifact"]["payload"].get("transcript").is_none(),
        "{answer}"
    );
    let now = &answer["artifact"];
    assert_eq!(
        (&now["duration_ms"], &now["file_name"]),
        (&json!(2_000), &json!("short.wav"))
    );
    assert_eq!(
        (&now["summary"], &now["version_label"]),
        (&json!("Shorter"), &json!("v2"))
    );
    assert_eq!(now["title"], "Work", "what is not said stays");
    assert_eq!(
        (&now["artifact_id"], &now["created_at"]),
        (&json!("talk"), &first["created_at"])
    );
    let rows = history(host, "talk");
    assert_eq!(numbers(&rows), [2, 1]);
    assert!(
        rows.iter().all(|row| row["author"] == "agent:Open"),
        "{rows:?}"
    );
    assert_eq!(desk.uploads(), files + 2, "the recording and its cover");

    // The same command once more, as after an answer that was lost, changes nothing.
    let again = &whole[..whole.len() - 2];
    assert_eq!(desk.said(again)["changed"], false);
    assert_eq!(
        (desk.uploads(), history(host, "talk").len()),
        (files + 2, 2)
    );
    // One that was made from an older revision is told so.
    let why = desk.refused(&whole);
    assert!(why.contains("409") && why.contains("changed"), "{why}");

    // A longer one keeps the chapters, and the answer says that it did.
    desk.file("long.wav", wav(6, 3));
    let answer = desk.said(&["publish-version", "talk", "--file", "long.wav"]);
    assert_eq!(answer["chapters_kept"], 1, "{answer}");
    assert!(answer.get("transcript_dropped").is_none(), "{answer}");
    assert!(
        answer["artifact"].get("version_label").is_none(),
        "another file is not v2: {answer}"
    );

    // What it was, and the first one brought back with its file.
    let told = desk.said(&["history", "talk"]);
    assert_eq!(
        (&told["current_revision"], &told["has_more"]),
        (&json!(3), &json!(false))
    );
    let was = desk.said(&["history", "talk", "--revision", "1"])["revision"].clone();
    assert_eq!(was, one(host, "talk", 1));
    let back = desk.said(&[
        "restore",
        "talk",
        "--revision",
        "1",
        "--expected-revision",
        "3",
    ]);
    assert_eq!(
        (&back["changed"], &back["artifact"]["history_revision"]),
        (&json!(true), &json!(4))
    );
    assert_eq!(back["artifact"]["payload"], first["payload"]);
    let mut opened = Vec::new();
    files_of(host, &back["artifact"]["payload"], &mut opened);
    assert_eq!(opened, [wav(4, 1)]);
    assert_eq!(history(host, "talk")[0]["restored_from"], 1);
}

#[test]
fn an_audiobook_of_twelve_files_has_one_revision_for_all_of_them() {
    let desk = Desk::new("version-audiobook");
    let host = &desk.at.host;
    let book = |edition: u8| {
        let chapters: Vec<Value> = (0..12_u8)
            .map(|at| {
                let name = format!("{edition}-{at}");
                let sound = wav(1 + u32::from(at % 3), edition * 20 + at);
                let mut chapter = desk.published(&format!("{name}.wav"), "audio/x-wav", &sound);
                let cover = desk.published(&format!("{name}.png"), "image/png", &png(&name));
                chapter["thumbnail_url"] = cover["url"].clone();
                chapter["title"] = json!(format!("Chapter {}", at + 1));
                chapter["start_ms"] = json!(0);
                chapter["duration_ms"] = json!(1_000 * (1 + i64::from(at % 3)));
                chapter
            })
            .collect();
        let part =
            |title: &str, chapters: &[Value]| json!({ "title": title, "children": chapters });
        json!([
            part("Part I", &chapters[..6]),
            part("Part II", &chapters[6..])
        ])
    };
    let first = book(1);
    let mut payload = first[0]["children"][0].clone();
    for of_the_chapter in ["title", "start_ms", "duration_ms"] {
        payload.as_object_mut().unwrap().remove(of_the_chapter);
    }
    payload["chapters"] = first;
    let made = desk.create("audio", "book", &payload, "First edition");
    assert_eq!(made["chapters"].as_array().unwrap().len(), 12);
    assert_eq!(made["duration_ms"], 24_000);
    let opened = |payload: &Value| {
        let mut files = Vec::new();
        files_of(host, payload, &mut files);
        files
    };
    let of_the_first = opened(&made["payload"]);

    desk.json("second.json", &json!({ "chapters": book(2) }));
    let label = ["--version-label", "Second edition"];
    let next = ["publish-version", "book", "--chapters", "second.json"];
    let answer = desk.said(&[&next[..], &label].concat());
    let now = &answer["artifact"];
    assert_eq!(
        (&answer["changed"], &now["history_revision"]),
        (&json!(true), &json!(2))
    );
    assert_eq!(now["chapters"].as_array().unwrap().len(), 12);
    assert_eq!(now["chapter_sections"].as_array().unwrap().len(), 2);
    let of_the_second = opened(&now["chapters"]);
    assert_eq!(of_the_second.len(), 24, "each chapter and its picture");
    assert!(
        of_the_second
            .iter()
            .all(|file| !of_the_first.contains(file))
    );
    assert_eq!(numbers(&history(host, "book")), [2, 1]);

    let back = desk.said(&["restore", "book", "--revision", "1"])["artifact"].clone();
    assert_eq!(back["payload"], made["payload"]);
    assert_eq!(back["version_label"], "First edition");
    assert_eq!(opened(&back["payload"]), of_the_first);
    assert_eq!(numbers(&history(host, "book")), [3, 2, 1]);
    assert_eq!(
        opened(&one(host, "book", 2)["payload"]["chapters"]),
        of_the_second
    );
}

#[test]
fn every_kind_has_the_same_command_for_its_next_version() {
    let desk = Desk::new("version-kinds");
    let host = &desk.at.host;
    let open = desk.at.open.clone();
    let next = |id: &str, args: &[&str]| {
        let label = ["--version-label", "v2"];
        let answer = desk.said(&[&["publish-version", id], args, &label].concat());
        assert_eq!(answer["changed"], true, "{id}: {answer}");
        let now = answer["artifact"].clone();
        assert_eq!(
            (&now["history_revision"], &now["version_label"]),
            (&json!(2), &json!("v2")),
            "{id}"
        );
        let again = desk.said(&[&["publish-version", id], args, &label].concat());
        assert_eq!(again["changed"], false, "{id}: {again}");
        assert_eq!(numbers(&history(host, id)), [2, 1], "{id}");
        now
    };

    desk.create(
        "document",
        "note",
        &json!({ "content": "one", "format": "markdown" }),
        "v1",
    );
    desk.file("note.md", "two");
    let now = next("note", &["--file", "note.md", "--title", "Notes"]);
    assert_eq!(
        now["payload"],
        json!({ "content": "two", "format": "markdown" })
    );
    assert_eq!(now["title"], "Notes");

    desk.file("page.html", "<p>one</p>");
    let page = [
        "create-report",
        &open,
        "Findings",
        "page.html",
        "--artifact-id",
        "report",
    ];
    desk.said(&[&page[..], &["--version-label", "v1"]].concat());
    desk.file("page.html", "<p>two</p>");
    let now = next("report", &["--file", "page.html"]);
    assert_eq!(
        (&now["content"], &now["read_only"]),
        (&json!("<p>two</p>"), &json!(true))
    );
    assert_eq!(one(host, "report", 1)["payload"]["content"], "<p>one</p>");
    assert_eq!(one(host, "report", 1)["version_label"], "v1");

    desk.file("form.html", "<form>one</form>");
    desk.json(
        "schema.json",
        &json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } }),
    );
    desk.said(&[
        "create-form",
        &open,
        "Form",
        "form.html",
        "schema.json",
        "--version",
        "1",
        "--artifact-id",
        "form",
    ]);
    desk.file("form.html", "<form>two</form>");
    assert_eq!(
        next("form", &["--file", "form.html"])["content"],
        "<form>two</form>"
    );

    let picture = desk.published("plan.png", "image/png", &png("one"));
    desk.create("file", "plan", &picture, "v1");
    desk.file("plan.pdf", b"%PDF-two");
    let now = next("plan", &["--file", "plan.pdf"]);
    assert_eq!(
        (&now["mime_type"], &now["file_name"]),
        (&json!("application/pdf"), &json!("plan.pdf"))
    );

    let clip = desk.published("clip.mp4", "video/mp4", &film(3_000));
    desk.create("video", "clip", &clip, "v1");
    desk.file("clip-2.mp4", film(9_000));
    let now = next("clip", &["--file", "clip-2.mp4"]);
    assert_eq!(
        (&now["duration_ms"], &now["mime_type"]),
        (&json!(9_000), &json!("video/mp4"))
    );

    let table = |cell: &str| json!({ "columns": ["name"], "rows": [[cell]] });
    desk.create("data", "table", &table("one"), "v1");
    desk.json("table.json", &table("two"));
    assert_eq!(
        next("table", &["--payload", "table.json"])["payload"],
        table("two")
    );

    let layout = |text: &str| json!({ "spec": { "version": 1, "blocks": [{ "type": "card", "body": text }] } });
    let shown = desk.said(&["create-ui", &open, "Board", &layout("one").to_string()]);
    let board = shown["artifact"]["artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    desk.json("board.json", &layout("two"));
    let now = next(&board, &["--payload", "board.json"]);
    assert_eq!(now["payload"]["spec"]["blocks"][0]["body"], "two", "{now}");

    let drawn = |version: &str, words: &str| {
        json!({
            "version": version, "catalog": "clarp.form", "catalog_version": 1,
            "spec": { "root": "root", "elements": {
                "root": { "type": "stack", "props": {}, "children": ["topic", "ok"] },
                "topic": { "type": "heading", "props": { "text": words, "level": 1 }, "children": [] },
                "ok": { "type": "toggle", "children": [],
                        "props": { "label": "Fine", "value": { "$bindState": "/ok" } } } },
              "state": {} },
            "submit": { "label": "Send", "intent": "submit_decision" },
            "answer_schema": { "type": "object", "properties": { "ok": { "type": "boolean" } } },
        })
    };
    let asks = json!({ "session": open, "type": "render_spec", "artifact_id": "drawn", "title": "Fine?",
                       "payload": drawn("1", "one"), "version_label": "v1" });
    desk.json("asks.json", &asks);
    desk.said(&["publish-render-spec", "asks.json"]);
    desk.json("drawn.json", &drawn("2", "two"));
    next("drawn", &["--payload", "drawn.json"]);
    // What it says is told to an app that can draw it.
    let words = |number: u64| {
        let path = format!("/artifacts/drawn/revisions?revision={number}");
        let app = [("X-Clarp-Client", "ios/12 contract=74")];
        let got = fetch(host, &host.token, "GET", &path, &app, b"");
        let got: Value = serde_json::from_slice(&got.body).unwrap();
        got["revision"]["payload"]["spec"]["elements"]["topic"]["props"]["text"].clone()
    };
    assert_eq!((words(2), words(1)), (json!("two"), json!("one")));

    // `create` under an id that is there is the next version too, as skills have long said it.
    let payload = json!({ "content": "three", "format": "markdown" });
    let now = desk.create("document", "note", &payload, "v3");
    assert_eq!(
        (&now["history_revision"], &now["version_label"]),
        (&json!(3), &json!("v3"))
    );
    assert_eq!(numbers(&history(host, "note")), [3, 2, 1]);
}

#[test]
fn a_version_is_refused_in_words_that_say_what_to_do() {
    let desk = Desk::new("version-refused");
    let host = &desk.at.host;
    let open = desk.at.open.clone();
    let talk = desk.published("talk.wav", "audio/x-wav", &wav(1, 1));
    desk.create("audio", "talk", &talk, "v1");
    desk.file("notes.txt", "words");
    let files = desk.uploads();
    let label = "a very long name of a version that no list shows";
    for (args, says) in [
        (&["publish-version", "talk"][..], "nothing to publish"),
        (
            &["publish-version", "talk", "--file", "notes.txt"],
            "must be audio",
        ),
        (
            &["publish-version", "talk", "--file", "gone.wav"],
            "No such file or directory: 'gone.wav'",
        ),
        (
            &["publish-version", "talk", "--cover", "notes.txt"],
            "the cover must be a picture",
        ),
        (
            &[
                "publish-version",
                "talk",
                "--title",
                "T",
                "--version-label",
                label,
            ],
            "40",
        ),
        (
            &["publish-version", "nowhere", "--title", "T"],
            "artifact not found",
        ),
        (
            &[
                "publish-version",
                "talk",
                "--title",
                "T",
                "--expected-revision",
                "0",
            ],
            "whole number above 0",
        ),
        (&["restore", "talk"], "--revision"),
        (&["restore", "talk", "--revision", "7"], "no revision 7"),
        (&["history", "nowhere"], "artifact not found"),
        (&["history", "talk", "--revision", "7"], "404"),
    ] {
        let why = desk.refused(args);
        assert!(why.contains(says), "{args:?}: {why}");
    }

    // What waits for an answer has a life of its own.
    let asked = desk.said(&["decision", &open, "Ship", "Ship it?", "Yes", "No"]);
    let asked = asked["artifact_id"]
        .as_str()
        .or(asked["artifact"]["artifact_id"].as_str());
    let asked = asked.unwrap().to_owned();
    let why = desk.refused(&["publish-version", &asked, "--title", "Again"]);
    assert!(why.contains("no versions"), "{why}");

    // Another agent's id is not taken over by `create`, whatever it is of.
    let maker = host.new_agent("Maker");
    let theirs = json!({ "session": maker, "artifact_id": "theirs", "type": "audio", "title": "T",
                         "payload": upload(host, &maker, "t.wav", "audio/x-wav", &wav(1, 9)) });
    made(host, &theirs);
    let payload = talk.to_string();
    let why = desk.refused(&[
        "create",
        &open,
        "audio",
        "Mine",
        "",
        &payload,
        "--artifact-id",
        "theirs",
    ]);
    assert!(
        why.contains("does not identify this agent's audio"),
        "{why}"
    );
    let files = files + 1;

    // A private agent's is neither read nor changed.
    let (private, _) = desk.at.private(&desk.place);
    let hidden = json!({ "session": private, "artifact_id": "hidden", "type": "document",
                         "title": "Hidden", "payload": { "content": "one" } });
    made(host, &hidden);
    for args in [
        &["publish-version", "hidden", "--title", "Seen"][..],
        &["history", "hidden"],
        &["restore", "hidden", "--revision", "1"],
    ] {
        let why = desk.refused(args);
        assert!(
            why.contains("private") || why.contains("bound"),
            "{args:?}: {why}"
        );
    }
    assert_eq!(numbers(&history(host, "hidden")), [1]);
    assert_eq!(
        (desk.uploads(), numbers(&history(host, "talk"))),
        (files, vec![1])
    );
}
