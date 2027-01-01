//! What is shared with a person is drawn, opened, listed and played as what an
//! agent makes: the same things are made in both kinds of chat, the same keys
//! are pressed, and what is then seen is compared.

use i_slint_backend_testing::{ElementHandle, ElementQuery};
use slint::ComponentHandle;

use super::page::{at, tab_to};
use super::*;
use crate::{ArtifactItem, ArtifactPanelBridge, PublicationsBridge, artifacts_view};

const ROOM: &str = "room_alice_bob";

/// What the key that opens a card does with it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Opens {
    /// It is read on the side panel.
    Beside,
    /// It plays on its card.
    Plays,
    /// Another program gets it: an address or a file that has this in it.
    Elsewhere(&'static str),
    /// The card says all there is.
    Nowhere,
    /// The agent's is a folder on this computer. Of somebody else's the card
    /// says all there is.
    Folder,
}

/// One of each kind, as the agent's computer keeps it.
fn things() -> Vec<(Opens, Value)> {
    use Opens::{Beside, Elsewhere, Folder, Nowhere, Plays};
    vec![
        (Plays, json!({"type": "audio", "title": "Morning round", "summary": "Who saw what.", "url": "/media/aud1", "mime_type": "audio/mpeg",
            "file_name": "round.mp3", "duration_ms": 72000, "size_bytes": size("aud1")})),
        (Elsewhere("shore.mp4"), json!({"type": "video", "title": "The north shore", "url": "/media/vid1", "mime_type": "video/mp4",
            "file_name": "shore.mp4", "duration_ms": 95000, "size_bytes": size("vid1"), "thumbnail_url": "/media/img-chart"})),
        (Beside, json!({"type": "data", "title": "Birds by lake", "columns": ["Lake", "Birds"], "rows": [["North", 12], ["South", 7]],
            "chart": {"kind": "bar", "category_column": "Lake", "value_column": "Birds"}})),
        (Beside, json!({"type": "document", "title": "Field guide", "summary": "How to count.",
            "content": "# Field guide\n\nCount **twice**, from two places.\n\n- morning\n- evening\n\n| Lake | Birds |\n|---|---|\n| North | 12 |"})),
        (Beside, json!({"type": "research", "title": "What herons eat", "summary": "One source read.", "content": "## Findings\n\nMostly fish.",
            "sources": [{"title": "Field notes", "url": "https://notes.example.test/fish"}]})),
        (Beside, json!({"type": "code_change", "title": "Count each bird once", "repository": "lakes", "branch": "counting", "commit": "4560a8ed",
            "files_changed": 1, "additions": 2, "deletions": 1,
            "diff": "diff --git a/count.rs b/count.rs\n--- a/count.rs\n+++ b/count.rs\n@@ -1,2 +1,3 @@\n fn count() {\n-    0\n+    let seen = 1;\n+    seen\n"})),
        (Nowhere, json!({"type": "countdown", "title": "Low water", "target_at": "2036-05-14T08:00:00Z", "time_zone": "Europe/Oslo"})),
        (Beside, json!({"type": "file", "title": "Counts", "url": "/media/csv1", "mime_type": "text/csv", "file_name": "counts.csv", "size_bytes": 22})),
        (Beside, json!({"type": "file", "title": "Map", "url": "/media/img-a", "mime_type": "image/png", "file_name": "map.png",
            "size_bytes": size("img-a")})),
        (Beside, json!({"type": "file", "title": "Tide tables", "url": "/media/pages-2.pdf", "mime_type": "application/pdf", "file_name": "tides.pdf",
            "size_bytes": size("pages-2.pdf")})),
        (Beside, json!({"type": "release", "title": "Counting 2.4", "version": "2.4.0", "build": "12", "commit": "4560a8ed", "repository": "lakes",
            "content": "## What’s new\n\n- counts at night"})),
        (Folder, json!({"type": "directory", "title": "All counts", "root": "workspace", "relative_path": "counts/2026"})),
        (Elsewhere("/actions/runs/7"), json!({"type": "workflow_run", "title": "Nightly count", "provider": "github", "run_id": "7",
            "run_url": "https://github.com/example/lakes/actions/runs/7", "workflow_name": "Count", "current_step": "Add them up",
            "total_steps": 4, "completed_steps": 1})),
        (Beside, json!({"type": "html_form", "title": "Season report", "summary": "Read only.", "version": 1, "read_only": true,
            "content": "<h1>Season</h1><p>It was a <b>good</b> one.</p><ul><li>North: 12</li></ul>",
            "answer_schema": {"type": "object", "properties": {}}})),
    ]
}

