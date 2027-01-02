//! What is shared changes while somebody reads or plays it. Nothing jumps:
//! the newer version is offered. What was taken back leaves this computer at
//! once.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use slint::ComponentHandle;

use super::things::{card, elsewhere, file, is_beside, is_open, reach};
use super::*;
use crate::{ArtifactItem, ArtifactPanelBridge, people_view, playback};

const FIRST: &str = "Lake talk";
const SECOND: &str = "Lake talk, second take";
const NOTES: &str = "Field notes";
const PAGE: &str = "Season page";
/// The card of a file has the name of the file.
const MAP: &str = "nest-map.png";
const COUNTS: &str = "counted-nests.csv";
const FILM: &str = "Over the lake";
const NESTS: &str = "Nests in the reeds";
const GONE: &str = "No longer shared with you";

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {})];
    steps.extend(go("bob", "org-alpha", || person("org-alpha", "bob")));
    for part in [played(out), chapters(out), read(out), served(), seen(), filed(), filmed(), taken_out(), left()] {
        steps.extend(part);
    }
    steps
}

// ---- what bob makes

thread_local! {
    /// The recording: its ID, and both takes of it.
    static TALK: RefCell<(String, Value, Value)> = RefCell::default();
    /// The ID of what is shared at the moment.
    static ID: RefCell<String> = RefCell::default();
    /// The copies that other programs were given.
    static COPIES: RefCell<Vec<PathBuf>> = RefCell::default();
}

fn first(field: &str) -> Value {
    TALK.with_borrow(|talk| talk.1.pointer(field).cloned().unwrap_or_default())
}

fn second(field: &str) -> Value {
    TALK.with_borrow(|talk| talk.2.pointer(field).cloned().unwrap_or_default())
}

fn id() -> String {
    ID.with_borrow(Clone::clone)
}

/// Keeps one of the script's files at org-alpha, as bob's.
pub(super) fn kept(name: &str, mime: &str) -> String {
    let kept = org_does("alpha", "media", json!({"file": file(name), "content_type": mime, "by": "bob"}));
    format!("/v1/media/{}", kept["media_id"].as_str().unwrap_or_default())
}

pub(super) fn id_of(path: &str) -> &str {
    path.trim_start_matches("/v1/media/")
}

/// One take of a recording: whole and with a cover, and a file and a picture
/// for every chapter.
fn take(label: &str, title: &str, chapters: &[&str]) -> Value {
    let whole = kept(&format!("{label}.wav"), "audio/wav");
    let rows: Vec<_> = (1..).zip(chapters).map(|(number, title)| json!({
        "title": title, "start_ms": 0, "duration_ms": 1000, "mime_type": "audio/wav",
        "url": kept(&format!("{label}-{number}.wav"), "audio/wav"), "thumbnail_url": kept(&format!("{label}-{number}.png"), "image/png"),
    })).collect();
    json!({
        "title": title, "artifact_kind": "podcast", "content_type": "audio/wav", "media_id": id_of(&whole),
        "version_label": label, "summary": "Two herons and a boat.",
        "payload": {"url": whole, "thumbnail_url": kept(&format!("{label}-cover.png"), "image/png"), "mime_type": "audio/wav",
            "duration_ms": 1000 * chapters.len(), "author": "agent-bob", "chapters": rows},
    })
}

/// Publishes something for alice alone, and sends it there.
pub(super) fn sent(mut thing: Value, words: &str) {
    thing["by"] = json!("bob");
    thing["scope"] = json!("private");
    let made = org_does("alpha", "artifact", thing);
    let made = made["artifact_id"].as_str().unwrap_or_default().to_owned();
    org_does("alpha", "say", json!({"from": "bob", "body": words, "artifacts": [made]}));
    ID.set(made);
}

/// agent-bob publishes a newer version of it.
fn changed(mut to: Value) {
    to["id"] = json!(id());
    to["by"] = json!("bob");
    to["agent"] = json!("agent-bob");
    org_does("alpha", "change_artifact", to);
}

/// From now on nobody but bob may read it. What was said before is not to be
/// taken for what is said of this.
pub(super) fn taken() {
    if let Some(window) = crate::window() {
        window.invoke_dismiss_error();
    }
    org_does("alpha", "share_artifact", json!({"id": id(), "scope": "private", "members": []}));
}

