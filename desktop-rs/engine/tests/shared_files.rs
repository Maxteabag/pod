//! The files of a shared artifact come from its organization. Cards, covers
//! and viewers ask the engine for them as they do for one's own, and no Host
//! is ever asked for one.

mod common;
#[path = "common/people.rs"]
mod desk;

use std::time::{Duration, Instant};

use clarp_core::org_client::{OrgKey, artifact_row};
use clarp_engine::people::{Link, People};
use clarp_engine::{Engine, KeptBy, Keeper, TranscriptImageReply};
use clarp_net::MediaClient;
use common::{Driver, Host};
use desk::{Desk, connection, org};
use serde_json::{Value, json};

const NAME: &str = "shared:1";

/// What `size` bytes of the fake organization's files are.
fn recording(size: usize) -> Vec<u8> {
    (0..size).map(|n| (n * 31 % 251) as u8).collect()
}

fn keep(org: &Host, file: Value) -> String {
    let mut asked = json!({"by": "bob"});
    asked.as_object_mut().unwrap().extend(file.as_object().unwrap().clone());
    let kept = org.control_json("/__control/media", asked);
    format!("/v1/media/{}", kept["media_id"].as_str().unwrap())
}

/// bob shares a recording with alice: its ID there, and where its file and
/// its cover are.
fn podcast(org: &Host) -> (String, String, String) {
    let sound = keep(org, json!({"size": 300_000, "content_type": "audio/mpeg"}));
    let cover = keep(org, json!({"size": 900, "content_type": "image/png"}));
    let made = org.control_json("/__control/artifact", json!({
        "by": "bob", "title": "Lake podcast", "artifact_kind": "audio", "content_type": "audio/mpeg", "scope": "private",
        "media_id": sound.rsplit('/').next(), "payload": {"url": sound, "thumbnail_url": cover},
        "members": [{"user_id": "usr_alice", "role": "view"}],
    }));
    (made["artifact_id"].as_str().unwrap().to_owned(), sound, cover)
}

/// The app at alice's: the Host on one side, the organization on the other.
struct App {
    host: Host,
    driver: Driver,
    desk: Desk,
    key: OrgKey,
}

impl App {
    fn new(name: &str, org: &Host) -> Self {
        let host = Host::start(name);
        let mut driver = Driver::new(&host.base);
        driver.connect();
        Self { host, driver, desk: Desk::at(org), key: connection(org, "org-alpha").key() }
    }

    fn open(&mut self, id: &str) {
        self.desk.people.open_artifact(&self.key, id);
        let key = self.key.clone();
        self.desk.until("the artifact", |people| people.opened_artifact(&key, id).is_some_and(|open| open.detail.is_some()));
        self.desk.until("the connection", |people| people.organization(&key).is_some_and(|org| org.link == Link::Connected));
    }

    /// As the window does it: a row for what was read, with its reader.
    fn show(&mut self, id: &str) -> Value {
        let detail = self.desk.people.opened_artifact(&self.key, id).unwrap().detail.clone().unwrap();
        let row = artifact_row(NAME, &detail.summary, Some(&detail.content));
        let files = self.desk.people.files(&self.key, id);
        assert!(files.is_some(), "alice is signed in");
        let keeper = Keeper { by: KeptBy::Organization(self.key.clone()), scope: format!("alpha {id}"), files };
        self.driver.engine.show_shared(NAME, &keeper, row.clone(), None);
        row
    }

    /// The whole of a file, asked for the way the PDF viewer and the
    /// downloads do it.
    fn viewer_gets(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let (pairing, scope) = self.driver.engine.artifact_preview_source(NAME).expect("its organization");
        assert!(scope.is_some_and(|scope| scope.starts_with("alpha art_")), "{scope:?}");
        let request = self.driver.engine.fetch_artifact_preview(NAME, &pairing, &format!("{path}#panel-1")).expect("a request");
        self.received(|engine| engine.take_artifact_preview(NAME, &request))
    }

    /// The same for a cover.
    fn card_gets(&mut self, path: &str) -> Result<Vec<u8>, String> {
        let engine = &mut self.driver.engine;
        let host = engine.transcript_image_host(NAME).expect("its organization").to_owned();
        assert_eq!(host, self.key.origin);
        let request = engine.fetch_transcript_image(NAME, &host, path).expect("a request");
        self.received(|engine| engine.take_transcript_image(&request))
    }

