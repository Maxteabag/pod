//! The history of artifacts: every kind keeps what it was, every revision can be read and brought
//! back whole, and what an older Host kept is read as it is.
//!
//! The books are driven the way the Host drives them: a change is decided on the book, the
//! revisions it makes are asked for, their bytes are kept under their names, and only then are
//! the rows written. Every row goes through its JSON, as it does in the log.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeSet, HashMap};

use clarp_kernel::artifacts::decisions::Ask;
use clarp_kernel::artifacts::history::{self, Author, Blob, Change, Fresh, History, Wanted};
use clarp_kernel::artifacts::render_spec::{self as spec, Catalog, Publish, json::J};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::{
    self, Artifact, ArtifactBook, Ctx, Made, Maker, New, Refused, Why, forms,
};
use clarp_kernel::goals::GoalBook;
use clarp_kernel::media::{Asset, MediaBook};
use serde_json::{Map, Value, json};

const ADA: Maker<'static> = Maker {
    agent_id: "a1",
    session: "ada",
    persona: "Ada",
};

/// One agent's artifacts, with the files it published and the bytes that are kept beside them.
#[derive(Default)]
struct Shelf {
    book: ArtifactBook,
    media: MediaBook,
    pages: HashMap<String, String>,
    bodies: HashMap<String, Vec<u8>>,
    now: i64,
    ids: u64,
}

/// What one change wrote.
struct Wrote {
    artifact: Artifact,
    changed: bool,
    fresh: Vec<Fresh>,
}

impl Shelf {
    fn new() -> Self {
        let mut shelf = Self {
            now: 1_000,
            ..Self::default()
        };
        for (id, mime, name, bytes) in [
            ("asset_a1", "audio/mpeg", "one.mp3", 1_000),
            ("asset_a2", "audio/mp4", "two.m4a", 2_000),
            ("asset_a3", "audio/mpeg", "three.mp3", 3_000),
            ("asset_v1", "video/mp4", "one.mp4", 1_000),
            ("asset_v2", "video/quicktime", "two.mov", 2_000),
            ("asset_v3", "video/mp4", "three.mp4", 3_000),
            ("asset_f1", "application/pdf", "one.pdf", 1_000),
            ("asset_f2", "text/plain", "two.txt", 2_000),
            ("asset_f3", "image/png", "three.png", 3_000),
        ] {
            shelf.media.apply(&asset(id, mime, name, bytes));
        }
        shelf
    }