/// Whether org-alpha was asked for this file.
fn fetched(path: &Value) -> bool {
    asked("alpha").iter().any(|entry| entry["method"] == "GET" && entry["path"] == *path)
}

fn plays(window: &AppWindow, title: &str) -> bool {
    card(window, title).is_some_and(|card| card.media_state == "playing")
}

/// The newest card in the chat.
fn last(window: &AppWindow) -> ArtifactItem {
    rows(window).iter().rev().find_map(|row| row.artifacts.iter().next()).unwrap_or_default()
}

/// The card of what was shared last, whatever it says now.
fn its_card(window: &AppWindow) -> Option<ArtifactItem> {
    let its = |card: &ArtifactItem| people_view::names::named(&card.id).is_some_and(|(_, named)| named == id());
    rows(window).iter().rev().find_map(|row| row.artifacts.iter().find(its))
}

/// The card says that it is over, the person is told, and there is nothing
/// to be done with it.
fn is_gone(window: &AppWindow) -> bool {
    its_card(window).is_some_and(|card| card.title == GONE)
}

/// The same as `ready`, and a check that the card is there all the while.
fn stays_until(ready: fn(&AppWindow) -> bool) -> impl FnMut(&Rc<App>, &AppWindow) -> bool {
    let mut stays = true;
    move |_, window| {
        if stays && its_card(window).is_none() {
            stays = false;
            check(false, "its card stays where it is");
        }
        ready(window)
    }
}

fn says_so(window: &AppWindow) {
    let card = last(window);
    check(card.action.is_empty() && !card.has_poster && card.summary.is_empty(), &format!("nothing is left on its card: {:?} {:?}", card.action, card.summary));
    check(window.get_error() == GONE, &format!("the person is told: {:?}", window.get_error()));
}

/// Opens what is on the side panel in another program.
pub(super) fn open_elsewhere() {
    check(click("artifact-panel-open-external"), "another program can have a copy");
}

/// The copy it was given since.
pub(super) fn copy() -> Option<PathBuf> {
    let path = elsewhere().last()?.strip_prefix("file://").map(PathBuf::from)?;
    (!COPIES.with_borrow(|copies| copies.contains(&path))).then_some(path)
}

pub(super) fn given(bytes: &[u8]) {
    let path = copy().unwrap_or_default();
    check(std::fs::read(&path).is_ok_and(|kept| kept == bytes), &format!("the copy has all of it: {}", path.display()));
    COPIES.with_borrow_mut(|copies| copies.push(path));
}

/// None of `expected` copies is on this computer any more, and no folder that
/// was made for one.
pub(super) fn copies_are_gone(expected: usize) -> bool {
    let gone = |copy: &PathBuf| !copy.exists() && !copy.parent().is_some_and(Path::exists);
    COPIES.with_borrow(|copies| copies.len() == expected && copies.iter().all(gone))
}

// ---- a recording

