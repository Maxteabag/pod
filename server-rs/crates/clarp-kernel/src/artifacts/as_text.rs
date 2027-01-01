//! What a plan, a widget or a layout says, as a text that can be read anywhere.
//!
//! These three are drawn by the apps from parts, and some of the parts act on the computer they
//! were made on. What is sent to somebody else is what can be read in them: no button, no field,
//! no address of a program, and nothing that stands only behind a tap.

use std::fmt::Write as _;

use serde_json::{Map, Value};

use super::Artifact;
use crate::goals::GoalBook;

/// The kinds that go to others as their text.
pub const KINDS: [&str; 3] = ["plan", "widget", clarp_artifacts::native_ui::KIND];

/// What an artifact of [`KINDS`] says, as Markdown. `None` where there is nothing to read in it,
/// and for every other kind.
pub fn as_text(artifact: &Artifact, goals: &GoalBook, now: i64) -> Option<String> {
    let said = match artifact.kind.as_str() {
        "plan" => plan(&goals.get(&artifact.reference_id, now)?),
        "widget" => widget(artifact.payload.get("widget")?),
        clarp_artifacts::native_ui::KIND => layout(&artifact.payload),
        _ => return None,
    };
    let said = said.trim();
    (!said.is_empty()).then(|| said.to_owned())
}

/// A text, a number or a truth value as it is read; nothing for the rest.
fn word(value: &Value) -> String {
    match value {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        Value::Bool(truth) => truth.to_string(),
        _ => String::new(),
    }
}

/// The same on one line.
fn line(value: &Value) -> String {
    word(value).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn list<'a>(of: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    of[key].as_array().into_iter().flatten()
}

/// Those of these that say something, with this between them.
fn joined(parts: &[String], between: &str) -> String {
    let said = parts.iter().filter(|part| !part.is_empty());
    said.cloned().collect::<Vec<_>>().join(between)
}

fn paragraph(out: &mut String, text: &str) {
    if !text.is_empty() {
        let _ = write!(out, "{text}\n\n");
    }
}

fn heading(out: &mut String, depth: usize, text: &str) {
    if !text.is_empty() {
        let _ = write!(out, "{} {text}\n\n", "#".repeat(depth.clamp(1, 6)));
    }
}

fn points(out: &mut String, points: impl Iterator<Item = String>) {
    let mut any = false;
    for point in points.filter(|point| !point.is_empty()) {
        let _ = writeln!(out, "- {point}");
        any = true;
    }
    if any {
        out.push('\n');
    }
}

/// A plan: what is to come of it, what it is measured by, and its steps. How its agent got there
/// stays here: the history, the checkpoints, what it waits for and the limits it was given.
fn plan(plan: &Value) -> String {
    let mut out = String::new();
    paragraph(&mut out, &word(&plan["goal"]["outcome"]));
    let criteria = list(&plan["goal"], "criteria");
    points(
        &mut out,
        criteria.map(|one| line(one.get("text").unwrap_or(one))),
    );
    let mut steps = String::new();
    for step in list(plan, "items") {
        self::step(&mut steps, step, "");
        for below in list(step, "subtasks") {
            self::step(&mut steps, below, "  ");
        }
    }
    if !steps.is_empty() {
        heading(&mut out, 2, "Steps");
        out.push_str(&steps);
    }
    out
}

fn step(out: &mut String, step: &Value, before: &str) {
    let (mark, stands) = match step["status"].as_str().unwrap_or_default() {
        "removed" => return,
        "completed" => ("x", ""),
        "in_progress" => (" ", "in progress"),
        "blocked" => (" ", "blocked"),
        "skipped" => (" ", "skipped"),
        "deferred" => (" ", "deferred"),
        _ => (" ", ""),
    };
    let stands = match stands {
        "" => String::new(),
        stands => format!(" ({stands})"),
    };
    let _ = writeln!(out, "{before}- [{mark}] {}{stands}", line(&step["title"]));
    let detail = line(&step["detail"]);
    if !detail.is_empty() {
        let _ = writeln!(out, "{before}  {detail}");
    }
}

