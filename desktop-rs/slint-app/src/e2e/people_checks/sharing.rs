//! The person says who can read what their agent made: from its card, from the
//! side panel and from the Organization page, with the keyboard alone. What
//! the window says of it is held against what the organization has.

use clarp_engine::people::Link;
use slint::ComponentHandle;

use super::calls_real::after;
use super::history::{choose, line, lists, makers, publish, versions};
use super::page::{choose_row, focused, on_list, tab_to};
use super::things::{card, drawn_card, file, is_beside, is_open, made, reach};
use super::versions::text;
use super::*;
use crate::{ArtifactPanelBridge, OrgBridge, ShareBridge, artifacts_view, playback, share_view};

pub(super) const PLAN: &str = "Count plan";
/// As long as the plan, so that their cards can be compared.
pub(super) const TIDES: &str = "Tide table";
const TALK: &str = "Lake talk";
/// What bob lets the person read.
const RULES: &str = "House rules";
/// What these are called on the agent's computer.
pub(super) const PLAN_ID: &str = "thing-0";
pub(super) const TIDES_ID: &str = "thing-1";
const TALK_ID: &str = "thing-2";
const AWAY: &str = "Still shared, will stop when connected";

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|app, _| {
        check(app.engine.borrow().host_mode_info().org_sharing, "the computer shares what it keeps");
        check(control("/__control/artifact-history", &json!({"on": true})).is_ok(), "and keeps what it was");
    })];
    steps.extend(made(Side::Agent, mine));
    for part in [
        places::walk(out), shared(out), changed(), outrun(out), for_everybody(out), covered::walk(), beside(out), taken_back(out), on_its_way(out), apart(out),
        left_out(out), recording(out), theirs(out), saving::walk(out), on_the_page(out), driven(), choices::walk(out),
        asking::walk(out), deleting::walk(out),
    ] {
        steps.extend(part);
    }
    steps
}

// ---- what there is

fn words(first: &str) -> String {
    format!("{first}\n\nCount twice.\n")
}

fn plan(first: &str) -> Value {
    json!({"type": "document", "title": PLAN, "summary": "Where to count.", "content": words(first)})
}

fn mine() -> Vec<Value> {
    let mut tides = plan("Start at low water.");
    tides["title"] = json!(TIDES);
    vec![plan("Start at the north shore."), tides, take("v1", &["Arrivals", "Nests"])]
}

/// One take of a recording: whole and with a cover, and a file and a picture
/// for every chapter.
fn take(label: &str, chapters: &[&str]) -> Value {
    let rows: Vec<_> = (1..).zip(chapters).map(|(number, title)| json!({
        "title": title, "start_ms": 0, "duration_ms": 1000, "mime_type": "audio/wav",
        "url": format!("/media/{label}-{number}-wav"), "thumbnail_url": format!("/media/{label}-{number}-png"),
    })).collect();
    let size = std::fs::metadata(file(&format!("{label}.wav"))).map(|file| file.len()).unwrap_or_default();
    json!({
        "type": "audio", "title": TALK, "summary": "Two voices and a boat.", "version_label": label, "url": format!("/media/{label}-wav"),
        "thumbnail_url": format!("/media/{label}-cover-png"), "mime_type": "audio/wav", "file_name": format!("{label}.wav"),
        "duration_ms": 1000 * chapters.len(), "size_bytes": size, "chapters": rows,
    })
}

// ---- the sheet

pub(super) fn sheet(window: &AppWindow) -> ShareBridge<'_> {
    window.global::<ShareBridge>()
}

pub(super) fn is_up(window: &AppWindow) -> bool {
    window.get_overlay() == share_view::OVERLAY
}

/// It is gone, with everything that stood on it.
pub(super) fn is_down(window: &AppWindow) -> bool {
    !is_up(window) && sheet(window).get_title().is_empty()
}

/// Everybody who can read it, and what they can do.
pub(super) fn people(window: &AppWindow) -> Vec<String> {
    sheet(window).get_people().iter().map(|person| format!("{}: {}", person.name, person.said)).collect()
}

pub(super) fn offered(window: &AppWindow) -> Vec<String> {
    sheet(window).get_offered().iter().map(|offer| offer.name.to_string()).collect()
}

pub(super) fn note(window: &AppWindow) -> (String, bool) {
    (sheet(window).get_note().into(), sheet(window).get_trouble())
}

pub(super) fn shift_s() {
    headless::press_with(&[Key::Shift], "S");
}

pub(super) fn shift_u() {
    headless::press_with(&[Key::Shift], "U");
}

/// This control has the keyboard. What has it may be a little larger.
pub(super) fn on(id: &'static str) -> impl Fn(&AppWindow, Rect) -> bool {
    move |_, at| drawn(id).is_some_and(|it| {
        let apart = |from: f32, size: f32, to: f32, other: f32| (from + size / 2.0 - to - other / 2.0).abs();
        apart(at.0, at.2, it.0, it.2) < 4.0 && apart(at.1, at.3, it.1, it.3) < 4.0 && (at.2 - it.2).abs() < 12.0
    })
}

/// Opens the sheet of the artifact the keyboard is on, and lets bob read it.
fn for_bob(title: &'static str) -> Vec<Stage> {
    vec![
        when(format!("the keyboard is on {title}"), reach(title), |_, _| shift_s()),
        when(format!("the sheet of {title} is open"), |_, window| is_up(window) && offered(window).contains(&"bob".to_owned()), |_, _| type_text("bo")),
        when(format!("bob is found for {title}"), |_, window| offered(window) == ["bob"], |_, _| press(Key::Return)),
        when(format!("bob can read {title}"), |_, window| people(window) == ["You: Owner", "bob: Can view"], |_, _| ctrl(Key::Return)),
    ]
}

// ---- its card

