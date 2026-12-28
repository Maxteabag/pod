//! Whose judgement the front desk has, and how it is asked.
//!
//! It is the agent's own: a copy of its session, on its model, effort and provider
//! ([`clarp_actor::fork::reading`]). A tool whose sessions cannot be copied is asked in a new one,
//! which is given the chat and the running turn.

use std::path::PathBuf;
use std::time::Duration;

use clarp_backend::Reading;
use serde_json::{Value, json};

use crate::edge::App;
use crate::fleet::Member;
use crate::once::{self, Unanswered};

use super::patience::{patience, until_it_answers};
use super::snapshot::{Snapshot, collect_snapshot};

const SYSTEM_PROMPT: &str = include_str!("prompt.md");
/// How long one answer may take. The agent's own model may think, and may look into a file.
const WITHIN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// A copy of the agent's session.
    Copy,
    /// The agent's own tool, in a session that knows only what it is given.
    Fresh,
    /// The same, of a tool that has no copies to ask.
    Apart,
}

/// Who is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Reader {
    by: By,
    pub(super) backend: String,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

fn set(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl Reader {
    pub(super) fn of(member: &Member) -> Self {
        let record = &member.record;
        let backend = clarp_backend::canonical_id(&record.backend).to_owned();
        let tool = clarp_backend::by_id(&backend);
        let has_session = member.agent.view().status.backend_session.is_some();
        let by = match tool {
            Some(tool) if !tool.supports_conversation_fork() => By::Apart,
            Some(tool) if tool.native_session_fork() && has_session => By::Copy,
            _ => By::Fresh,
        };
        Self {
            by,
            backend,
            model: set(&record.model),
            effort: set(&record.effort),
        }
    }

    /// Asks, and answers what was said with what it was said about. `Err`: nobody answered.
    pub(super) async fn ask(
        &mut self,
        app: &App,
        member: &Member,
        question: &Question<'_>,
    ) -> Result<(String, Snapshot), String> {
        loop {
            let view = member.agent.view();
            let snapshot = collect_snapshot(
                member,
                &view.status,
                self.by == By::Copy,
                question.about_files,
                app.clock.now_ms(),
            )
            .await;
            let asked = question.told(&snapshot);
            match self.answer(app, member, asked, question.schema).await {
                Ok(said) => return Ok((said, snapshot)),
                // Its session cannot be copied just now. What it would have known is given.
                Err(why) if self.by == By::Copy && why != Unanswered::TimedOut => {
                    eprintln!(
                        "clarp-host: a copy of session {} did not answer for the front desk: {}",
                        member.record.session,
                        why.words()
                    );
                    self.by = By::Fresh;
                }
                Err(why) => return Err(why.words()),
            }
        }
    }

    async fn answer(
        &self,
        app: &App,
        member: &Member,
        asked: String,
        schema: &str,
    ) -> Result<String, Unanswered> {
        let not_started = Unanswered::NotStarted;
        if self.by == By::Apart {
            let reading = Reading {
                instructions: SYSTEM_PROMPT.to_owned(),
                asked,
                schema: schema.to_owned(),
                model: self.model.clone(),
                effort: self.effort.clone(),
                read_dir: Some(PathBuf::from(&member.record.cwd)),
            };
            return once::read_on(app, &self.backend, &reading, WITHIN).await;
        }
        crate::fleet::admitted(&member.record.binding()).map_err(not_started)?;
        if let Some(why) = crate::tool_check::missing(&self.backend) {
            return Err(not_started(why));
        }
        let prompt = format!(
            "<system-reminder>\n{SYSTEM_PROMPT}\n</system-reminder>\n\n{asked}\n\nAnswer with one \
             JSON object of this schema and nothing else: {schema}"
        );
        let of_session = self.by == By::Copy;
        let copy = until_it_answers(patience(), || {
            member.agent.front_desk_reading(prompt.clone(), of_session)
        })
        .await
        .map_err(|why| not_started(why.0))?
        .ok_or_else(|| Unanswered::NoSuchTool(self.backend.clone()))?;
        once::ask_copy(app, &self.backend, copy, &prompt, WITHIN).await
    }
}

/// What the front desk is asked, beside how things stand.
pub(super) struct Question<'a> {
    pub(super) incoming: Value,
    /// What it chose before that could not be carried out, and why.
    pub(super) not_carried_out: &'a [String],
    pub(super) schema: &'a str,
    /// It may turn on what stands in the files.
    pub(super) about_files: bool,
}

impl Question<'_> {
    fn told(&self, snapshot: &Snapshot) -> String {
        let mut told = json!({"incoming": self.incoming, "snapshot": snapshot});
        if !self.not_carried_out.is_empty() {
            told["not_carried_out"] = json!(self.not_carried_out);
        }
        told.to_string()
    }
}