/// A moment, in the one zone that is the same for everybody.
fn moment(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds)
        .map(|at| at.strftime("%-d %B %Y, %H:%M UTC").to_string())
        .unwrap_or_default()
}

/// A widget, in the largest of its sizes.
fn widget(widget: &Value) -> String {
    let spec = &widget["spec"];
    let sizes = ["large", "body", "medium", "small"];
    let node = sizes.iter().map(|size| &spec[*size]);
    let Some(node) = node.into_iter().find(|node| node.is_object()) else {
        return String::new();
    };
    let mut rows = Vec::new();
    rows_of(node, &mut rows);
    // Two rows of a widget stand under each other, and a text that runs on would join them.
    rows.join("\n\n")
}

/// What stands below each other in a widget.
fn rows_of(node: &Value, rows: &mut Vec<String>) {
    match node["type"].as_str().unwrap_or_default() {
        "vstack" | "zstack" => list(node, "children").for_each(|child| rows_of(child, rows)),
        "hstack" => {
            let children = list(node, "children").map(|child| {
                let mut inner = Vec::new();
                rows_of(child, &mut inner);
                inner.join(", ")
            });
            let children: Vec<String> = children.collect();
            rows.push(joined(&children, "  "));
        }
        "text" | "badge" => rows.push(word(&node["text"])),
        "countdown" => rows.push(
            node["target_epoch"]
                .as_i64()
                .map(moment)
                .unwrap_or_default(),
        ),
        "metric" => rows.push(measured(node, "value")),
        "progress" => {
            let share = node["value"].as_f64().unwrap_or_default();
            let share = format!("{:.0} %", share * 100.0);
            rows.push(joined(&[line(&node["label"]), share], ": "));
        }
        "bars" => {
            let labels: Vec<String> = list(node, "labels").map(line).collect();
            let values = list(node, "values").enumerate().map(|(at, value)| {
                let label = labels.get(at).cloned().unwrap_or_default();
                joined(&[label, line(value)], " ")
            });
            rows.push(values.collect::<Vec<_>>().join(", "));
        }
        "dot_grid" => {
            let dots = list(node, "items").filter(|dot| dot["state"] != "empty");
            let dots = dots.map(|dot| {
                let label = line(&dot["label"]);
                match dot["state"].as_str() {
                    Some("done") if !label.is_empty() => format!("{label} ✓"),
                    _ => label,
                }
            });
            rows.push(joined(&dots.collect::<Vec<_>>(), ", "));
        }
        "toggle" => {
            let mark = match node["checked"].as_bool() {
                Some(true) => "✓",
                _ => "",
            };
            let label = [line(&node["label"]), mark.to_owned()];
            rows.push(joined(
                &[joined(&label, " "), line(&node["subtitle"])],
                ". ",
            ));
        }
        // What only looks like something, and what does something.
        _ => {}
    }
    rows.retain(|row| !row.is_empty());
}

/// A number with what it counts, and how it moved.
fn measured(item: &Value, key: &str) -> String {
    let mut value = line(&item[key]);
    if !value.is_empty() && !item["max"].is_null() {
        value = format!("{value} / {}", line(&item["max"]));
    }
    let delta = match line(&item["delta"]) {
        delta if delta.is_empty() => delta,
        delta => format!("({delta})"),
    };
    let label = match line(&item["label"]) {
        label if label.is_empty() => line(&item["key"]),
        label => label,
    };
    let said = joined(&[label, joined(&[value, delta], " ")], ": ");
    joined(&[said, line(&item["detail"])], ". ")
}

/// A layout, as it is drawn on a phone, or on a computer where it is made for those alone.
fn layout(payload: &Map<String, Value>) -> String {
    let only = payload.get("desktop_only") == Some(&Value::Bool(true));
    let desktop = payload.get("desktop_layout").filter(|_| only);
    let mut out = String::new();
    if let Some(spec) = desktop.or(payload.get("spec")) {
        let header = &spec["header"];
        heading(&mut out, 1, &line(&header["title"]));
        let below = [line(&header["subtitle"]), line(&header["badge"])];
        paragraph(&mut out, &joined(&below, ", "));
        blocks(&mut out, spec, 2);
        for section in list(spec, "sections") {
            heading(&mut out, 2, &line(&section["title"]));
            paragraph(&mut out, &word(&section["subtitle"]));
            blocks(&mut out, section, 3);
        }
    }
    out
}

