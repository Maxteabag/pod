//! A reply corrected twice and a deep research message: the Edited label and
//! the caption in the chat, then the versions behind the label, with a third
//! correction arriving while they are open.
use super::native_ui_checks::{click, element};
use super::*;
use serde_json::{Value, json};
use slint::platform::Key;

const FIRST: i64 = 1_790_676_300_000;

fn corrected(times: usize) -> Value {
    let texts = [
        "The ferry leaves at **14:10** from the south quay.",
        "The ferry leaves at **14:40** from the south quay.",
        "The ferry leaves at **14:40** from the north quay. Boarding closes ten minutes before.",
        "The ferry leaves at **15:00** from the north quay.",
    ];
    let reasons = ["The timetable changed on Monday.", "", "The operator moved the departure."];
    let history: Vec<Value> = (0..times)
        .map(|i| json!({"text": texts[i], "edited_at_ms": FIRST + 60_000 * i as i64, "reason": reasons[i]}))
        .collect();
    json!({"id": "edited-1", "role": "assistant", "text": texts[times],
        "edited_at_ms": FIRST + 60_000 * (times as i64 - 1), "edit_history": history})
}

fn versions(w: &crate::AppWindow) -> Vec<(String, String)> {
    let rows = w.global::<crate::EditHistoryBridge>().get_versions();
    rows.iter().map(|v| (v.label.to_string(), v.reason.to_string())).collect()
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("a corrected reply", Box::new(|_, _, _| {
        let turns = json!([
            {"id": "ask-1", "role": "user", "origin": "user", "text": "When does the ferry leave?"},
            corrected(2),
            {"id": "deep-1", "role": "assistant", "origin": "system", "proactive": "deep_research",
                "text": "I compared all three timetables. The harbour's own page is the one that is kept up to date."},
        ]);
        check(control("/__control/turns", &json!({"session": "rachel", "turns": turns})).is_ok(), "the chat holds a corrected reply");
        true
    })));
    let to = out.to_owned();
    stages.push(("the label and the caption", Box::new(move |_, w, elapsed| {
        if (element("edited:edited-1").is_none() || element("proactive:deep-1").is_none()) && elapsed < Duration::from_secs(8) {
            return false;
        }
        if elapsed < Duration::from_millis(600) {
            return false;
        }
        shot(&to, "edits-01-chat");
        for id in ["edited:edited-1", "proactive:deep-1"] {
            check(in_window(w, element(id).map(|e| (e.absolute_position().x, e.absolute_position().y, e.size().width, e.size().height))), &format!("{id} is drawn whole"));
        }
        check(element("edited:deep-1").is_none() && element("proactive:edited-1").is_none(), "each only where it belongs");
        check(click("edited:edited-1"), "Edited takes a click");
        true
    })));
    let to = out.to_owned();
    stages.push(("every version", Box::new(move |_, w, elapsed| {
        if elapsed < Duration::from_millis(400) || w.get_overlay() != crate::edit_history_view::OVERLAY {
            return false;
        }
        headless::pointer_exit();
        shot(&to, "edits-02-versions");
        let shown = versions(w);
        check(shown.len() == 3 && shown[1].1 == "The timetable changed on Monday." && shown[2].1.is_empty(),
            &format!("a reason stands on the version it led to, never on the original: {shown:?}"));
        let boxes: Vec<_> = (0..3).filter_map(|i| element(&format!("edit-version:{i}")).map(|e| (e.absolute_position().y, e.size().height))).collect();
        check(boxes.len() == 3 && boxes.windows(2).all(|b| b[0].0 + b[0].1 <= b[1].0 + 1.), &format!("no version is drawn over another: {boxes:?}"));
        check(control("/__control/upsert", &json!({"session": "rachel", "turns": [corrected(3)]})).is_ok(), "the reply is corrected again");
        true
    })));
    let to = out.to_owned();
    stages.push(("a correction while open", Box::new(move |_, w, elapsed| {
        if (versions(w).len() != 4 && elapsed < Duration::from_secs(8)) || elapsed < Duration::from_millis(400) {
            return false;
        }
        shot(&to, "edits-03-corrected-again");
        let shown = versions(w);
        check(shown.len() == 4 && shown[0].1 == "The operator moved the departure.", &format!("the new version shows at once: {shown:?}"));
        headless::press(Key::Escape);
        true
    })));
    stages.push(("closed", Box::new(|_, w, _| {
        if !w.get_overlay().is_empty() {
            return false;
        }
        check(true, "Escape closes the history");
        true
    })));
}
