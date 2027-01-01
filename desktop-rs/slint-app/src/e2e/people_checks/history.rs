//! What an artifact was before, for every kind of them and in both kinds of
//! chat: somebody makes a newer version, the earlier one is looked at and
//! brought back, and that is undone. It is done by the same keys, and the
//! panel has to show each version as it did when it was the newest.

use i_slint_backend_testing::ElementQuery;
use slint::ComponentHandle;

use super::things::{all, is_open, made, panel, sent_form, size, still, title_of};
use super::*;
use crate::{ArtifactPanelBridge, NativeBridge};

/// What the form asks in its first version, and in its second.
const ASKS: [&str; 2] = ["Which boat tomorrow?", "Which boat on Friday?"];

thread_local! {
    /// What the side panel showed of the first version, and of the second.
    static SHOWN: RefCell<[Value; 2]> = const { RefCell::new([Value::Null, Value::Null]) };
}

pub(super) fn walk(out: &str) -> Vec<Stage> {
    let mut steps = vec![everybody(|_, _| {
        check(control("/__control/artifact-history", &json!({"on": true})).is_ok(), "the computer keeps what artifacts were");
        let forms = control("/__control/render-spec-clients", &json!({"minimums": {"ios": 74, "desktop": 1}}));
        check(forms.is_ok(), "and it has this app draw forms");
    })];
    for side in Side::BOTH {
        let all: fn() -> Vec<Value> = if side == Side::Agent { own } else { all };
        steps.extend(made(side, all));
        steps.push(when(format!("{side:?}: Ctrl+Alt+A lists what the chat has"), |_, _| report().composer_focused, |_, _| ctrl_alt("a")));
        for (at, thing) in all().into_iter().enumerate() {
            steps.extend(one(side, out, at, thing));
        }
        steps.push(when(format!("{side:?}: the list is there at the end"), |_, window| lists(window), |_, _| press(Key::Escape)));
        steps.push(when(format!("{side:?}: Escape closes it"), |_, window| !is_open(window), |app, _| app.focus_composer()));
    }
    steps
}

/// One of each kind, and the two that only the person's own computer has as
/// what they are: an organization is sent neither forms nor layouts.
fn own() -> Vec<Value> {
    let mut all = all();
    all.push(json!({"type": "render_spec", "title": "Boat tomorrow", "summary": "Which one goes out.", "reference_id": "", "source_trace_id": "",
        "render_payload": form("boat-1", ASKS[0], &["Red", "Blue"])}));
    all.push(layout(1, 4));
    all
}

/// What a form holds.
fn form(version: &str, asks: &str, boats: &[&str]) -> Value {
    let named: Vec<String> = boats.iter().map(|boat| boat.to_lowercase()).collect();
    let options: Vec<_> = boats.iter().zip(&named).map(|(label, value)| json!({"value": value, "label": label})).collect();
    json!({
        "version": version, "catalog": "clarp.form", "catalog_version": 1,
        "spec": {"root": "root", "state": {"twice": true}, "elements": {
            "root": {"type": "stack", "props": {}, "children": ["asks", "boat", "why", "twice"]},
            "asks": {"type": "heading", "props": {"text": asks, "level": 1}},
            "boat": {"type": "choice", "props": {"label": "Boat", "value": {"$bindState": "/boat"}, "options": options}},
            "why": {"type": "text_field", "props": {"label": "Why", "placeholder": "In a few words", "multiline": true, "value": {"$bindState": "/why"}}},
            "twice": {"type": "toggle", "props": {"label": "Count twice", "value": {"$bindState": "/twice"}}}}},
        "submit": {"intent": "boat", "label": "Send"},
        "answer_schema": {"type": "object", "required": ["boat"], "properties": {
            "boat": {"type": "string", "enum": named}, "why": {"type": "string", "maxLength": 200}, "twice": {"type": "boolean"}}},
    })
}

/// A layout, as a computer lists it: what it holds is at the top as well.
fn layout(revision: u64, boats: u64) -> Value {
    let held = json!({
        "schema": "pod_ui_v1", "revision": revision, "has_command": false, "has_action_command": false,
        "desktop_layout": {"header": {"title": "The north shore now", "subtitle": "From the jetty"}, "blocks": [
            {"type": "stats", "columns": 2, "items": [{"label": "Boats", "value": boats}, {"label": "Seals", "value": 11}]}]},
    });
    let mut row = held.clone();
    (row["type"], row["title"], row["payload"]) = (json!("native_ui"), json!("Watch post"), held);
    row
}

