//! Active Host workspace projections. Identities and revisions stay with the displayed rows.
use chrono::{DateTime, Local};
use clarp_core::tr;
use serde_json::{Value, json};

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
}
pub type Line = (String, String, String);
pub fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
pub fn array<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v[k].as_array().into_iter().flatten()
}
fn stamp(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|d| d.with_timezone(&Local).format("%d %b %H:%M").to_string())
        .unwrap_or_default()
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

pub fn goal(session: &str, v: &Value) -> Option<Row> {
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
    if status == "Blocked" && !field(c, "reason").is_empty() {
        checkpoint = join(&[field(c, "reason"), &checkpoint]);
    }
    Some(Row {
        key: key.into(),
        session: session.into(),
        subtitle: session.into(),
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
            .map(|t| tr!("Continues {}", stamp(t)))
            .unwrap_or_default(),
        progress: done as f32 / total.max(1) as f32,
        // i18n: Goals, finished steps of a plan, for example "2 of 5 steps"
        meta: tr!("{0} of {1} steps", done, total),
        first: array(g, "criteria")
            .map(|x| {
                let proof = field(x, "evidence");
                let (marker, note) = if x["waived"].is_object() {
                    // i18n: Goals, a criterion the user dropped; {} is the reason
                    ("–", tr!("Waived: {}", field(&x["waived"], "reason")))
                } else if proof.is_empty() {
                    ("○", String::new())
                } else {
                    (DONE, proof.into())
                };
                (field(x, "text").into(), note, marker.into())
            })
            .collect(),
        second: array(v, "items")
            .enumerate()
            .map(|(i, x)| {
                let marker = match field(x, "status") {
                    "completed" | "done" => DONE.into(),
                    "in_progress" => "→".into(),
                    _ => (i + 1).to_string(),
                };
                (
                    field(x, "title").into(),
                    join(&[&field(x, "status").replace('_', " "), field(x, "detail")]),
                    marker,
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

fn cadence(seconds: u64) -> String {
    match seconds {
        0 => String::new(),
        // i18n: Janitors, how often one runs, in hours
        n if n.is_multiple_of(3600) => tr!("Every {} h", n / 3600),
        // i18n: Janitors, how often one runs, in minutes
        n if n.is_multiple_of(60) => tr!("Every {} min", n / 60),
        // i18n: Janitors, how often one runs, in seconds
        n => tr!("Every {} s", n),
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
            let hook = field(cfg, "hook").replace('_', " ");
            let cadence = if hook == "interval" {
                cadence(cfg["interval_seconds"].as_u64().unwrap_or_default())
            } else {
                hook
            };
            let logs: Vec<_> = array(j, "run_log")
                .map(|log| {
                    let t = stamp(log["timestamp_ms"].as_i64().unwrap_or_default());
                    (
                        join(&[field(log, "outcome"), &t]),
                        field(log, "reason").into(),
                        "·".into(),
                    )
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
                    .map(|l| l.0.clone())
                    // i18n: Janitors, one that has not run
                    .unwrap_or_else(|| tr!("No runs yet")),
                first: vec![(cadence, field(&j["hook"], "description").into(), "↻".into())],
                second: logs,
                ..Default::default()
            }
        })
        .collect()
}

pub fn janitor(v: &Value) -> Row {
    let session = field(v, "session");
    let active = v["enabled"] == true;
    let triggers: Vec<Line> = array(v, "attachments")
        .map(|a| {
            let cfg = &a["config"];
            let cadence = cfg["interval_seconds"]
                .as_u64()
                .map(cadence)
                .unwrap_or_default();
            let next = a["next_run_at"]
                .as_i64()
                // i18n: Janitors, when it runs again; {} is a date and time
                .map(|t| tr!("Next run: {}", stamp(t)))
                .unwrap_or_default();
            (
                join(&[
                    field(a, "trigger_id"),
                    field(cfg, "cron"),
                    field(cfg, "timezone"),
                    &cadence,
                ]),
                join(&[
                    &if a["enabled"] == true {
                        tr!("Enabled")
                    } else {
                        state_label("Paused")
                    },
                    &next,
                ]),
                "↻".into(),
            )
        })
        .collect();
    Row {
        key: session.into(),
        session: session.into(),
        title: field(v, "name").into(),
        kind: "janitor",
        subtitle: triggers
            .iter()
            .map(|t| t.0.as_str())
            .collect::<Vec<_>>()
            .join(clarp_core::text::list_comma()),
        summary: join(&[
            field(v, "model"),
            field(v, "health"),
            field(v, "last_error"),
        ]),
        status: if active { "Active" } else { "Paused" }.into(),
        tone: if !field(v, "last_error").is_empty() {
            "bad"
        } else if active {
            "good"
        } else {
            "quiet"
        }
        .into(),
        meta: v["last_run_at"]
            .as_i64()
            // i18n: Janitors, when it last ran; {} is a date and time
            .map(|t| tr!("Last run: {}", stamp(t)))
            // i18n: Janitors, one that has not run
            .unwrap_or_else(|| tr!("No runs yet")),
        operation: if active { "Pause" } else { "Resume" },
        revision: v["revision"].as_u64(),
        first: triggers,
        ..Default::default()
    }
}
pub fn runs(v: &Value) -> Vec<Line> {
    array(v, "runs")
        .map(|r| {
            let time = r["finished_at"]
                .as_i64()
                .or_else(|| r["created_at"].as_i64())
                .map(stamp)
                .unwrap_or_default();
            let outcome = join(&[field(r, "status"), field(r, "outcome"), &time]);
            let log = array(r, "results")
                .map(|effect| {
                    join(&[
                        field(effect, "target_session"),
                        field(effect, "outcome"),
                        field(effect, "reason"),
                    ])
                })
                .collect::<Vec<_>>()
                .join("\n");
            (
                outcome,
                join(&[field(r, "error"), &log, field(r, "run_id")]),
                if field(r, "error").is_empty() {
                    "·"
                } else {
                    "!"
                }
                .into(),
            )
        })
        .collect()
}
pub fn file(v: &Value) -> Row {
    let dir = v["is_directory"] == true;
    let n = v["size"].as_u64().unwrap_or_default();
    let size = if dir {
        tr!("Folder")
    } else if n >= 1048576 {
        format!("{:.1} MiB", n as f64 / 1048576.)
    } else if n >= 1024 {
        format!("{:.1} KiB", n as f64 / 1024.)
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
        let r = goal("a", &v).unwrap();
        assert!(r.matches("Blocked", "a"));
        assert_eq!(r.progress, 0.5);
        assert_eq!(r.first[0].2, DONE);
        let (_, body) = r.change().unwrap();
        assert_eq!(body["revision"], 4);
        assert_eq!(body["action"], "resume");
        assert!(goal("a", &json!({"plan_id":"legacy"})).is_none());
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
        assert_eq!(worker.subtitle, "Intentions, Every 30 min");
        assert!(worker.change().is_none() && worker.session.is_empty());
        assert!(worker.second[0].1.contains("unchanged"));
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