fn played(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("bob shares a recording with chapters", |_, _| report().composer_focused, |_, _| {
            let (first, second) = (take("v1", FIRST, &["Arrivals", "Nests"]), take("v2", SECOND, &["Arrivals", "Nests", "Ice"]));
            sent(first.clone(), "The first episode");
            TALK.set((id(), first, second));
        }),
        when("its card can play", |_, window| card(window, FIRST).is_some_and(|card| !card.player_key.is_empty()), |_, _| ctrl("h")),
        when("K reaches the recording", reach(FIRST), |_, window| {
            let card = card(window, FIRST).unwrap_or_default();
            check(card.kind == "audio", &format!("it is a recording, whatever its maker calls it: {:?}", card.kind));
            check(card.summary == "Two herons and a boat.", &format!("what was said about it stands on it: {:?}", card.summary));
            type_text("o");
        }),
        when("O plays it", |_, window| plays(window, FIRST), |_, _| {
            check(fetched(&first("/payload/url")), "it comes from its own file");
            check((0..2).all(|at| !fetched(&first(&format!("/payload/chapters/{at}/url")))), "no chapter is asked for before it plays");
            changed(TALK.with_borrow(|talk| talk.2.clone()));
        }),
        when("agent-bob publishes a second take, and the card says so", |_, window| card(window, FIRST).is_some_and(|card| card.newer), move |_, window| {
            check(plays(window, FIRST), "the first one plays on");
            check(!fetched(&second("/payload/url")) && !fetched(&second("/payload/thumbnail_url")), "nothing of the second was asked for");
            shot(&out, "things-newer");
            type_text("u");
        }),
        when("U plays the second take", |_, window| plays(window, SECOND), |_, window| {
            check(!last(window).newer, "there is no newer one");
            check(fetched(&second("/payload/url")), "it comes from its own file");
            org_does("alpha", "restore_artifact", json!({"id": id(), "revision": 1, "by": "bob"}));
        }),
        when("bob brings the first one back, and the card says so", |_, window| card(window, SECOND).is_some_and(|card| card.newer), |_, window| {
            check(plays(window, SECOND), "the second one plays on");
            type_text("u");
        }),
        when("U plays the first again", |_, window| plays(window, FIRST), |app, window| {
            let card = last(window);
            check(!card.newer, "it is the newest");
            let row = app.engine.borrow().artifact_by_id(&people_view::rows::shown(&card.id)).unwrap_or_default();
            check(row["thumbnail_url"] == first("/payload/thumbnail_url"), &format!("it has its own cover: {}", row["thumbnail_url"]));
            check(row["chapters"] == first("/payload/chapters"), &format!("and its own chapters: {}", row["chapters"]));
        }),
    ]
}

/// Each chapter has a file of its own, and its place in the player.
fn chapters(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let titles = |window: &AppWindow| window.global::<ArtifactPanelBridge>().get_audio_chapters().iter().map(|title| title.to_string()).collect::<Vec<_>>();
    let at = |window: &AppWindow| window.global::<ArtifactPanelBridge>().get_audio_index();
    vec![
        when("the second chapter is asked for", |_, window| plays(window, FIRST), |_, window| {
            let asked = commanded("audio.play_artifact", json!({"id": last(window).id.as_str(), "chapter_index": 1}));
            check(asked.is_ok(), &format!("it can be chosen: {asked:?}"));
        }),
        when("it plays from its own file", move |_, window| plays(window, FIRST) && fetched(&first("/payload/chapters/1/url")) && at(window) == 1, move |_, window| {
            check(!fetched(&first("/payload/chapters/0/url")), "the other one is not asked for");
            check(titles(window) == ["Arrivals", "Nests"], &format!("the player lists them: {:?}", titles(window)));
            check(is_open(window), "it is the player with the chapters");
            shot(&out, "things-chapters");
            window.global::<ArtifactPanelBridge>().invoke_audio_chapter(0);
        }),
        when("a chapter is chosen in the player", move |_, window| fetched(&first("/payload/chapters/0/url")) && at(window) == 0 && plays(window, FIRST), |_, _| press(Key::Escape)),
        when("Escape closes the player", |_, window| !is_open(window), |app, _| {
            if playback::active() {
                playback::close();
            }
            app.focus_transcript();
        }),
        when("the recording is there to be played again", |_, window| report().transcript_focused && last(window).media_state == "idle", |_, _| {}),
        when("K goes to it", reach(FIRST), |_, _| type_text("o")),
        when("it plays when bob takes it back", |_, window| plays(window, FIRST), |_, _| taken()),
        when("nothing plays any more", |_, window| !playback::active() && is_gone(window), |_, window| says_so(window)),
    ]
}

// ---- a text, a page and a picture

pub(super) fn text(window: &AppWindow) -> String {
    let panel = window.global::<ArtifactPanelBridge>();
    panel.get_blocks().iter().map(|block| block.text.to_string()).collect::<Vec<_>>().join("\n")
}