pub(super) fn title_of(thing: &Value) -> &str {
    thing["title"].as_str().unwrap_or_default()
}

/// One of each kind.
pub(super) fn all() -> Vec<Value> {
    things().into_iter().map(|(_, thing)| thing).collect()
}

/// What its card is called: a file has its own name there.
fn on_its_card(thing: &Value) -> &str {
    let name = thing["file_name"].as_str().filter(|_| thing["type"] == "file");
    name.unwrap_or_else(|| title_of(thing))
}

/// Everything on its card.
pub(super) fn walk(out: &str) -> Vec<Stage> {
    let both = Side::BOTH.into_iter().flat_map(|side| [made(side, all), cards(side, out)]);
    std::iter::once(everybody(|_, _| {})).chain(both.flatten()).collect()
}

/// Everything where a chat's artifacts are listed.
pub(super) fn lists(out: &str) -> Vec<Stage> {
    let both = Side::BOTH.into_iter().flat_map(|side| [made(side, all), beside_the_chat(side, out), gallery(side, out)]);
    std::iter::once(everybody(|_, _| {})).chain(both.flatten()).collect()
}

// ---- made in both kinds of chat

/// Where the script has put a file, or the bytes of the fake Host's `path`.
pub(super) fn file(path: &str) -> String {
    let folder = std::env::var("CLARP_TEST_FILES").unwrap_or_default();
    format!("{folder}/{}", path.trim_start_matches("/media/"))
}

/// A computer says how large each file is.
pub(super) fn size(path: &str) -> u64 {
    std::fs::metadata(file(path)).map(|file| file.len()).unwrap_or_default()
}

/// What bob shares `thing` with, in the form in which a computer sends it to
/// an organization: a text is its content, and the fields of any other kind
/// are its payload. The organization has its files afterwards.
pub(super) fn sent_form(thing: &Value) -> Value {
    let kind = thing["type"].as_str().unwrap_or_default();
    let text = matches!(kind, "document" | "research" | "html_form");
    let mut ask = json!({
        "by": "bob", "artifact_kind": kind, "title": thing["title"], "summary": thing["summary"].as_str().unwrap_or_default(),
        "content": if text { &thing["content"] } else { &thing["title"] }, "content_type": if kind == "html_form" { "text/html" } else { "text/markdown" },
        "scope": format!("room:{ROOM}"), "source_room_id": ROOM,
    });
    let mut payload = serde_json::Map::new();
    for (name, value) in thing.as_object().into_iter().flatten() {
        let told = matches!(name.as_str(), "type" | "title" | "summary") || (text && name == "content");
        let Some(path) = value.as_str().filter(|path| path.starts_with("/media/")) else {
            if !told {
                payload.insert(name.clone(), value.clone());
            }
            continue;
        };
        let mime = if name == "url" { thing["mime_type"].clone() } else { json!("image/png") };
        let kept = org_does("alpha", "media", json!({"file": file(path), "content_type": mime, "by": "bob"}));
        if name == "url" {
            ask["media_id"] = kept["media_id"].clone();
            ask["content_type"] = mime;
        }
        payload.insert(name.clone(), json!(format!("/v1/media/{}", kept["media_id"].as_str().unwrap_or_default())));
    }
    ask["payload"] = payload.into();
    ask
}

