//! What a model found out while the user spoke, for whoever answers them.
//!
//! A receipt is written by the code that did the work, never from what a model says it did.
//! Nothing is left out for being old: the words may have changed since, so each finding says
//! which words it was made for, and the one who reads it judges whether it still applies.
use super::inspector::Check;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Running,
    Completed,
    Failed,
}

/// One thing that was looked up.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Receipt {
    pub id: String,
    /// The number of the words it was looked up for.
    pub revision: u64,
    pub kind: String,
    pub argument: String,
    /// The receipt of the work it is a part of.
    pub parent: Option<String>,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub status: Status,
    /// What was found, or why nothing was.
    pub result: String,
}

/// What a model made of the words and its receipts.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Reading {
    /// The number of the words it read.
    pub revision: u64,
    pub notes: String,
    /// An answer it proposes.
    pub draft: String,
    /// The receipts it rests on.
    pub cite: Vec<String>,
}

/// A time the model was asked, and the number of the words it was asked about.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct Checked {
    pub revision: u64,
    #[serde(flatten)]
    pub check: Check,
}

#[derive(Default)]
pub(crate) struct Brief {
    pub checks: Vec<Checked>,
    pub receipts: Vec<Receipt>,
    /// The newest.
    pub reading: Option<Reading>,
}

impl Brief {
    /// Writes down that something is being looked up, and gives its receipt's id.
    pub fn start(
        &mut self,
        now_ms: i64,
        revision: u64,
        (kind, argument): (&str, &str),
        parent: Option<&str>,
    ) -> String {
        let id = format!("rcp_{}", crate::ids::hex(16));
        self.receipts.push(Receipt {
            id: id.clone(),
            revision,
            kind: kind.to_owned(),
            argument: argument.to_owned(),
            parent: parent.map(str::to_owned),
            started_ms: now_ms,
            finished_ms: None,
            status: Status::Running,
            result: String::new(),
        });
        id
    }

    /// Writes down what came of it. What was finished before stays as it was.
    pub fn finish(&mut self, now_ms: i64, id: &str, result: Result<String, String>) {
        let running = |receipt: &&mut Receipt| receipt.id == id && receipt.finished_ms.is_none();
        if let Some(receipt) = self.receipts.iter_mut().find(running) {
            receipt.finished_ms = Some(now_ms);
            (receipt.status, receipt.result) = match result {
                Ok(found) => (Status::Completed, found),
                Err(why) => (Status::Failed, why),
            };
        }
    }

    /// All that is known now, for one who answers the words numbered `revision`. Later work does
    /// not change it.
    pub fn snapshot(&self, revision: u64) -> Value {
        json!({"revision": revision, "reading": self.reading, "receipts": self.receipts})
    }
}