fn read(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("bob shares a text", |_, _| report().transcript_focused, |_, _| {
            sent(json!({"title": NOTES, "artifact_kind": "document", "content_type": "text/markdown", "content": "# Field notes\n\nThe herons are late."}), "My notes so far");
        }),
        when("K reaches the text", reach(NOTES), |_, _| type_text("o")),
        when("it is read beside the chat", |_, window| is_beside(window) && text(window).contains("The herons are late."), |_, window| {
            check(!window.global::<ArtifactPanelBridge>().get_newer(), "it is the newest");
            changed(json!({"content": "# Field notes\n\nThe herons are back."}));
        }),
        when("a newer one is offered there", |_, window| window.global::<ArtifactPanelBridge>().get_newer(), move |_, window| {
            check(text(window).contains("The herons are late."), "nothing changes under the reader’s eyes");
            can_be_reached(window, &["artifact-panel-organization", "artifact-panel-newer", "artifact-panel-shared", "artifact-panel-open-external", "artifact-panel-export"]);
            let chat = window.get_panes().iter().find(|pane| pane.shown && !pane.is_artifact).unwrap_or_default();
            let name = drawn(&format!("pane-name:{}", chat.id)).unwrap_or_default();
            check(name.2 > 20.0, &format!("beside it the chat still says whose it is: {name:?}"));
            shot(&out, "things-newer-text");
            type_text("u");
        }),
        when("U shows it", |_, window| text(window).contains("The herons are back."), |_, window| {
            check(!window.global::<ArtifactPanelBridge>().get_newer(), "it is the newest");
            open_elsewhere();
        }),
        when("another program has the text", |_, _| copy().is_some(), |_, _| {
            given(b"# Field notes\n\nThe herons are back.");
            org_does("alpha", "delete_artifact", json!({"id": id()}));
        }),
        when("bob deletes it, and the side panel closes", |_, window| !is_open(window) && is_gone(window), |app, window| {
            says_so(window);
            check(text(window).is_empty(), "none of its words stay behind");
            app.focus_transcript();
        }),
    ]
}

/// What a browser would get from this address.
pub(super) fn get(url: &str) -> String {
    let Some((place, path)) = url.strip_prefix("http://").and_then(|rest| rest.split_once('/')) else { return String::new() };
    let path = path.split('#').next().unwrap_or(path);
    let mut answer = Vec::new();
    if let Ok(mut stream) = std::net::TcpStream::connect(place) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.write_all(format!("GET /{path} HTTP/1.1\r\nHost: {place}\r\nConnection: close\r\n\r\n").as_bytes());
        let _ = stream.read_to_end(&mut answer);
    }
    String::from_utf8_lossy(&answer).into_owned()
}

/// A page that somebody else wrote opens in the browser too, shut in. The
/// address leads nowhere once the page is not the person's to read.
fn served() -> Vec<Stage> {
    let page = || elsewhere().last().filter(|url| url.starts_with("http://127.0.0.1:")).cloned();
    vec![
        when("bob shares a page", |_, _| report().transcript_focused, |_, _| {
            sent(json!({"title": PAGE, "artifact_kind": "html_form", "content_type": "text/html",
                "content": "<style>h1{color:teal}</style><h1>Season</h1><p>Herons by the week.</p><script>document.title = 'seen'</script>"}), "The page for it");
        }),
        when("K reaches the page", reach(PAGE), |_, _| type_text("b")),
        when("B opens it in the browser", move |_, _| page().is_some(), move |_, _| {
            let url = page().unwrap_or_default();
            let (ours, theirs) = (get(&url), get(&format!("{url}/inside")));
            check(ours.starts_with("HTTP/1.1 200") && ours.contains(&format!("sandbox=\"allow-scripts\" src=\"{url}/inside\"")), &format!("a page of ours has a frame for it: {ours}"));
            check(!ours.contains("Herons"), "where nothing of it stands outside");
            let (told, body) = theirs.split_once("\r\n\r\n").unwrap_or_default();
            check(told.starts_with("HTTP/1.1 200") && body.contains("Herons by the week."), &format!("it is served: {told}"));
            for rule in ["sandbox allow-scripts;", "default-src 'none'", "Connection-Allowlist: ()"] {
                check(told.contains(rule), &format!("it reaches nothing: {rule}"));
            }
            check([&ours, &theirs].iter().all(|shown| !shown.contains("access-alpha") && !shown.contains("/v1/")), "and says nothing of the organization");
            taken();
        }),
        when("bob takes it back", stays_until(is_gone), move |_, window| {
            check(last(window).action.is_empty(), "there is nothing to be done with its card");
            let url = page().unwrap_or_default();
            for address in [format!("{url}/inside"), url] {
                let shown = get(&address);
                check(!shown.starts_with("HTTP/1.1 200") && !shown.contains("Herons"), &format!("the address leads nowhere: {}", shown.lines().next().unwrap_or("no answer")));
            }
        }),
    ]
}