/// All of it is made in this kind of chat, which is then in front.
pub(super) fn made(side: Side, all: fn() -> Vec<Value>) -> Vec<Stage> {
    let mut steps = vec![make(side, all)];
    steps.extend(go(side.name(), if side == Side::Person { "org-alpha" } else { "" }, move || side.chat()));
    steps
}

/// All of it is made in this kind of chat. The agent's have the IDs `thing-0`,
/// `thing-1`, … in that order.
pub(super) fn make(side: Side, all: fn() -> Vec<Value>) -> Stage {
    when(format!("{side:?}: it is all made"), |_, _| true, move |_, _| {
        let (all, number) = (all(), all().len());
        match side {
            Side::Agent => {
                let made: Vec<Value> = all.into_iter().enumerate().map(|(at, mut thing)| {
                    thing["artifact_id"] = json!(format!("thing-{at}"));
                    thing["status"] = json!("ready");
                    thing["agent_id"] = json!("a1");
                    thing
                }).collect();
                let base = std::env::var("CLARP_BASE_URL").unwrap_or_default();
                check(control("/__control/stream", &json!({})).is_ok(), "the computer lists what changed last first");
                let chat = control_at(&base, "/__control/artifact-chat", &json!({"session": "rachel", "made": made}));
                let chat: Value = serde_json::from_str(&chat.unwrap_or_default()).unwrap_or_default();
                // Now they have the times of the replies they belong to.
                check(chat["artifacts"].as_array().is_some_and(|all| all.len() == number), "Rachel makes all of it");
                check(control("/__control/gallery", &json!({"artifacts": chat["artifacts"]})).is_ok(), "Rachel’s profile lists them");
            }
            Side::Person => {
                // As the agent's: the first three hours ago, and one more each minute.
                let first = chrono::Utc::now().timestamp_millis() - 3 * 3_600_000;
                for (at, thing) in all.iter().enumerate() {
                    let made = org_does("alpha", "artifact", sent_form(thing));
                    let stamp = first + 60_000 * at as i64;
                    let kind = thing["type"].as_str().unwrap_or_default().replace('_', " ");
                    org_does("alpha", "say", json!({"from": "alice", "to": "bob", "body": format!("Make the {kind} please"), "ts_ms": stamp}));
                    org_does("alpha", "say", json!({"from": "bob", "body": format!("Here it is: **{}**.", title_of(thing)), "ts_ms": stamp + 30_000, "artifacts": [made["artifact_id"]]}));
                }
            }
        }
    })
}

// ---- the cards

pub(super) fn card(window: &AppWindow, title: &str) -> Option<ArtifactItem> {
    rows(window).iter().flat_map(|row| row.artifacts.iter().collect::<Vec<_>>()).find(|card| card.title == title)
}

pub(super) fn drawn_card(card: &ArtifactItem) -> Option<ElementHandle> {
    let label = format!("{} {}", card.label, card.title);
    let root = crate::window()?;
    ElementQuery::from_root(&root)
        .match_predicate(move |e| e.size().width > 0.0 && e.absolute_position().y > 0.0 && e.accessible_label().is_some_and(|told| told == label.as_str()))
        .find_first()
}

/// How a card is drawn, but for the lines where one's own has its Delete:
/// that of the title, and that of the key hints. The room for that button is
/// taken from the lines beside it, so how wide a text may be is left out.
fn drawn_alike(card: &ArtifactItem) -> Vec<String> {
    let Some(drawn) = drawn_card(card) else { return Vec::new() };
    let top = |part: &String| part.rsplit(',').next().and_then(|top| top.parse::<f32>().ok());
    let mut parts = parts_of(&drawn);
    let hints = parts.iter().find(|part| part.starts_with("HintRow ")).and_then(top);
    parts.retain(|part| top(part).is_none_or(|top| top >= 26.0 && Some(top) != hints));
    for part in &mut parts {
        if let Some((_, rest)) = part.strip_prefix("Text ").and_then(|size| size.split_once('x')) {
            *part = format!("Text {rest}");
        }
    }
    // With nothing to open there are hints for the Delete alone.
    if !hints_of(card).is_empty() {
        parts.push(format!("all of it {:.0}x{:.0}", drawn.size().width, drawn.size().height));
    }
    parts
}