/// The other end makes a newer version of it, which is then `thing`. `at` is
/// its place among what was made in this chat.
pub(super) fn publish(side: Side, at: usize, thing: &Value, agent: bool) {
    match side {
        Side::Agent => {
            let mut fields = thing.as_object().cloned().unwrap_or_default();
            for name in ["type", "title", "summary", "version_label"] {
                fields.remove(name);
            }
            // What a form or a layout holds is kept as it is.
            let held = fields.remove("render_payload").or_else(|| fields.remove("payload")).unwrap_or_else(|| fields.clone().into());
            let set = json!({"title": thing["title"], "summary": thing["summary"].as_str().unwrap_or_default(), "version_label": thing["version_label"], "payload": held});
            let done = control("/__control/artifact-history", &json!({"id": format!("thing-{at}"), "session": "rachel", "set": set}));
            check(done.is_ok(), &format!("Rachel makes a newer version of {}: {:?}", title_of(thing), done.err()));
        }
        Side::Person => {
            let mut ask = sent_form(thing);
            ask["titled"] = thing["title"].clone();
            if agent {
                ask["agent"] = json!("agent-bob");
            }
            org_does("alpha", "change_artifact", ask);
        }
    }
}

/// What it is in its second version.
fn changed(thing: &Value) -> Value {
    let change = match thing["type"].as_str().unwrap_or_default() {
        "data" => json!({"rows": [["North", 14], ["South", 7], ["East", 3]]}),
        "document" => json!({"content": "# Field guide\n\nCount **three times**, from two places.\n\n- morning\n- evening\n- night"}),
        "research" => json!({"content": "## Findings\n\nMostly fish, and a few frogs."}),
        "code_change" => json!({"additions": 3,
            "diff": "diff --git a/count.rs b/count.rs\n--- a/count.rs\n+++ b/count.rs\n@@ -1,2 +1,4 @@\n fn count() {\n-    0\n+    let seen = 1;\n+    let twice = seen;\n+    twice\n"}),
        "countdown" => json!({"target_at": "2036-05-15T09:30:00Z"}),
        "file" if thing["mime_type"] == "image/png" => json!({"url": "/media/img-chart", "size_bytes": size("img-chart")}),
        "file" if thing["mime_type"] == "application/pdf" => json!({"url": "/media/pages-3.pdf", "size_bytes": size("pages-3.pdf")}),
        "file" => json!({"url": "/media/csv2", "size_bytes": 33}),
        "release" => json!({"build": "13", "content": "## What’s new\n\n- counts at night\n- and in fog"}),
        "directory" => json!({"relative_path": "counts/2027"}),
        "workflow_run" => json!({"completed_steps": 4, "current_step": "Done"}),
        "html_form" => json!({"content": "<h1>Season</h1><p>It was a <b>very good</b> one.</p><ul><li>North: 14</li></ul>"}),
        "render_spec" => json!({"render_payload": form("boat-2", ASKS[1], &["Red", "Blue", "White"])}),
        "native_ui" => layout(2, 6),
        // This window has no player in it, so the words about it say which one it is.
        _ => json!({"summary": "From the jetty this time."}),
    };
    let mut after = thing.clone();
    for (name, value) in change.as_object().into_iter().flatten() {
        after[name] = value.clone();
    }
    after
}

// ---- what the side panel shows

fn bridge(window: &AppWindow) -> ArtifactPanelBridge<'_> {
    window.global::<ArtifactPanelBridge>()
}

pub(super) fn lists(window: &AppWindow) -> bool {
    bridge(window).get_open() && bridge(window).get_mode() == "list"
}

/// Everything it shows of an artifact, but for what can be done with it.
fn seen(window: &AppWindow) -> Value {
    let mut all = panel(window).as_array().cloned().unwrap_or_default();
    all.pop();
    all.push(json!(bridge(window).get_source_text().as_str()));
    all.into()
}

