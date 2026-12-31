//! An agent's library moves with it: what one book shows, another takes and shows the same.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;

use clarp_kernel::artifacts::decisions::{Ask, Given, OnBehalf};
use clarp_kernel::artifacts::history::{self, Author, Change, Fresh, History, Wanted};
use clarp_kernel::artifacts::reports;
use clarp_kernel::artifacts::shared::Side;
use clarp_kernel::artifacts::{Artifact, ArtifactBook, Ctx, Made, Maker, New};
use clarp_kernel::goals::GoalBook;
use clarp_kernel::media::MediaBook;
use serde_json::{Value, json};

const VERA: Maker<'static> = Maker {
    agent_id: "a1",
    session: "vera",
    persona: "Vera",
};

/// One agent's artifacts with the pages kept beside them, driven the way the Host does.
#[derive(Default)]
struct Shelf {
    book: ArtifactBook,
    pages: HashMap<String, String>,
    bodies: HashMap<String, Vec<u8>>,
    ids: u64,
}

impl Shelf {
    fn keep(&mut self, made: &Made, by: &Author) {
        let mut artifact = made.artifact.clone();
        let change = Change {
            by,
            restored_from: None,
            published: false,
            page: made.page.as_ref().map(|(_, content)| content.as_str()),
        };
        let pages = &self.pages;
        let page = |page: &reports::Page| pages.get(&page.blob()).cloned();
        let fresh = self
            .book
            .chronicle(&mut artifact, &change, &MediaBook::new(), &page);
        if let Some((page, content)) = &made.page {
            assert_eq!(page, &reports::Page::of(content));
            self.pages.insert(page.blob(), content.clone());
        }
        if made.changed {
            self.put(&artifact);
        }
        self.record(fresh);
    }

    fn record(&mut self, fresh: Vec<Fresh>) {
        for one in fresh {
            assert_eq!(one.record.revision.body, history::Blob::of(&one.body));
            self.bodies
                .insert(one.record.revision.body.name(), one.body);
            self.book.apply_revision(one.record);
        }
    }

    fn put(&mut self, artifact: &Artifact) {
        let record = ArtifactBook::record(artifact, artifact.updated_at);
        let read = serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(record, read, "a record is read as it was written");
        self.book.apply(&read);
    }