    fn with<T>(&mut self, call: impl FnOnce(&ArtifactBook, &mut Ctx<'_>) -> T) -> T {
        self.now += 1_000;
        let (book, pages, bodies, ids) = (&self.book, &self.pages, &self.bodies, &mut self.ids);
        let mut ctx = Ctx {
            now_ms: self.now,
            token_hex: &mut |bytes| {
                *ids += 1;
                format!("{:0width$x}", *ids, width = bytes * 2)
            },
            taken: &|id| book.any(id).is_some(),
            published: &self.media,
            elsewhere: &|_| false,
            page: &|page| pages.get(&page.blob()).cloned(),
            body: &|blob| bodies.get(&blob.name()).and_then(|b| history::payload_of(b)),
        };
        call(book, &mut ctx)
    }

    /// Writes what a change came to, with the revisions it makes.
    fn keep(&mut self, made: Made, by: &Author, published: bool, from: Option<u64>) -> Wrote {
        let (mut artifact, page) = (made.artifact, made.page);
        let mut fresh = Vec::new();
        if made.changed {
            let change = Change {
                by,
                restored_from: from,
                published,
                page: page.as_ref().map(|(_, content)| content.as_str()),
            };
            let pages = &self.pages;
            let read = |page: &Page| pages.get(&page.blob()).cloned();
            fresh = self
                .book
                .chronicle(&mut artifact, &change, &self.media, &read);
        }
        if let Some((page, content)) = page {
            assert_eq!(page, Page::of(&content));
            self.pages.insert(page.blob(), content);
        }
        for one in &fresh {
            assert_eq!(one.record.revision.body, Blob::of(&one.body));
            let name = one.record.revision.body.name();
            self.bodies.insert(name, one.body.clone());
        }
        if made.changed {
            self.put(&artifact);
        }
        for one in &fresh {
            let row = serde_json::to_vec(&one.record).unwrap();
            self.book
                .apply_revision(serde_json::from_slice(&row).unwrap());
        }
        Wrote {
            artifact,
            changed: made.changed,
            fresh,
        }
    }

    fn put(&mut self, artifact: &Artifact) {
        let record = ArtifactBook::record(artifact, artifact.updated_at);
        let read = serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(record, read, "a record is read as it was written");
        self.book.apply(&read);
    }

    fn create(&mut self, new: &New, by: &Author) -> Wrote {
        let made = self.with(|book, ctx| book.create(ADA, new, ctx)).unwrap();
        self.keep(made, by, false, None)
    }

    fn update(&mut self, id: &str, data: &Value, by: &Author) -> Result<Wrote, Refused> {
        let made = self.with(|book, ctx| book.update(id, data, ctx))?;
        Ok(self.keep(made, by, false, None))
    }

    fn restore(&mut self, id: &str, number: u64, expected: Option<u64>) -> Result<Wrote, Refused> {
        let (artifact, changed) =
            self.with(|book, ctx| book.restored(id, number, expected, ctx))?;
        let made = Made {
            artifact,
            page: None,
            changed,
        };
        Ok(self.keep(made, &Author::Human, false, Some(number)))
    }

    fn spec(&mut self, id: &str, payload: &Value, expected: Option<&str>, title: &str) -> Wrote {
        let catalog = Catalog::embedded().unwrap();
        let stored = spec::stored(&catalog, &J::of(payload)).unwrap();
        let asked = Publish {
            library_id: None,
            artifact_id: id.to_owned(),
            title: title.to_owned(),
            summary: "A form".to_owned(),
            version_label: Some(json!(format!("{title} label"))),
            status: "ready".to_owned(),
            reference_id: String::new(),
            stored,
            expected: expected.map(|version| J::of(&json!(version))),
            validate_only: false,
            elsewhere: false,
            source_trace_id: String::new(),
        };
        let artifact = self
            .with(|book, ctx| book.spec_published(ADA, &asked, ctx))
            .unwrap()
            .unwrap();
        let made = Made {
            artifact,
            page: None,
            changed: true,
        };
        self.keep(made, &Author::Agent("Ada".to_owned()), false, None)
    }

    /// The history of an artifact, the newest first.
    fn rows(&self, id: &str) -> Vec<Value> {
        let page = Wanted::Page {
            limit: 100,
            offset: 0,
        };
        match self.book.history(id, page).unwrap() {
            History::Listed { rows, .. } => rows,
            History::One(one) => panic!("one revision for a list: {one:?}"),
        }
    }

    /// One revision whole: its row, its payload, and its page.
    fn one(&self, id: &str, wanted: Wanted<'_>) -> (Value, Map<String, Value>, Option<String>) {
        let History::One(one) = self.book.history(id, wanted).unwrap() else {
            panic!("a list for one revision");
        };
        let payload = one.here.clone().unwrap_or_else(|| {
            let bytes = &self.bodies[&one.body.name()];
            assert_eq!(Blob::of(bytes), one.body, "the bytes are what they are named");
            history::payload_of(bytes).unwrap()
        });
        let page = one.page.map(|page| self.pages[&page.blob()].clone());
        (one.row, payload, page)
    }

    /// The artifact that names a file, now or in any revision.
    fn names(&self, file: &str) -> Option<String> {
        let page = |page: &Page| self.pages.get(&page.blob()).cloned();
        let named = self.book.naming(&BTreeSet::from([file.to_owned()]), &page);
        named.get(file).map(|artifact| artifact.artifact_id.clone())
    }

    fn numbers(&self, id: &str) -> Vec<u64> {
        let rows = self.rows(id);
        rows.iter()
            .map(|row| row["revision"].as_u64().unwrap())
            .collect()
    }
}

fn asset(id: &str, mime: &str, name: &str, bytes: u64) -> Asset {
    serde_json::from_value(json!({
        "asset_id": id, "session": "ada", "source_name": name, "sha256": format!("{bytes:064x}"),
        "extension": ".bin", "mime_type": mime, "bytes": bytes, "width": null, "height": null,
        "caption": "", "created_by": "", "created_at": 1
    }))
    .unwrap()
}

fn new(kind: &str, id: &str, title: &str, payload: Value) -> New {
    New {
        kind: kind.to_owned(),
        title: title.to_owned(),
        status: "ready".to_owned(),
        artifact_id: id.to_owned(),
        payload: Some(payload),
        ..New::default()
    }
}

fn code(refused: &Refused) -> (&'static str, Option<u64>) {
    match refused.why {
        Why::Revision { code, current } => (code, current),
        other => panic!("no refusal about a revision: {other:?}, {refused}"),
    }
}

/// What an artifact of a kind says at first, and after each of two changes. A kind that is not
/// named here is given a payload any kind takes, so a new one is held to the same.
fn samples(kind: &str) -> [Value; 3] {
    let file = |of: [&str; 3]| {
        [(1, of[0]), (2, of[1]), (3, of[2])].map(|(at, id)| {
            let asset = Shelf::new().media.get(id).unwrap().clone();
            json!({ "url": format!("/media/{id}"), "mime_type": asset.mime_type,
                    "file_name": asset.source_name, "duration_ms": at * 10_000 })
        })
    };
    let three = |make: &dyn Fn(u64) -> Value| [make(1), make(2), make(3)];
    match kind {
        "countdown" => three(&|at| {
            json!({ "target_at": format!("2027-03-0{at}T10:00:00+01:00"),
                    "time_zone": "Europe/Oslo" })
        }),
        "html_form" => three(&|at| {
            json!({ "content": format!("<p>Page {at}</p>"), "version": format!("v{at}"),
                    "read_only": true })
        }),
        "document" => three(&|at| json!({ "content": format!("# Text {at}\n\nÆ, \u{1f600}.") })),
        "research" => three(&|at| {
            json!({ "content": format!("Found {at}"), "sources":
                    [{ "title": "A", "url": format!("https://example.test/{at}") }] })
        }),
        "code_change" => three(&|at| json!({ "repository": "example/one", "additions": at })),
        "data" => three(&|at| json!({ "columns": ["n", "x"], "rows": [["a", at], ["b", 1.5]] })),
        "audio" => file(["asset_a1", "asset_a2", "asset_a3"]),
        "video" => file(["asset_v1", "asset_v2", "asset_v3"]),
        "file" => file(["asset_f1", "asset_f2", "asset_f3"]),
        "release" => three(&|at| json!({ "version": format!("1.{at}.0"), "notes": "New" })),
        "directory" => {
            three(&|at| json!({ "root": "workspace", "relative_path": format!("out/{at}") }))
        }
        "workflow_run" => three(&|at| {
            json!({ "provider": "github", "run_id": at.to_string(), "workflow_name": "Build",
                    "run_url": format!("https://github.com/example/one/actions/runs/{at}") })
        }),
        "native_ui" => three(&|at| {
            json!({ "definition": layout(at), "data": { "ready": 4 } })
        }),
        spec::KIND => three(&|at| {
            json!({
                "version": format!("build-{at}"), "catalog": "clarp.form", "catalog_version": 1,
                "spec": { "root": "root", "state": {}, "elements": {
                    "root": { "type": "stack", "props": {}, "children": ["topic"] },
                    "topic": { "type": "heading",
                               "props": { "text": format!("Build {at}"), "level": 1 },
                               "children": [] } } },
                "submit": { "label": "Submit", "intent": "submit_decision" },
                "answer_schema": { "type": "object", "properties": {} }
            })
        }),
        _ => three(&|at| json!({ "content": format!("Say {at}") })),
    }
}

/// A native layout, which differs by its text.
fn layout(at: u64) -> Value {
    json!({ "spec": { "blocks": [{ "type": "progress", "items":
                [{ "label": format!("Nodes {at}"), "value": "{{ready}}", "max": 10 }] }] },
            "parameters": { "ready": "number" }, "command": "./read" })
}

/// Publishes an artifact of a kind, and changes it twice.
fn three_revisions(shelf: &mut Shelf, kind: &str, id: &str) {
    let ada = Author::Agent("Ada".to_owned());
    let samples = samples(kind);
    if kind == spec::KIND {
        shelf.spec(id, &samples[0], None, "One");
        shelf.spec(id, &samples[1], Some("build-1"), "Two");
        shelf.spec(id, &samples[2], Some("build-2"), "Three");
        return;
    }
    let [first, second, third] = samples;
    let made = New {
        summary: "First words".to_owned(),
        version_label: Some(json!("v1")),
        ..new(kind, id, "One", first)
    };
    shelf.create(&made, &ada);
    for (title, payload, label, was) in [("Two", second, "v2", "v1"), ("Three", third, "v3", "v2")]
    {
        let mut data = json!({ "title": title, "summary": format!("{title} words"),
                               "version_label": label });
        match kind {
            "native_ui" => data["spec"] = payload["definition"]["spec"].clone(),
            "html_form" => {
                data["payload"] = payload;
                data["expected_version"] = json!(was);
            }
            _ => data["payload"] = payload,
        }
        shelf.update(id, &data, &Author::Human).unwrap();
    }
}

/// What an artifact says, without what counts the live changes of a layout.
fn says(artifact: &Artifact) -> Value {
    let mut payload = artifact.payload.clone();
    if artifact.kind == "native_ui" {
        payload.remove("revision");
    }
    json!([
        artifact.title,
        artifact.summary,
        artifact.version_label,
        payload,
        artifact.page
    ])
}

#[test]
fn every_kind_keeps_each_revision_and_brings_the_first_one_back() {
    let mut tried = 0;
    for kind in artifacts::kinds().filter(|kind| history::keeps_history(kind)) {
        let (mut shelf, id) = (Shelf::new(), "it");
        three_revisions(&mut shelf, kind, id);
        assert_eq!(shelf.numbers(id), [3, 2, 1], "{kind}");
        let rows = shelf.rows(id);
        let authors: Vec<_> = rows.iter().map(|row| row["author"].clone()).collect();
        let [by_two, by_three] = match kind {
            spec::KIND => ["agent:Ada"; 2],
            _ => ["human"; 2],
        };
        assert_eq!(authors, [by_three, by_two, "agent:Ada"], "{kind}");
        // Each is read with its bytes: what it said then, under its own name.
        for (at, title) in [(1, "One"), (2, "Two"), (3, "Three")] {
            let (row, payload, page) = shelf.one(id, Wanted::Number(at));
            assert_eq!((&row["title"], &row["artifact_id"]), (&json!(title), &json!(id)));
            assert!(row["size"].as_u64().unwrap() > 0, "{kind}");
            assert!(row["version_label"].is_string(), "{kind}: {row}");
            let sample = &samples(kind)[usize::try_from(at).unwrap() - 1];
            for (key, value) in sample.as_object().unwrap() {
                match (kind, key.as_str()) {
                    ("html_form", "content") => assert_eq!(page.as_deref(), value.as_str()),
                    ("native_ui", "definition") => {
                        assert_eq!(payload["definition"]["spec"], value["spec"]);
                    }
                    _ => assert_eq!(&payload[key], value, "{kind} {at} {key}"),
                }
            }
        }
        let (newest, _, _) = shelf.one(id, Wanted::Version(rows[1]["version"].as_str().unwrap()));
        assert_eq!(newest["revision"], 2, "{kind}: a version names its revision");

        // The first one is brought back: a fourth that says what the first said.
        let first = {
            let mut other = Shelf::new();
            let ada = Author::Agent("Ada".to_owned());
            if kind == spec::KIND {
                other.spec(id, &samples(kind)[0], None, "One").artifact
            } else {
                let made = New {
                    summary: "First words".to_owned(),
                    version_label: Some(json!("v1")),
                    ..new(kind, id, "One", samples(kind)[0].clone())
                };
                other.create(&made, &ada).artifact
            }
        };
        let before = shelf.rows(id);
        let back = shelf.restore(id, 1, Some(3)).unwrap();
        assert!(back.changed);
        assert_eq!(says(&back.artifact), says(&first), "{kind}");
        let after = shelf.rows(id);
        assert_eq!(after[1..], before[..], "{kind}: what it was stays as it was");
        assert_eq!(after[0]["revision"], 4);
        assert_eq!(after[0]["restored_from"], 1);
        assert_eq!(after[0]["author"], "human");
        let (_, first, first_page) = shelf.one(id, Wanted::Number(1));
        let (_, fourth, fourth_page) = shelf.one(id, Wanted::Number(4));
        assert_eq!(first_page, fourth_page);
        if kind != "native_ui" {
            assert_eq!(first, fourth, "{kind}");
        }
        // The artifact stays what it is: its id, its state, when it was made.
        let now = shelf.book.get(id).unwrap();
        assert_eq!((now.revision, now.status.as_str()), (4, "ready"));
        assert_eq!(now.created_at, before[2]["created_at"].as_i64().unwrap());
        tried += 1;
    }
    assert!(tried >= 15, "only {tried} kinds keep their history");
}

#[test]
fn what_has_a_life_of_its_own_is_never_brought_back() {
    let mut shelf = Shelf::new();
    let ask = Ask {
        title: "Open".to_owned(),
        question: json!("Go on?"),
        context: json!("It is ready."),
        blocks_progress: json!(true),
        priority_reason: json!("The work waits for it"),
        ..Ask::default()
    };
    let asked = shelf.with(|book, ctx| book.ask(ADA, &ask, ctx)).unwrap();
    let made = Made {
        artifact: asked,
        page: None,
        changed: true,
    };
    let kept = shelf.keep(made, &Author::Human, false, None);
    assert_eq!((kept.fresh.len(), kept.artifact.revision), (0, 0));
    let widget = json!({ "widget_id": "w", "widget": { "blocks": [] } });
    let kept = shelf.create(&new("widget", "w1", "Weather", widget), &Author::Human);
    assert_eq!((kept.fresh.len(), kept.artifact.revision), (0, 0));
    for id in [&asked_id(&shelf), "w1"] {
        let refused = shelf.restore(id, 1, None).err().unwrap();
        assert_eq!(code(&refused).0, history::NOT_RESTORABLE, "{refused}");
        let page = Wanted::Page {
            limit: 10,
            offset: 0,
        };
        assert!(shelf.book.history(id, page).is_err());
        let shown = shelf.book.get(id).unwrap().public("Ada", &GoalBook::new(), 1);
        assert_eq!(shown.get("history_revision"), None);
    }
}

fn asked_id(shelf: &Shelf) -> String {
    let asked = shelf.book.artifacts().find(|a| a.decision.is_some());
    asked.unwrap().artifact_id.clone()
}

#[test]
fn a_form_that_was_answered_stays_answered() {
    let mut shelf = Shelf::new();
    three_revisions(&mut shelf, spec::KIND, "form");
    let mut answered = shelf.book.get("form").unwrap().clone();
    answered.status = "completed".to_owned();
    shelf.put(&answered);
    let refused = shelf.restore("form", 1, None).err().unwrap();
    assert_eq!(code(&refused), (history::NOT_RESTORABLE, Some(3)));
}

#[test]
fn only_what_an_artifact_says_makes_a_revision() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    shelf.create(
        &new("document", "doc", "Notes", json!({ "content": "One" })),
        &ada,
    );
    let (pinned, _) = shelf.book.pin("doc", true, 5_000).unwrap();
    let mut made = Made {
        artifact: pinned,
        page: None,
        changed: true,
    };
    assert!(shelf.keep(made.clone(), &ada, false, None).fresh.is_empty());
    let sync = json!({ "org_id": "org-alpha", "org_artifact_id": "art-1", "revision": 1 });
    made.artifact = shelf.book.org_synced("doc", Some(sync)).unwrap().0;
    assert!(shelf.keep(made.clone(), &ada, false, None).fresh.is_empty());
    let at = shelf.book.get("doc").unwrap().updated_at;
    made.artifact = shelf.book.archive("doc", true, at, 9_000).unwrap().0;
    assert!(shelf.keep(made, &ada, false, None).fresh.is_empty());
    for same in [
        json!({ "status": "active" }),
        json!({ "payload": { "content": "One" } }),
        json!({ "title": "Notes", "summary": "", "version_label": "" }),
    ] {
        let kept = shelf.update("doc", &same, &ada).unwrap();
        assert!(kept.fresh.is_empty(), "{same}");
        assert_eq!(kept.artifact.revision, 1);
        // Published as a version it is not even written.
        let stands = shelf.book.get("doc").unwrap().clone();
        let again = shelf.with(|book, ctx| book.update("doc", &same, ctx).unwrap());
        let again = shelf.book.unless_said(again);
        assert_eq!((again.changed, again.artifact), (false, stands), "{same}");
    }
    let done = shelf.with(|book, ctx| book.update("doc", &json!({ "status": "completed" }), ctx));
    assert!(shelf.book.unless_said(done.unwrap()).changed, "a state is no version, but it moves on");
    assert_eq!(shelf.numbers("doc"), [1]);
    // And each thing it says makes one.
    for (at, change) in [
        json!({ "title": "Notes 2" }),
        json!({ "summary": "About" }),
        json!({ "version_label": "v2" }),
        json!({ "payload": { "content": "Two" } }),
    ]
    .iter()
    .enumerate()
    {
        let kept = shelf.update("doc", change, &ada).unwrap();
        assert_eq!(kept.fresh.len(), 1, "{change}");
        assert_eq!(kept.artifact.revision, at as u64 + 2);
    }
    assert_eq!(shelf.rows("doc")[0]["version_label"], "v2", "it is kept");
    // What is shown says so: the revision, the name of the version, and whether it can be shared.
    let shown = shelf
        .book
        .get("doc")
        .unwrap()
        .public("Ada", &GoalBook::new(), 1);
    assert_eq!(shown["history_revision"], 5);
    assert_eq!(shown["version_label"], "v2");
    assert_eq!(shown["can_share"], true);
}

