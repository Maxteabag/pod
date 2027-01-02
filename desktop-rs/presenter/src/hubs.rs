//! Active Host workspace projections. Identities and revisions stay with the displayed rows.
use chrono::{DateTime, Local};
use clarp_core::i18n::{self, format};
use clarp_core::{time_format, tr};
use serde_json::{Value, json};

use crate::schedule;

/// The marker of a line that is finished; the page draws it as a tick.
const DONE: &str = "done";

#[derive(Default, Clone, Debug)]
pub struct Row {
    pub key: String,
    pub title: String,
    pub subtitle: String,
    pub status: String,
    pub meta: String,
    pub tone: String,
    pub progress: f32,
    pub session: String,
    pub summary: String,
    pub wake: String,
    pub checkpoint: String,
    pub revision: Option<u64>,
    pub operation: &'static str,
    pub first: Vec<Line>,
    pub second: Vec<Line>,
    pub kind: &'static str,
    pub updated: i64,
    /// Why it is blocked or failed, on a line of its own.
    pub reason: String,
    /// The stored ids and values, for the Copy action only.
    pub details: String,
}
pub type Line = (String, String, String);
pub fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn array<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v[k].as_array().into_iter().flatten()
}
/// "Today 09:03", or the date and the time when it is another day.
fn stamp(ms: i64) -> String {
    let Some(at) = DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(&Local)) else {
        return String::new();
    };
    let (tag, day) = (i18n::current(), at.date_naive());
    let date = format::relative_day(tag, day, Local::now().date_naive())
        .unwrap_or_else(|| format::day_month(tag, day));
    let time = time_format::clock_time(&at.to_rfc3339(), &Local);
    // i18n: Goals and Janitors, when something happened; {0} is a day ("Today", "Dec 5"), {1} a clock time ("09:03")
    tr!("{0} {1}", date, time)
}
/// "today at 09:03", or "Dec 5 at 09:03": the same moment inside a sentence.
fn moment(ms: i64) -> String {
    let Some(at) = DateTime::from_timestamp_millis(ms).map(|d| d.with_timezone(&Local)) else {
        return String::new();
    };
    let (tag, day) = (i18n::current(), at.date_naive());
    let date = format::relative_day(tag, day, Local::now().date_naive())
        .map(|day| day.to_lowercase())
        .unwrap_or_else(|| format::day_month(tag, day));
    let time = time_format::clock_time(&at.to_rfc3339(), &Local);
    // i18n: Goals, when something happens, inside a sentence; {0} is a day ("today", "Dec 5"), {1} a clock time ("09:03")
    tr!("{0} at {1}", date, time)
}

/// The provider turned the run away because it had no room for it.
fn overloaded(said: &str) -> bool {
    let said = said.to_lowercase();
    said.contains("overloaded")
        || said
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| matches!(word, "429" | "503" | "529"))
}

