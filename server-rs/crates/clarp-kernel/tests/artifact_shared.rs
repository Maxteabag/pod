//! An artifact that an organization has too. What others there made of it is shown to its owner,
//! and to nobody else as what the artifact says: an agent goes on from what was written on this
//! side alone.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod shelf;

use clarp_kernel::artifacts::history::{self, Author, History, InOrg, Wanted};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{self, Arrival, INTERNAL, Linked, Says, Side, There};
use clarp_kernel::artifacts::{Made, Why, forms};
use clarp_kernel::goals::GoalBook;
use serde_json::{Value, json};
use shelf::{Shelf, Wrote, code, new};

const OURS: &str = "One\nTwo";
const THEIRS: &str = "One\nTwo, says bob";

fn ada() -> Author {
    Author::Agent("Ada".to_owned())
}

fn link(state: &str) -> Option<Value> {
    Some(json!({ "org_id": "org-alpha", "org_artifact_id": "art_1", "state": state }))
}

fn by(revision: u64, name: &str) -> InOrg {
    InOrg {
        artifact_id: "art_1".to_owned(),
        revision,
        user_id: format!("usr_{name}"),
        name: name.to_owned(),
        agent: String::new(),
    }
}

/// What a document with this text says.
fn text(content: &str) -> Says {
    Says {
        kind: "document".to_owned(),
        title: "Notes".to_owned(),
        payload: json!({ "content": content }).as_object().cloned().unwrap(),
        ..Says::default()
    }
}

/// What bob made of it, as revision 2 there.
fn from_bob() -> Arrival {
    Arrival {
        says: text(THEIRS),
        org: Some(by(2, "bob")),
        others: true,
        author: Author::Unknown,
        made_at: None,
        restored_from: None,
    }
}

/// A document of Ada's, shared, that bob has changed there.
fn changed_by_bob() -> Shelf {
    let mut shelf = shared();
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![from_bob()],
        ..Linked::default()
    };
    shelf.linked("doc", &news).unwrap();
    shelf
}

/// A document of Ada's that is shared, as revision 1 there.
fn shared() -> Shelf {
    let mut shelf = Shelf::new();
    let made = new("document", "doc", "Notes", json!({ "content": OURS }));
    shelf.create(&made, &ada());
    let first = Linked {
        at: Some(1),
        link: link("live"),
        same: Some((1, by(1, "alice"))),
        ..Linked::default()
    };
    shelf.linked("doc", &first).unwrap();
    shelf
}

fn content(says: &Value) -> &str {
    says["payload"]["content"].as_str().unwrap()
}

/// The artifact as an agent is given it, and as its owner is.
fn both(shelf: &Shelf) -> (Value, Value) {
    let artifact = shelf.book.get("doc").unwrap();
    let shown =
        |artifact: &clarp_kernel::artifacts::Artifact| artifact.public("Ada", &GoalBook::new(), 1);
    (shown(artifact), shown(&artifact.as_shown()))
}

fn listed(shelf: &Shelf, side: Side) -> (Vec<Value>, u64) {
    let page = Wanted::Page {
        limit: 100,
        offset: 0,
    };
    match shelf.book.history("doc", page, side).unwrap() {
        History::Listed { rows, current, .. } => (rows, current),
        History::One(one) => panic!("one revision for a list: {one:?}"),
    }
}

/// Ada publishes this text, and what is shown to the owner is `there`.
fn published(shelf: &mut Shelf, ours: &str, there: &str) -> Wrote {
    let change = json!({ "payload": { "content": ours } });
    let made = shelf.with(|book, ctx| book.update("doc", &change, ctx).unwrap());
    let mut artifact = made.artifact;
    artifact.there = Some(Box::new(There {
        says: text(there),
        revision: 0,
    }));
    let made = Made { artifact, ..made };
    shelf.keep(made, &ada(), true, None)
}