    /// Does one thing to the book, with the world a call is given.
    fn with<T>(&mut self, now: i64, call: impl FnOnce(&ArtifactBook, &mut Ctx<'_>) -> T) -> T {
        let (book, pages, bodies, ids) = (&self.book, &self.pages, &self.bodies, &mut self.ids);
        let media = MediaBook::new();
        let mut ctx = Ctx {
            now_ms: now,
            token_hex: &mut |bytes| {
                *ids += 1;
                format!("{:0width$x}", *ids, width = bytes * 2)
            },
            taken: &|id| book.any(id).is_some(),
            published: &media,
            elsewhere: &|_| false,
            page: &|page| pages.get(&page.blob()).cloned(),
            body: &|body| {
                bodies
                    .get(&body.name())
                    .and_then(|b| history::payload_of(b))
            },
        };
        call(book, &mut ctx)
    }

    /// An artifact as the Host answers it: with its page put back.
    fn shown(&self, artifact_id: &str, now: i64) -> Value {
        let artifact = self.book.get(artifact_id).unwrap();
        let mut row = artifact.public(VERA.persona, &GoalBook::new(), now);
        if let Some(page) = reports::named_page(&mut row) {
            reports::with_page(&mut row, &self.pages[&page.blob()]);
        }
        row
    }

    /// What an artifact was: its revisions as the Host answers each of them, the newest first.
    fn was(&self, artifact_id: &str) -> Vec<Value> {
        let page = Wanted::Page {
            limit: 100,
            offset: 0,
        };
        let Ok(History::Listed { rows, .. }) = self.book.history(artifact_id, page, Side::Owner)
        else {
            return Vec::new();
        };
        rows.iter()
            .map(|row| {
                let number = row["revision"].as_u64().unwrap();
                let one = self
                    .book
                    .history(artifact_id, Wanted::Number(number), Side::Owner);
                let Ok(History::One(one)) = one else {
                    panic!("a listed revision is not there: {number}");
                };
                let kept = || history::payload_of(&self.bodies[&one.body.name()]).unwrap();
                let mut shown = one.row.clone();
                shown["payload"] = Value::Object(one.here.clone().unwrap_or_else(kept));
                if let Some(page) = &one.page {
                    shown["payload"]["content"] = json!(self.pages[&page.blob()]);
                }
                shown
            })
            .collect()
    }
}

fn new(kind: &str, title: &str, id: &str, payload: Value) -> New {
    New {
        kind: kind.to_string(),
        title: title.to_string(),
        status: "ready".to_string(),
        artifact_id: id.to_string(),
        payload: Some(payload),
        ..New::default()
    }
}

#[test]
fn what_an_agent_made_and_asked_arrives_as_it_was() {
    // On one Host: notes that were pinned and put away, a report that was revised, a
    // request that waits for its user and one that was answered and not yet told.
    let vera = Author::Agent("Vera".to_string());
    let mut there = Shelf::default();
    let notes = new(
        "document",
        "Notes",
        "notes-1",
        json!({ "content": "# Notes" }),
    );
    let made = there
        .with(1_000, |book, ctx| book.create(VERA, &notes, ctx))
        .unwrap();
    there.keep(&made, &vera);
    let (pinned, _) = there.book.pin("notes-1", true, 1_500).unwrap();
    there.put(&pinned);
    let at = there.book.get("notes-1").unwrap().updated_at;
    let (away, _) = there.book.archive("notes-1", true, at, 1_600).unwrap();
    there.put(&away);

    let page = |content: &str, version: &str| json!({ "content": content, "version": version, "read_only": true });
    let report = new(
        "html_form",
        "A report",
        "report-1",
        page("<p>One.</p>", "v1"),
    );
    let made = there
        .with(2_000, |book, ctx| book.create(VERA, &report, ctx))
        .unwrap();
    there.keep(&made, &vera);
    let again = New {
        expected_version: Some(json!("v1")),
        summary: "Day two".to_string(),
        ..new(
            "html_form",
            "A report",
            "report-1",
            page("<p>Two.</p>", "v2"),
        )
    };
    let made = there
        .with(3_000, |book, ctx| book.create(VERA, &again, ctx))
        .unwrap();
    there.keep(&made, &vera);

    let ask = |title: &str| Ask {
        title: title.to_string(),
        question: json!("Ship it?"),
        context: json!("It is ready."),
        blocks_progress: json!(true),
        priority_reason: json!("The release waits for it"),
        ..Ask::default()
    };
    let open = there
        .with(4_000, |book, ctx| book.ask(VERA, &ask("Open"), ctx))
        .unwrap();
    there.put(&open);
    let closed = there
        .with(5_000, |book, ctx| book.ask(VERA, &ask("Answered"), ctx))
        .unwrap();
    there.put(&closed);
    let decision = closed.decision.as_ref().unwrap();
    let yes = json!("accepted");
    let given = Given {
        expected_revision: decision.revision,
        choice: Some(&yes),
        answer: None,
        synthesize_audio: false,
        hold_ms: 0,
    };
    let (answered, _) = there
        .book
        .resolve(
            &decision.decision_id,
            &given,
            &OnBehalf::default(),
            &|_| false,
            6_000,
        )
        .unwrap();
    there.put(&answered);
    assert!(answered.decision.as_ref().unwrap().delivery_pending());

    // The agent moves. Each artifact is taken as it is shown, a report with what it was.
    let ids: Vec<String> = there
        .book
        .artifacts()
        .map(|a| a.artifact_id.clone())
        .collect();
    assert_eq!(ids.len(), 4);
    let mut here = Shelf::default();
    for id in &ids {
        let (shown, was) = (there.shown(id, 9_000), there.was(id));
        let arrived = here
            .book
            .taken_over(VERA, &shown, &was, &|_| false)
            .unwrap();
        for content in &arrived.pages {
            here.pages
                .insert(reports::Page::of(content).blob(), content.clone());
        }
        here.put(&arrived.artifact);
        here.record(arrived.revisions);
    }
    for id in &ids {
        assert_eq!(here.shown(id, 9_000), there.shown(id, 9_000), "{id}");
        assert_eq!(here.was(id), there.was(id), "{id}");
    }
    assert_eq!(here.pages.len(), 2, "the report's two pages, each once");
    assert_eq!(
        here.was("notes-1").len(),
        1,
        "every kind brings what it was"
    );
    let first = &here.was("report-1")[1];
    assert_eq!(
        (&first["revision"], &first["author"]),
        (&json!(1), &json!("agent:Vera"))
    );
    // The answer that waited to be told is still to be told here, once.
    assert_eq!(here.book.undelivered(), there.book.undelivered());
    assert_eq!(here.book.undelivered().len(), 1);
    // And the report goes on here: its next version follows the one it has.
    let next = New {
        expected_version: Some(json!("v2")),
        ..new(
            "html_form",
            "A report",
            "report-1",
            page("<p>Three.</p>", "v3"),
        )
    };
    let made = here
        .with(10_000, |book, ctx| book.create(VERA, &next, ctx))
        .unwrap();
    here.keep(&made, &vera);
    assert_eq!(here.was("report-1").len(), 3);

    // What is another agent's, or here already, does not arrive.
    let shown = there.shown("notes-1", 9_000);
    let other = Maker {
        agent_id: "b2",
        session: "omar",
        persona: "Omar",
    };
    let refused = ArtifactBook::new().taken_over(other, &shown, &[], &|_| false);
    assert_eq!(
        refused.unwrap_err().message,
        "the artifact is not this agent's"
    );
    let here_already = |id: &str| here.book.any(id).is_some();
    let refused = here.book.taken_over(VERA, &shown, &[], &here_already);
    assert_eq!(
        refused.unwrap_err().message,
        "an artifact with this id is here already"
    );
}

/// A Host of before numbered no revisions, and kept them of reports alone. What it lists has the
/// numbers of its order here, and a page that did not come is not taken for an empty one.
#[test]
fn a_library_of_an_older_host_is_counted_as_it_was_listed() {
    let payload = |version: &str, page: Option<&str>| {
        let mut payload = json!({
            "version": version, "read_only": true, "answer_schema": reports::read_only_schema()
        });
        if let Some(page) = page {
            payload["content"] = json!(page);
        }
        payload
    };
    let revision = |version: &str, at: i64, page: Option<&str>| {
        json!({ "artifact_id": "old", "version": version, "title": "Report", "summary": "",
                "created_at": at, "payload": payload(version, page) })
    };
    let shown = json!({
        "artifact_id": "old", "agent_id": "a1", "session": "vera", "type": "html_form",
        "title": "Report", "summary": "", "status": "ready", "reference_id": "",
        "created_at": 100, "updated_at": 300, "payload": payload("v3", Some("<p>3</p>"))
    });
    // The newest first, as a Host lists them.
    let was = [
        revision("v3", 300, Some("<p>3</p>")),
        revision("v2", 200, None),
        revision("v1", 100, Some("<p>1</p>")),
    ];
    let mut here = Shelf::default();
    let arrived = here
        .book
        .taken_over(VERA, &shown, &was, &|_| false)
        .unwrap();
    for content in &arrived.pages {
        here.pages
            .insert(reports::Page::of(content).blob(), content.clone());
    }
    assert_eq!(arrived.artifact.revision, 2);
    here.put(&arrived.artifact);
    here.record(arrived.revisions);
    let listed: Vec<Value> = here.was("old");
    let told: Vec<_> = listed
        .iter()
        .map(|row| json!([row["revision"], row["version"], row["author"]]))
        .collect();
    assert_eq!(
        told,
        [json!([2, "v3", "unknown"]), json!([1, "v1", "unknown"])]
    );
}

/// A native layout may name a program of the Host it was made on. No revision of it brings one.
#[test]
fn a_layout_brings_no_program_in_any_revision() {
    let payload = |label: &str| {
        json!({ "definition": { "command": "./read", "action_command": "./act",
                    "spec": { "blocks": [{ "type": "card", "body": label }] } },
                "data": {} })
    };
    let mut there = Shelf::default();
    let vera = Author::Agent("Vera".to_string());
    let made = there
        .with(1_000, |book, ctx| {
            book.create(
                VERA,
                &new("native_ui", "Panel", "panel", payload("One")),
                ctx,
            )
        })
        .unwrap();
    there.keep(&made, &vera);
    let spec = payload("Two")["definition"]["spec"].clone();
    let made = there
        .with(2_000, |book, ctx| {
            book.update("panel", &json!({ "spec": spec }), ctx)
        })
        .unwrap();
    there.keep(&made, &vera);
    let was = there.was("panel");
    assert!(json!(was).to_string().contains("./read"));
    let shown = there.shown("panel", 3_000);
    let arrived = ArtifactBook::new()
        .taken_over(VERA, &shown, &was, &|_| false)
        .unwrap();
    assert_eq!(arrived.revisions.len(), 2);
    for one in &arrived.revisions {
        let body = String::from_utf8(one.body.clone()).unwrap();
        assert!(
            !body.contains("./read") && !body.contains("./act"),
            "{body}"
        );
    }
}

/// The files an artifact names follow the agent: a book is shown with its chapters, their files
/// and their pictures before one of them is here. A report whose page its Host had lost is shown
/// here as that, and not as an empty one.
#[test]
fn a_book_comes_with_its_chapters_and_a_lost_page_stays_lost() {
    let chapter = |index: u64, file: &str| {
        json!({ "index": index, "title": format!("Chapter {index}"), "start_ms": 0,
                "duration_ms": 1_000, "url": format!("/media/{file}"), "mime_type": "audio/mpeg",
                "thumbnail_url": "/media/asset_picture" })
    };
    let book = |second: &str| {
        json!({ "url": "/media/asset_one", "mime_type": "audio/mpeg", "file_name": "one.mp3",
                "duration_ms": 2_000,
                "chapters": [chapter(0, "asset_one"), chapter(1, second)] })
    };
    let shown = |id: &str, kind: &str, payload: Value| {
        json!({ "artifact_id": id, "agent_id": "a1", "session": "vera", "type": kind,
                "title": "A title", "summary": "", "status": "ready", "reference_id": "",
                "created_at": 100, "updated_at": 200, "history_revision": 2, "payload": payload })
    };
    let revision = |number: i64, payload: Value| {
        json!({ "revision": number, "title": "A title", "summary": "", "version": "",
                "created_at": 100 * number, "author": "agent:Vera", "payload": payload })
    };
    let mut here = Shelf::default();
    let mut take = |shown: &Value, was: &[Value]| {
        let arrived = here.book.taken_over(VERA, shown, was, &|_| false).unwrap();
        here.put(&arrived.artifact);
        here.record(arrived.revisions);
        arrived.pages
    };

    let was = [
        revision(2, book("asset_new")),
        revision(1, book("asset_old")),
    ];
    take(&shown("book", "audio", book("asset_new")), &was);
    let page = json!({ "version": "v2", "read_only": true, "content": "" });
    let mut lost = shown("lost", "html_form", page);
    lost["content_missing"] = json!(true);
    let first = json!({ "version": "v1", "read_only": true, "content": "<p>One.</p>" });
    assert_eq!(take(&lost, &[revision(1, first)]), ["<p>One.</p>"]);

    assert_eq!(here.shown("book", 300)["payload"], book("asset_new"));
    let told: Vec<Value> = here
        .was("book")
        .iter()
        .map(|row| row["payload"].clone())
        .collect();
    assert_eq!(told, [book("asset_new"), book("asset_old")]);
    let naming = ["asset_old", "asset_picture"].map(str::to_owned).into();
    assert_eq!(
        here.book.naming(&naming, &|_| None).len(),
        2,
        "what only an earlier one plays"
    );

    let kept = here.book.get("lost").unwrap();
    assert_eq!(
        (kept.revision, &kept.page),
        (2, &Some(reports::Page::lost()))
    );
    let listed = here
        .book
        .history(
            "lost",
            Wanted::Page {
                limit: 9,
                offset: 0,
            },
            Side::Owner,
        )
        .unwrap();
    let History::Listed { rows, current, .. } = listed else {
        panic!("no list");
    };
    let told: Vec<_> = rows
        .iter()
        .map(|row| (&row["revision"], &row["version"]))
        .collect();
    assert_eq!(
        (current, told),
        (
            2,
            vec![(&json!(2), &json!("v2")), (&json!(1), &json!("v1"))]
        )
    );
}

/// What others in an organization made of an artifact is shown to its owner on the Host the agent
/// moves to as it was on the one it left, and is not taken for what the agent wrote.
#[test]
fn what_others_made_of_an_artifact_stays_apart_when_its_agent_moves() {
    let shown = json!({ "artifact_id": "doc", "agent_id": "a1", "session": "vera",
        "type": "document", "title": "Notes, says bob", "summary": "", "status": "ready",
        "reference_id": "", "created_at": 100, "updated_at": 400, "history_revision": 3,
        "payload": { "content": "One\nTwo, says bob" } });
    let revision = |number: i64, title: &str, content: &str| {
        json!({ "revision": number, "type": "document", "title": title, "summary": "",
                "version": "", "created_at": 100 * number, "author": "agent:Vera",
                "payload": { "content": content } })
    };
    let mut bobs = revision(3, "Notes, says bob", "One\nTwo, says bob");
    bobs["others"] = json!(true);
    bobs["updated_by_name"] = json!("bob");
    bobs["org_revision"] = json!(7);
    let was = [
        bobs.clone(),
        revision(2, "Notes", "One\nTwo"),
        revision(1, "Notes", "One"),
    ];
    let mut here = Shelf::default();
    let arrived = here
        .book
        .taken_over(VERA, &shown, &was, &|_| false)
        .unwrap();
    here.put(&arrived.artifact);
    here.record(arrived.revisions);
    let kept = here.book.get("doc").unwrap();
    assert_eq!(
        (kept.revision, &kept.payload["content"]),
        (2, &json!("One\nTwo"))
    );
    assert_eq!(kept.title, "Notes");
    let owners = kept.as_shown();
    assert_eq!(
        (owners.revision, &owners.payload["content"]),
        (3, &json!("One\nTwo, says bob"))
    );
    let refused = here.book.history("doc", Wanted::Number(3), Side::Agent);
    assert!(refused.is_err());
    assert_eq!(here.was("doc")[0]["updated_by_name"], "bob");

    // Without a word of its own, it says nothing rather than theirs.
    let mut shown = shown;
    shown["artifact_id"] = json!("alone");
    let arrived = here
        .book
        .taken_over(VERA, &shown, &[bobs], &|_| false)
        .unwrap();
    assert!(
        !serde_json::to_string(&arrived.artifact.says_itself())
            .unwrap()
            .contains("bob")
    );
    assert_eq!(arrived.artifact.as_shown().title, "Notes, says bob");
}