/// What a form or a layout holds comes after its name.
fn is_drawn(window: &AppWindow) -> bool {
    match bridge(window).get_mode().as_str() {
        "form" => bridge(window).get_form_item().spec_rows.row_count() > 0,
        "native_ui" => window.global::<NativeBridge>().get_bands().row_count() > 0,
        _ => true,
    }
}

/// It is written on the side panel, and not in the chat beside it.
fn is_written(text: &str) -> bool {
    let (Some(root), Some((left, ..))) = (crate::window(), drawn("artifact-panel-strip")) else { return false };
    let text = text.to_owned();
    ElementQuery::from_root(&root)
        .match_predicate(move |e| e.size().height > 0.0 && e.absolute_position().x > left - 20.0 && e.accessible_label().is_some_and(|told| told == text.as_str()))
        .find_first()
        .is_some()
}

/// A form is drawn from rows that are kept beside it, so what is on the panel
/// is read as well.
fn asks(window: &AppWindow, version: usize) {
    if bridge(window).get_mode() == "form" {
        let written = ASKS.map(is_written);
        check(written == [version == 1, version == 2], &format!("the panel asks what version {version} asks: {written:?}"));
    }
}

/// Nobody can write in it, answer it or press anything in it.
fn only_read(window: &AppWindow) -> bool {
    match bridge(window).get_mode().as_str() {
        "form" => bridge(window).get_form_item().spec_read_only,
        "native_ui" => window.global::<NativeBridge>().get_earlier(),
        _ => bridge(window).get_read_only(),
    }
}

/// The list of versions, but for who made them and when.
pub(super) fn versions(window: &AppWindow) -> Vec<Value> {
    let all = bridge(window).get_versions();
    all.iter().map(|row| json!([row.number, row.name.as_str(), row.summary.as_str(), row.note.as_str(), row.active, row.current])).collect()
}

/// All of them are read without scrolling, to their last line.
pub(super) fn in_full(window: &AppWindow) -> bool {
    let Some(list) = drawn("artifact-versions") else { return false };
    bridge(window).get_versions().iter().all(|row| {
        drawn(&format!("artifact-version:{}", row.number)).is_some_and(|row| row.1 >= list.1 - 1.0 && row.1 + row.3 <= list.1 + list.3 + 1.0)
    })
}

/// Who made them.
pub(super) fn makers(window: &AppWindow) -> Vec<String> {
    bridge(window).get_versions().iter().map(|row| format!("{} {} {}", row.author_kind, row.author, row.whose).trim().to_owned()).collect()
}

/// The line over what is read, and the answers it offers.
pub(super) fn line(window: &AppWindow) -> [String; 3] {
    let bridge = bridge(window);
    [bridge.get_version_strip(), bridge.get_version_primary(), bridge.get_version_secondary()].map(String::from)
}

/// Chooses it in the list beside the chat, with the arrow keys.
pub(super) fn choose(window: &AppWindow, names: &[String]) {
    let bridge = bridge(window);
    let at = bridge.get_items().iter().position(|item| names.iter().any(|name| item.title == name)).unwrap_or_default() as i32;
    let now = bridge.get_selected_index();
    for _ in now..at {
        press(Key::DownArrow);
    }
    for _ in at..now {
        press(Key::UpArrow);
    }
    press(Key::Return);
}

/// It shows the same as before.
fn is_as(what: &str, seen: &Value, before: &Value) {
    let (Some(now), Some(then)) = (seen.as_array(), before.as_array()) else { return check(false, &format!("{what}: {seen}")) };
    let differs: Vec<_> = now.iter().zip(then).filter(|(now, then)| now != then).map(|(now, then)| format!("{now} is not {then}")).collect();
    check(differs.is_empty(), &format!("{what} {}", differs.join("; ")));
}

// ---- one of them