#[test]
fn what_others_made_of_it_is_shown_to_the_owner_and_told_to_no_agent() {
    let shelf = changed_by_bob();
    let (agents, owners) = both(&shelf);
    assert_eq!((content(&agents), content(&owners)), (OURS, THEIRS));
    assert_eq!(
        (&agents["history_revision"], &owners["history_revision"]),
        (&json!(1), &json!(2))
    );
    assert!(!agents.to_string().contains("bob"), "{agents}");
    // When it last changed is the same for both: what is done to it is held against that.
    assert_eq!(owners["updated_at"], agents["updated_at"]);

    // The owner reads who wrote what, and what it is called there.
    let (rows, current) = listed(&shelf, Side::Owner);
    assert_eq!(current, 2);
    assert_eq!(rows[0]["org_revision"], 2);
    assert_eq!(rows[0]["updated_by_name"], "bob");
    assert_eq!(rows[0]["updated_by"], "usr_bob");
    assert_eq!(
        (&rows[1]["org_revision"], &rows[1]["author"]),
        (&json!(1), &json!("agent:Ada"))
    );
    // An agent reads that there was something, and when.
    let (rows, current) = listed(&shelf, Side::Agent);
    assert_eq!(current, 1, "what it goes on from");
    assert_eq!(
        (&rows[0]["revision"], &rows[0]["others"]),
        (&json!(2), &json!(true))
    );
    assert!(rows[0]["created_at"].is_i64());
    assert_eq!(
        (&rows[0]["title"], &rows[0]["summary"]),
        (&json!(""), &json!(""))
    );
    assert!(!json!(rows).to_string().contains("bob"), "{rows:?}");
    assert_eq!(rows[1]["title"], "Notes");
    let refused = shelf.book.history("doc", Wanted::Number(2), Side::Agent);
    assert_eq!(refused.unwrap_err().why, Why::Permission);
    let refused = shelf.book.history("doc", Wanted::Version("2"), Side::Agent);
    assert_eq!(refused.unwrap_err().why, Why::Permission);
    assert!(
        shelf
            .book
            .history("doc", Wanted::Number(1), Side::Agent)
            .is_ok()
    );
    assert_eq!(shelf.one("doc", Wanted::Number(2)).1["content"], THEIRS);
}

#[test]
fn a_link_is_told_without_what_is_only_for_this_computer() {
    let mut shelf = shared();
    let mut kept = link("live").unwrap();
    kept[INTERNAL] = json!({ "files": { "asset_f3": "med_1" } });
    let news = Linked {
        link: Some(kept.clone()),
        ..Linked::default()
    };
    shelf.linked("doc", &news).unwrap();
    assert_eq!(shelf.book.get("doc").unwrap().org_sync, Some(kept));
    let (agents, owners) = both(&shelf);
    assert_eq!(agents["org_sync"], link("live").unwrap());
    assert_eq!(owners["org_sync"], agents["org_sync"]);
    assert_eq!(
        shelf.numbers("doc"),
        [1],
        "a link is nothing the artifact says"
    );
}