/// What went wrong, for a person to read. The stored words are used when they
/// are a sentence; codes and dumps stay in the details that can be copied.
fn failure(why: &str) -> String {
    let why = match why.trim() {
        // i18n: Janitors, why a run failed: it never reported that it was done
        "Run expired without a terminal" | "Demand run expired before completion" => {
            tr!("It never finished.")
        }
        // i18n: Janitors, why a run failed: it did not say what it had checked
        "Maintenance ended without all review receipts" => {
            tr!("It ended before everything was checked.")
        }
        "The scheduled task failed" => String::new(),
        said => {
            let line = said.lines().next().unwrap_or_default().trim();
            if line.chars().count() <= 160 && clarp_core::ui_text::is_sentence(line) {
                line.to_owned()
            } else if overloaded(said) {
                // i18n: Janitors, why a run failed: the AI provider had no room for it
                return tr!("The last run failed. The provider was overloaded.");
            } else {
                String::new()
            }
        }
    };
    if why.is_empty() {
        // i18n: Janitors, the last run did not succeed; nothing more is known
        tr!("The last run failed.")
    } else {
        // i18n: Janitors, the last run did not succeed; {} is why, in its own words
        tr!("The last run failed: {}", why)
    }
}
fn join(parts: &[&str]) -> String {
    parts
        .iter()
        .copied()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(clarp_core::text::list_comma())
}
impl Row {
    /// The state to name in a list: only one that asks for a look.
    pub fn notable(&self) -> &str {
        match self.status.as_str() {
            s @ ("Blocked" | "Paused" | "Failed") => s,
            _ => "",
        }
    }
    pub fn matches(&self, filter: &str, query: &str) -> bool {
        (matches!(filter, "" | "All") || self.status == filter)
            && [
                &self.title,
                &self.summary,
                &self.subtitle,
                &self.session,
                &self.meta,
                &self.checkpoint,
            ]
            .iter()
            .any(|s| s.to_lowercase().contains(query))
    }
    pub fn change(&self) -> Option<(String, Value)> {
        let rev = self.revision?;
        let pause = match self.operation {
            "Pause" => true,
            "Resume" => false,
            _ => return None,
        };
        match self.kind {
            "janitor" => Some((
                janitor_path(&self.session, "enabled")?,
                json!({"expected_revision":rev,"enabled":!pause}),
            )),
            "goal" => Some((
                "/task-plan/action".into(),
                json!({"plan_id":self.key,"revision":rev,"action":if pause{"pause"}else{"resume"},"data":{"reason":format!("User chose {}",self.operation)}}),
            )),
            _ => None,
        }
    }
}