fn one(side: Side, out: &str, at: usize, thing: Value) -> Vec<Stage> {
    let title = title_of(&thing).to_owned();
    // A file is called what it is called on the disk.
    let names: Vec<String> = [thing["title"].as_str(), thing["file_name"].as_str()].into_iter().flatten().map(str::to_owned).collect();
    let (listed, chosen, read) = (names.clone(), names.clone(), names);
    let say = |what: &str| format!("{side:?}: {title} {what}");
    let of = |what: &str| format!("{what} of {title}");
    let (after, picture) = (changed(&thing), format!("{out}|history-{side:?}-{title}").to_lowercase().replace([' ', '.'], "-"));
    let (older, rows) = (of("the first version"), of("the list of versions"));
    let (mut first, mut second, mut before, mut restored, mut undone) = (still(), still(), still(), still(), still());
    let mut asked = false;
    vec![
        when(say("is in the list"), move |_, window| {
            lists(window) && bridge(window).get_items().iter().any(|item| listed.iter().any(|name| item.title == name))
        }, move |_, window| choose(window, &chosen)),
        when(say("is on the side panel"), move |_, window| {
            !lists(window) && is_open(window) && read.iter().any(|name| bridge(window).get_title() == name) && is_drawn(window) && first(seen(window))
        }, move |_, window| {
            SHOWN.with_borrow_mut(|shown| shown[0] = seen(window));
            asks(window, 1);
            publish(side, at, &after, true);
        }),
        when(say("has a newer version"), move |_, window| {
            // What follows its changes shows them by itself. Of everything else the newer one is offered.
            if bridge(window).get_newer() {
                if !std::mem::replace(&mut asked, true) {
                    type_text("u");
                }
                return false;
            }
            is_drawn(window) && SHOWN.with_borrow(|shown| seen(window) != shown[0]) && second(seen(window))
        }, |_, window| {
            SHOWN.with_borrow_mut(|shown| shown[1] = seen(window));
            asks(window, 2);
            type_text("h");
        }),
        when(say("has two of them in its list"), |_, window| bridge(window).get_history_open() && versions(window).len() == 2, move |_, window| {
            check(versions(window)[0][5] == true && versions(window)[0][4] == true, "the newest is the one that counts, and the one that is read");
            let made = if side == Side::Agent { ["agent Rachel Your agent"; 2] } else { ["agent agent-bob bob’s agent", "person bob"] };
            check(makers(window) == made, &format!("it says who made them: {:?}", makers(window)));
            press(Key::DownArrow);
            press(Key::Return);
        }),
        when(say("is what it was"), move |_, window| bridge(window).get_version_number() == 1 && before(seen(window)), move |_, window| {
            SHOWN.with_borrow(|shown| is_as("the first version is shown as it was", &seen(window), &shown[0]));
            asks(window, 1);
            same(&older, seen(window));
            let [text, primary, _] = line(window);
            check(text.starts_with("Version 1,") && primary == "Restore", &format!("the line over it says which it is: {text:?} {primary:?}"));
            check(only_read(window), "nobody writes in it");
            let (out, name) = picture.split_once('|').unwrap_or_default();
            shot(out, name);
            type_text("r");
        }),
        when(say("is brought back"), move |_, window| {
            line(window)[0] == "Version 1 restored" && bridge(window).get_version_number() == 0 && versions(window).len() == 3 && restored(seen(window))
        }, |_, window| {
            SHOWN.with_borrow(|shown| is_as("the first version is the newest again", &seen(window), &shown[0]));
            asks(window, 1);
            check(line(window)[1] == "Undo", &format!("it can be undone: {:?}", line(window)));
            if matches!(bridge(window).get_mode().as_str(), "form" | "native_ui") {
                check(!only_read(window), "and it is for answering again");
            }
            check(versions(window)[0][3] == "Restored from version 1", &format!("the list says where it came from: {}", versions(window)[0]));
            check(makers(window)[0].starts_with("person "), &format!("and who brought it back: {:?}", makers(window)[0]));
            type_text("r");
        }),
        when(say("is undone"), move |_, window| {
            line(window)[0] == "Version 2 restored" && versions(window).len() == 4 && undone(seen(window))
        }, move |_, window| {
            SHOWN.with_borrow(|shown| is_as("the second version is the newest again", &seen(window), &shown[1]));
            asks(window, 2);
            same(&rows, versions(window));
            press(Key::Escape);
            check(line(window)[0].is_empty() && bridge(window).get_history_open(), "Escape puts away what was said");
            press(Key::Escape);
            check(!bridge(window).get_history_open() && is_open(window), "and then the list of versions");
            press(Key::Backspace);
        }),
    ]
}