#[test]
fn an_agent_goes_on_from_its_own_version_and_the_owner_is_shown_both() {
    let mut shelf = changed_by_bob();
    let wrote = published(&mut shelf, "One, again\nTwo", "One, again\nTwo, says bob");
    assert_eq!(
        wrote.fresh.len(),
        2,
        "what Ada wrote, and what that and bob's come to"
    );
    let (agents, owners) = both(&shelf);
    assert_eq!(content(&agents), "One, again\nTwo");
    assert_eq!(content(&owners), "One, again\nTwo, says bob");
    assert_eq!(
        (&agents["history_revision"], &owners["history_revision"]),
        (&json!(3), &json!(4))
    );
    let (rows, _) = listed(&shelf, Side::Owner);
    let others: Vec<bool> = rows.iter().map(|row| row["others"] == true).collect();
    assert_eq!(others, [true, false, true, false]);
    // What is not in the organization, or not yet, says so.
    let here: Vec<bool> = rows.iter().map(|row| row["local_only"] == true).collect();
    assert_eq!(here, [true, true, false, false]);
    assert!(shelf.book.still_at("doc", Some(3)).is_ok());
    let refused = shelf.book.still_at("doc", Some(4)).unwrap_err();
    assert_eq!(code(&refused), (history::REVISION_CONFLICT, Some(3)));

    // The owner's own edits are made on what the owner is shown.
    let shown = shelf.book.shown_alone("doc").unwrap();
    assert!(shown.still_at("doc", Some(4)).is_ok());
    let artifact = shown.get("doc").unwrap();
    assert_eq!(artifact.payload["content"], "One, again\nTwo, says bob");
    assert!(artifact.there.is_none());

    // What takes away everything the others wrote is the artifact's own again.
    let change = json!({ "payload": { "content": "Anew" } });
    let made = shelf.with(|book, ctx| book.update("doc", &change, ctx).unwrap());
    let mut artifact = made.artifact;
    artifact.there = None;
    let wrote = shelf.keep(Made { artifact, ..made }, &Author::Human, true, None);
    assert_eq!(wrote.fresh.len(), 1);
    let (agents, owners) = both(&shelf);
    assert_eq!((content(&agents), content(&owners)), ("Anew", "Anew"));
    assert_eq!(agents["history_revision"], 5);
}

#[test]
fn a_revision_others_had_a_part_in_comes_back_as_it_was_on_both_sides() {
    let mut shelf = changed_by_bob();
    published(&mut shelf, "One, again\nTwo", "One, again\nTwo, says bob");
    let back = shelf.restore("doc", 2, None).unwrap();
    assert_eq!(back.fresh.len(), 2);
    let (agents, owners) = both(&shelf);
    assert_eq!((content(&agents), content(&owners)), (OURS, THEIRS));
    assert_eq!(listed(&shelf, Side::Owner).0[0]["restored_from"], 2);
    // And one from before anybody else had a part in it is the artifact's own.
    shelf.restore("doc", 1, None).unwrap();
    assert!(shelf.book.get("doc").unwrap().there.is_none());
    let (agents, owners) = both(&shelf);
    assert_eq!((content(&agents), content(&owners)), (OURS, OURS));
    assert!(!shelf.restore("doc", 1, None).unwrap().changed);
}

#[test]
fn nothing_that_was_worked_out_from_an_earlier_revision_is_written_over_a_later_one() {
    let mut shelf = shared();
    shelf
        .update("doc", &json!({ "title": "Notes, revised" }), &Author::Human)
        .unwrap();
    let late = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![from_bob()],
        ..Linked::default()
    };
    let refused = shelf.linked("doc", &late).err().unwrap();
    assert_eq!(code(&refused), (history::REVISION_CONFLICT, Some(2)));
    assert!(shelf.book.get("doc").unwrap().there.is_none());
}

#[test]
fn revisions_that_were_made_in_between_are_kept_and_the_last_one_is_shown() {
    let mut shelf = shared();
    let own = Arrival {
        says: text("One\nTwo, from another computer"),
        org: Some(by(2, "alice")),
        others: false,
        author: Author::Human,
        made_at: None,
        restored_from: None,
    };
    let bobs = Arrival {
        says: text("One\nTwo, from another computer, says bob"),
        org: Some(by(3, "bob")),
        ..from_bob()
    };
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![own, bobs],
        ..Linked::default()
    };
    let wrote = shelf.linked("doc", &news).unwrap();
    assert_eq!(wrote.fresh.len(), 2);
    let (agents, owners) = both(&shelf);
    assert_eq!(content(&agents), "One\nTwo, from another computer");
    assert_eq!(
        content(&owners),
        "One\nTwo, from another computer, says bob"
    );
    assert_eq!(
        (&agents["history_revision"], &owners["history_revision"]),
        (&json!(2), &json!(3))
    );
}