    fn received(&mut self, mut take: impl FnMut(&mut Engine) -> TranscriptImageReply) -> Result<Vec<u8>, String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match take(&mut self.driver.engine) {
                TranscriptImageReply::Received(file) => return file,
                TranscriptImageReply::Pending => assert!(Instant::now() < deadline, "the file never came"),
                TranscriptImageReply::Abandoned => panic!("nobody gave it up"),
            }
            self.driver.settle(Duration::from_millis(20));
        }
    }

    fn nothing_was_asked_of_the_host(&self) {
        let asked: Vec<_> = self.host.log().into_iter().map(|line| line["path"].to_string()).filter(|path| path.contains("media") || path.contains("shared")).collect();
        assert!(asked.is_empty(), "{asked:?}");
    }
}

fn gone(people: &People, key: &OrgKey, id: &str) -> bool {
    people.opened_artifact(key, id).is_some_and(|open| open.gone)
}

#[test]
fn a_viewer_and_a_cover_get_their_files_from_the_organization() {
    let org = org("shared-files", &[]);
    let (id, sound, cover) = podcast(&org);
    let mut app = App::new("shared-files-host", &org);
    app.open(&id);
    app.show(&id);
    assert!(app.viewer_gets(&sound).unwrap() == recording(300_000));
    assert!(app.card_gets(&cover).unwrap() == recording(900));
    // Only what the organization keeps is read, wherever a path points.
    for path in ["/media/med_1", "https://elsewhere.example.test/v1/media/med_1", "/upload-image/1"] {
        assert!(app.viewer_gets(path).is_err(), "{path}");
    }
    app.nothing_was_asked_of_the_host();

    // It is not under this name any more, so nobody may show what still comes.
    let pairing = app.driver.engine.artifact_preview_source(NAME).unwrap().0;
    let request = app.driver.engine.fetch_artifact_preview(NAME, &pairing, &sound).unwrap();
    app.driver.engine.forget_shared(NAME);
    assert!(matches!(app.driver.engine.take_artifact_preview(NAME, &request), TranscriptImageReply::Abandoned));
    assert!(app.driver.engine.fetch_artifact_preview(NAME, &pairing, &sound).is_none());
    assert!(app.driver.engine.artifact_preview_source(NAME).is_none());
}

/// The organization says no to a file. Then the artifact is read again, which
/// tells what became of it.
#[test]
fn a_file_that_is_refused_has_the_artifact_read_again() {
    let org = org("shared-refused", &[]);
    let (id, sound, _) = podcast(&org);
    let mut app = App::new("shared-refused-host", &org);
    app.open(&id);
    app.show(&id);
    // Nothing is said of it.
    org.control("/__control/drop_artifact", json!({"id": id}));
    let why = app.viewer_gets(&sound).unwrap_err();
    assert!(!why.is_empty());
    let key = app.key.clone();
    app.desk.until("it is gone", |people| gone(people, &key, &id));
}

#[test]
fn what_plays_goes_on_when_a_newer_version_is_there() {
    let org = org("shared-newer", &[]);
    let (id, sound, _) = podcast(&org);
    let mut app = App::new("shared-newer-host", &org);
    app.open(&id);
    let row = app.show(&id);
    let engine = &mut app.driver.engine;
    let key = engine.media_card_key(&row).expect("it can be played");
    assert!(engine.watch_media_card(NAME, NAME, "card:another").is_none());
    let card = engine.watch_media_card(NAME, NAME, &key).expect("the player holds on to it");
    assert!(engine.media_card_current(&card) && engine.media_card_may_retry(&card) && !engine.media_card_refreshing(NAME, NAME));
    let reader = app.desk.people.files(&app.key, &id).unwrap();

    let newer = keep(&org, json!({"size": 5_000, "content_type": "audio/mpeg"}));
    org.control("/__control/change_artifact", json!({
        "id": id, "by": "bob", "media_id": newer.rsplit('/').next(), "payload": {"url": newer}, "content_type": "audio/mpeg",
    }));
    let org_key = app.key.clone();
    app.desk.until("the newer version", |people| {
        people.opened_artifact(&org_key, &id).and_then(|open| open.detail.as_ref()).is_some_and(|detail| detail.summary.revision == 2)
    });
    let row = app.show(&id);
    let engine = &app.driver.engine;
    assert_ne!(engine.media_card_key(&row), Some(key.clone()), "another recording is another card");
    assert!(engine.media_card_current(&card), "what plays goes on");
    // And it is still read, though the artifact names another file now.
    assert!(app.viewer_gets(&sound).unwrap() == recording(300_000));

    // Somebody took it back.
    org.control("/__control/share_artifact", json!({"id": id, "scope": "private", "members": []}));
    app.desk.until("it is gone", |people| gone(people, &org_key, &id));
    assert_ne!(reader.generation(), 0, "nothing more is read for whoever still plays it");
    app.driver.engine.forget_shared(NAME);
    assert!(!app.driver.engine.media_card_current(&card));
    app.nothing_was_asked_of_the_host();
}

