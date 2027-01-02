//! The page in front of an app, for an agent that uses it by what stands there (`ui.surfaces` in
//! the app's answer). See "The page an app shows" in docs/protocol.md.
use super::*;
use std::fmt::Write as _;

/// Presses nothing, and answers with the page.
pub(super) const SHOW: &str = "state.refresh";

impl Args<'_> {
    /// `pod-app ui VERB …`. A list that the caller did not name is left out.
    pub(super) fn page(&mut self, verb: &str, rest: &[&str]) -> Result<(String, Value)> {
        let (action, mut params) = match (verb, rest) {
            ("show", []) => return Ok((SHOW.into(), json!({}))),
            ("back", []) => return Ok(("nav.back".into(), json!({}))),
            ("press", [row]) => ("ui.row_open", json!({"row": row})),
            ("switch", [row]) => ("ui.row_toggle", json!({"row": row})),
            ("switch", [row, to @ ("on" | "off")]) => {
                ("ui.row_toggle", json!({"row": row, "on": *to == "on"}))
            }
            ("adjust", [row, to @ ("up" | "down")]) => {
                let delta = if *to == "up" { 1 } else { -1 };
                ("ui.row_adjust", json!({"row": row, "delta": delta}))
            }
            ("type", [row, text]) => ("ui.row_write", json!({"row": row, "text": text})),
            ("menu", [row]) => ("ui.row_menu", json!({"row": row})),
            ("menu", [row, item]) => ("ui.row_menu", json!({"row": row, "title": item})),
            ("scroll", [to @ ("up" | "down")]) => {
                let delta = if *to == "down" { 1 } else { -1 };
                ("ui.scroll", json!({"delta": delta}))
            }
            _ => return Err(bad(USAGE)),
        };
        if let Some(surface) = self.flags.remove("surface") {
            params["surface"] = json!(surface);
        }
        Ok((action.into(), params))
    }
}

pub(super) fn wants_the_list_in_front(action: &str, params: &Value) -> bool {
    action.starts_with("ui.") && params["surface"].is_null()
}

/// The list in front, out of an app's answer to [`SHOW`]. `None` where the app has not answered.
pub(super) fn in_front(shown: &Value) -> Result<Option<Value>> {
    let [command] = shown["commands"].as_array().map_or(&[][..], Vec::as_slice) else {
        return Err(bad("select one device: pod-app --device ID ui …"));
    };
    if command["status"] != "applied" {
        return Ok(None);
    }
    let front = &command["result"]["ui"]["surfaces"][0]["id"];
    if front.is_string() {
        return Ok(Some(front.clone()));
    }
    Err(missing(
        match command["result"]["ui"]["surfaces"].is_array() {
            true => "the app shows no page with anything to press",
            false => "this app does not tell its page yet. It needs an update",
        },
    ))
}

/// What the agent does next, where an app's word alone does not say it.
fn meaning(error: &str) -> &'static str {
    match error {
        "not_found" => "nothing on the page is called that",
        "ambiguous" => "several rows begin with that",
        "off" => "it cannot be pressed now, or the page is at its end",
        "covered" => "a question lies on top; answer it first",
        "not_on_screen" => "the app shows no page",
        "ask_user" => "your user's yes is missing; ask them, then give the command again",
        "not_allowed" => "your user leaves this to no agent",
        "use_decision_command" => "answer this with the decision command and the user's own words",
        _ => "",
    }
}

fn words(list: &Value) -> Vec<&str> {
    let list = list.as_array().into_iter().flatten();
    list.filter_map(Value::as_str).collect()
}

pub(super) fn display(value: &Value) -> String {
    let commands = value["commands"].as_array().into_iter().flatten();
    let shown: Vec<_> = commands.map(one).collect();
    shown.join("\n\n")
}

fn one(command: &Value) -> String {
    let result = &command["result"];
    let mut out = String::new();
    match command["status"].as_str() {
        Some("applied") => (),
        Some("failed") => {
            let error = command["error"].as_str().unwrap_or("the app refused it");
            let why = result["message"].as_str().unwrap_or_else(|| meaning(error));
            let _ = write!(out, "failed: {error}");
            if !why.is_empty() {
                let _ = write!(out, " ({why})");
            }
            out.push('\n');
            for name in words(&result["fits"]) {
                let _ = writeln!(out, "  fits: {name:?}");
            }
        }
        _ => return "The app has not answered yet. `pod-app ui show` asks it again.".into(),
    }
    let surfaces = result["ui"]["surfaces"].as_array();
    let Some(surfaces) = surfaces else {
        out.push_str("The app did not tell its page.");
        return out;
    };
    if surfaces.is_empty() {
        out.push_str("Nothing on the page can be pressed.");
    }
    for (place, surface) in surfaces.iter().enumerate() {
        let page = words(&surface["page"]);
        if place == 0 && !page.is_empty() {
            let _ = writeln!(out, "{}", page.join(" > "));
        }
        let _ = writeln!(out, "[{}]", surface["id"].as_str().unwrap_or_default());
        if let Some(title) = surface["question"]["title"].as_str() {
            let _ = writeln!(out, "question: {title:?}");
        }
        for name in words(&surface["rows"]) {
            row(&mut out, name, &surface["about"][name]);
        }
    }
    out.trim_end().to_owned()
}

fn row(out: &mut String, name: &str, about: &Value) {
    let _ = write!(out, "  {name:?}");
    if let Some(kind) = about["kind"].as_str() {
        let _ = write!(out, " {kind}");
    }
    if let Some(value) = about["value"].as_str() {
        let _ = write!(out, " = {value:?}");
    }
    if about["off"] == true {
        out.push_str(" (off)");
    }
    let menu = words(&about["actions"]);
    if !menu.is_empty() {
        let _ = write!(out, " menu: {}", menu.join(" | "));
    }
    out.push('\n');
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_page_reads_as_it_stands_and_a_failure_says_what_to_do() {
        let page = json!({"surfaces": [
            {"id": "q", "page": ["Chats", "Ada"], "rows": ["Delete", "Name"],
             "question": {"title": "Delete this?", "rows": ["Delete", "Name"]},
             "about": {"Delete": {"kind": "button", "off": true},
                       "Name": {"kind": "field", "value": "a \"b\"", "actions": ["Copy", "Clear"]}}},
            {"id": "list", "rows": ["ada"]},
        ]});
        let shown = display(&json!({"commands": [{"status": "applied", "result": {"ui": page}}]}));
        assert_eq!(
            shown,
            "Chats > Ada\n[q]\nquestion: \"Delete this?\"\n  \"Delete\" button (off)\n  \
             \"Name\" field = \"a \\\"b\\\"\" menu: Copy | Clear\n[list]\n  \"ada\""
        );
        let failed = json!({"commands": [{"status": "failed", "error": "ambiguous",
            "result": {"fits": ["Open", "Open (2)"], "ui": {"surfaces": []}}}]});
        assert_eq!(
            display(&failed),
            "failed: ambiguous (several rows begin with that)\n  fits: \"Open\"\n  \
             fits: \"Open (2)\"\nNothing on the page can be pressed."
        );
        let waits = display(&json!({"commands": [{"status": "pending", "result": null}]}));
        assert!(waits.contains("ui show"), "{waits}");
    }
}