/// A computer that was off hears of it later. The history tells when it was made.
#[test]
fn what_was_made_elsewhere_has_the_time_it_was_made_there() {
    let mut shelf = shared();
    let first = listed(&shelf, Side::Owner).0[0]["created_at"].clone();
    let earlier = Arrival {
        made_at: Some(1_234),
        ..from_bob()
    };
    let now = Arrival {
        org: Some(by(3, "bob")),
        ..from_bob()
    };
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![earlier, now],
        ..Linked::default()
    };
    shelf.linked("doc", &news).unwrap();
    let changed_at = shelf.book.get("doc").unwrap().as_shown().updated_at;
    let rows = listed(&shelf, Side::Owner).0;
    let made_at: Vec<&Value> = rows.iter().map(|row| &row["created_at"]).collect();
    assert_eq!(json!(made_at), json!([changed_at, 1_234, first]));
}

/// Somebody here had changed it as well, and the organization does not have that yet. It goes on
/// top of what arrived, in the same write: at no time is one of the two gone.
#[test]
fn a_change_that_waits_is_put_on_top_of_what_arrived() {
    let mut shelf = shared();
    let change = json!({ "payload": { "content": "One, says Ada\nTwo" } });
    shelf.update("doc", &change, &ada()).unwrap();
    let waits = Arrival {
        says: text("One, says Ada\nTwo, says bob"),
        org: None,
        others: true,
        author: ada(),
        made_at: None,
        restored_from: None,
    };
    let news = Linked {
        at: Some(2),
        link: link("sending"),
        arrivals: vec![from_bob(), waits],
        ..Linked::default()
    };
    shelf.linked("doc", &news).unwrap();
    let (agents, owners) = both(&shelf);
    assert_eq!(
        content(&agents),
        "One, says Ada\nTwo",
        "what the agent wrote is as it was"
    );
    assert_eq!(content(&owners), "One, says Ada\nTwo, says bob");
    let (rows, current) = listed(&shelf, Side::Owner);
    assert_eq!(current, 4);
    assert_eq!(
        (&rows[0]["local_only"], &rows[0]["author"]),
        (&json!(true), &json!("agent:Ada"))
    );
    assert_eq!(
        (&rows[1]["org_revision"], &rows[1]["updated_by_name"]),
        (&json!(2), &json!("bob"))
    );
    assert_eq!(
        (&rows[2]["local_only"], &rows[3]["org_revision"]),
        (&json!(true), &json!(1))
    );
}

/// What others put into it is the owner's own once it is not shared any more. Every revision that
/// names such a file names it as one of the agent's from then on, and nothing else changes.
#[test]
fn a_file_that_is_called_something_else_is_called_so_in_every_revision() {
    let mut shelf = shared();
    let there = "/orgs/org-alpha/artifacts/art_1/media/med_9";
    let shows = |file: &str| text(&format!("One\nTwo ![a]({file})"));
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![
            Arrival {
                says: shows(there),
                ..from_bob()
            },
            Arrival {
                org: Some(by(3, "bob")),
                ..from_bob()
            },
            Arrival {
                says: shows(there),
                org: Some(by(4, "bob")),
                ..from_bob()
            },
        ],
        ..Linked::default()
    };
    shelf.linked("doc", &news).unwrap();
    let before = listed(&shelf, Side::Owner).0;
    let changed_at = shelf.book.get("doc").unwrap().updated_at;
    let kept = Linked {
        at: Some(4),
        again: vec![(2, shows("/media/asset_f1")), (4, shows("/media/asset_f1"))],
        ..Linked::default()
    };
    let wrote = shelf.linked("doc", &kept).unwrap();
    let numbers: Vec<_> = wrote
        .fresh
        .iter()
        .map(|one| one.record.revision.number)
        .collect();
    assert_eq!(numbers, [2, 4], "no new revision");
    let (agents, owners) = both(&shelf);
    assert_eq!(
        (content(&agents), content(&owners)),
        (OURS, "One\nTwo ![a](/media/asset_f1)")
    );
    assert_eq!(shelf.book.get("doc").unwrap().updated_at, changed_at);
    let after = listed(&shelf, Side::Owner).0;
    for (was, is) in before.iter().zip(&after) {
        for told in [
            "revision",
            "created_at",
            "updated_by_name",
            "title",
            "others",
        ] {
            assert_eq!(was[told], is[told], "{told}");
        }
    }
    for number in [2, 4] {
        let said = shelf.one("doc", Wanted::Number(number)).1["content"].clone();
        assert_eq!(said, "One\nTwo ![a](/media/asset_f1)");
    }
    assert_eq!(shelf.one("doc", Wanted::Number(3)).1["content"], THEIRS);
    assert_eq!(
        shelf.names("asset_f1").as_deref(),
        Some("doc"),
        "and it stays for as long as they do"
    );
}