/// Who else can read it, and what the person has to know, as its card says.
pub(super) fn sign(window: &AppWindow, title: &str) -> [String; 2] {
    let card = card(window, title).unwrap_or_default();
    [card.shared.into(), card.shared_words.into()]
}

pub(super) fn quiet(label: &str) -> [String; 2] {
    [label.to_owned(), String::new()]
}

/// The keys on its card with how wide each is drawn, but for the one that
/// shares it: that one goes where a card has no room for all of them.
fn own_keys(window: &AppWindow, title: &str) -> Vec<(String, i32)> {
    let Some(card) = card(window, title).and_then(|card| drawn_card(&card)) else { return Vec::new() };
    let keys = card.query_descendants().match_predicate(|e| e.accessible_id().is_some_and(|id| id == "key-hint")).find_all();
    let keys = keys.iter().filter_map(|key| Some((key.accessible_label()?.to_string(), key.size().width.round() as i32)));
    keys.filter(|(told, _)| !told.starts_with("Shift+S ")).collect()
}

fn height(window: &AppWindow, title: &str) -> f32 {
    card(window, title).and_then(|card| drawn_card(&card)).map_or(0.0, |card| card.size().height)
}

thread_local! {
    /// How high the plan's card was with the keyboard on it, which adds its
    /// keys, before anybody else could read it.
    static BEFORE: Cell<f32> = const { Cell::new(0.0) };
}

fn is_as_before(window: &AppWindow, what: &str) {
    let heights = (height(window, PLAN), BEFORE.get());
    check(heights.0 > 0.0 && heights.0 == heights.1, &format!("{what}: {heights:?}"));
}

/// While the keyboard is on neither.
fn are_alike(window: &AppWindow, what: &str) {
    let heights = (height(window, PLAN), height(window, TIDES));
    check(heights.0 > 0.0 && heights.0 == heights.1, &format!("{what}: {heights:?}"));
}

pub(super) fn says(window: &AppWindow, words: &str) {
    let said = window.global::<ArtifactPanelBridge>().get_save_toast();
    check(said == words, &format!("the person is told: {said:?}"));
}

// ---- what was asked for, and what the organization has

fn bodies(method: &str, path: &str) -> Vec<Value> {
    requests(method, path).into_iter().map(|entry| entry["body"].clone()).collect()
}