#[test]
fn a_restore_says_what_stands_in_its_way() {
    let mut shelf = Shelf::new();
    three_revisions(&mut shelf, "audio", "pod");
    let gone = shelf.restore("nobody", 1, None).err().unwrap();
    assert_eq!((gone.why, gone.message.as_str()), (Why::Value, "artifact not found"));
    let refused = shelf.restore("pod", 9, None).err().unwrap();
    assert_eq!(code(&refused), (history::REVISION_NOT_FOUND, Some(3)));
    let refused = shelf.restore("pod", 1, Some(2)).err().unwrap();
    assert_eq!(code(&refused), (history::REVISION_CONFLICT, Some(3)));
    // What it shows already is no change.
    let same = shelf.restore("pod", 3, Some(3)).unwrap();
    assert!(!same.changed && same.fresh.is_empty());
    assert_eq!(shelf.numbers("pod"), [3, 2, 1]);
    // Bytes that are gone are named, never answered as empty ones.
    let History::One(first) = shelf.book.history("pod", Wanted::Number(1)).unwrap() else {
        panic!("a list for one revision");
    };
    let kept = shelf.bodies.remove(&first.body.name()).unwrap();
    let refused = shelf.restore("pod", 1, None).err().unwrap();
    assert_eq!(code(&refused), (history::REVISION_NOT_KEPT, Some(3)));
    shelf.bodies.insert(first.body.name(), kept);
    let mut fewer = MediaBook::new();
    for asset in shelf.media.assets().filter(|a| a.asset_id != "asset_a1") {
        fewer.apply(asset);
    }
    let all = std::mem::replace(&mut shelf.media, fewer);
    let refused = shelf.restore("pod", 1, None).err().unwrap();
    assert_eq!(code(&refused).0, history::REVISION_NOT_KEPT);
    assert!(refused.message.contains("asset_a1"), "{refused}");
    shelf.media = all;
    assert!(shelf.restore("pod", 1, None).unwrap().changed);

    three_revisions(&mut shelf, "html_form", "page");
    shelf.pages.remove(&Page::of("<p>Page 1</p>").blob());
    let refused = shelf.restore("page", 1, None).err().unwrap();
    assert_eq!(code(&refused).0, history::REVISION_NOT_KEPT);
    assert!(refused.message.contains("the page"), "{refused}");
}