/// The keys that a card offers. What an organization keeps has no Delete, and
/// this computer shares nothing of its own yet.
fn hints_of(card: &ArtifactItem) -> Vec<String> {
    card.hints.iter().filter(|hint| !matches!(hint.action.as_str(), "discard" | "share")).map(|hint| format!("{} {}", hint.key, hint.label)).collect()
}

/// Everything a card says. A computer lists the texts themselves, and an
/// organization what was said about them.
fn says(card: &ArtifactItem) -> Value {
    let lines = |all: slint::ModelRc<slint::SharedString>| all.iter().map(|line| line.to_string()).collect::<Vec<_>>();
    let about = if is_text(card) { "" } else { card.summary.as_str() };
    let preview = if is_text(card) { "" } else { card.preview.as_str() };
    json!([
        [card.kind.as_str(), card.label.as_str(), card.badge.as_str(), card.outcome.as_str(), card.failed],
        [about, card.note.as_str(), preview, card.sources.as_str(), card.status_text.as_str()],
        [card.countdown_set, card.countdown_line.as_str(), card.countdown_note.as_str(), card.progress.as_str(), card.progress_count.as_str(), card.current.as_str()],
        [lines(card.head.clone()), lines(card.first_row.clone())], [card.rows_count.as_str(), card.data_note.as_str()],
        [card.media_state.as_str(), card.media_text.as_str(), card.media_length.as_str(), card.media_seconds, card.has_poster, card.player_key.is_empty()],
        [card.file_info.as_str(), card.revision.as_str(), card.release_state.as_str(), card.repo.as_str(), card.files.as_str(), card.additions.as_str(), card.deletions.as_str()],
        [card.action.as_str(), card.browser], hints_of(card),
    ])
}

fn is_text(card: &ArtifactItem) -> bool {
    matches!(card.kind.as_str(), "document" | "research")
}

/// The pages of a PDF, what a form asks, or what a layout says.
fn inside(window: &AppWindow) -> Value {
    let panel = window.global::<ArtifactPanelBridge>();
    match panel.get_mode().as_str() {
        "pdf" => {
            let pages: Vec<_> = panel.get_pdf_pages().iter().map(|page| {
                let (size, pixels) = (page.image.size(), page.image.to_rgba8());
                // Each page has its own color, and no words in the middle.
                let middle = (size.height / 2 * size.width + size.width / 2) as usize;
                json!([page.number, size.width, size.height, pixels.and_then(|all| all.as_slice().get(middle).map(|pixel| [pixel.r, pixel.g, pixel.b]))])
            }).collect();
            // Until all of them are there it is another one each time.
            let coming = (!panel.get_pdf_status().is_empty()).then(|| chrono::Utc::now().timestamp_micros());
            json!([panel.get_pdf_page_count(), pages, coming])
        }
        "form" => {
            let one = |leaf: &crate::FormLeaf| {
                let options: Vec<_> = leaf.options.iter().map(|option| option.label.to_string()).collect();
                json!([leaf.kind.as_str(), leaf.text.as_str(), leaf.value.as_str(), leaf.on, leaf.chosen, options])
            };
            panel.get_form_item().spec_rows.iter().map(|row| json!([one(&row.leaf), row.cells.iter().map(|cell| one(&cell)).collect::<Vec<_>>()])).collect()
        }
        "native_ui" => {
            let layout = window.global::<crate::NativeBridge>();
            let lanes = layout.get_bands().iter().flat_map(|band| band.lanes.iter().collect::<Vec<_>>()).collect::<Vec<_>>();
            let blocks: Vec<_> = lanes.iter().flat_map(|lane| lane.blocks.iter().collect::<Vec<_>>()).map(|block| {
                let numbers: Vec<_> = block.metrics.iter().map(|metric| json!([metric.label.as_str(), metric.value.as_str()])).collect();
                json!([block.kind.as_str(), block.title.as_str(), block.body.as_str(), numbers])
            }).collect();
            json!([layout.get_title().as_str(), layout.get_subtitle().as_str(), layout.get_loading(), layout.get_error().as_str(), blocks])
        }
        _ => Value::Null,
    }
}