/// What the organization calls it.
pub(super) fn there(app: &App, id: &str) -> String {
    let row = app.engine.borrow().artifact_row(id).map(|row| row["org_sync"]["org_artifact_id"].clone());
    row.and_then(|name| name.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Every change of who can read it that its computer was asked for.
pub(super) fn changes(app: &App, id: &str) -> Vec<Value> {
    bodies("PUT", &format!("/orgs/org_alpha/artifacts/{}/sharing", there(app, id)))
}

fn kept_there() -> Vec<Value> {
    org("alpha", "state", json!({})).ok().and_then(|state| state["artifacts"].as_array().cloned()).unwrap_or_default()
}

/// The newest of this name that the organization has.
pub(super) fn titled(title: &str) -> Value {
    kept_there().into_iter().rev().find(|row| row["title"] == title).unwrap_or_default()
}

/// Who can read it there: everybody at all, and everybody by name.
pub(super) fn readers(title: &str) -> Vec<String> {
    let row = titled(title);
    let named = row["members"].as_array().into_iter().flatten().map(|one| format!("{} {}", one["user_id"], one["role"]).replace('"', ""));
    let mut all: Vec<_> = named.collect();
    all.sort();
    all.insert(0, row["scope"].as_str().unwrap_or_default().to_owned());
    all
}

pub(super) fn is_connected(app: &App) -> bool {
    app.people.borrow().organizations().iter().any(|org| org.name == "org-alpha" && org.link == Link::Connected)
}

// ---- shared for the first time

fn shared(out: &str) -> Vec<Stage> {
    let (found, done) = (out.to_owned(), out.to_owned());
    vec![
        when("Ctrl+H goes to what Rachel made", |_, window| {
            report().composer_focused && card(window, TALK).is_some() && [PLAN, TIDES].iter().all(|title| height(window, title) > 0.0)
        }, |_, window| {
            are_alike(window, "both texts have a card of the same height");
            ctrl("h");
        }),
        when("K reaches the plan", reach(PLAN), |_, window| {
            let card = card(window, PLAN).unwrap_or_default();
            check(sign(window, PLAN) == quiet("") && drawn("card-shared:thing-0").is_none(), "nobody else reads it, and nothing says so");
            check(card.hints.iter().any(|hint| hint.key == "Shift+S" && hint.label == "Share"), "its keys offer to share it");
            BEFORE.set(height(window, PLAN));
            shift_s();
        }),
        when("Shift+S opens the sheet", |_, window| is_up(window) && offered(window) == ["bob", "carol"], move |_, window| {
            let sheet = sheet(window);
            check(sheet.get_title() == "Share “Count plan”" && people(window) == ["You: Owner"], &format!("it is the person’s own: {:?} {:?}", sheet.get_title(), people(window)));
            check(sheet.get_done() == "Share" && !sheet.get_ready() && sheet.get_stop().is_empty(), "there is nobody to share it with yet");
            check(sheet.get_organization() == "org-alpha" && sheet.get_places().row_count() == 0, "its computer works for one of the person’s organizations");
            shot(&found, "sharing-sheet");
            type_text("bo");
        }),
        when("typing finds bob", |_, window| offered(window) == ["bob"] && sheet(window).get_marked() == 0, |_, _| press(Key::Return)),
        when("Return adds bob", |_, window| people(window) == ["You: Owner", "bob: Can view"], move |_, window| {
            check(sheet(window).get_typed().is_empty() && offered(window) == ["carol"], "somebody else can be looked for next");
            check(sheet(window).get_ready(), "now it can be shared");
            check(bodies("POST", "/artifacts/thing-0/share-to-org").is_empty(), "nothing was sent before the person says so");
            shot(&done, "sharing-bob");
            ctrl(Key::Return);
        }),
        when("Ctrl+Return shares it", |_, window| is_down(window) && sign(window, PLAN) == quiet("Shared with bob in org-alpha"), |app, window| {
            says(window, "Shared with bob in org-alpha");
            let asked = bodies("POST", "/artifacts/thing-0/share-to-org");
            let wanted = asked.len() == 1 && asked[0]["scope"] == "private" && asked[0]["members"] == json!([{"user_id": "usr_bob", "role": "view"}]);
            check(wanted, &format!("its computer was asked once: {asked:?}"));
            check(readers(PLAN) == ["private", "usr_bob view"], &format!("the organization has it so: {:?}", readers(PLAN)));
            check(drawn("card-shared:thing-0").is_some() && drawn("card-shared:thing-1").is_none(), "the sign stands on this card alone");
            is_as_before(window, "and its card is as high as before");
            check(artifacts_view::selected(app).as_deref() == Some(PLAN_ID) && report().transcript_focused, "the keyboard is on the card again");
            press(Key::Escape);
        }),
        when("Escape leaves the card", |app, window| artifacts_view::selected(app).is_none() && height(window, PLAN) < BEFORE.get(), |_, window| {
            are_alike(window, "with the sign a card is as high as without");
        }),
    ]
}

// ---- changed by the person, and by somebody else at the same time

fn changed() -> Vec<Stage> {
    vec![
        when("the sign is drawn", |_, _| drawn("card-shared:thing-0").is_some(), |_, _| {
            // Whoever uses a mouse presses the sign itself.
            check(click("card-shared:thing-0"), "the sign takes the click");
        }),
        when("it opens the sheet", |_, window| is_up(window) && people(window) == ["You: Owner", "bob: Can view"], |_, window| {
            let sheet = sheet(window);
            check(sheet.get_done() == "Done" && sheet.get_stop() == "Stop sharing", &format!("it is shared already: {:?} {:?}", sheet.get_done(), sheet.get_stop()));
        }),
        when("Tab goes to what bob can do", tab_to(on("share-role:1")), |_, _| press(Key::DownArrow)),
        when("Down lets bob edit", |_, window| people(window)[1] == "bob: Can edit", |app, _| {
            check(changes(app, PLAN_ID).is_empty(), "nothing is sent before the person is done");
            ctrl(Key::Return);
        }),
        when("Ctrl+Return saves it", |_, window| is_down(window), |app, _| {
            let asked = changes(app, PLAN_ID);
            check(asked.len() == 1 && asked[0]["expected_sharing_revision"] == 1, &format!("all of it at once: {asked:?}"));
            check(readers(PLAN) == ["private", "usr_bob edit"], &format!("the organization has it so: {:?}", readers(PLAN)));
        }),
    ]
}

fn outrun(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the keyboard is on the plan again", reach(PLAN), |_, _| shift_s()),
        when("the sheet says what bob can do", |_, window| is_up(window) && people(window) == ["You: Owner", "bob: Can edit"], |_, _| {
            // The person's phone lets bob only read it meanwhile.
            org_does("alpha", "share_artifact", json!({"titled": PLAN, "scope": "private", "members": [{"user_id": "usr_bob", "role": "view"}]}));
            type_text("car");
        }),
        when("typing finds carol", |_, window| offered(window) == ["carol"], |_, _| press(Key::Return)),
        when("carol is added", |_, window| people(window) == ["You: Owner", "carol: Can view", "bob: Can edit"], |_, _| ctrl(Key::Return)),
        when("somebody was faster, and the sheet stays", |_, window| is_up(window) && note(window).1, move |app, window| {
            check(note(window).0 == "Who can read this was changed at the same time. What you chose is still here.", &format!("it says so: {:?}", note(window)));
            check(people(window) == ["You: Owner", "carol: Can view", "bob: Can view"], &format!("both are on it: {:?}", people(window)));
            check(readers(PLAN) == ["private", "usr_bob view"] && changes(app, PLAN_ID).len() == 2, "nothing was written over it");
            shot(&out, "sharing-outrun");
            ctrl(Key::Return);
        }),
        when("Ctrl+Return saves it on top of that", |_, window| is_down(window) && sign(window, PLAN) == quiet("Shared with 2 people in org-alpha"), |_, _| {
            check(readers(PLAN) == ["private", "usr_bob view", "usr_carol view"], &format!("both can read it: {:?}", readers(PLAN)));
        }),
    ]
}

fn for_everybody(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    vec![
        when("the plan has the keyboard", reach(PLAN), |_, _| shift_s()),
        when("the sheet lists both", |_, window| is_up(window) && people(window).len() == 3, |_, _| {}),
        when("Tab goes to who else can read it", tab_to(on("share-audience")), |_, _| press(Key::DownArrow)),
        when("Down opens it to everybody", |_, window| {
            sheet(window).get_widening() == "All 3 members of org-alpha can open this and its earlier versions."
        }, move |_, window| {
            let roles: Vec<_> = sheet(window).get_audience_roles().iter().map(|role| role.to_string()).collect();
            check(roles == ["Can view", "Can edit"] && sheet(window).get_audience_role() == 0, &format!("they can view it unless the person says more: {roles:?}"));
            shot(&out, "sharing-everybody");
        }),
        when("a name is typed, and Stop sharing is pressed at once", |_, _| true, |_, window| {
            sheet(window).invoke_look_for("dav".into());
            sheet(window).invoke_stop_sharing();
        }),
        when("the question stands longer than typing waits", after(Duration::from_millis(600)), |_, window| {
            check(!sheet(window).get_question().is_empty() && sheet(window).get_typed() == "dav", &format!("the name stays: {:?}", sheet(window).get_typed()));
            check(!places::heard("alpha", "dav"), "and nobody is asked for it");
            sheet(window).invoke_answer(false);
        }),
        when("the no looks for it", |_, window| sheet(window).get_question().is_empty() && places::heard("alpha", "dav"), |_, _| press(Key::Escape)),
        when("Escape takes the name back", |_, window| is_up(window) && sheet(window).get_typed().is_empty(), |_, _| {}),
        when("Tab goes to what ends it all", tab_to(on("share-stop")), |_, _| press(Key::Return)),
        when("Ctrl+Return is no answer to the question", |_, window| !sheet(window).get_question().is_empty(), |_, window| {
            ctrl(Key::Return);
            check(is_up(window) && !sheet(window).get_busy() && !sheet(window).get_question().is_empty(), "it stays, and nothing is sent");
            let chosen = || (people(window), sheet(window).get_audience(), sheet(window).get_audience_role(), sheet(window).get_typed());
            let before = chosen();
            sheet(window).invoke_choose_audience(0);
            sheet(window).invoke_choose_audience_role(1);
            sheet(window).invoke_choose_role(1, 1);
            sheet(window).invoke_look_for("ca".into());
            check(chosen() == before, &format!("and nothing behind it changes: {before:?} {:?}", chosen()));
            press(Key::Escape);
        }),
        when("Escape is a no, and the keyboard is where it was", |_, window| {
            is_up(window) && sheet(window).get_question().is_empty() && on("share-stop")(window, focused(window))
        }, |app, window| {
            check(readers(PLAN) == ["private", "usr_bob view", "usr_carol view"], &format!("nobody else can read it yet: {:?}", readers(PLAN)));
            ctrl(Key::Return);
            // The person goes on while it is being done.
            crate::account_view::open(app, window);
        }),
        when("it is done all the same", |_, window| window.get_overlay() == "account" && sign(window, PLAN) == quiet("Shared with everyone in org-alpha"), |_, _| press(Key::Escape)),
        when("everybody there can read it, and the sheet is not there again", |_, window| {
            window.get_overlay().is_empty() && is_down(window) && height(window, PLAN) >= BEFORE.get()
        }, |_, window| {
            check(readers(PLAN) == ["org", "usr_bob view", "usr_carol view"], &format!("the organization has it so: {:?}", readers(PLAN)));
            is_as_before(window, "its card is as high as before");
        }),
    ]
}

// ---- on the side panel

fn beside(out: &str) -> Vec<Stage> {
    let (read, listed) = (out.to_owned(), out.to_owned());
    let bridge = |window: &AppWindow| {
        let panel = window.global::<ArtifactPanelBridge>();
        [panel.get_shared(), panel.get_shared_words(), panel.get_share_label()].map(String::from)
    };
    vec![
        when("the keyboard is on the plan", reach(PLAN), |_, _| type_text("o")),
        when("O opens it beside the chat", |_, window| is_beside(window) && text(window).contains("north shore"), move |_, window| {
            check(bridge(window) == ["Shared with everyone in org-alpha", "", "Share…"], &format!("the panel says it too: {:?}", bridge(window)));
            check(drawn("artifact-panel-shared").is_some(), "with the same sign");
            shot(&read, "sharing-panel");
            shift_s();
        }),
        when("Shift+S opens its sheet there", |_, window| is_up(window) && people(window).len() == 3, |_, _| press(Key::Escape)),
        when("Escape goes back to the panel", |_, window| is_down(window) && is_open(window) && window.get_artifact_panel_focused(), |_, _| press(Key::Backspace)),
        when("Backspace goes to the list", |_, window| lists(window) && drawn("panel-artifact:thing-0").is_some(), move |_, window| {
            let high = |id: &str| drawn(&format!("panel-artifact:{id}")).map_or(0.0, |row| row.3);
            check(high(PLAN_ID) > 0.0 && high(PLAN_ID) == high(TIDES_ID), &format!("its row is as high as the others: {} {}", high(PLAN_ID), high(TIDES_ID)));
            check(drawn("panel-shared:thing-0").is_some() && drawn("panel-shared:thing-1").is_none(), "and has the sign");
            shot(&listed, "sharing-list");
            check(window.global::<ArtifactPanelBridge>().get_items().row_data(window.global::<ArtifactPanelBridge>().get_selected_index() as usize).is_some_and(|row| row.id == PLAN_ID), "the list is at what was read");
            shift_s();
        }),
        when("Shift+S opens the sheet of its row", |_, window| is_up(window) && sheet(window).get_title() == "Share “Count plan”" && people(window).len() == 3, |_, _| press(Key::Escape)),
        when("Escape goes back to the list", |_, window| is_down(window) && lists(window) && window.get_artifact_panel_focused(), |_, _| press(Key::Escape)),
        when("Escape closes the list", |_, window| !is_open(window), |app, _| app.focus_transcript()),
    ]
}

// ---- taken back while the organization is away

fn taken_back(out: &str) -> Vec<Stage> {
    let (asks, card_out, sheet_out) = (out.to_owned(), out.to_owned(), out.to_owned());
    let stops = || bodies("POST", "/artifacts/thing-0/org-sync").into_iter().filter(|body| body["stop"] == true).count();
    let question = |window: &AppWindow| String::from(sheet(window).get_question());
    vec![
        when("the plan is there to be taken back", reach(PLAN), |_, _| {
            org_does("alpha", "offline", json!({}));
        }),
        when("org-alpha is away", |app, _| !is_connected(app), |_, _| shift_s()),
        when("the sheet says who could read it", |_, window| is_up(window) && note(window).1, |_, window| {
            let (said, _) = note(window);
            check(said == "Your organization couldn’t be reached. Check your connection and try again.", &format!("and that nobody answers: {said:?}"));
            check(people(window).len() == 3 && sheet(window).get_again(), &format!("what was known stays: {:?}", people(window)));
        }),
        when("Tab goes to Stop sharing", tab_to(on("share-stop")), |_, _| press(Key::Return)),
        when("the person is asked once", move |_, window| question(window).starts_with("Your copy stays with you. Others lose access once this has reached your organization."), move |_, _| {
            shot(&asks, "sharing-question");
            press(Key::Return);
        }),
        when("a hasty Return changes nothing", move |_, window| is_up(window) && question(window).is_empty(), move |_, _| check(stops() == 0, "nothing was sent")),
        when("Tab goes back to Stop sharing", tab_to(on("share-stop")), |_, _| press(Key::Return)),
        when("the question is there again", move |_, window| !question(window).is_empty(), |_, _| {}),
        when("Tab goes to the yes", tab_to(on("share-stop-yes")), |_, _| press(Key::Return)),
        when("it is still shared, and says so", |_, window| is_down(window) && sign(window, PLAN)[1] == AWAY, move |_, window| {
            check(stops() == 1, "its computer knows");
            says(window, AWAY);
            check(sign(window, PLAN)[0] == "Shared with everyone in org-alpha", &format!("others can still read it: {:?}", sign(window, PLAN)));
            shot(&card_out, "sharing-stopping");
            shift_s();
        }),
        when("its sheet says the same", |_, window| is_up(window) && note(window) == (AWAY.to_owned(), false), move |_, window| {
            let sheet = sheet(window);
            let open_to: Vec<_> = sheet.get_audiences().iter().map(|one| one.to_string()).collect();
            check(sheet.get_stop().is_empty() && sheet.get_done().is_empty() && !sheet.get_can_add() && open_to == ["Everyone in org-alpha"], &format!("there is nothing left to choose: {open_to:?}"));
            check(sheet.get_people().iter().all(|person| person.choices.row_count() == 0) && people(window).len() == 3, &format!("but it says who can read it: {:?}", people(window)));
            shot(&sheet_out, "sharing-stopping-sheet");
            press(Key::Escape);
        }),
        when("Escape closes it", |_, window| is_down(window), |_, _| {
            org_does("alpha", "online", json!({}));
        }),
        when("org-alpha is there, and nobody else reads the plan", |app, window| {
            // The keyboard is back on its card by then.
            is_connected(app) && sign(window, PLAN) == quiet("") && height(window, PLAN) >= BEFORE.get()
        }, |_, window| {
            check(titled(PLAN).is_null(), "the organization does not have it any more");
            is_as_before(window, "its card is as high as before");
        }),
    ]
}

// ---- what the person has to know

fn on_its_way(out: &str) -> Vec<Stage> {
    let (not_sent, too) = (out.to_owned(), out.to_owned());
    let mut steps = for_bob(PLAN);
    steps.extend([
        when("bob reads the plan", |_, window| is_down(window) && sign(window, PLAN) == quiet("Shared with bob in org-alpha"), |_, _| {
            org_does("alpha", "offline", json!({}));
        }),
        when("org-alpha is away once more", |app, _| !is_connected(app), |_, _| publish(Side::Agent, 0, &plan("Start at dawn."), true)),
        when("Rachel’s change could not be sent, and the card says so", |_, window| sign(window, PLAN)[1] == "Not sent yet", move |_, window| {
            check(sign(window, PLAN)[0] == "Shared with bob in org-alpha", &format!("it is shared as before: {:?}", sign(window, PLAN)));
            check(drawn("card-shared-words:thing-0").is_some(), "the words stand on the card");
            shot(&not_sent, "sharing-not-sent");
            org_does("alpha", "online", json!({}));
        }),
        when("it is sent by itself", |app, window| is_connected(app) && sign(window, PLAN) == quiet("Shared with bob in org-alpha"), |_, window| {
            check(titled(PLAN)["revision"] == 2 && titled(PLAN)["content"] == words("Start at dawn."), &format!("the organization has it: {}", titled(PLAN)["content"]));
            is_as_before(window, "and the card says nothing any more");
            // bob may edit it, and writes the same line as Rachel.
            org_does("alpha", "share_artifact", json!({"titled": PLAN, "scope": "private", "members": [{"user_id": "usr_bob", "role": "edit"}]}));
            org_does("alpha", "change_artifact", json!({"titled": PLAN, "by": "bob", "content": words("Start at noon.")}));
            publish(Side::Agent, 0, &plan("Start at dusk."), true);
        }),
        when("bob wrote the same line, and the card says so", |_, window| sign(window, PLAN)[1] == "Changed by bob too", move |_, _| {
            check(titled(PLAN)["content"] == words("Start at noon."), "nothing was written over what bob wrote");
            shot(&too, "sharing-changed-too");
        }),
    ]);
    steps
}

// ---- changed here and there at the same time

pub(super) fn panel(window: &AppWindow) -> ArtifactPanelBridge<'_> {
    window.global::<ArtifactPanelBridge>()
}