/// A picture, on its card and beside the chat.
fn seen() -> Vec<Stage> {
    vec![
        when("bob shares a picture", |_, _| report().transcript_focused, |_, _| {
            let map = kept("img-a", "image/png");
            sent(json!({"title": "Where they nest", "artifact_kind": "file", "content_type": "image/png", "media_id": id_of(&map),
                "payload": {"url": map, "mime_type": "image/png", "file_name": MAP}}), "Look at this");
        }),
        when("K reaches the picture", reach(MAP), |_, _| type_text("o")),
        when("it is seen beside the chat", |_, window| {
            let panel = window.global::<ArtifactPanelBridge>();
            is_open(window) && panel.get_images().iter().any(|picture| picture.loaded)
        }, |_, _| open_elsewhere()),
        when("another program has the picture", |_, _| copy().is_some(), |_, _| {
            given(&std::fs::read(file("img-a")).unwrap_or_default());
            taken();
        }),
        when("bob takes it back, and the side panel closes", |_, window| !is_open(window) && is_gone(window), |app, window| {
            says_so(window);
            check(window.global::<ArtifactPanelBridge>().get_images().row_count() == 0, "the picture does not stay behind");
            app.focus_transcript();
        }),
    ]
}

/// A file of a kind that is opened elsewhere.
fn filed() -> Vec<Stage> {
    vec![
        when("bob shares a file", |_, _| report().transcript_focused, |_, _| {
            let counts = kept("counts", "text/csv");
            sent(json!({"title": "What was counted", "artifact_kind": "file", "content_type": "text/csv", "media_id": id_of(&counts),
                "payload": {"url": counts, "mime_type": "text/csv", "file_name": COUNTS}}), "The numbers");
        }),
        when("K reaches the file", reach(COUNTS), |_, _| type_text("o")),
        when("it is there beside the chat", |_, window| is_open(window) && drawn("artifact-panel-open-external").is_some(), |_, _| open_elsewhere()),
        when("another program has the file", |_, _| copy().is_some(), |_, _| {
            given(&std::fs::read(file("counts")).unwrap_or_default());
            taken();
        }),
        when("bob takes it back, and the side panel closes again", |_, window| !is_open(window) && is_gone(window), |app, window| {
            says_so(window);
            app.focus_transcript();
        }),
    ]
}

/// The computer's own player gets a film whole.
fn filmed() -> Vec<Stage> {
    vec![
        when("bob shares a film", |_, _| report().transcript_focused, |_, _| {
            let film = kept("film", "video/mp4");
            sent(json!({"title": FILM, "artifact_kind": "video", "content_type": "video/mp4", "media_id": id_of(&film),
                "payload": {"url": film, "mime_type": "video/mp4", "file_name": "over-the-lake.mp4", "duration_ms": 95000}}), "From the air");
        }),
        when("K reaches the film", reach(FILM), |_, _| type_text("o")),
        when("O gives it to the computer’s player", |_, _| copy().is_some(), |_, _| {
            given(&std::fs::read(file("film")).unwrap_or_default());
            taken();
        }),
        when("bob takes the film back", |_, window| is_gone(window), |_, window| {
            check(last(window).action.is_empty(), "there is nothing to be done with its card");
        }),
    ]
}