/// Whoever shows an artifact reads its files with the same reader. It ends
/// with the sign-in, too.
#[test]
fn an_artifact_has_one_reader_for_as_long_as_it_may_be_read() {
    let org = org("shared-reader", &[]);
    let (id, sound, _) = podcast(&org);
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    assert!(desk.people.files(&key, &id).is_none(), "nobody knows yet what this organization sends");
    desk.people.open_artifact(&key, &id);
    desk.until("the artifact", |people| people.opened_artifact(&key, &id).is_some_and(|open| open.detail.is_some()));
    desk.until("the connection", |people| people.organization(&key).is_some_and(|org| org.link == Link::Connected));
    let reader = desk.people.files(&key, &id).unwrap();
    assert!(reader.owner().ptr_eq(&desk.people.files(&key, &id).unwrap().owner()));
    assert!(!reader.owner().ptr_eq(&desk.people.files(&key, "art_other").unwrap().owner()), "each artifact is taken back by itself");
    // The app tells it who is signed in again and again.
    desk.tell();
    assert!(reader.owner().ptr_eq(&desk.people.files(&key, &id).unwrap().owner()));

    let player = MediaClient::from(reader.clone());
    let read = |player: &MediaClient| {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(player.playback_range(0, &sound, 10, 10, None)).map(|part| part.bytes)
    };
    assert!(read(&player).unwrap() == recording(20)[10..]);
    desk.leave(&key);
    desk.settle(Duration::from_millis(50));
    assert!(read(&player).is_err(), "nobody is signed in there any more");
    assert!(desk.people.files(&key, &id).is_none());
}

/// A text that is too long for a request lies in a file.
#[test]
fn a_long_text_is_read_from_its_file() {
    let org = org("shared-text", &[]);
    let path = org.dir.join("report.md");
    let text = "# Counted at the lake\n\nThree herons.\n".repeat(500);
    std::fs::write(&path, &text).unwrap();
    let share = |untagged: bool| {
        let file = keep(&org, json!({"file": path, "content_type": "text/markdown", "untagged": untagged}));
        let made = org.control_json("/__control/artifact", json!({
            "by": "bob", "title": "Report", "artifact_kind": "document", "content_type": "text/markdown", "content": "", "scope": "org",
            "media_id": file.rsplit('/').next(),
        }));
        made["artifact_id"].as_str().unwrap().to_owned()
    };
    let (whole, unproven) = (share(false), share(true));
    let mut desk = Desk::at(&org);
    let key = connection(&org, "org-alpha").key();
    desk.people.open_artifact(&key, &whole);
    desk.people.open_artifact(&key, &unproven);
    desk.until("both", |people| [&whole, &unproven].iter().all(|id| people.opened_artifact(&key, id).is_some_and(|open| open.detail.is_some())));
    let open = desk.people.opened_artifact(&key, &whole).unwrap();
    assert!(!open.unread && open.problem.is_none() && open.detail.as_ref().unwrap().content == text);
    // What cannot be checked is not shown, and the reason is.
    let open = desk.people.opened_artifact(&key, &unproven).unwrap();
    assert!(open.unread && open.detail.as_ref().unwrap().content.is_empty());
    assert!(open.problem.as_ref().is_some_and(|why| why.contains("can’t check")), "{:?}", open.problem);
}