/// What the person is asked about two texts, and what they can answer.
fn asks() -> [String; 3] {
    ["bob changed this too. Others read bob’s version.", "Keep mine", "Take theirs"].map(str::to_owned)
}

/// Both texts are there until the person says which one stands, and neither is
/// lost by it.
fn apart(out: &str) -> Vec<Stage> {
    let (both, listed) = (out.to_owned(), out.to_owned());
    vec![
        when("the plan’s card says who changed it too", reach(PLAN), |_, _| {
            let words = drawn("card-shared-words:thing-0").unwrap_or_default();
            check(words.2 > 90.0, &format!("all of it, beside the card’s keys: {words:?}"));
            check(click("card-shared-words:thing-0"), "the words take the click");
        }),
        when("they lead to both texts", |_, window| window.get_artifact_panel_focused() && panel(window).get_version_sides().row_count() > 0, move |_, window| {
            let panel = panel(window);
            let differ: Vec<_> = panel.get_version_sides().iter().filter(|line| line.apart).map(|line| [line.mine, line.theirs].map(String::from)).collect();
            check(differ == [["Start at dusk.", "Start at noon."]], &format!("they stand beside each other: {differ:?}"));
            check(line(window) == asks(), &format!("the person is asked: {:?}", line(window)));
            check([panel.get_version_mine(), panel.get_version_theirs()] == ["Yours", "bob’s"], "each says whose it is");
            check(panel.get_version_diff_about() == "Compared with what others read", &format!("and what it is: {:?}", panel.get_version_diff_about()));
            check(panel.get_shared_words().is_empty(), "nothing is said twice");
            // Beside each other where there is room, otherwise what is different, line by line.
            let beside = drawn("reader-clash-yours").is_some() && drawn("reader-clash-theirs").is_some();
            let small = window.window().size().width < 800 && drawn("reader-diff-viewport").is_some();
            check(beside || small, "both are drawn");
            shot(&both, "sharing-apart");
            type_text("d");
        }),
        when("D shows what stands here", |_, window| panel(window).get_tab() == "preview", |_, window| {
            check(text(window).starts_with("Start at dusk.") && line(window) == asks(), &format!("it is the person’s own, and they are asked: {:?}", text(window)));
            type_text("u");
            check(line(window) == asks(), &format!("U shows a newer version, and throws nothing away: {:?}", line(window)));
            shift_u();
        }),
        when("Shift+U takes what bob wrote", |_, window| line(window)[0] == "This is bob’s version now" && text(window).starts_with("Start at noon."), |_, window| {
            check(line(window)[1] == "Undo", &format!("they can have their own back: {:?}", line(window)));
            check(sign(window, PLAN) == quiet("Shared with bob in org-alpha"), &format!("and there is nothing left to know: {:?}", sign(window, PLAN)));
            type_text("r");
        }),
        when("R gives their own text back", |_, window| panel(window).get_dirty(), |_, window| {
            check(panel(window).get_edit_text() == words("Start at dusk."), &format!("all of it: {:?}", panel(window).get_edit_text()));
            check(titled(PLAN)["content"] == words("Start at noon."), "nobody else reads it before it is saved");
            ctrl("s");
        }),
        when("Ctrl+S gives it to everybody", |_, window| line(window)[0].starts_with("Saved as version") && titled(PLAN)["content"] == words("Start at dusk."), |_, _| {
            type_text("h");
        }),
        when("H lists all three", |_, window| panel(window).get_history_open() && versions(window).len() > 2, move |_, window| {
            let notes: Vec<_> = versions(window).iter().take(3).map(|row| row[3].clone()).collect();
            check(makers(window)[..3] == ["person You", "person bob", "agent Rachel Your agent"], &format!("with who made them: {:?}", makers(window)));
            check(notes == ["", "", "Only you can see this version"], &format!("and which one others never had: {notes:?}"));
            shot(&listed, "sharing-only-here");
            for key in [Key::DownArrow, Key::DownArrow, Key::Return] {
                press(key);
            }
        }),
        when("that one can be looked at", |_, window| line(window)[0].ends_with(". Only you can see this version."), |_, window| {
            check(line(window)[1..] == ["Current version", ""], &format!("and not brought back: {:?}", line(window)));
            type_text("r");
            press(Key::Escape);
        }),
        when("Escape goes back to what counts", |_, window| line(window)[0].is_empty() && panel(window).get_version_number() == 0, |_, _| {
            check(requests("POST", "/artifacts/thing-0/restore").is_empty(), "R did nothing there");
            // They write the same line once more, while the person reads.
            org_does("alpha", "change_artifact", json!({"titled": PLAN, "by": "bob", "content": words("Start at night.")}));
            publish(Side::Agent, 0, &plan("Start at four."), true);
        }),
        when("whoever reads is asked, and goes on reading", |_, window| line(window) == asks() && text(window).starts_with("Start at four."), |_, window| {
            check(panel(window).get_tab() == "preview", "both texts wait until they turn to them");
            ctrl("s");
        }),
        when("Ctrl+S lets their own stand", |_, window| line(window)[0] == "Others read your version now", |_, window| {
            check(titled(PLAN)["content"] == words("Start at four."), &format!("the organization has it: {}", titled(PLAN)["content"]));
            check(makers(window)[..2] == ["agent Rachel Your agent", "person bob"], &format!("and what bob wrote is kept here: {:?}", makers(window)));
        }),
        when("Escape closes the panel", |_, window| {
            if is_open(window) {
                press(Key::Escape);
            }
            !is_open(window) && (report().transcript_focused || report().composer_focused)
        }, |_, _| {
            // A small window lets the person write on at once.
            if report().composer_focused {
                ctrl("h");
            }
        }),
    ]
}