/// A report as a Host wrote it that kept its versions in the artifact's own row.
fn of_an_older_host() -> (Artifact, HashMap<String, String>) {
    let mut pages = HashMap::new();
    let mut page = |content: &str| {
        let page = Page::of(content);
        pages.insert(page.blob(), content.to_owned());
        json!(page)
    };
    let payload = |version: &str| {
        json!({ "version": version, "read_only": true,
                "answer_schema": clarp_kernel::artifacts::reports::read_only_schema() })
    };
    let revision = |version: &str, at: i64, page: Value| {
        json!({ "version": version, "title": format!("Report {version}"), "summary": "",
                "created_at": at, "payload": payload(version), "page": page })
    };
    let (first, second) = (page("<img src='/media/asset_f3'>"), page("<p>2</p>"));
    let row = json!({
        "artifact_id": "old", "agent_id": "a1", "session": "ada", "type": "html_form",
        "title": "Report v2, renamed", "summary": "", "status": "ready", "reference_id": "",
        "payload": payload("v2"), "created_at": 100, "updated_at": 300, "page": second,
        // The order they are in is the order they were written; the list goes by their times.
        "revisions": [revision("v1", 100, first), revision("v2", 200, second)]
    });
    (serde_json::from_value(row).unwrap(), pages)
}