fn blocks(out: &mut String, of: &Value, depth: usize) {
    for block in list(of, "blocks") {
        self::block(out, block, depth);
    }
}

fn block(out: &mut String, block: &Value, depth: usize) {
    let kind = block["type"].as_str().unwrap_or("card");
    match kind {
        // They act, or narrow down what is shown.
        "actions" | "buttons" | "input" | "filter_bar" => return,
        "divider" => return paragraph(out, "---"),
        _ => {}
    }
    paragraph(out, &line(&block["eyebrow"]));
    heading(out, depth, &line(&block["title"]));
    let below = [line(&block["subtitle"]), line(&block["badge"])];
    paragraph(out, &joined(&below, ", "));
    match kind {
        "grid" | "collapsible" | "disclosure" => blocks(out, block, depth + 1),
        "tabs" | "split" | "columns" => {
            let panes = if block["tabs"].is_array() {
                "tabs"
            } else {
                "items"
            };
            for pane in list(block, panes) {
                let title = ["title", "label"].map(|key| line(&pane[key]));
                let title = title.into_iter().find(|title| !title.is_empty());
                heading(out, depth + 1, &title.unwrap_or_default());
                paragraph(out, &word(&pane["subtitle"]));
                blocks(out, pane, depth + 2);
            }
        }
        "table" => table(out, block),
        "code" | "diff" => code(out, block, kind),
        "metrics" | "kpi" | "stats" | "progress" | "gauges" | "chart" | "bars" | "sparkline"
        | "kv" | "key_value" | "pills" | "tags" | "status" => {
            points(
                out,
                list(block, "items").map(|item| measured(item, "value")),
            );
        }
        "list" | "rows" | "timeline" => points(
            out,
            list(block, "items").map(|item| {
                let parts = ["time", "title", "subtitle", "value", "badge", "detail"];
                joined(&parts.map(|key| line(&item[key])), ", ")
            }),
        ),
        "image" | "audio" | "video" => {
            let words = [line(&block["caption"]), line(&block["alt"])];
            let words = words.into_iter().find(|words| !words.is_empty());
            paragraph(out, &words.unwrap_or_default());
        }
        _ => {
            paragraph(out, &word(&block["body"]));
            paragraph(out, &word(&block["text"]));
        }
    }
}

fn table(out: &mut String, block: &Value) {
    let cell = |value: &Value| line(value).replace('|', "\\|");
    let row = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    let headers: Vec<String> = list(block, "headers").map(cell).collect();
    if headers.is_empty() {
        return;
    }
    let under = vec!["---".to_owned(); headers.len()];
    out.push_str(&row(headers));
    out.push_str(&row(under));
    for cells in list(block, "rows").filter_map(Value::as_array) {
        out.push_str(&row(cells.iter().map(cell).collect()));
    }
    out.push('\n');
}