pub fn janitor_path(session: &str, action: &str) -> Option<String> {
    (!session.is_empty()
        && !matches!(session, "." | "..")
        && session
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.".contains(c)))
    .then(|| format!("/janitors/{session}/{action}"))
}

/// `name` is what the agent is called in the chat list.
pub fn goal(session: &str, name: &str, v: &Value) -> Option<Row> {
    let g = &v["goal"];
    let key = field(v, "plan_id");
    if !g.is_object() || key.is_empty() {
        return None;
    }
    let c = &g["continuation"];
    let (status, tone, operation) = match field(v, "status") {
        "completed" => ("Completed", "good", ""),
        "paused" => ("Paused", "quiet", "Resume"),
        "active" if !matches!(field(c, "state"), "blocked" | "attention") => {
            ("Active", "live", "Pause")
        }
        "active" | "blocked" => ("Blocked", "warn", "Resume"),
        s => (s, "quiet", ""),
    };
    let done = v["completed_count"].as_u64().unwrap_or_default();
    let total = v["total_count"]
        .as_u64()
        .unwrap_or_else(|| array(v, "items").count() as u64);
    let cp = ["checkpoint", "updater"]
        .map(|k| &g[k])
        .into_iter()
        .max_by_key(|p| p["at"].as_i64())
        .unwrap();
    let next = field(cp, "next_work");
    let mut checkpoint = field(cp, "progress").to_string();
    if !next.is_empty() {
        checkpoint.push('\n');
        // i18n: Goals, the work the agent does next; {} is its own words
        checkpoint.push_str(&tr!("Next: {}", next));
    }
    let reason = match field(c, "reason") {
        why if status == "Completed" && array(g, "criteria").any(|x| x["waived"].is_object()) => {
            why.to_owned()
        }
        why if status == "Blocked" && !why.is_empty() => {
            // i18n: Goals, why one cannot continue; {} is the agent's own words
            tr!("Blocked: {}", why)
        }
        _ => String::new(),
    };
    let steps = if status == "Completed" {
        // i18n: Goals, after the agent's name: its goal is finished (lowercase)
        tr!("goal state" => "done")
    } else {
        // i18n: Goals, finished steps of a plan, for example "2 of 5 steps"
        tr!("{0} of {1} steps", done, total)
    };
    Some(Row {
        key: key.into(),
        session: session.into(),
        subtitle: join(&[name, &steps]),
        meta: String::new(),
        title: field(v, "title").into(),
        summary: field(g, "outcome").into(),
        kind: "goal",
        status: status.into(),
        tone: tone.into(),
        revision: v["revision"].as_u64(),
        operation,
        checkpoint,
        updated: v["updated_at"].as_i64().unwrap_or_default(),
        wake: c["due_at"]
            .as_i64()
            .filter(|t| *t > 0 && !operation.is_empty())
            // i18n: Goals, when the agent continues by itself; {} is a date and time
            .map(|t| tr!("Continues {}", moment(t)))
            .unwrap_or_default(),
        progress: done as f32 / total.max(1) as f32,
        reason,
        details: join(&[key, session]),
        first: array(g, "criteria")
            .map(|x| {
                let proof = field(x, "evidence");
                let (marker, note) = if x["waived"].is_object() {
                    let waiver = &x["waived"];
                    let why = field(waiver, "reason");
                    let note = match field(waiver, "by_name") {
                        "" | "user" => {
                            // i18n: Goals, a criterion the user dropped; {} is the reason
                            tr!("Waived: {}", why)
                        }
                        actor => {
                            // i18n: Goals, {0} is the agent that waived a condition, {1} is the reason
                            tr!("Waived by {0}: {1}", actor, why)
                        }
                    };
                    ("waived", note)
                } else if proof.is_empty() {
                    ("open", String::new())
                } else {
                    (DONE, proof.into())
                };
                (field(x, "text").into(), note, marker.into())
            })
            .collect(),
        second: array(v, "items")
            .map(|x| {
                let marker = match field(x, "status") {
                    "completed" | "done" => DONE,
                    "in_progress" => "current",
                    _ => "open",
                };
                (
                    field(x, "title").into(),
                    field(x, "detail").into(),
                    marker.into(),
                )
            })
            .collect(),
    })
}

/// The words for a status, filter or operation; an unknown one as it came.
pub fn state_label(code: &str) -> String {
    match code {
        "All" => tr!("All"),
        // i18n: Goals and Janitors, one that is running
        "Active" => tr!("Active"),
        // i18n: Goals, one that cannot continue
        "Blocked" => tr!("Blocked"),
        // i18n: Goals and Janitors, one that is paused
        "Paused" => tr!("Paused"),
        // i18n: Janitors, one whose last run did not succeed
        "Failed" => tr!("Failed"),
        // i18n: Goals, one that is finished
        "Completed" => tr!("Completed"),
        // i18n: Goals and Janitors, button that pauses one
        "Pause" => tr!("Pause"),
        // i18n: Goals and Janitors, button that continues a paused one
        "Resume" => tr!("Resume"),
        "Home" => tr!("Home"),
        "Shared" => tr!("Shared"),
        other => clarp_core::text::sentence_case(&other.replace('_', " ")),
    }
}

/// Module-owned workers have no chat identity. Only the hygiene worker offers
/// an owner-triggered sweep. Never synthesize a run by changing a schedule.
pub fn workers(module: &Value) -> Vec<Row> {
    let id = field(module, "id");
    if module["enabled"] != true || id != "intentions" {
        return vec![];
    }
    let policy = &module["org_policy"];
    let editable = module["policy_available"] == true
        && policy["management"] != "org_blocked"
        && !array(policy, "locked_fields").any(|x| x == "enabled");
    array(module, "janitors")
        .map(|j| {
            let worker = field(j, "id");
            let cfg = &j["current_config"];
            let active = cfg["enabled"] == true;
            let hook = field(cfg, "hook");
            let cadence = if hook == "interval" {
                schedule::every(cfg["interval_seconds"].as_u64().unwrap_or_default())
            } else {
                clarp_core::text::sentence_case(&hook.replace('_', " "))
            };
            let logs: Vec<_> = array(j, "run_log")
                .map(|log| {
                    let t = stamp(log["timestamp_ms"].as_i64().unwrap_or_default());
                    let said = field(log, "reason");
                    let what = if said.is_empty() {
                        outcome(field(log, "outcome"))
                    } else {
                        clarp_core::text::sentence_case(&said.replace('_', " "))
                    };
                    (t, what, run_marker(field(log, "outcome")).into())
                })
                .collect();
            Row {
                key: format!("module/{id}/{worker}"),
                kind: "worker",
                title: field(j, "name").into(),
                subtitle: join(&[&tr!("Intentions"), &cadence]),
                status: if active { "Active" } else { "Paused" }.into(),
                tone: if active { "good" } else { "quiet" }.into(),
                operation: if !editable {
                    ""
                } else if active {
                    "Pause"
                } else {
                    "Resume"
                },
                summary: field(j, "description").into(),
                meta: logs
                    .first()
                    // i18n: Janitors, when it last ran; {} is a day and a time
                    .map(|l| tr!("Last run: {}", l.0))
                    // i18n: Janitors, one that has not run
                    .unwrap_or_else(|| tr!("No runs yet")),
                first: vec![(
                    cadence,
                    field(&j["hook"], "description").into(),
                    String::new(),
                )],
                second: logs,
                details: join(&[id, worker]),
                ..Default::default()
            }
        })
        .collect()
}

pub fn janitor(v: &Value) -> Row {
    let session = field(v, "session");
    let active = v["enabled"] == true;
    let error = field(v, "last_error");
    let triggers: Vec<Line> = array(v, "attachments")
        .map(|a| {
            let cfg = &a["config"];
            let when = cfg["interval_seconds"]
                .as_u64()
                .map(schedule::every)
                .or_else(|| schedule::cron(field(cfg, "cron")))
                .unwrap_or_else(|| {
                    if field(cfg, "cron").is_empty() {
                        // i18n: Janitors, when one runs: something in Pod starts it, not a clock
                        tr!("When there is something to do")
                    } else {
                        // i18n: Janitors, when one runs: at times too many to list
                        tr!("On its own schedule")
                    }
                });
            let next = if a["enabled"] == true {
                a["next_run_at"]
                    .as_i64()
                    // i18n: Janitors, when it runs again; {} is a day and a time
                    .map(|t| tr!("Next run: {}", stamp(t)))
                    .unwrap_or_default()
            } else {
                state_label("Paused")
            };
            (when, next, String::new())
        })
        .collect();
    let times: Vec<&str> = triggers.iter().map(|t| t.0.as_str()).collect();
    let failed = active && !error.is_empty();
    let stored: Vec<String> = array(v, "attachments")
        .map(|a| {
            join(&[
                field(a, "trigger_id"),
                field(&a["config"], "cron"),
                field(&a["config"], "timezone"),
            ])
        })
        .chain([session, field(v, "model"), field(v, "health"), error].map(str::to_owned))
        .filter(|line| !line.is_empty())
        .collect();
    Row {
        key: session.into(),
        session: session.into(),
        title: field(v, "name").into(),
        kind: "janitor",
        subtitle: join(&times),
        reason: if failed {
            failure(error)
        } else {
            String::new()
        },
        status: match (active, failed) {
            (false, _) => "Paused",
            (_, true) => "Failed",
            _ => "Active",
        }
        .into(),
        tone: match (active, failed) {
            (false, _) => "quiet",
            (_, true) => "bad",
            _ => "good",
        }
        .into(),
        meta: v["last_run_at"]
            .as_i64()
            // i18n: Janitors, when it last ran; {} is a day and a time
            .map(|t| tr!("Last run: {}", stamp(t)))
            // i18n: Janitors, one that has not run
            .unwrap_or_else(|| tr!("No runs yet")),
        operation: if active { "Pause" } else { "Resume" },
        revision: v["revision"].as_u64(),
        first: triggers,
        details: stored.join("\n"),
        ..Default::default()
    }
}

/// How a run went, when it left no words of its own.
pub(crate) fn outcome(code: &str) -> String {
    match code {
        // i18n: Janitors, what a run did: it looked and changed nothing
        "idle" | "skipped" | "unchanged" | "no_change" => tr!("Nothing to change"),
        // i18n: Janitors, what a run did: it did its work
        "completed" | "worked" | "succeeded" | "success" => tr!("Finished"),
        // i18n: Janitors, what a run did: it was stopped before the end
        "cancelled" => tr!("Stopped"),
        // i18n: Janitors, what a run is doing: it has not ended
        "queued" | "running" => tr!("Running now"),
        "failed" | "error" => state_label("Failed"),
        other => clarp_core::text::sentence_case(&other.replace('_', " ")),
    }
}
fn run_marker(code: &str) -> &'static str {
    if matches!(code, "failed" | "error") {
        "failed"
    } else {
        ""
    }
}

