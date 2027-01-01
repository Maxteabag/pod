//! What the actor observed of a background command, and the job record that makes of it.
use super::*;

/// The observer alone uses this command. It is never decoded from a worker
/// request. The job book owns the resulting record just like a registered job.
pub enum Observation<'a> {
    Evidence {
        native: &'a str,
        bound_at: i64,
        action: &'a Evidence,
    },
    Reconcile {
        ended: bool,
    },
    Exit {
        turn: &'a str,
    },
    Found,
    Alone,
    Lost,
    Ending {
        by: EndedBy,
    },
    Age {
        protected: bool,
    },
}

impl From<&crate::jobs::Job> for Task {
    fn from(job: &crate::jobs::Job) -> Self {
        Self {
            title: job.title.clone(),
            status: job.status,
            started_at: job.started_at_ms,
            updated_at: job.updated_at_ms,
            terminal_at: job.terminal_at_ms,
            terminal_reason: job.terminal_reason.clone(),
            progress_text: job.progress_text.clone(),
            metadata: job.metadata.clone(),
        }
    }
}

impl crate::jobs::JobBook {
    pub fn provider_observation(
        &self,
        id: &str,
        pending: &[crate::jobs::JobRecord],
        command: Observation<'_>,
        now: i64,
        revision: impl FnOnce() -> u64,
    ) -> Option<crate::jobs::JobRecord> {
        use crate::jobs::{DEFAULT_HEARTBEAT_TIMEOUT_MS, Job, JobRecord, Worker};
        if !id.starts_with("claude-task:") {
            return None;
        }
        let before = pending
            .iter()
            .rev()
            .find(|r| r.job.id == id)
            .map(|r| &r.job)
            .or_else(|| self.get(id));
        if before.is_some_and(|j| !j.provider_owned()) {
            return None;
        }
        let mut task = before.map(Task::from);
        let timeline = match command {
            Observation::Evidence {
                native,
                bound_at,
                action,
            } => observe(&mut task, native, bound_at, action, now),
            Observation::Reconcile { ended } => task.as_mut()?.reconcile(ended, now),
            Observation::Exit { turn } => task.as_mut()?.close_turn(turn, now),
            Observation::Found => task.as_mut()?.find(now),
            Observation::Ending { by } => task.as_mut()?.ask_to_end(by, now),
            Observation::Alone => task.as_mut()?.run_alone(now),
            Observation::Lost => task.as_mut()?.lose(now),
            Observation::Age { protected } => task.as_mut()?.expire(protected, now),
        };
        let task = task?;
        if !timeline && before.is_some_and(|j| j.metadata == task.metadata) {
            return None;
        }
        let at = task.updated_at;
        let note = if timeline {
            task.progress_text.clone()
        } else {
            String::new()
        };
        let job = Job {
            id: id.into(),
            kind: "provider-task".into(),
            title: task.title,
            detail: String::new(),
            status: task.status,
            generation: 1,
            revision: if timeline {
                revision()
            } else {
                before?.revision
            },
            started_at_ms: task.started_at,
            updated_at_ms: at,
            heartbeat_at_ms: None,
            heartbeat_timeout_ms: DEFAULT_HEARTBEAT_TIMEOUT_MS,
            heartbeat_source: "provider_event".into(),
            worker: Worker::none(),
            terminal_at_ms: task.terminal_at,
            terminal_reason: task.terminal_reason,
            cancelled_at_ms: task
                .terminal_at
                .filter(|_| task.status == crate::jobs::JobStatus::Cancelled),
            progress_text: task.progress_text,
            progress_at_ms: Some(at),
            log_path: String::new(),
            worker_cwd: String::new(),
            started_trace_id: String::new(),
            metadata: task.metadata,
        };
        Some(JobRecord {
            job,
            at_ms: at,
            note,
            timeline,
        })
    }
}