/// What the side panel shows.
pub(super) fn panel(window: &AppWindow) -> Value {
    let panel = window.global::<ArtifactPanelBridge>();
    let text: Vec<_> = panel.get_blocks().iter().map(|block| json!([block.kind.as_str(), block.text.as_str()])).collect();
    let pictures: Vec<_> = panel.get_images().iter().map(|picture| {
        let (size, pixels) = (picture.image.size(), picture.image.to_rgba8());
        let first = pixels.and_then(|pixels| pixels.as_slice().first().map(|pixel| [pixel.r, pixel.g, pixel.b]));
        json!([picture.alt.as_str(), picture.loaded, size.width, size.height, first])
    }).collect();
    // The rest of an overview stays from the last one.
    let overview = panel.get_overview_kind();
    let overview = if overview.is_empty() { json!([]) } else { json!([overview.as_str(), panel.get_overview_facts().as_str()]) };
    json!([
        [panel.get_open(), panel.get_mode().as_str(), panel.get_kind().as_str(), panel.get_title().as_str(), panel.get_subtitle().as_str()],
        overview, text, panel.get_code_block().text.as_str(), panel.get_table_body().row_count(), pictures,
        inside(window), [panel.get_pdf_error().as_str(), panel.get_webview_hint().as_str(), panel.get_plan_outcome().as_str()],
        [panel.get_browser(), panel.get_can_open_external(), panel.get_can_save_file(), panel.get_has_source()],
    ])
}

pub(super) fn is_open(window: &AppWindow) -> bool {
    window.global::<ArtifactPanelBridge>().get_open()
}

/// It is open and has the keyboard, which it gets a frame later.
pub(super) fn is_beside(window: &AppWindow) -> bool {
    is_open(window) && window.get_artifact_panel_focused()
}

/// True once `seen` has been the same for a moment.
pub(super) fn still() -> impl FnMut(Value) -> bool {
    let (mut last, mut times) = (Value::Null, 0);
    move |seen| {
        times = if last == seen { times + 1 } else { 0 };
        last = seen;
        times >= 3
    }
}

/// What was opened in another program.
pub(super) fn elsewhere() -> Vec<String> {
    let told = std::env::var_os("CLARP_TEST_OPEN_URL").and_then(|path| std::fs::read_to_string(path).ok());
    told.unwrap_or_default().lines().map(str::to_owned).collect()
}

/// The keyboard is on the card with this title, which the keys that go up and
/// down reach from the messages.
pub(super) fn reach(title: &'static str) -> impl FnMut(&Rc<App>, &AppWindow) -> bool {
    move |app, window| {
        let all: Vec<_> = rows(window).iter().flat_map(|row| row.artifacts.iter().collect::<Vec<_>>()).collect();
        let Some(at) = all.iter().position(|card| card.title == title) else { return false };
        let here = artifacts_view::selected(app).and_then(|here| all.iter().position(|card| card.id == here));
        if here == Some(at) {
            return drawn_card(&all[at]).is_some();
        }
        // One press once the last has landed.
        if report().transcript_focused && (app.artifact_cursor.borrow().is_empty() || here.is_some()) {
            type_text(if here.is_some_and(|here| here < at) { "j" } else { "k" });
        }
        false
    }
}

