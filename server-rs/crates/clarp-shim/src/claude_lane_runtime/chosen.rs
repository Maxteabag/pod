//! The model and effort of a kept Claude Code: what it was started with, and a change of them
//! between two turns, which needs no new process.

use clarp_shim::claude_lane::{set_effort, set_model};

use super::*;

#[derive(Default)]
pub(super) struct Chosen {
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    /// How many changes were asked for: each has ids of its own.
    asked: u64,
    change: Option<Change>,
}

/// A change Claude Code has not answered whole.
struct Change {
    stream: UnixStream,
    model: Option<String>,
    effort: Option<String>,
    refused: Option<String>,
}

impl Chosen {
    /// As the arguments Claude Code is started with say.
    pub(super) fn of(args: &[String]) -> Self {
        let value = |flag: &str| {
            let at = args.iter().position(|arg| arg == flag)?;
            args.get(at + 1).cloned()
        };
        Self {
            model: value("--model"),
            effort: value("--effort"),
            ..Self::default()
        }
    }

    /// Whether Claude Code has yet to answer a change.
    pub(super) fn changes(&self) -> bool {
        self.change.is_some()
    }

    fn has(&self, model: Option<&String>, effort: Option<&String>) -> bool {
        self.model.as_ref() == model && self.effort.as_ref() == effort
    }
}

impl Lane {
    /// Gives Claude Code the model and effort the next turn asks for. `stream` is answered once
    /// Claude Code said that it took them, so no turn runs on another model than its own. It has
    /// no word for "as if none were given": that change is refused, and needs a new process.
    pub(super) fn choose(
        &mut self,
        model: Option<String>,
        effort: Option<String>,
        mut stream: UnixStream,
    ) {
        let refused = |why: &str| json!({"ok": false, "error": why});
        let chosen = &self.chosen;
        if !self.is_free() || self.stale_login {
            let _ = write(&mut stream, &refused("the Claude lane is not free"));
            return;
        }
        if chosen.has(model.as_ref(), effort.as_ref()) {
            let _ = write(&mut stream, &json!({"ok": true, "state": self.inspect()}));
            return;
        }
        if model.is_none() && chosen.model.is_some() || effort.is_none() && chosen.effort.is_some()
        {
            let _ = write(&mut stream, &refused("Claude Code keeps what it was given"));
            return;
        }
        let asked = self.chosen.asked.saturating_add(1);
        let model = model.filter(|model| self.chosen.model.as_ref() != Some(model));
        let effort = effort.filter(|effort| self.chosen.effort.as_ref() != Some(effort));
        let lines: Vec<String> = [
            model
                .as_ref()
                .map(|model| set_model(&format!("clarp-model-{asked}"), model)),
            effort
                .as_ref()
                .map(|effort| set_effort(&format!("clarp-effort-{asked}"), effort)),
        ]
        .into_iter()
        .flatten()
        .collect();
        self.chosen.asked = asked;
        if let Err(error) = self.give(&lines.join("\n")) {
            self.leave_after = true;
            let _ = write(&mut stream, &refused(&error.to_string()));
            return;
        }
        self.chosen.change = Some(Change {
            stream,
            model,
            effort,
            refused: None,
        });
    }

    /// Claude Code answered a part of a change. What it took is kept, whatever becomes of the
    /// rest: it is what the next turn would run with.
    pub(super) fn choice_answered(&mut self, response: &Value) {
        let asked = response["request_id"].as_str().unwrap_or_default();
        let Some(change) = self.chosen.change.as_mut() else {
            return;
        };
        let part = if asked == format!("clarp-model-{}", self.chosen.asked) {
            (&mut change.model, &mut self.chosen.model)
        } else if asked == format!("clarp-effort-{}", self.chosen.asked) {
            (&mut change.effort, &mut self.chosen.effort)
        } else {
            return;
        };
        let given = part.0.take();
        if response["subtype"] == "success" {
            *part.1 = given;
        } else {
            let why = response["error"].as_str().unwrap_or("no reason given");
            change.refused = Some(why.to_owned());
        }
        if change.model.is_some() || change.effort.is_some() {
            return;
        }
        let Some(mut change) = self.chosen.change.take() else {
            return;
        };
        let reply = match change.refused {
            Some(why) => json!({"ok": false, "error": why}),
            None => json!({"ok": true, "state": self.inspect()}),
        };
        let _ = write(&mut change.stream, &reply);
        self.show();
    }
}