fn left_out(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let mut steps = vec![when("the computer leaves something out of what it sends", |_, _| true, |_, _| {
        let kinds = json!({"count": 3, "kinds": ["email_address", "org_token"], "by_kind": {"email_address": 2, "org_token": 1}});
        check(control("/__control/artifact-sharing", &json!({"taken_out": kinds})).is_ok(), "two addresses and a key");
    })];
    steps.extend(for_bob(TIDES));
    steps.extend([
        when("the sheet stays to say what was left out", |_, window| is_up(window) && !sheet(window).get_left_out().is_empty(), move |_, window| {
            let sheet = sheet(window);
            check(sheet.get_left_out() == "2 email addresses and 1 key were left out of the shared version. Your own copy is unchanged.", &format!("of what, and how many: {:?}", sheet.get_left_out()));
            check(note(window) == ("Shared with bob in org-alpha".to_owned(), false), &format!("it is shared: {:?}", note(window)));
            shot(&out, "sharing-left-out");
            ctrl(Key::Return);
        }),
        when("Ctrl+Return closes it", |_, window| is_down(window) && sign(window, TIDES) == quiet("Shared with bob in org-alpha"), |_, _| {
            let nothing = json!({"taken_out": {"count": 0, "kinds": []}});
            check(control("/__control/artifact-sharing", &nothing).is_ok(), "from now on nothing is left out");
        }),
    ]);
    steps
}

