//! A tool that is shown what an agent and its user said, held to reading.
//!
//! One that has no way of only reading is not asked at all, where [`super::read`] would ask it as
//! for any question and leave it its tools. An agent bound to a provider of its own is read there
//! and nowhere else.

use std::fs::File;
use std::sync::Arc;
use std::time::Duration;

use clarp_backend::{Backend, Reading};

use super::{Open, Unanswered, read_answer};
use crate::edge::App;
use crate::fleet::AgentBinding;

/// The tool of an agent bound to a provider of its own, where the binding can still be used.
pub(super) async fn bound(binding: AgentBinding) -> Result<Arc<dyn Backend>, Unanswered> {
    tokio::task::spawn_blocking(move || {
        binding.admits()?;
        Ok::<_, String>(match binding {
            AgentBinding::Codex(own) => clarp_backend::codex_bound(own),
            AgentBinding::Agy(own) => clarp_backend::agy_acp_bound(own),
        })
    })
    .await
    .map_err(|error| Unanswered::NotStarted(error.to_string()))?
    .map_err(Unanswered::NotStarted)
}

/// Keeps this Host's sign-in of a tool from being changed while it is used.
pub(super) async fn held(app: &App, login: Option<&str>) -> Result<Option<File>, Unanswered> {
    let Some(tool) = login else {
        return Ok(None);
    };
    crate::pool::Service::use_login(app, tool)
        .await
        .map_err(|_| Unanswered::NotStarted("The login lock is unavailable".into()))
}

pub(crate) struct Reader {
    tool: Arc<dyn Backend>,
    name: String,
    bound: bool,
}

impl Reader {
    /// The tool of this name, on this binding where there is one.
    pub async fn of(name: &str, binding: Option<AgentBinding>) -> Result<Self, Unanswered> {
        let none = || Unanswered::NoSuchTool(name.to_string());
        let is_bound = binding.is_some();
        let tool = match binding {
            Some(binding) => bound(binding).await?,
            None => clarp_backend::by_id(name).ok_or_else(none)?,
        };
        tool.reads_only().ok_or_else(none)?;
        Ok(Self {
            tool,
            name: name.to_string(),
            bound: is_bound,
        })
    }

    /// One whose program is a test's own.
    #[cfg(test)]
    pub fn with(tool: Arc<dyn Backend>) -> Option<Self> {
        tool.reads_only()?;
        Some(Self {
            name: tool.id().to_string(),
            bound: true,
            tool,
        })
    }

    /// Whether it has nothing at all to act with, not even a search of its own.
    pub fn is_bare(&self) -> bool {
        self.tool.reads_bare()
    }

    pub(crate) fn host_reads_pages(&self) -> bool {
        self.tool.host_reads_pages()
    }

    /// Whether the tool was no longer there to be asked, or ended without a word.
    pub fn is_gone(why: &Unanswered) -> bool {
        matches!(why, Unanswered::NoAnswer(why) if why.starts_with(super::open::GONE))
    }

    fn login(&self) -> Option<&str> {
        (!self.bound).then_some(self.name.as_str())
    }

    /// Whether it has what it was told before in mind, where it is kept.
    pub fn remembers(&self) -> bool {
        self.tool.remembers()
    }

    /// Starts it to read on. `None` for one that starts for each question.
    pub fn open(&self, app: &App, reading: &Reading) -> Result<Option<Open>, Unanswered> {
        Open::begin(app, self.tool.clone(), self.login(), reading)
    }

    /// Asks it one thing.
    pub async fn ask(
        &self,
        app: &App,
        reading: &Reading,
        within: Duration,
    ) -> Result<String, Unanswered> {
        let _login = held(app, self.login()).await?;
        let tool = Some(self.tool.clone());
        read_answer(
            &app.config.shim,
            &self.name,
            reading,
            within,
            false,
            tool,
            super::ReadPolicy::Standard,
        )
        .await
        .map(|(answer, _)| answer)
    }

    /// Uploaded packages always use the bare reader. An owner's local
    /// dashboard may instead use the existing subscription ACP reader.
    pub async fn ask_plugin(
        &self,
        app: &App,
        reading: &Reading,
        web: bool,
        dashboard: bool,
        within: Duration,
    ) -> Result<(String, Option<(u64, u64)>), Unanswered> {
        if self.bound {
            return Err(Unanswered::NoSuchTool(self.name.clone()));
        }
        let _login = held(app, self.login()).await?;
        let policy = if dashboard && self.name == "agy-acp" && !self.is_bare() {
            super::ReadPolicy::Standard
        } else {
            super::ReadPolicy::Plugin { web }
        };
        read_answer(
            &app.config.shim,
            &self.name,
            reading,
            within,
            dashboard,
            Some(self.tool.clone()),
            policy,
        )
        .await
    }
}