/// From the last card to the first with the key that goes up, and each is
/// opened with the key that opens it, and closed again.
fn cards(side: Side, out: &str) -> Vec<Stage> {
    let mut steps = vec![when(format!("{side:?}: Ctrl+H goes to the messages"), |_, window| {
        let missing: Vec<_> = things().iter().map(|(_, thing)| on_its_card(thing).to_owned()).filter(|title| card(window, title).is_none()).collect();
        if !missing.is_empty() {
            println!("     no card yet: {missing:?}");
        }
        missing.is_empty()
    }, |_, _| ctrl("h"))];
    for (opens, thing) in things().into_iter().rev() {
        let title: &'static str = Box::leak(on_its_card(&thing).to_owned().into_boxed_str());
        let called = [title.to_owned(), title_of(&thing).to_owned()];
        let kind = thing["type"].as_str().unwrap_or_default().to_owned();
        let mut on = reach(title);
        let (mut picture, out) = (still(), out.to_owned());
        steps.push(when(format!("{side:?}: K reaches {title}"), move |app, window| {
            on(app, window) && card(window, title).is_some_and(|card| picture(says(&card)))
        }, move |_, window| {
            let card = card(window, title).unwrap_or_default();
            check(card.kept == (side == Side::Person), "only the organization's has no Delete");
            let share = card.hints.iter().find(|hint| hint.action == "share").map(|hint| hint.label.to_string());
            check(share.as_deref() == (side == Side::Person).then_some("Share a copy"), &format!("what lies in a chat is given to others as a copy: {share:?}"));
            if opens != Opens::Folder {
                same(&format!("what the card {title} says"), says(&card));
            } else if side == Side::Person {
                check(card.file_info == "On another computer" && card.action.is_empty(), &format!("it says where the folder is: {:?} {:?}", card.file_info, card.action));
            }
            if !is_text(&card) && opens != Opens::Folder {
                same(&format!("how the card {title} is drawn"), drawn_alike(&card));
            } else if is_text(&card) && side == Side::Person {
                check(!card.summary.is_empty() && card.preview.is_empty(), &format!("it says what was said about it: {:?} {:?}", card.summary, card.preview));
            }
            shot(&out, &format!("things-{side:?}-{title}").to_lowercase().replace([' ', '.'], "-"));
            if (opens, side) != (Opens::Folder, Side::Agent) {
                type_text("o");
            }
        }));
        steps.extend(opened(side, title, called, &kind, opens));
    }
    steps.push(when(format!("{side:?}: back to writing"), |_, _| report().transcript_focused, |app, _| app.focus_composer()));
    steps
}

fn opened(side: Side, title: &'static str, called: [String; 2], kind: &str, opens: Opens) -> Vec<Stage> {
    let kind = kind.to_owned();
    match opens {
        Opens::Folder if side == Side::Agent => Vec::new(),
        Opens::Beside => {
            let (mut seen, mut closed) = (still(), None);
            vec![
                when(format!("{side:?}: {title} is on the side panel"), move |_, window| {
                    is_open(window) && called.iter().any(|name| window.global::<ArtifactPanelBridge>().get_title() == name) && seen(panel(window))
                }, move |_, window| {
                    same(&format!("what {title} shows beside the chat"), panel(window));
                    check(drawn("aux-tab-terminal").is_some() == (side == Side::Agent), "a terminal is an agent's alone");
                    // One's own agent can be asked to change what it made.
                    if side == Side::Person && !matches!(kind.as_str(), "document" | "research" | "html_form") {
                        check(window.global::<ArtifactPanelBridge>().get_read_only(), "what is no text of bob's can only be looked at");
                    }
                    press(Key::Escape);
                }),
                // A card says every now and then where it is, and it is
                // somewhere else in the wider chat.
                when(format!("{side:?}: Escape closes {title}"), move |_, window| {
                    !is_open(window) && report().transcript_focused && closed.get_or_insert_with(std::time::Instant::now).elapsed() > Duration::from_millis(700)
                }, move |app, window| {
                    let card = card(window, title).unwrap_or_default();
                    same(&format!("whether the keyboard is on the card {title} again"), json!(artifacts_view::selected(app).as_deref() == Some(card.id.as_str())));
                }),
            ]
        }
        Opens::Plays => vec![
            when(format!("{side:?}: {title} plays on its card"), move |_, window| card(window, title).is_some_and(|card| card.media_state == "playing"), move |_, window| {
                let card = card(window, title).unwrap_or_default();
                same(&format!("a {kind} that plays"), json!([card.action.as_str(), hints_of(&card)]));
                type_text("s");
            }),
            when(format!("{side:?}: S stops {title}"), move |_, window| card(window, title).is_some_and(|card| card.media_state == "idle"), |_, _| {}),
        ],
        Opens::Elsewhere(ending) => vec![
            when(format!("{side:?}: another program gets {title}"), move |_, window| {
                let times = elsewhere().iter().filter(|line| line.contains(ending)).count();
                times == if side == Side::Agent { 1 } else { 2 } && !is_open(window)
            }, move |_, window| {
                let card = card(window, title).unwrap_or_default();
                same(&format!("a {kind} that was opened elsewhere"), json!([card.status_text.as_str(), card.status_tone.as_str()]));
            }),
        ],
        Opens::Nowhere | Opens::Folder => vec![when(format!("{side:?}: {title} has nothing to open"), |_, window| !is_open(window), |_, _| {})],
    }
}