// ---- a recording that gets a second take

fn chapters_of(row: &Value) -> Vec<String> {
    row["payload"]["chapters"].as_array().into_iter().flatten().map(|chapter| chapter["title"].as_str().unwrap_or_default().to_owned()).collect()
}

/// Every file that the organization needs for this take is there.
fn has_its_files(row: &Value) -> bool {
    let state = org_does("alpha", "state", json!({}));
    let kept: Vec<&str> = state["media"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let payload = &row["payload"];
    let chapters = payload["chapters"].as_array().into_iter().flatten().flat_map(|chapter| [&chapter["url"], &chapter["thumbnail_url"]]);
    [&payload["url"], &payload["thumbnail_url"]].into_iter().chain(chapters)
        .all(|path| path.as_str().and_then(|path| path.strip_prefix("/v1/media/")).is_some_and(|id| kept.contains(&id)))
}

fn recording(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let name = Rc::new(RefCell::new(String::new()));
    let (first, second, third) = (name.clone(), name.clone(), name);
    let (alone, beside) = { let keys = Rc::new(RefCell::new(Vec::new())); (keys.clone(), keys) };
    let panel = |window: &AppWindow| window.global::<ArtifactPanelBridge>().get_history_open();
    let mut steps = for_bob(TALK);
    steps.extend([
        when("bob can hear the recording", |_, window| {
            is_down(window) && sign(window, TALK) == quiet("Shared with bob in org-alpha") && own_keys(window, TALK).len() == 5
        }, move |_, window| {
            *alone.borrow_mut() = own_keys(window, TALK);
            let sent = titled(TALK);
            check(sent["version_label"] == "v1" && chapters_of(&sent) == ["Arrivals", "Nests"] && has_its_files(&sent), &format!("all of it is there: {sent}"));
            *first.borrow_mut() = sent["artifact_id"].as_str().unwrap_or_default().to_owned();
            publish(Side::Agent, 2, &take("v2", &["Arrivals", "Nests", "Ice"]), true);
        }),
        when("Rachel’s second take goes there by itself", |_, _| titled(TALK)["revision"] == 2, move |app, _| {
            let sent = titled(TALK);
            check(sent["artifact_id"] == *second.borrow(), "bob hears it under the name from before");
            check(sent["version_label"] == "v2" && chapters_of(&sent) == ["Arrivals", "Nests", "Ice"] && has_its_files(&sent), &format!("all of it is there: {sent}"));
            app.focus_composer();
        }),
        when("Ctrl+Alt+A lists what the chat has", |_, _| report().composer_focused, |_, _| ctrl_alt("a")),
        when("the recording is in the list", |_, window| lists(window), |_, window| choose(window, &[TALK.to_owned()])),
        when("Return opens it", |_, window| is_open(window) && !lists(window) && window.global::<ArtifactPanelBridge>().get_title() == TALK, |_, _| type_text("h")),
        when("H lists both takes", move |_, window| panel(window) && versions(window).len() == 2, |_, _| {
            press(Key::DownArrow);
            press(Key::Return);
        }),
        when("the first take is looked at", |_, window| line(window)[0].starts_with("v1, version 1,") && line(window)[1] == "Restore", |_, _| type_text("r")),
        when("R brings it back", |_, window| line(window)[0].ends_with("restored") && versions(window).len() == 3, |app, _| {
            // A card that was out of sight for a moment is not the chosen one any more.
            *app.artifact_cursor.borrow_mut() = TALK_ID.to_owned();
            app.refresh(&[clarp_engine::Change::Updates]);
        }),
        when("its card in the chat is chosen", |_, window| window.window().size().width < 800 || !own_keys(window, TALK).is_empty(), move |_, window| {
            let (before, now) = (beside.borrow(), own_keys(window, TALK));
            let whole = before.len() == now.len() && before.iter().zip(&now).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() <= 1);
            check(whole || window.window().size().width < 800, &format!("beside the panel the keys of its card keep their words: {before:?} {now:?}"));
            shot(&out, "sharing-recording");
        }),
        when("the organization has the first take again", |_, _| titled(TALK)["revision"] == 3, move |app, window| {
            let sent = titled(TALK);
            check(sent["artifact_id"] == *third.borrow(), "bob still hears it under the name from before");
            check(sent["version_label"] == "v1" && chapters_of(&sent) == ["Arrivals", "Nests"] && has_its_files(&sent), &format!("with its own files: {sent}"));
            let row = app.engine.borrow().artifact_row(TALK_ID).map(|row| row.clone().into_owned()).unwrap_or_default();
            check(row["url"] == "/media/v1-wav" && row["thumbnail_url"] == "/media/v1-cover-png" && row["chapters"].as_array().is_some_and(|all| all.len() == 2), &format!("so has the person: {} {}", row["url"], row["thumbnail_url"]));
            let played = commanded("audio.play_artifact", json!({"id": TALK_ID, "chapter_index": 1}));
            check(played.is_ok(), &format!("its second chapter is asked for: {played:?}"));
            let _ = window;
        }),
        when("its second chapter plays from its own file", |_, _| playback::active() && !requests("GET", "/media/v1-2-wav").is_empty(), |_, _| {}),
        // What was said of the version goes first, then the list of them.
        when("Escape closes the player", |_, window| {
            if is_open(window) {
                press(Key::Escape);
            }
            !is_open(window)
        }, |app, _| {
            if playback::active() {
                playback::close();
            }
            app.focus_composer();
        }),
    ]);
    steps
}