/// The organization takes the person out while they write in a text there.
fn taken_out() -> Vec<Stage> {
    let bob = || person("org-alpha", "bob");
    let waits = |app: &App| {
        let text = people_view::things::named(&crate::artifact_panel::current_id()).and_then(|(org, id)| people_view::things::text(app, &org, &id));
        text.is_some_and(|text| app.engine.borrow().unsaved_text(&text).is_some())
    };
    vec![
        when("bob lets alice write in a text", |_, _| report().transcript_focused, |_, _| {
            sent(json!({"title": NESTS, "artifact_kind": "document", "content_type": "text/markdown", "content": "# Nests\n\nNine in the reeds."}), "Write what you saw");
            org_does("alpha", "share_artifact", json!({"id": id(), "scope": "private", "members": [{"user_id": "usr_alice", "role": "edit"}]}));
        }),
        when("K reaches that text", reach(NESTS), |_, _| type_text("o")),
        when("it is there to be read", |_, window| is_beside(window) && text(window).contains("Nine in the reeds."), |_, _| open_elsewhere()),
        when("another program has this text too", |_, _| copy().is_some(), |_, _| {
            given(b"# Nests\n\nNine in the reeds.");
            type_text("e");
        }),
        when("E writes in it", |_, window| window.global::<ArtifactPanelBridge>().get_editing(), |_, _| type_text("Ten by the pier. ")),
        when("what alice writes waits on this computer", move |app, _| waits(app), move |_, window| {
            window.invoke_dismiss_error();
            org_does("alpha", "dismiss", json!({}));
        }),
        when("org-alpha takes alice out, and the side panel closes", move |app, window| {
            let out = app.people.borrow().organizations().iter().any(|org| org.link == clarp_engine::people::Link::Removed);
            out && !is_open(window) && drawn(&row_of(&bob())).is_none() && !window.get_error().is_empty()
        }, |_, window| {
            check(text(window).is_empty(), "none of its words stay behind");
            check(window.get_error().starts_with("You don’t belong to org-alpha any more."), &format!("the person is told: {:?}", window.get_error()));
        }),
    ]
}

// ---- what is left of it

/// The folders in which this app can keep something.
pub(super) fn folders() -> Vec<PathBuf> {
    let named = ["HOME", "XDG_CACHE_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_RUNTIME_DIR", "CLARP_PEOPLE"];
    // The settings are a file of their own. What a test puts beside them, as the log of an organization, is not the app's.
    let beside = ["CLARP_SETTINGS", "CLARP_CREDENTIALS_FILE"].iter().filter_map(std::env::var_os).map(PathBuf::from);
    named.iter().filter_map(std::env::var_os).map(PathBuf::from).chain([std::env::temp_dir()]).chain(beside).collect()
}

/// What can't be read there is no proof of anything, so that fails. Something
/// may go away meanwhile.
pub(super) fn look_through(folder: &Path, see: &mut dyn FnMut(&Path, &[u8])) {
    let skipped = |path: &Path, why: std::io::Error| {
        if why.kind() != std::io::ErrorKind::NotFound {
            check(false, &format!("{} can’t be looked through: {why}", path.display()));
        }
    };
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(_) if folder.is_file() => return std::fs::read(folder).map_or_else(|why| skipped(folder, why), |bytes| see(folder, &bytes)),
        Err(why) => return skipped(folder, why),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => look_through(&path, see),
            Ok(kind) if kind.is_file() => match std::fs::read(&path) {
                Ok(bytes) => see(&path, &bytes),
                Err(why) => skipped(&path, why),
            },
            _ => {}
        }
    }
}

/// Neither its words nor a piece of its files are anywhere on this computer.
fn left() -> Vec<Stage> {
    let copies = when("no other program has a copy of it any more", |_, _| copies_are_gone(5), |_, _| {});
    vec![copies, when("nothing of it is on this computer any more", |_, _| true, |_, _| {
        let words = ["Two herons and a boat", "The herons are late", "The herons are back", "Herons by the week", FIRST, NOTES, PAGE, "Where they nest", MAP, COUNTS,
            FILM, NESTS, "Nine in the reeds", "Ten by the pier", "Write what you saw"];
        let mut marks: Vec<(String, Vec<u8>)> = words.iter().map(|words| ((*words).to_owned(), words.as_bytes().to_vec())).collect();
        for name in ["v1.wav", "v2.wav", "v1-1.wav", "v1-2.wav", "v1-cover.png", "v2-cover.png", "img-a", "counts", "film"] {
            let bytes = std::fs::read(file(name)).unwrap_or_default();
            check(bytes.len() > 64, &format!("{name} is there to be compared"));
            let middle = bytes.len() / 2;
            marks.push((name.to_owned(), bytes[middle.saturating_sub(64)..(middle + 64).min(bytes.len())].to_vec()));
        }
        let mut files = 0;
        for folder in folders() {
            look_through(&folder, &mut |path, bytes| {
                files += 1;
                for (what, mark) in &marks {
                    if bytes.windows(mark.len()).any(|part| part == mark) {
                        check(false, &format!("{what} is still in {}", path.display()));
                    }
                }
            });
        }
        check(files > 0, &format!("{files} files were looked through"));
    })]
}