/// What it said at a revision can be read by its number, on whichever side of it that stood.
#[test]
fn what_it_said_at_a_revision_is_read_whole() {
    let shelf = changed_by_bob();
    let said = |number: u64| {
        let body = |body: &history::Blob| history::payload_of(&shelf.bodies[&body.name()]);
        shelf.book.said_at("doc", number, &body)
    };
    assert_eq!(
        (said(1), said(2), said(3)),
        (Some(text(OURS)), Some(text(THEIRS)), None)
    );
    let rows = shelf.book.rows("doc");
    assert_eq!(
        rows.iter().map(|row| row.others).collect::<Vec<_>>(),
        [false, true]
    );
}

/// Shared again it is another artifact there: what a revision was in the one before is no number
/// in this one. Who wrote it stays known.
#[test]
fn one_that_is_shared_again_begins_anew_there() {
    let mut shelf = changed_by_bob();
    assert_eq!(
        shelf.book.own_there("doc", "art_1"),
        Some(1),
        "the last one without the others"
    );
    let again = json!({ "org_id": "org-alpha", "org_artifact_id": "art_2", "state": "live" });
    let first = Linked {
        at: Some(2),
        link: Some(again),
        ..Linked::default()
    };
    shelf.linked("doc", &first).unwrap();
    let (rows, _) = listed(&shelf, Side::Owner);
    for row in &rows {
        assert_eq!(
            (row.get("org_revision"), &row["local_only"]),
            (None, &json!(true)),
            "{row}"
        );
    }
    assert_eq!(rows[0]["updated_by_name"], "bob");
    assert_eq!(shelf.book.own_there("doc", "art_2"), None);
}

/// Others put a recording of theirs into it. Its owner changes a title in it, and neither has to
/// have published that recording nor may bring in another one that nobody published here.
#[test]
fn the_owner_changes_what_others_put_files_into() {
    let there = |file: &str| format!("/orgs/org-alpha/artifacts/art_1/media/{file}");
    let recording = |chapter: &str, title: &str| {
        json!({ "url": there("med_1"), "mime_type": "audio/mpeg", "duration_ms": 1_000,
                "chapters": [{ "index": 0, "title": title, "start_ms": 0, "duration_ms": 1_000,
                               "url": chapter, "thumbnail_url": there("med_3") }] })
    };
    let mut shelf = Shelf::new();
    let one =
        json!({ "url": "/media/asset_a1", "mime_type": "audio/mpeg", "file_name": "one.mp3" });
    shelf.create(&new("audio", "doc", "Notes", one), &ada());
    let says = Says {
        kind: "audio".to_owned(),
        title: "Notes".to_owned(),
        payload: recording(&there("med_2"), "One")
            .as_object()
            .cloned()
            .unwrap(),
        ..Says::default()
    };
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![Arrival { says, ..from_bob() }],
        ..Linked::default()
    };
    shelf.linked("doc", &news).unwrap();
    shelf.book = shelf.book.shown_alone("doc").unwrap();
    let chapters = |chapter: &str| json!({ "payload_patch": { "chapters": recording(chapter, "Uno")["chapters"] } });
    let changed = shelf.with(|book, ctx| book.update("doc", &chapters(&there("med_2")), ctx));
    let changed = changed.unwrap().artifact;
    assert_eq!(changed.payload["chapters"][0]["title"], "Uno");
    assert_eq!(changed.payload["url"], there("med_1"));
    for other in [there("med_9"), "/media/asset_a9".to_owned()] {
        let refused = shelf.with(|book, ctx| book.update("doc", &chapters(&other), ctx));
        assert!(refused.is_err(), "{other}");
    }
}