// ---- somebody else's

fn theirs(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let mut steps = go("bob", "org-alpha", || person("org-alpha", "bob"));
    steps.extend([
        when("bob lets the person read something", |_, _| true, |app, _| {
            let made = org_does("alpha", "artifact", json!({"by": "bob", "title": RULES, "artifact_kind": "document", "content_type": "text/markdown",
                "content": "Close the gate.\n", "scope": "private"}));
            org_does("alpha", "say", json!({"from": "bob", "body": "And the rules", "artifacts": [made["artifact_id"]]}));
            app.focus_transcript();
        }),
        when("K reaches the rules", reach(RULES), |_, window| {
            let card = card(window, RULES).unwrap_or_default();
            check(sign(window, RULES) == quiet("Shared by bob in org-alpha"), &format!("the card says whose they are: {:?}", sign(window, RULES)));
            check(!card.hints.iter().any(|hint| hint.action == "share"), "no key offers to share them");
            shift_s();
        }),
        when("Shift+S says who can read them", |_, window| is_up(window) && people(window) == ["bob: Owner", "You: Can view"], move |_, window| {
            let sheet = sheet(window);
            check(sheet.get_title() == "Who can read “House rules”", &format!("it is asked and not chosen: {:?}", sheet.get_title()));
            check(note(window) == ("Only bob can change who can read this.".to_owned(), false), &format!("it says who can: {:?}", note(window)));
            check(!sheet.get_can_add() && sheet.get_done().is_empty() && sheet.get_stop().is_empty(), "there is nothing to choose");
            shot(&out, "sharing-theirs");
            press(Key::Escape);
        }),
        when("Escape goes back to the card", |app, window| {
            is_down(window) && report().transcript_focused && artifacts_view::selected(app) == card(window, RULES).map(|card| card.id.to_string())
        }, |app, _| app.focus_composer()),
    ]);
    steps
}