/// When each run was and what it did. The ids are the second value.
pub fn runs(v: &Value) -> (Vec<Line>, String) {
    let ids: Vec<&str> = array(v, "runs").map(|r| field(r, "run_id")).collect();
    let lines = array(v, "runs")
        .map(|r| {
            let time = r["finished_at"]
                .as_i64()
                .or_else(|| r["created_at"].as_i64())
                .map(stamp)
                .unwrap_or_default();
            let code = if field(r, "error").is_empty() {
                [
                    field(r, "activity"),
                    field(r, "outcome"),
                    field(r, "status"),
                ]
                .into_iter()
                .find(|c| !c.is_empty())
                .unwrap_or_default()
            } else {
                "failed"
            };
            let said: Vec<&str> = [field(r, "activity_summary")]
                .into_iter()
                .chain(array(r, "results").map(|effect| field(effect, "reason")))
                .filter(|s| !s.is_empty())
                .collect();
            let what = if said.is_empty() {
                outcome(code)
            } else {
                said.join("\n")
            };
            (time, what, run_marker(code).into())
        })
        .collect();
    (lines, ids.join("\n"))
}
pub fn file(v: &Value) -> Row {
    use crate::artifact_panel::one_decimal;
    let dir = v["is_directory"] == true;
    let n = v["size"].as_u64().unwrap_or_default();
    let size = if dir {
        tr!("Folder")
    } else if n >= 1048576 {
        format!("{} MiB", one_decimal(n as f64 / 1048576.))
    } else if n >= 1024 {
        format!("{} KiB", one_decimal(n as f64 / 1024.))
    } else {
        format!("{n} B")
    };
    Row {
        title: field(v, "name").into(),
        key: field(v, "path").into(),
        subtitle: size,
        kind: if dir { "folder" } else { "file" },
        meta: v["modified_at"]
            .as_f64()
            .map(|s| stamp((s * 1000.) as i64))
            .unwrap_or_default(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn revision_and_attention_survive_projection() {
        let v = json!({"plan_id":"unique","revision":4,"status":"active","completed_count":1,"total_count":2,"goal":{"criteria":[{"text":"proof","evidence":"ok"}],"continuation":{"state":"attention"}}});
        let r = goal("a", "Ada", &v).unwrap();
        assert!(r.matches("Blocked", "a"));
        assert_eq!(r.progress, 0.5);
        assert_eq!(r.first[0].2, DONE);
        assert_eq!(r.subtitle, "Ada, 1 of 2 steps");
        assert_eq!(r.notable(), "Blocked");
        let (_, body) = r.change().unwrap();
        assert_eq!(body["revision"], 4);
        assert_eq!(body["action"], "resume");
        assert!(goal("a", "Ada", &json!({"plan_id":"legacy"})).is_none());
    }
    #[test]
    fn a_completed_goal_names_the_agent_and_the_waived_condition() {
        let v = json!({"plan_id":"p","status":"completed","goal":{
            "criteria":[{"text":"Export","waived":{"by_name":"Maple","by":"agent:a","reason":"No export"}}],
            "continuation":{"reason":"Completed with waivers."}}});
        let row = goal("oak", "Oak", &v).unwrap();
        assert_eq!(row.reason, "Completed with waivers.");
        assert_eq!(row.first[0].1, "Waived by Maple: No export");
    }
    #[test]
    fn a_blocked_goal_says_why_first_and_apart_from_the_latest_step() {
        let v = json!({"plan_id":"p","status":"blocked","title":"Move","goal":{
            "checkpoint":{"at":2,"progress":"Both train times are confirmed."},
            "continuation":{"reason":"waiting for access to the old server"}}});
        let row = goal("mike", "Mike", &v).unwrap();
        assert_eq!(row.reason, "Blocked: waiting for access to the old server");
        assert_eq!(row.checkpoint, "Both train times are confirmed.");
        assert!(!row.subtitle.contains("mike"));
    }
    #[test]
    fn a_failing_janitor_says_so_and_keeps_its_codes_for_copying() {
        clarp_core::time_format::set_clock_24h(true);
        let v = json!({"session":"ops-1f","name":"Cleaner","enabled":true,"model":"m-1","health":"needs_attention",
            "last_error":"{\"code\":429}","attachments":[{"trigger_id":"schedule","enabled":true,
            "config":{"cron":"0 3 * * *","timezone":"UTC"}}]});
        let row = janitor(&v);
        assert_eq!(row.notable(), "Failed");
        assert_eq!(row.subtitle, "Every night at 03:00");
        assert_eq!(
            row.reason,
            "The last run failed. The provider was overloaded."
        );
        assert!(row.details.contains("0 3 * * *") && row.details.contains("429"));
        let mut paused = v.clone();
        paused["enabled"] = json!(false);
        assert_eq!(janitor(&paused).notable(), "Paused");
        let mut said = v;
        said["last_error"] = json!("The account is out of usage.");
        assert_eq!(
            janitor(&said).reason,
            "The last run failed: The account is out of usage."
        );
        said["last_error"] = json!("");
        assert_eq!(janitor(&said).notable(), "");
    }
    #[test]
    fn runs_say_what_they_did() {
        let (lines, ids) = runs(&json!({"runs":[
            {"run_id":"run-9","status":"completed","outcome":"completed","activity":"idle","finished_at":1},
            {"run_id":"run-8","status":"completed","activity":"worked","activity_summary":"Archived a finished goal","finished_at":1},
            {"run_id":"run-7","status":"failed","outcome":"error","error":"boom","finished_at":1}]}));
        let said: Vec<_> = lines.iter().map(|l| (l.1.as_str(), l.2.as_str())).collect();
        assert_eq!(
            said,
            [
                ("Nothing to change", ""),
                ("Archived a finished goal", ""),
                ("Failed", "failed")
            ]
        );
        assert_eq!(ids, "run-9\nrun-8\nrun-7");
    }
    #[test]
    fn janitor_mutation_is_explicit() {
        let mut r = janitor(&json!({"session":"ops","revision":17,"enabled":true}));
        assert_eq!(
            r.change(),
            Some((
                "/janitors/ops/enabled".into(),
                json!({"expected_revision":17,"enabled":false})
            ))
        );
        r.session = "../other".into();
        assert!(r.change().is_none());
    }
    #[test]
    fn module_worker_has_no_agent_revision_or_chat() {
        let data = json!({"id":"intentions","enabled":true,"policy_available":true,
        "janitors":[{"id":"hygiene","name":"Review","current_config":{"enabled":true,"hook":"interval","interval_seconds":1800},
        "run_log":[{"timestamp_ms":123456,"outcome":"skipped","reason":"unchanged","latency_ms":10}]}]});
        let worker = workers(&data).remove(0);
        assert_eq!(worker.key, "module/intentions/hygiene");
        assert_eq!(worker.operation, "Pause");
        assert_eq!(worker.subtitle, "Intentions, Every 30 minutes");
        assert!(worker.change().is_none() && worker.session.is_empty());
        assert_eq!(worker.second[0].1, "Unchanged");
        let mut locked = data;
        locked["org_policy"] = json!({"locked_fields":["enabled"]});
        assert_eq!(workers(&locked)[0].operation, "");
    }
    #[test]
    fn filenames_are_not_query_parameters() {
        let r = file(&json!({"name":"A + B","path":"GIT/A + B","size":2048}));
        assert_eq!(r.key, "GIT/A + B");
        assert_eq!(r.subtitle, "2.0 KiB");
    }
}
