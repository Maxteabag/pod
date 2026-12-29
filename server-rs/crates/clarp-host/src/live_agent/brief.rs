//! Receipts come from execution, never from the model's description of a tool.
//! An older result remains inspectable. Only a fresh reading can cite it again.
use super::inspector::Check;
use clarp_ports::clock::{Clock, SystemClock};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub id: String,
    pub revision: u64,
    pub kind: &'static str,
    pub argument: String,
    pub parent: Option<String>,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub status: &'static str,
    pub result: String,
}

#[derive(Default)]
pub(crate) struct Brief {
    pub checks: Vec<(u64, Check)>,
    pub receipts: Vec<Receipt>,
    pub reading: Option<Reading>,
}

pub(crate) struct Reading {
    pub revision: u64,
    pub notes: String,
    pub draft: String,
    pub cite: Vec<String>,
}

impl Brief {
    pub fn start(
        &mut self,
        revision: u64,
        kind: &'static str,
        argument: &str,
        parent: Option<&str>,
    ) -> String {
        let id = crate::ids::hex(16);
        self.receipts.push(Receipt {
            id: id.clone(),
            revision,
            kind,
            argument: argument.into(),
            parent: parent.map(str::to_owned),
            started_ms: SystemClock.now_ms(),
            finished_ms: None,
            status: "running",
            result: String::new(),
        });
        id
    }

    pub fn finish(&mut self, id: &str, result: Result<String, String>) {
        if let Some(r) = self
            .receipts
            .iter_mut()
            .find(|r| r.id == id && r.finished_ms.is_none())
        {
            r.finished_ms = Some(SystemClock.now_ms());
            (r.status, r.result) = match result {
                Ok(value) => ("completed", value),
                Err(error) => ("failed", error),
            };
        }
    }

    pub fn snapshot(&self, revision: u64) -> Value {
        let current = self.reading.as_ref().filter(|x| x.revision == revision);
        let mut pending = Vec::new();
        let mut receipts = Vec::new();
        for r in &self.receipts {
            if r.revision != revision && !current.is_some_and(|x| x.cite.contains(&r.id)) {
                continue;
            }
            if r.status == "completed" {
                receipts.push(r);
            }
            if r.kind == "delegate" && r.status == "running" {
                pending.push(&r.id);
            }
        }
        json!({"revision":revision,"notes":current.map(|x|&x.notes),"draft":current.map(|x|&x.draft),"receipts":receipts,"pending":pending})
    }
}

/// Minutes and seconds into the recording.
pub(crate) fn at(ms: Option<u64>) -> Option<String> {
    ms.map(|ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60))
}

/// The common model view of settled speech, the current hypothesis, and the
/// work already attempted. Each adapter supplies its native receipts.
pub(crate) fn input(segments: &[super::inspector::Segment], unsettled: &str, done: Value) -> Value {
    let stream: Vec<Value> = segments
        .iter()
        .map(|segment| {
            json!({
                "segment": segment.seq, "at": at(segment.start_ms),
                "speaker": segment.speaker, "text": segment.text,
            })
        })
        .collect();
    json!({"stream":stream,"unsettled":unsettled,"done":done})
}