#[test]
fn a_report_of_an_older_host_is_read_as_it_is_and_written_down_when_it_changes() {
    let (old, pages) = of_an_older_host();
    let mut shelf = Shelf {
        book: ArtifactBook::from_artifacts(vec![old]),
        pages,
        ..Shelf::new()
    };
    assert_eq!(shelf.book.get("old").unwrap().revision, 2);
    let rows = shelf.rows("old");
    let shown: Vec<_> = rows
        .iter()
        .map(|row| json!([row["revision"], row["version"], row["title"], row["created_at"]]))
        .collect();
    assert_eq!(
        shown,
        [
            json!([2, "v2", "Report v2", 200]),
            json!([1, "v1", "Report v1", 100])
        ]
    );
    assert_eq!(rows[0]["author"], "unknown");
    let (row, payload, page) = shelf.one("old", Wanted::Version("v1"));
    assert_eq!((&row["revision"], &payload["version"]), (&json!(1), &json!("v1")));
    assert_eq!(page.as_deref(), Some("<img src='/media/asset_f3'>"));
    assert_eq!(shelf.names("asset_f3").as_deref(), Some("old"), "its page is asked");
    // A pin leaves the row as it is.
    let (pinned, _) = shelf.book.pin("old", true, 400).unwrap();
    let made = Made {
        artifact: pinned,
        page: None,
        changed: true,
    };
    let kept = shelf.keep(made, &Author::Human, false, None);
    assert!(kept.fresh.is_empty() && kept.artifact.revisions.len() == 2);

    // A change writes down what was: the two, the name nobody told, and the new one.
    let data = json!({ "payload_patch": { "content": "<p>3</p>", "version": "v3" },
                       "expected_version": "v2" });
    let kept = shelf.update("old", &data, &Author::Human).unwrap();
    assert!(kept.artifact.revisions.is_empty(), "the row is light now");
    let wrote: Vec<_> = kept
        .fresh
        .iter()
        .map(|fresh| {
            let one = &fresh.record.revision;
            (one.number, one.title.as_str(), one.author.to_string())
        })
        .collect();
    let unknown = || "unknown".to_owned();
    assert_eq!(
        wrote,
        [
            (1, "Report v1", unknown()),
            (2, "Report v2", unknown()),
            (3, "Report v2, renamed", unknown()),
            (4, "Report v2, renamed", "human".to_owned()),
        ]
    );
    assert_eq!(shelf.numbers("old"), [4, 3, 2, 1]);
    let (_, _, page) = shelf.one("old", Wanted::Number(1));
    assert_eq!(page.as_deref(), Some("<img src='/media/asset_f3'>"));
    assert_eq!(shelf.names("asset_f3").as_deref(), Some("old"), "the row says so now");
    let back = shelf.restore("old", 1, Some(4)).unwrap();
    assert_eq!(back.artifact.title, "Report v1");
    assert_eq!(back.artifact.page, Some(Page::of("<img src='/media/asset_f3'>")));
    // The rows are all there is: another reader of the log comes to the same book.
    let again = ArtifactBook::from_parts(
        shelf.book.artifacts().cloned().collect(),
        shelf.book.records().collect(),
    );
    assert_eq!(again, shelf.book);
}