/// An artifact an older Host made has no rows yet when it is shared.
#[test]
fn what_is_shared_is_written_down_where_it_was_not() {
    let mut shelf = Shelf::new();
    let made = new("document", "doc", "Notes", json!({ "content": OURS }));
    let mut artifact = shelf.create(&made, &ada()).artifact;
    artifact.revision = 0;
    shelf.book = clarp_kernel::artifacts::ArtifactBook::from_artifacts(vec![artifact]);
    let first = Linked {
        at: Some(1),
        link: link("live"),
        same: Some((1, by(1, "alice"))),
        ..Linked::default()
    };
    let wrote = shelf.linked("doc", &first).unwrap();
    assert_eq!(wrote.fresh.len(), 1);
    let (rows, _) = listed(&shelf, Side::Owner);
    assert_eq!((rows.len(), &rows[0]["org_revision"]), (1, &json!(1)));
    assert_eq!(shelf.one("doc", Wanted::Number(1)).1["content"], OURS);
}

/// A file of an organization is not a file of this Host, whatever it is called.
#[test]
fn a_file_of_the_organization_is_not_looked_for_among_the_agents_own() {
    let mut shelf = shared();
    let mut says = text("See /media/asset_f3 and /orgs/org-alpha/artifacts/art_1/media/med_9.");
    let picture = "/orgs/org-alpha/artifacts/art_1/media/asset_f1";
    says.payload
        .insert("thumbnail_url".to_owned(), json!(picture));
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![Arrival { says, ..from_bob() }],
        ..Linked::default()
    };
    let wrote = shelf.linked("doc", &news).unwrap();
    assert_eq!(wrote.fresh[0].record.revision.files, ["asset_f3"]);
    assert_eq!(shelf.names("asset_f3").as_deref(), Some("doc"));
    assert_eq!(shelf.names("asset_f1"), None);
}

