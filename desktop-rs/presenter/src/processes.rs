//! Pure headless presenter for Background Processes & Helper Agents.

use clarp_core::json::{self, Object};
use clarp_core::{time_format, tr};
use serde_json::Value;

use crate::ports::{Presenter, ProcessesDataPort};

// i18n-screen: processes

/// Log lines the output viewer shows at once.
pub const OUTPUT_LINES: usize = 18;

/// What a stop confirmation targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessTarget {
    Job {
        id: String,
        title: String,
        generation: Option<i64>,
    },
    Helper {
        session: String,
        name: String,
    },
}

/// One row of the processes list, jobs before helpers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessRow {
    Job(String),
    Helper(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessJobVm {
    pub id: String,
    pub title: String,
    pub detail: String,
    /// How long it has run ("5 min"), for the page that shows one job.
    pub elapsed: String,
    /// "No sign for 4 min" once a running job is late; empty while healthy.
    pub silence: String,
    pub sub_agent: bool,
    pub can_stop: bool,
    pub outcome: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessHelperVm {
    pub session: String,
    pub name: String,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessOutputVm {
    pub title: String,
    pub status: String,
    pub progress: String,
    pub lines: Vec<String>,
    pub back: usize,
    pub note: String,
    pub outcome: String,
    pub owner: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessesListVm {
    pub jobs: Vec<ProcessJobVm>,
    pub helpers: Vec<ProcessHelperVm>,
    pub name: String,
    pub empty: String,
    pub rows: Vec<ProcessRow>,
}

/// Stateless presenter projecting [`ProcessesListVm`] from a [`ProcessesDataPort`].
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessesPresenter;

impl<'a, P: ProcessesDataPort + ?Sized> Presenter<(&'a P, &'a str, i64), ProcessesListVm>
    for ProcessesPresenter
{
    fn project(&self, (port, session, now_ms): (&'a P, &'a str, i64)) -> ProcessesListVm {
        project_processes_list(port, session, now_ms)
    }
}

fn text(object: &Object, key: &str) -> String {
    json::js_string(object.get(key))
}

pub fn is_active_job(status: &str) -> bool {
    matches!(status, "queued" | "running" | "active")
}

pub fn is_stoppable_job(job: &Object) -> bool {
    is_active_job(&text(job, "status")) && job.get("can_cancel") != Some(&Value::Bool(false))
}

pub fn job_title(job: &Object) -> String {
    let title = text(job, "title");
    if !title.trim().is_empty() {
        return title;
    }
    if text(job, "kind") == "sub-agent" {
        // i18n: chat list and processes, title of a helper agent that has none of its own (noun)
        tr!("Helper")
    } else {
        // i18n: chat list and processes, title of a background job that has none of its own (noun)
        tr!("Background job")
    }
}

/// A job's status in plain words (the Host's own word for one this app does not know).
pub fn status_word(status: &str) -> String {
    match status {
        // i18n: processes, a job's status (lowercase, a timer may follow)
        "running" => tr!("job status" => "running"),
        // i18n: processes, a job's status: waiting to start (lowercase)
        "queued" => tr!("job status" => "queued"),
        // i18n: processes, a job's status (lowercase, a timer may follow)
        "active" => tr!("job status" => "active"),
        // i18n: processes, a job's status: finished (lowercase)
        "completed" => tr!("job status" => "completed"),
        // i18n: processes, a job's status (lowercase)
        "failed" => tr!("job status" => "failed"),
        // i18n: processes, a job's status (lowercase)
        "cancelled" => tr!("job status" => "cancelled"),
        // i18n: processes, a job's status: ended by force (lowercase)
        "killed" => tr!("job status" => "killed"),
        // i18n: processes, a job's status the computer does not give (lowercase)
        "" | "unknown" => tr!("job status" => "unknown"),
        other => other.to_owned(),
    }
}

/// A running job says something at least this often; after that it is late.
const LATE_MS: i64 = 3 * 60_000;

/// "No sign for 4 min" when a running job has gone quiet, else empty.
pub fn job_silence(job: &Object, now: i64) -> String {
    let heartbeat = json::integer(job, "heartbeat_at");
    let quiet = now - heartbeat;
    if heartbeat <= 0 || quiet < LATE_MS || !is_active_job(&text(job, "status")) {
        return String::new();
    }
    // i18n: processes, a running job has not reported for a while; {} is a length of time ("4 min")
    tr!("No sign for {}", time_format::spoken_duration(quiet))
}

/// "Running for 3 min", with "no sign for 4 min" once it is late, or
/// "Cancelled after 14 min".
pub fn job_timing(job: &Object, now: i64) -> String {
    let status = text(job, "status");
    let started = json::integer(job, "started_at");
    let word = clarp_core::text::sentence_case(&status_word(&status));
    if started <= 0 || status == "queued" {
        return word;
    }
    if !is_active_job(&status) {
        let end = json::integer(job, "finished_at")
            .max(json::integer(job, "updated_at"))
            .max(started);
        // i18n: processes, a finished job's status and how long it ran; {0} the status ("Cancelled"), {1} the time ("14 min")
        return tr!("{0} after {1}", word, time_format::spoken_duration(end - started));
    }
    // i18n: processes, how long a job has run; {} is a length of time ("5 min")
    let running = tr!("Running for {}", time_format::spoken_duration(now - started));
    match job_silence(job, now) {
        silence if silence.is_empty() => running,
        silence => format!("{running}{}{}", clarp_core::text::list_comma(), clarp_core::text::lower_first(&silence)),
    }
}

/// Human-readable reason why a job's log is unavailable.
pub fn log_unavailable_message(reason: &str) -> String {
    match reason {
        // i18n: process output: the job has no log to show
        "no_log" => tr!("This process didn't register a log."),
        // i18n: process output: the log is in a folder Clarp is not allowed to read
        "outside_allowed_roots" | "not_absolute" => tr!("Its log is outside the folders Pod may read."),
        // i18n: process output: the log file was deleted
        "missing" => tr!("Its log file is gone."),
        // i18n: process output: this device is not allowed to read logs
        "forbidden" => tr!("This device may not read process logs."),
        // i18n: process output: the log cannot be read
        "not_a_regular_file" | "unreadable" => tr!("Its log can't be read."),
        // i18n: process output: no log, and no reason this app knows
        _ => tr!("It has no log to show."),
    }
}

/// The lines of `log` that show, `back` lines up from the newest, and how far back it can go.
pub fn tail_log(log: &str, back: usize) -> (Vec<String>, usize) {
    let lines: Vec<&str> = log.trim_end_matches('\n').lines().collect();
    let most = lines.len().saturating_sub(OUTPUT_LINES);
    let back = back.min(most);
    let end = lines.len() - back;
    (
        lines[end.saturating_sub(OUTPUT_LINES)..end]
            .iter()
            .map(|l| l.replace('\t', "    "))
            .collect(),
        most,
    )
}

/// Looks up a job from the listed background jobs or from its fetched detail.
pub fn listed_job(port: &(impl ProcessesDataPort + ?Sized), id: &str) -> Option<Object> {
    port.background_jobs()
        .iter()
        .filter_map(Value::as_object)
        .find(|j| text(j, "job_id") == id)
        .cloned()
        .or_else(|| {
            port.job_detail(id)
                .and_then(|d| d.as_ref().ok())
                .map(|d| json::object(d, "job"))
                .filter(|j| !j.is_empty())
        })
}

pub fn project_job_row(
    port: &(impl ProcessesDataPort + ?Sized),
    job: &Object,
    now: i64,
    all: bool,
) -> ProcessJobVm {
    let id = text(job, "job_id");
    let sub_agent = text(job, "kind") == "sub-agent";
    let status = text(job, "status");
    let owner = if all {
        port.chat_name(&text(job, "session"))
    } else {
        String::new()
    };
    // A job that runs has a spinner and its time; only another state is named.
    let state = if status == "queued" || (all && !status.is_empty() && !is_active_job(&status)) {
        status_word(&status)
    } else {
        String::new()
    };
    let detail: Vec<String> = [owner, state, text(job, "detail")]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    let started = json::integer(job, "started_at");
    ProcessJobVm {
        title: job_title(job),
        detail: detail.join(clarp_core::text::list_comma()),
        elapsed: if started > 0 && is_active_job(&status) {
            time_format::spoken_duration(now - started)
        } else {
            String::new()
        },
        silence: job_silence(job, now),
        sub_agent,
        can_stop: is_stoppable_job(job),
        outcome: port.job_outcome(&id).to_owned(),
        id,
    }
}

/// Projects the processes list (all jobs when `session` is empty, or one agent's jobs + helpers).
pub fn project_processes_list(
    port: &(impl ProcessesDataPort + ?Sized),
    session: &str,
    now_ms: i64,
) -> ProcessesListVm {
    let (jobs, helpers, name, empty) = if session.is_empty() {
        let jobs: Vec<ProcessJobVm> = port
            .background_jobs()
            .iter()
            .filter_map(Value::as_object)
            .map(|j| project_job_row(port, j, now_ms, true))
            .collect();
        // i18n: processes panel, empty state of all background jobs
        let empty = if jobs.is_empty() {
            // i18n: Running processes, empty state when no background jobs are present
            tr!("No background jobs.")
        } else {
            String::new()
        };
        // i18n: processes panel title when it lists every agent's jobs
        (jobs, Vec::new(), tr!("Background jobs"), empty)
    } else {
        let processes = port.agent_processes(session).unwrap_or_default();
        let jobs: Vec<ProcessJobVm> = json::array(&processes, "jobs")
            .iter()
            .filter_map(Value::as_object)
            .map(|row| {
                let id = text(row, "jobId");
                let job = listed_job(port, &id).unwrap_or_else(|| row.clone());
                project_job_row(port, &job, now_ms, false)
            })
            .collect();
        let helpers: Vec<ProcessHelperVm> = json::array(&processes, "helpers")
            .iter()
            .filter_map(Value::as_object)
            .map(|helper| {
                let status = text(helper, "statusText");
                ProcessHelperVm {
                    session: text(helper, "session"),
                    name: text(helper, "name"),
                    // i18n: processes panel, a helper agent's row detail (noun, lowercase); its status may follow after a comma
                    detail: if status.is_empty() {
                        // i18n: Running processes, secondary label identifying a supporting agent
                        tr!("helper")
                    } else {
                        // i18n: Running processes, secondary label identifying a supporting agent alongside its status
                        format!("{}, {status}", tr!("helper"))
                    },
                }
            })
            .collect();
        let count = |key: &str| json::integer(&processes, key).max(0) as usize;
        let unlisted = count("jobCount").saturating_sub(jobs.len())
            + count("runningChildren").saturating_sub(helpers.len());
        let empty = if jobs.is_empty() && helpers.is_empty() && unlisted == 0 {
            // i18n: processes panel, empty state of an agent with no jobs or helpers
            tr!("Nothing running.")
        } else if unlisted > 0 {
            // i18n: processes panel: jobs the computer counts but has not listed yet; {n} is how many
            tr!("{n} more, details not loaded yet."
                | "{n} more, details not loaded yet." % unlisted)
        } else {
            String::new()
        };
        (jobs, helpers, port.chat_name(session), empty)
    };
    let rows: Vec<ProcessRow> = jobs
        .iter()
        .map(|j| ProcessRow::Job(j.id.clone()))
        .chain(helpers.iter().map(|h| ProcessRow::Helper(h.session.clone())))
        .collect();
    ProcessesListVm {
        jobs,
        helpers,
        name,
        empty,
        rows,
    }
}

/// Projects the output viewer for `job_id`.
pub fn project_process_output(
    port: &(impl ProcessesDataPort + ?Sized),
    job_id: &str,
    back: usize,
    now_ms: i64,
) -> ProcessOutputVm {
    let job = listed_job(port, job_id);
    let detail = port.job_detail(job_id);
    let log = detail
        .and_then(|d| d.as_ref().ok())
        .map(|d| json::object(d, "log"))
        .unwrap_or_default();
    let (lines, most) = tail_log(&text(&log, "text"), back);
    let clamped_back = back.min(most);
    let note = match detail {
        // i18n: process output, while the job's log is read
        None => tr!("Reading its output…"),
        // i18n: process output: the job's log could not be read; {} is the reason, a sentence
        Some(Err(error)) => tr!("Couldn't read its output: {}", error),
        // i18n: process output: the job has written nothing yet
        Some(Ok(_)) if json::boolean(&log, "available") && lines.is_empty() => {
            // i18n: Running processes, placeholder when the selected job has produced no log lines
            tr!("Its log is empty so far.")
        }
        Some(Ok(_)) if json::boolean(&log, "available") => String::new(),
        Some(Ok(_)) => log_unavailable_message(&text(&log, "reason")),
    };
    let progress = detail
        .and_then(|d| d.as_ref().ok())
        .map(|d| text(&json::object(d, "progress"), "text"))
        .unwrap_or_default();
    ProcessOutputVm {
        // i18n: chat list and processes, title of a background job that has none of its own (noun)
        title: job
            .as_ref()
            .map(job_title)
            // i18n: Running processes, fallback title for an unnamed background job
            .unwrap_or_else(|| tr!("Background job")),
        status: job.as_ref().map(|j| job_timing(j, now_ms)).unwrap_or_default(),
        progress,
        lines,
        back: clamped_back,
        note,
        outcome: port.job_outcome(job_id).to_owned(),
        owner: job
            .as_ref()
            .map(|j| port.chat_name(&text(j, "session")))
            .unwrap_or_default(),
    }
}

/// Formats the confirmation prompt for stopping a job or helper.
pub fn confirm_stop_message(target: Option<&ProcessTarget>) -> String {
    match target {
        // i18n: processes panel, confirmation before stopping a job; {} is the job's title
        Some(ProcessTarget::Job { title, .. }) => {
            // i18n: Running processes, confirmation before the named job is stopped
            tr!("Stop {}? The work it has not finished is lost.", title)
        }
        // i18n: processes panel, confirmation before stopping a helper agent; {} is its name
        Some(ProcessTarget::Helper { name, .. }) => {
            // i18n: Running processes, confirmation that the named agent will stop working but its conversation remains
            tr!("Stop {}? Its current turn ends; the chat stays.", name)
        }
        None => String::new(),
    }
}

/// Projects shortcut bar pairs for the processes panel.
pub fn processes_shortcut_hints(output: bool, confirm: bool) -> Vec<(&'static str, String)> {
    if confirm {
        vec![
            // i18n: shortcut bar label: stops the job (imperative verb)
            ("Y", tr!("verb" => "Stop")),
            // i18n: shortcut bar label: leaves the job running (imperative)
            ("N", tr!("Keep running")),
        ]
    } else if output {
        vec![
            // i18n: shortcut bar label: scrolls the log (imperative verb)
            ("J/K", tr!("verb" => "Scroll")),
            // i18n: shortcut bar label: jumps to the newest log lines (adjective used as a short hint)
            ("End", tr!("Latest")),
            // i18n: shortcut bar label: stops the job (imperative verb)
            ("X", tr!("verb" => "Stop")),
            // i18n: shortcut bar label: opens the job's chat (noun)
            ("C", tr!("Chat")),
            // i18n: shortcut bar label: Esc goes back (imperative)
            ("Esc", tr!("verb" => "Back")),
        ]
    } else {
        vec![
            // i18n: shortcut bar label: moves the selection (imperative verb)
            ("J/K", tr!("verb" => "Move")),
            // i18n: shortcut bar label: opens the selected item (imperative verb)
            ("Enter", tr!("verb" => "Open")),
            // i18n: shortcut bar label: stops the job (imperative verb)
            ("X", tr!("verb" => "Stop")),
            // i18n: shortcut bar label: Esc closes the panel (imperative verb)
            ("Esc", tr!("verb" => "Close")),
        ]
    }
}