#[test]
fn what_an_older_host_changed_since_is_written_down_before_it_is_replaced() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    shelf.create(
        &new("document", "doc", "Notes", json!({ "content": "One" })),
        &ada,
    );
    // A Host that keeps no history changes it, and drops the number it does not know.
    let mut changed = shelf.book.get("doc").unwrap().clone();
    changed.payload = json!({ "content": "Changed there" })
        .as_object()
        .unwrap()
        .clone();
    changed.revision = 0;
    let rows = shelf.book.records().collect();
    shelf.book = ArtifactBook::from_parts(vec![changed], rows);
    assert_eq!(shelf.book.get("doc").unwrap().revision, 2);
    let (_, payload, _) = shelf.one("doc", Wanted::Number(2));
    assert_eq!(payload["content"], "Changed there");
    let kept = shelf
        .update("doc", &json!({ "payload": { "content": "Here" } }), &ada)
        .unwrap();
    assert_eq!(kept.fresh.len(), 2);
    assert_eq!(shelf.numbers("doc"), [3, 2, 1]);
    assert_eq!(shelf.rows("doc")[1]["author"], "unknown");
    let (_, payload, _) = shelf.one("doc", Wanted::Number(2));
    assert_eq!(payload["content"], "Changed there");
}

#[test]
fn an_earlier_payload_is_shown_by_the_rules_of_its_kind() {
    let shelf = Shelf::new();
    let shown = |kind: &str, payload: &Value| {
        let payload = payload.as_object().unwrap().clone();
        Value::Object(history::shown_payload(kind, payload, &shelf.media))
    };
    let ui = json!({ "definition": layout(1), "data": { "ready": 1 }, "revision": 1 });
    assert!(shown("native_ui", &ui)["definition"].get("command").is_none());
    let checked = json!({ "url": "/media/asset_a1", "chapters":
        [{ "index": 0, "title": "One", "start_ms": 0, "url": "/media/asset_a1" }] });
    assert_eq!(shown("audio", &checked), checked);
    let mut never = checked.clone();
    never["chapters"][0]["url"] = json!("/media/somebody-elses");
    never["chapter_sections"] = json!([]);
    assert_eq!(shown("audio", &never), json!({ "url": "/media/asset_a1" }));
    assert_eq!(shown("document", &never), never, "only a recording has chapters");
}

#[test]
fn live_data_makes_no_revision_and_is_not_lost() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    let payload = json!({ "definition": layout(1), "data": { "ready": 1 } });
    shelf.create(&new("native_ui", "panel", "Nodes", payload), &ada);
    for ready in 2..8 {
        let data = json!({ "data": { "ready": ready }, "expected_revision": ready - 1 });
        let kept = shelf.update("panel", &data, &Author::Unknown).unwrap();
        assert!(kept.changed && kept.fresh.is_empty());
    }
    assert_eq!(shelf.numbers("panel"), [1]);
    // A new layout keeps the data, so nothing is lost and one revision tells it.
    let kept = shelf
        .update("panel", &json!({ "spec": layout(2)["spec"] }), &ada)
        .unwrap();
    assert_eq!(kept.fresh.len(), 1);
    assert_eq!(kept.artifact.payload["data"]["ready"], 7);
    // The first one back replaces the data: what it showed last is written down before.
    shelf
        .update("panel", &json!({ "data": { "ready": 9 } }), &Author::Unknown)
        .unwrap();
    let live = shelf.book.get("panel").unwrap().payload["revision"].clone();
    let back = shelf.restore("panel", 1, None).unwrap();
    assert_eq!(shelf.numbers("panel"), [4, 3, 2, 1]);
    let (_, last, _) = shelf.one("panel", Wanted::Number(3));
    assert_eq!(last["data"]["ready"], 9);
    assert_eq!(back.artifact.payload["data"]["ready"], 1);
    assert!(
        back.artifact.payload["revision"].as_u64() > live.as_u64(),
        "an app never takes the older data for the newer"
    );
}