// ---- on the Organization page

fn on_the_page(out: &str) -> Vec<Stage> {
    let out = out.to_owned();
    let page = |window: &AppWindow| {
        let page = window.global::<OrgBridge>();
        [page.get_selected_artifact_title(), page.get_selected_artifact_meta(), page.get_selected_artifact_share()].map(String::from)
    };
    vec![
        when("Ctrl+7 opens the Organization page", |_, window| window.get_overlay().is_empty(), |_, _| ctrl("7")),
        when("its artifacts are chosen", |_, window| window.get_surface() == "organization" && window.global::<OrgBridge>().get_signed_in(), |_, window| {
            if !click("org-artifacts") {
                window.global::<OrgBridge>().invoke_select_tab("artifacts".into());
            }
        }),
        when("they are listed", |_, window| window.global::<OrgBridge>().get_artifacts().iter().any(|row| row.title == TIDES), |_, _| {}),
        when("Tab goes to the list", tab_to(on_list), |_, window| choose_row(window, |row| row.title == TIDES)),
        when("the person’s own table is open", move |_, window| page(window)[0] == TIDES && page(window)[1].starts_with("Shared with bob in org-alpha"), move |_, window| {
            check(page(window)[2] == "Share…", &format!("the person decides who reads it: {:?}", page(window)));
            shot(&out, "sharing-page");
        }),
        when("Tab goes to Share", tab_to(on("pub-share")), |_, _| press(Key::Return)),
        when("Return opens the same sheet", |_, window| is_up(window) && people(window) == ["You: Owner", "bob: Can view"], |_, _| press(Key::Escape)),
        when("Escape goes back to the page", |_, window| is_down(window) && window.get_overlay().is_empty() && window.get_surface() == "organization", |_, _| {}),
        when("Tab goes back to the list", tab_to(on_list), |_, window| choose_row(window, |row| row.title == RULES)),
        when("bob’s rules are open", move |_, window| page(window)[0] == RULES && page(window)[2] == "Who can read this", move |_, window| {
            check(page(window)[1].starts_with("Shared by bob in org-alpha"), &format!("the page says whose they are: {:?}", page(window)));
            ctrl("1");
        }),
        when("Ctrl+1 goes back to the chats", |_, window| window.get_surface() == "chats", |_, _| {}),
    ]
}

// ---- an agent at the controls

/// An agent can have the sheet filled in. It shares nothing and takes nothing
/// back.
fn driven() -> Vec<Stage> {
    let asked = Rc::new(Cell::new(0));
    let (before, after) = (asked.clone(), asked);
    let wishes = |app: &App| bodies("POST", "/artifacts/thing-1/share-to-org").len() + bodies("POST", "/artifacts/thing-1/org-sync").len() + changes(app, TIDES_ID).len();
    vec![
        when("an agent opens the sheet", |_, _| true, move |app, _| {
            before.set(wishes(app));
            let done = commanded("ui.share.open", json!({"arg0": TIDES_ID}));
            check(done.is_ok(), &format!("it can: {done:?}"));
        }),
        when("it looks for carol", |_, window| is_up(window) && people(window) == ["You: Owner", "bob: Can view"], |_, _| {
            let done = commanded("ui.share.look_for", json!({"arg0": "car"}));
            check(done.is_ok(), &format!("it can: {done:?}"));
        }),
        when("it adds carol", |_, window| offered(window) == ["carol"], |_, _| {
            let done = commanded("ui.share.add", json!({"arg0": 0}));
            check(done.is_ok(), &format!("it can: {done:?}"));
        }),
        when("the rest is the person’s", |_, window| people(window) == ["You: Owner", "carol: Can view", "bob: Can view"], move |app, window| {
            for (command, params) in [("ui.share.apply", json!({})), ("ui.share.stop_sharing", json!({})), ("ui.share.answer", json!({"arg0": true}))] {
                let done = commanded(command, params);
                let refused = command == "ui.share.stop_sharing" || is_refused(&done);
                check(refused, &format!("{command}: {done:?}"));
            }
            check(wishes(app) == after.get() && is_up(window), "nothing was sent");
            check(readers(TIDES) == ["private", "usr_bob view"], &format!("and nobody new can read it: {:?}", readers(TIDES)));
            press(Key::Escape);
        }),
        when("Escape answers what it asked with no", |_, window| is_up(window) && sheet(window).get_question().is_empty(), |_, _| press(Key::Escape)),
        when("the next one forgets what it chose", |_, window| is_down(window), |_, _| {}),
    ]
}