// ---- the list beside the chat

fn beside_the_chat(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let items = |window: &AppWindow| {
        let panel = window.global::<ArtifactPanelBridge>();
        panel.get_items().iter().map(|item| json!([item.kind.as_str(), item.title.as_str(), item.summary.as_str(), item.active])).collect::<Vec<_>>()
    };
    let shows = |window: &AppWindow| {
        let panel = window.global::<ArtifactPanelBridge>();
        (panel.get_open(), panel.get_mode().to_string(), panel.get_title().to_string())
    };
    let reads = move |window: &AppWindow, title: &str| shows(window).0 && shows(window).1 != "list" && shows(window).2 == title;
    let all = things().len();
    vec![
        when(format!("{side:?}: Ctrl+Alt+A lists what the chat has"), |_, _| report().composer_focused, |_, _| ctrl_alt("a")),
        when(format!("{side:?}: the list is beside the chat"), move |_, window| shows(window).0 && shows(window).1 == "list" && items(window).len() == all, move |_, window| {
            same("the list beside the chat", items(window));
            shot(&out, &format!("things-{side:?}-list").to_lowercase());
            check(window.global::<ArtifactPanelBridge>().get_selected_index() == 0, "it begins at its top, whatever was read in another chat");
            let at = items(window).iter().position(|item| item[1] == "What herons eat").unwrap_or_default();
            for _ in 0..at {
                press(Key::DownArrow);
            }
            press(Key::Return);
        }),
        when(format!("{side:?}: Return opens the chosen one"), move |_, window| reads(window, "What herons eat"), |_, _| press(Key::RightArrow)),
        when(format!("{side:?}: Right goes to the next"), move |_, window| reads(window, "Field guide"), |_, _| press(Key::LeftArrow)),
        when(format!("{side:?}: Left goes back"), move |_, window| reads(window, "What herons eat"), |_, _| press(Key::Backspace)),
        when(format!("{side:?}: Backspace goes to the list"), move |_, window| shows(window).0 && shows(window).1 == "list", |_, _| press(Key::Escape)),
        when(format!("{side:?}: Escape closes the panel"), |_, window| !is_open(window) && window.get_overlay().is_empty(), |app, _| app.focus_composer()),
    ]
}

// ---- the gallery

