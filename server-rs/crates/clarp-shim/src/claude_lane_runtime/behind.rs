//! What runs behind the turns of a kept Claude Code: its background commands, its watchers, and
//! the requests it makes to the model by itself between two turns.

use std::collections::BTreeSet;

use clarp_shim::claude_lane::stop_task;
use serde_json::Value;

/// The tool whose background task reports each line its command prints, as it prints it.
const WATCHER: &str = "Monitor";

/// As Claude Code last said itself. Its list of tasks does not tell a watcher from a command:
/// only the tool call that started it does, which `task_started` names after the list.
#[derive(Default)]
pub(super) struct Behind {
    /// The tasks that run now, without those it calls ambient (watchers of its own).
    tasks: BTreeSet<String>,
    /// The tasks that a watcher's call started.
    watchers: BTreeSet<String>,
    /// The calls that start a watcher whose task is not known yet.
    calls: BTreeSet<String>,
    /// The answers of the model that were told since a turn last ran.
    told: BTreeSet<String>,
    /// The last task that ended, until a turn runs.
    ended: Option<String>,
}

impl Behind {
    /// Whether a command runs: what keeps the process. A watcher is heard only as long as the
    /// process lives, and each of its lines is a request to the model, so it keeps nothing.
    pub(super) fn commands(&self) -> bool {
        self.tasks.difference(&self.watchers).next().is_some()
    }

    pub(super) fn runs(&self, task: &str) -> bool {
        self.tasks.contains(task)
    }

    fn watching(&self) -> impl Iterator<Item = &str> {
        self.tasks.intersection(&self.watchers).map(String::as_str)
    }

    /// The lines that end every watcher, and no command.
    pub(super) fn end_watchers(&self) -> String {
        self.watching().map(|task| stop_task(task) + "\n").collect()
    }

    pub(super) fn turn_runs(&mut self) {
        self.told.clear();
        self.ended = None;
    }

    /// Reads what a line says of the tasks.
    pub(super) fn line(&mut self, event: &Value) {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        match (event["type"].as_str(), event["subtype"].as_str()) {
            (Some("assistant"), _) => {
                let blocks = event["message"]["content"].as_array();
                let calls = blocks
                    .into_iter()
                    .flatten()
                    .filter(|block| block["type"] == "tool_use" && block["name"] == WATCHER);
                self.calls.extend(calls.map(|call| text(&call["id"])));
            }
            (_, Some("task_started")) => {
                if self.calls.remove(&text(&event["tool_use_id"])) {
                    self.watchers.insert(text(&event["task_id"]));
                }
            }
            (_, Some("background_tasks_changed")) => {
                let tasks = event["tasks"].as_array();
                self.tasks = tasks
                    .into_iter()
                    .flatten()
                    .filter(|task| task["ambient"] != true)
                    .map(|task| text(&task["task_id"]))
                    .collect();
            }
            (_, Some("task_notification")) => self.ended = Some(text(&event["task_id"])),
            _ => {}
        }
    }

    /// What the log says of a line that came between two turns, where it is the first of an
    /// answer of the model: nobody asked for that one, and no chat shows it.
    pub(super) fn request(&mut self, event: &Value) -> Option<String> {
        if event["type"] != "assistant" {
            return None;
        }
        let id = event["message"]["id"].as_str()?;
        if !self.told.insert(id.to_owned()) {
            return None;
        }
        let watching: Vec<&str> = self.watching().collect();
        let cause = match &self.ended {
            Some(task) => format!("task {task} ended"),
            None if watching.is_empty() => "not known".to_owned(),
            None => format!("no task ended, watched by {}", watching.join(", ")),
        };
        let usage = &event["message"]["usage"];
        let read: Vec<u64> = [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .iter()
        .filter_map(|part| usage[*part].as_u64())
        .collect();
        let tokens = if read.is_empty() {
            "not known".to_owned()
        } else {
            read.iter().sum::<u64>().to_string()
        };
        Some(format!(
            "a model request between turns; cause: {cause}; tokens read: {tokens}"
        ))
    }
}