#[test]
fn answers_are_to_the_form_that_was_seen() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    let schema = json!({ "type": "object", "additionalProperties": false,
                         "properties": { "name": { "type": "string" } } });
    let form = |version: &str, page: &str| json!({ "content": page, "version": version, "answer_schema": schema });
    let published = New {
        expected_version: Some(json!("1")),
        ..new("html_form", "form", "Names", form("2", "<p>Second</p>"))
    };
    shelf.create(
        &new("html_form", "form", "Names", form("1", "<p>First</p>")),
        &ada,
    );
    let answer = |id: &str, version: &str, revision: Option<u64>| {
        let mut data = json!({ "submission_id": format!("submission-{id:0>10}"),
                               "version": version, "answers": { "name": "Kim" } });
        if let Some(revision) = revision {
            data["revision"] = json!(revision);
        }
        forms::sent("form", data.as_object().unwrap()).unwrap()
    };
    let submit = |shelf: &mut Shelf, sent: &forms::Sent| {
        let (form, receipt) = shelf.book.submitted("form", sent, 5_000)?;
        shelf.put(&form);
        Ok::<Value, Refused>(receipt)
    };
    let first = submit(&mut shelf, &answer("one", "1", Some(1))).unwrap();
    assert_eq!(first["revision"], 1);
    let kept = shelf.create(&published, &ada);
    assert_eq!(kept.artifact.revision, 2);
    // The page they saw is not the one that is shown: they are asked to open it again.
    for (version, revision) in [("1", None), ("1", Some(1)), ("2", Some(1))] {
        let refused = submit(&mut shelf, &answer("two", version, revision)).unwrap_err();
        assert_eq!(code(&refused), (history::FORM_CHANGED, Some(2)));
        assert_eq!(refused.message, "form version mismatch; reopen the form");
    }
    let second = submit(&mut shelf, &answer("two", "2", Some(2))).unwrap();
    assert_eq!(second["revision"], 2);
    // The answers that were given stay with the version they were given to, also after the
    // first page is brought back: that is a third revision, and answers name it.
    let back = shelf.restore("form", 1, None).unwrap();
    let given: Vec<_> = back
        .artifact
        .submissions
        .iter()
        .map(|given| (given.version.as_str(), given.revision))
        .collect();
    assert_eq!(given, [("1", 1), ("2", 2)]);
    submit(&mut shelf, &answer("three", "1", Some(3))).unwrap();
    // A form stays a form, and a report a report.
    let refused = shelf
        .update(
            "form",
            &json!({ "payload": { "content": "x", "version": "3", "read_only": true },
                     "expected_version": "1" }),
            &ada,
        )
        .err()
        .unwrap();
    assert!(refused.message.contains("must keep taking answers"), "{refused}");
}

#[test]
fn a_new_file_brings_its_own_type_name_and_size() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    let episode = json!({
        "url": "/media/asset_a1", "mime_type": "audio/mpeg", "file_name": "one.mp3",
        "asset_id": "asset_a1", "size_bytes": 1_000, "duration_ms": 60_000, "author": "Kim",
        "chapters": [{ "title": "Start", "start_ms": 0 }, { "title": "End", "start_ms": 50_000 }]
    });
    let made = New {
        version_label: Some(json!("v1")),
        ..new("audio", "pod", "Episode", episode)
    };
    shelf.create(&made, &ada);
    let to = |length: u64| json!({ "payload_patch": { "url": "/media/asset_a2", "duration_ms": length } });
    let refused = shelf.update("pod", &to(40_000), &ada).err().unwrap();
    assert_eq!(refused.why, Why::BadRequest);
    assert!(refused.message.contains("End") && !refused.message.contains("Start"));
    assert_eq!(shelf.numbers("pod"), [1], "none of it was written");
    let kept = shelf.update("pod", &to(70_000), &ada).unwrap();
    let payload = &kept.artifact.payload;
    assert_eq!(payload["mime_type"], "audio/mp4");
    assert_eq!(payload["file_name"], "two.m4a");
    assert_eq!(payload["asset_id"], "asset_a2");
    assert_eq!(payload["size_bytes"], 2_000);
    assert_eq!(payload["author"], "Kim", "what is said of the work stays");
    assert_eq!(payload["chapters"].as_array().unwrap().len(), 2);
    assert_eq!(kept.artifact.version_label, "", "it is not the first one any more");
    assert_eq!(kept.fresh.len(), 1, "all of it is one revision");
    let back = shelf.restore("pod", 1, Some(2)).unwrap();
    assert_eq!(back.artifact.version_label, "v1");
    assert_eq!(back.artifact.payload["url"], "/media/asset_a1");
    assert_eq!(back.artifact.payload["duration_ms"], 60_000);
}

#[test]
fn a_book_of_files_never_loses_the_file_of_a_chapter() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    let chapter = |at: usize, file: &str| {
        json!({ "title": format!("Chapter {at}"), "start_ms": 0, "duration_ms": 1_000,
                "url": format!("/media/{file}") })
    };
    let mut second = chapter(2, "asset_a2");
    let book = json!({
        "url": "/media/asset_a1", "mime_type": "audio/mpeg", "file_name": "one.mp3",
        "chapters": [chapter(1, "asset_a1"), second.clone()]
    });
    shelf.create(&new("audio", "book", "Book", book), &ada);
    // The recording of a book of files is its first chapter's, so it moves with that one. This is
    // still a book of files, and a chapter without one would play the first.
    second.as_object_mut().unwrap().remove("url");
    let bare = json!({ "payload_patch": { "chapters": [chapter(1, "asset_a3"), second] } });
    let refused = shelf.update("book", &bare, &ada).err().unwrap();
    assert!(refused.message.contains("chapters[1] has no url"), "{refused}");
    assert_eq!(shelf.numbers("book"), [1]);
    // One recording for all of it is another matter.
    let one = json!({ "payload_patch": { "url": "/media/asset_a3", "duration_ms": 9_000,
                                         "chapters": [{ "title": "All", "start_ms": 0 }] } });
    let made = shelf.update("book", &one, &ada).unwrap();
    assert_eq!(made.artifact.payload["url"], "/media/asset_a3");
    assert!(made.artifact.payload["chapters"][0].get("url").is_none());
}

