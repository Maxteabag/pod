//! A tool that stays to read on ([`clarp_backend::Backend::reads_on`]).
//!
//! Asked one question, a tool starts, signs in and reads everything anew each time, which takes
//! several times as long as its model. Here it is started once and told one thing after another.
//! It is as apart as for one question: a directory of its own, nothing to
//! act with, none of the Host's secrets.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use clarp_backend::{Backend, Reading};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

use super::{ChildGroup, Scratch, Unanswered, a_place, command_of, own_home};
use crate::edge::App;

/// What is said of a tool that is no longer there, before the rest.
pub(super) const GONE: &str = "the tool is gone";

pub(crate) struct Open {
    // Dropped in this order: what the tool started is found by the tool.
    _group: Option<ChildGroup>,
    _child: Child,
    says: Lines<BufReader<ChildStdout>>,
    hears: ChildStdin,
    /// What it is given to start with, until it has been written.
    order: Vec<u8>,
    tool: Arc<dyn Backend>,
    /// Whose sign-in of this Host's it uses. `None` for one that has its own.
    login: Option<String>,
    /// It is ended as soon as it uses a tool of its own.
    toolless: bool,
    _place: Scratch,
}

impl Open {
    /// Starts it. `None` for a tool that has no such way.
    pub(crate) fn start(
        app: &App,
        name: &str,
        reading: &Reading,
    ) -> Result<Option<Self>, Unanswered> {
        let none = || Unanswered::NoSuchTool(name.to_string());
        let tool = clarp_backend::by_id(name).ok_or_else(none)?;
        Self::begin(app, tool, Some(name), false, reading)
    }

    /// Starts one for a reader that has nothing to act with, not even a tool of its own.
    pub(super) fn toolless(
        app: &App,
        tool: Arc<dyn Backend>,
        login: Option<&str>,
        reading: &Reading,
    ) -> Result<Option<Self>, Unanswered> {
        Self::begin(app, tool, login, true, reading)
    }

    fn begin(
        app: &App,
        tool: Arc<dyn Backend>,
        login: Option<&str>,
        toolless: bool,
        reading: &Reading,
    ) -> Result<Option<Self>, Unanswered> {
        let Some(apart) = tool.reads_on(reading) else {
            return Ok(None);
        };
        let not_started = |why: std::io::Error| Unanswered::NotStarted(why.to_string());
        let place = Scratch(a_place("reading")?);
        for (file, holds) in &apart.files {
            std::fs::write(place.0.join(file), holds).map_err(not_started)?;
        }
        let here = place.0.to_string_lossy();
        let mut launch = apart.launch;
        for arg in &mut launch.args {
            *arg = arg.replace("{dir}", &here);
        }
        // A tool that keeps what it is told in its user's home is given one of its own here.
        let mut works_in = place.0.clone();
        if let Some(given) = tool.own_home() {
            let home = own_home(&place.0, &given)?;
            launch.env.push(("HOME".to_string(), home));
            works_in.push("work");
        }
        let mut child = command_of(&app.config.shim, &launch, &works_in, Some(&apart.keeps))?
            .stderr(Stdio::null())
            .spawn()
            .map_err(not_started)?;
        let (Some(hears), Some(says)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Unanswered::NotStarted("it has no input or output".into()));
        };
        let group = child.id().map(|pid| ChildGroup {
            leader: nix::unistd::Pid::from_raw(pid as i32),
            ended: false,
        });
        Ok(Some(Self {
            _group: group,
            _child: child,
            says: BufReader::new(says).lines(),
            hears,
            order: launch.stdin,
            tool,
            login: login.map(str::to_owned),
            toolless,
            _place: place,
        }))
    }

    /// Whether it has what it was told before in mind ([`Backend::remembers`]).
    pub(crate) fn remembers(&self) -> bool {
        self.tool.remembers()
    }

    /// Tells it something and waits for its answer. One that does not answer, in time or at all,
    /// is ended: what it says later would be taken for the answer to something else.
    pub(crate) async fn ask(
        mut self,
        app: &App,
        message: &str,
        within: Duration,
    ) -> Result<(String, Self), Unanswered> {
        let _login = super::reader::held(app, self.login.as_deref()).await?;
        let answer = tokio::time::timeout(within, self.answer(message))
            .await
            .map_err(|_| Unanswered::TimedOut)??;
        Ok((answer, self))
    }

    async fn answer(&mut self, message: &str) -> Result<String, Unanswered> {
        let gone = |why: std::io::Error| Unanswered::NoAnswer(format!("{GONE}: {why}"));
        let mut message = self.tool.next_message(message);
        message.splice(0..0, std::mem::take(&mut self.order));
        self.hears.write_all(&message).await.map_err(gone)?;
        self.hears.flush().await.map_err(gone)?;
        while let Some(line) = self.says.next_line().await.map_err(gone)? {
            if self.toolless
                && let Some(used) = self.tool.uses_own_tool(&line)
            {
                return Err(Unanswered::NoAnswer(format!(
                    "it used a tool of its own ({used}) and was ended"
                )));
            }
            if let Some(answer) = self.tool.next_answer(&line) {
                return answer.map_err(Unanswered::NoAnswer);
            }
        }
        Err(Unanswered::NoAnswer(format!("{GONE}: it ended")))
    }
}