fn gallery(side: Side, out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let overlay = if side == Side::Agent { "profile" } else { "person" };
    let rows_of = |window: &AppWindow| window.global::<PublicationsBridge>().get_rows().iter().map(|row| json!([row.kind.as_str(), row.badge.as_str(), row.title.as_str(), row.has_thumb])).collect::<Vec<_>>();
    let chosen = |window: &AppWindow, title: &str| {
        let gallery = window.global::<PublicationsBridge>();
        let (at, now) = (gallery.get_rows().iter().position(|row| row.title == title).unwrap_or_default() as i32, gallery.get_selected());
        for _ in now..at {
            press(Key::DownArrow);
        }
        for _ in at..now {
            press(Key::UpArrow);
        }
        press(Key::Return);
    };
    let is_there = |window: &AppWindow| window.get_overlay() == crate::publications_view::OVERLAY;
    let all = things().len();
    let mut on_show_all = tab_to(at("person-things"));
    let mut steps = vec![
        when(format!("{side:?}: Ctrl+I opens the profile"), |_, _| report().composer_focused, |_, _| ctrl("i")),
        when(format!("{side:?}: it has a way to everything that was made"), move |app, window| window.get_overlay() == overlay && match side {
            Side::Agent => super::super::labelled("All artifacts").is_some(),
            // What is further down comes into view with the keyboard.
            Side::Person => on_show_all(app, window),
        }, move |_, window| match side {
            Side::Agent => window.global::<PublicationsBridge>().invoke_open("rachel".into()),
            Side::Person => press(Key::Return),
        }),
        when(format!("{side:?}: the gallery has all of it"), move |_, window| {
            is_there(window) && rows_of(window).len() == all && rows_of(window).iter().filter(|row| row[3] == true).count() == 1
        }, move |_, window| {
            same("the gallery", rows_of(window));
            let gallery = window.global::<PublicationsBridge>();
            same("the gallery’s filters", json!(gallery.get_filters().iter().map(|filter| filter.label.to_string()).collect::<Vec<_>>()));
            same("the gallery’s last line", json!(gallery.get_footer().as_str()));
            check(gallery.get_agent() == side.name(), &format!("it says whose it is: {:?}", gallery.get_agent()));
            check(gallery.get_rows().iter().all(|row| row.deletable == (side == Side::Agent)), "only what is one’s own can be deleted");
            shot(&out, &format!("things-{side:?}-gallery").to_lowercase());
            type_text("1");
        }),
        when(format!("{side:?}: 1 leaves the pictures"), move |_, window| rows_of(window).len() == 1, |_, window| {
            same("the pictures’ last line", json!(window.global::<PublicationsBridge>().get_footer().as_str()));
            press(Key::Return);
        }),
        when(format!("{side:?}: Return shows the picture"), |_, window| {
            let gallery = window.global::<PublicationsBridge>();
            gallery.get_viewing() == 0 && gallery.get_images().row_data(0).is_some_and(|picture| picture.loaded)
        }, |_, window| {
            let picture = window.global::<PublicationsBridge>().get_images().row_data(0).unwrap_or_default();
            same("the picture in the viewer", json!([picture.alt.as_str(), picture.image.size().width, picture.image.size().height]));
            press(Key::Escape);
        }),
        when(format!("{side:?}: Escape goes back to the pictures"), move |_, window| is_there(window) && window.global::<PublicationsBridge>().get_viewing() < 0, |_, _| type_text("0")),
        when(format!("{side:?}: 0 shows everything again"), move |_, window| rows_of(window).len() == all, move |_, window| chosen(window, "Morning round")),
        when(format!("{side:?}: Return plays the recording"), |_, window| {
            let player = window.global::<crate::PlaybackBridge>();
            window.global::<PublicationsBridge>().get_playing() && player.get_playing() && !player.get_preparing()
        }, |_, window| {
            let player = window.global::<crate::PlaybackBridge>();
            same("the player in the gallery", json!([player.get_title().as_str(), player.get_message().as_str()]));
            press(Key::Escape);
        }),
        when(format!("{side:?}: Escape ends it"), move |_, window| is_there(window) && !window.global::<PublicationsBridge>().get_playing() && !crate::playback::active(), move |_, window| chosen(window, "Field guide")),
        when(format!("{side:?}: Return reads the document"), |_, window| is_open(window) && window.global::<ArtifactPanelBridge>().get_title() == "Field guide", |_, _| press(Key::Escape)),
        when(format!("{side:?}: Escape goes back to the gallery"), move |_, window| !is_open(window) && is_there(window), |_, _| press(Key::Escape)),
        when(format!("{side:?}: Escape goes back to the profile"), move |_, window| window.get_overlay() == overlay, |_, _| {}),
    ];
    steps.extend(escape("the profile with what was made", |_| report().composer_focused));
    steps
}