#[test]
fn a_new_title_or_picture_is_no_other_recording() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    let talk = json!({ "url": "/media/asset_a1", "mime_type": "audio/mpeg",
                       "file_name": "one.mp3", "duration_ms": 5_000 });
    shelf.create(&new("audio", "talk", "Talk", talk), &ada);
    let picture = json!({ "title": "The talk",
                          "payload_patch": { "thumbnail_url": "/media/asset_f3" } });
    shelf.update("talk", &picture, &ada).unwrap();
    let file = json!({ "payload_patch": { "url": "/media/asset_a2", "duration_ms": 9_000 } });
    shelf.update("talk", &file, &ada).unwrap();
    let another = |shelf: &Shelf, number: u64| {
        let talk = shelf.book.get("talk").unwrap();
        shelf.book.plays_another(talk, number, &shelf.media)
    };
    assert_eq!(shelf.numbers("talk"), [3, 2, 1]);
    let earlier = shelf.book.earlier_files(&shelf.media);
    assert_eq!(earlier.values().copied().collect::<Vec<_>>(), [1_000], "the first recording");
    assert_eq!([1, 2, 3, 9].map(|number| another(&shelf, number)), [true, true, false, false]);
    // Brought back it plays what the first two did, and not what the third does.
    shelf.restore("talk", 1, None).unwrap();
    assert_eq!([1, 2, 3, 4].map(|number| another(&shelf, number)), [false, false, true, false]);
}

#[test]
fn every_revision_names_the_files_it_needs() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    three_revisions(&mut shelf, "audio", "pod");
    for file in ["asset_a1", "asset_a2", "asset_a3"] {
        assert_eq!(shelf.names(file).as_deref(), Some("pod"), "{file}");
    }
    // A text names a picture, a page names one, and an id alone names one that is there.
    let content = "![x](clarp-media://asset/asset_f3) and /media/asset_v1?download=1";
    shelf.create(
        &new("document", "doc", "Notes", json!({ "content": content })),
        &ada,
    );
    let page = json!({ "content": "<img src='/media/asset_v2'>", "version": "v1", "read_only": true });
    shelf.create(&new("html_form", "page", "Page", page), &ada);
    let story = json!({ "metadata": { "cover": { "asset": "asset_f2" }, "note": "asset_nobody" } });
    shelf.create(&new("story", "story", "Story", story), &ada);
    let files = |shelf: &Shelf, id: &str| -> Vec<String> {
        let mine = shelf.book.records().filter(|row| row.artifact_id == id);
        let all: BTreeSet<String> = mine.flat_map(|row| row.revision.files).collect();
        all.into_iter().collect()
    };
    assert_eq!(files(&shelf, "doc"), ["asset_f3", "asset_v1"]);
    assert_eq!(files(&shelf, "page"), ["asset_v2"]);
    assert_eq!(files(&shelf, "story"), ["asset_f2"]);
    // The text loses its picture; what it was still needs it.
    let data = json!({ "payload": { "content": "No pictures" } });
    shelf.update("doc", &data, &ada).unwrap();
    assert_eq!(shelf.names("asset_f3").as_deref(), Some("doc"));
    let at = shelf.book.get("doc").unwrap().updated_at;
    let (gone, _) = shelf.book.discard("doc", at, 90_000).unwrap();
    shelf.put(&gone);
    assert_eq!(shelf.names("asset_f3"), None, "nobody needs it now");
}

#[test]
fn a_change_costs_the_same_however_often_there_was_one() {
    let mut shelf = Shelf::new();
    let ada = Author::Agent("Ada".to_owned());
    let text = |at: u64| json!({ "content": format!("{at:08} {}", "words ".repeat(1_700)) });
    shelf.create(&new("document", "doc", "Notes", text(0)), &ada);
    let mut cost = Vec::new();
    for at in 1..=200 {
        let kept = shelf
            .update("doc", &json!({ "payload": text(at) }), &ada)
            .unwrap();
        let row = ArtifactBook::record(&kept.artifact, 1);
        let rows = kept.fresh.iter().map(|fresh| {
            assert!(fresh.body.len() > 10_000);
            serde_json::to_vec(&fresh.record).unwrap().len()
        });
        let rows: usize = rows.sum();
        assert!(rows < 1_000, "a row of the history is {rows} bytes");
        cost.push(serde_json::to_vec(&row).unwrap().len() + rows);
    }
    let (early, late) = (cost[19], cost[199]);
    assert!(late.abs_diff(early) * 10 < early, "{early} and {late} bytes");
    assert_eq!(shelf.numbers("doc").len(), 100, "a page has a hundred");
    let History::Listed {
        current, has_more, ..
    } = shelf
        .book
        .history(
            "doc",
            Wanted::Page {
                limit: 100,
                offset: 100,
            },
        )
        .unwrap()
    else {
        panic!("one revision for a list");
    };
    assert_eq!((current, has_more), (201, true));
}

#[test]
fn authors_and_names_of_versions_are_plain_words() {
    for (author, text) in [
        (Author::Human, "human"),
        (Author::Agent("Ada".to_owned()), "agent:Ada"),
        (Author::Agent("human".to_owned()), "agent:human"),
        (Author::Unknown, "unknown"),
    ] {
        assert_eq!(json!(author), json!(text));
        let read: Author = serde_json::from_value(json!(text)).unwrap();
        assert_eq!(read, author);
    }
    let odd: Author = serde_json::from_value(json!("agent:")).unwrap();
    assert_eq!(odd, Author::Unknown);
    assert_eq!(history::label(&json!("  v2 ")).unwrap(), "v2");
    assert_eq!(history::label(&Value::Null).unwrap(), "");
    assert!(history::label(&json!("x".repeat(40))).is_ok());
    for bad in [json!("x".repeat(41)), json!("a\nb"), json!(2)] {
        assert!(history::label(&bad).is_err(), "{bad}");
    }
}