fn code(out: &mut String, block: &Value, kind: &str) {
    let text = ["code", "body"].map(|key| block[key].as_str().unwrap_or_default());
    let Some(text) = text.into_iter().find(|text| !text.is_empty()) else {
        return;
    };
    let language = match kind {
        "diff" => "diff".to_owned(),
        _ => line(&block["language"]).replace('`', ""),
    };
    // Longer than any row of these in the text itself, which would end it.
    let (mut longest, mut now) = (0, 0);
    for ch in text.chars() {
        now = if ch == '`' { now + 1 } else { 0 };
        longest = longest.max(now);
    }
    let fence = "`".repeat(longest.max(2) + 1);
    let _ = write!(
        out,
        "{fence}{language}\n{}\n{fence}\n\n",
        text.trim_end_matches('\n')
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_plan_is_its_outcome_and_its_steps_without_how_its_agent_got_there() {
        let said = plan(&json!({
            "session": "canary-session",
            "history": [{ "detail": "canary-history" }],
            "goal": {
                "outcome": "The trip is booked",
                "limits": "canary-limits",
                "criteria": [{ "id": "c1", "text": "Tickets are here", "evidence": "canary-evidence" }],
                "continuation": { "next_work": "canary-next" },
            },
            "items": [
                { "title": "Find a train", "status": "completed", "detail": "The early one",
                  "subtasks": [{ "title": "Ask\nBob", "status": "in_progress", "detail": "" }] },
                { "title": "Dropped", "status": "removed", "detail": "" },
                { "title": "Pay", "status": "pending", "detail": "" },
            ],
        }));
        assert_eq!(
            said.trim(),
            "The trip is booked\n\n- Tickets are here\n\n## Steps\n\n- [x] Find a train\n  \
             The early one\n  - [ ] Ask Bob (in progress)\n- [ ] Pay"
        );
    }

    #[test]
    fn a_widget_is_what_can_be_read_in_its_largest_size() {
        let node = json!({ "type": "vstack", "children": [
            { "type": "text", "text": "Roadmap" },
            { "type": "countdown", "target_epoch": 1_797_360_000 },
            { "type": "hstack", "children": [
                { "type": "metric", "value": "101", "label": "Signups", "delta": "+10" },
                { "type": "spacer" },
                { "type": "progress", "value": 0.72, "label": "Goal" },
            ]},
            { "type": "bars", "values": [12, 18.5], "labels": ["M", "T"] },
            { "type": "dot_grid", "columns": 2, "items": [
                { "state": "done", "label": "13" }, { "state": "empty" }, { "state": "today", "label": "14" } ]},
            { "type": "toggle", "label": "Pricing", "checked": true, "action": "canary" },
            { "type": "icon", "name": "canary" },
            { "type": "button", "label": "Draft", "action_kind": "prompt_agent", "prompt": "canary" },
        ]});
        let said = widget(&json!({ "title": "x", "spec": {
            "version": 1, "small": { "type": "text", "text": "canary" }, "large": node } }));
        assert_eq!(
            said,
            "Roadmap\n\n15 December 2026, 18:40 UTC\n\nSignups: 101 (+10)  Goal: 72 %\n\n\
             M 12, T 18.5\n\n13 ✓, 14\n\nPricing ✓"
        );
        assert_eq!(widget(&json!({ "spec": null, "error": "canary" })), "");
    }

    /// The gallery has every block there is, so one that is added there has to be read here.
    #[test]
    fn a_layout_is_what_can_be_read_in_it() {
        let gallery = include_str!("../../../../../contract/fixtures/pod-ui-gallery.json");
        let gallery: Map<String, Value> = serde_json::from_str(gallery).unwrap();
        let said = layout(&gallery);
        for words in [
            "# Lab brief\n\nSynthetic shift handover, Example",
            "- Ready: 18 (+1)",
            "- Pool: 18 / 24. 6 workers occupied",
            "## Readings",
            "#### Now",
            "- Check finished, 10:05 UTC",
            "| Region | Ready |\n| --- | --- |\n| Oslo | 12 |\n| Bergen | 6 |",
            "- Oslo, View the shift",
            "Review the waiting runs.",
            "- Region: North",
            "```toml\nworkers = 24\n```",
            "```diff\n-queue = 3\n+queue = 2\n```",
            "**Two** runs are waiting.",
        ] {
            assert!(said.contains(words), "{words}\n\nin\n\n{said}");
        }
        for acts in [
            "Review the Bergen queue",
            "Guide",
            "Refresh",
            "Find a region",
        ] {
            assert!(!said.contains(acts), "{acts}\n\nin\n\n{said}");
        }
        let mut wide = gallery;
        wide.insert("desktop_only".to_owned(), json!(true));
        assert!(layout(&wide).contains("Two runs are waiting."));
    }

    #[test]
    fn what_stands_in_a_layout_cannot_leave_its_place() {
        let spec = json!({ "spec": { "blocks": [
            { "type": "code", "body": "a\n```\nb" },
            { "type": "table", "headers": ["A"], "rows": [["x | y\nz"]] },
        ]}});
        let said = layout(spec.as_object().unwrap());
        assert!(said.contains("````\na\n```\nb\n````"), "{said}");
        assert!(said.contains("| x \\| y z |"), "{said}");
    }
}