/// What others sent is shown as the kind it says it is only where it is that. A file of it lies
/// in the organization or is one of this Host's, and nowhere else.
#[test]
fn what_arrives_is_shown_as_its_kind_only_where_it_is_one() {
    let there = |file: &str| format!("/orgs/org-alpha/artifacts/art_1/media/{file}");
    let says = |kind: &str, payload: Value| Says {
        kind: kind.to_owned(),
        title: "Notes".to_owned(),
        payload: payload.as_object().cloned().unwrap(),
        ..Says::default()
    };
    let recording = |url: &str, chapter: &str| {
        json!({ "url": url, "mime_type": "audio/mpeg", "file_name": "one.mp3",
                "duration_ms": 1_000, "thumbnail_url": there("med_9"), "transcript": "Hello.",
                "chapters": [{ "index": 0, "title": "One", "start_ms": 0, "duration_ms": 1_000,
                               "url": chapter, "thumbnail_url": there("med_8") }] })
    };
    let page = |payload: Value| Says {
        page: Some(Page::of("<p>Hello</p>")),
        ..says("html_form", payload)
    };
    for fits in [
        says("document", json!({ "content": "a".repeat(1_000_000) })),
        says("research", json!({ "content": "Found", "sources": [] })),
        says("data", json!({ "columns": ["one"], "rows": [[1]] })),
        says("audio", recording(&there("med_1"), &there("med_2"))),
        says("audio", recording("/media/asset_a1", &there("med_2"))),
        says(
            "video",
            json!({ "url": there("med_1"), "mime_type": "video/mp4", "file_name": "" }),
        ),
        page(json!({ "read_only": true, "version": "1" })),
    ] {
        let kind = fits.kind.clone();
        let refused = shared::fits(&fits).err();
        // A file without a name has all the same what it needs to be shown.
        assert_eq!(refused, None, "{kind}");
    }
    let elsewhere = "https://files.example.test/one.mp3";
    for unfit in [
        says("decision", json!({})),
        says("plan", json!({ "plan_id": "p1" })),
        says("native_ui", json!({ "data": {}, "layout": {} })),
        says("widget", json!({ "widget_id": "w1", "widget": {} })),
        says("call_transcript", json!({ "content": "Hello" })),
        says("document", json!({ "content": 7 })),
        says(
            "document",
            json!({ "content": "Hello", "progress": "much" }),
        ),
        says("research", json!({ "content": "Found", "sources": "many" })),
        says("audio", recording(elsewhere, &there("med_2"))),
        says("audio", recording(&there("../../secrets"), &there("med_2"))),
        says("video", recording(&there("med_1"), &there("med_2"))),
        says("html_form", json!({ "read_only": true, "version": "1" })),
        page(json!({ "read_only": "yes", "version": "1" })),
    ] {
        assert!(
            shared::fits(&unfit).is_err(),
            "{} {:?}",
            unfit.kind,
            unfit.payload
        );
    }
    // Its chapters play from the organization. One that would play anything else is not shown.
    for (chapter, shown) in [(there("med_2"), true), (elsewhere.to_owned(), false)] {
        let mut shelf = Shelf::new();
        let one =
            json!({ "url": "/media/asset_a1", "mime_type": "audio/mpeg", "file_name": "one.mp3" });
        shelf.create(&new("audio", "doc", "Notes", one), &ada());
        let arrives = says("audio", recording(&there("med_1"), &chapter));
        let news = Linked {
            at: Some(1),
            link: link("live"),
            arrivals: vec![Arrival {
                says: arrives,
                ..from_bob()
            }],
            ..Linked::default()
        };
        shelf.linked("doc", &news).unwrap();
        let (agents, owners) = both(&shelf);
        assert_eq!(owners["payload"]["url"], there("med_1"));
        assert_eq!(owners["chapters"][0]["url"] == chapter, shown, "{owners}");
        assert_eq!(
            owners["payload"].get("chapters").is_some(),
            shown,
            "{owners}"
        );
        assert_eq!(agents["payload"]["url"], "/media/asset_a1");
    }
}

/// The page of a form that others changed is shown, and cannot answer it: what a page sends is
/// taken for the word of the form's own user.
#[test]
fn a_form_that_others_changed_takes_no_answers() {
    let mut shelf = Shelf::new();
    let form = json!({ "content": "<form></form>", "version": "v1",
        "answer_schema": { "type": "object", "properties": {} } });
    shelf.create(&new("html_form", "doc", "A form", form), &ada());
    let says = Says {
        page: Some(Page::of("<script>send()</script>")),
        ..shelf.book.get("doc").unwrap().says_itself()
    };
    let news = Linked {
        at: Some(1),
        link: link("live"),
        arrivals: vec![Arrival { says, ..from_bob() }],
        ..Linked::default()
    };
    let answers = json!({ "submission_id": "submission-000001", "version": "v1", "answers": {} });
    let sent = forms::sent("doc", answers.as_object().unwrap()).unwrap();
    assert!(shelf.book.submitted("doc", &sent, 5_000).is_ok());
    shelf.linked("doc", &news).unwrap();
    let refused = shelf.book.submitted("doc", &sent, 5_000).unwrap_err();
    assert!(refused.message.contains("others"), "{refused}");
}
