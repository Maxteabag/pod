//! One question to an agent's own tool, held to reading ([`clarp_actor::fork::reading`]).

use std::time::Duration;

use clarp_backend::agy_acp::TURN_LIMIT;
use clarp_backend::{Interpreter, Signal};
use clarp_kernel::turn::RunOutcome;
use clarp_spool::{Entry, Record};

use super::{Scratch, Unanswered, a_place, run};
use crate::agent::FrontDeskReading;

/// Asks it, and answers the last whole message it said. `prompt` is what a failure's words are
/// held against.
pub(crate) async fn ask_copy(
    app: &crate::edge::App,
    backend: &str,
    asked: FrontDeskReading,
    prompt: &str,
    within: Duration,
) -> Result<String, Unanswered> {
    let _login = crate::pool::Service::use_login(app, backend)
        .await
        .map_err(|_| Unanswered::NotStarted("The login lock is unavailable".into()))?;
    let FrontDeskReading {
        reading,
        mcp_strict,
        mcp_servers,
    } = asked;
    let (mut launch, mut interpreter) = (reading.launch, reading.interpreter);
    let scratch = Scratch(a_place("reading")?);
    // The servers its turns have: without them the request would be another one than the
    // provider has cached.
    let _mcp = if backend != "claude" {
        None
    } else if mcp_strict {
        let beside = scratch.0.join("reading");
        crate::mcp::chosen(&mut launch.args, &beside, mcp_servers.as_deref())
    } else {
        launch.args.retain(|arg| arg != "--strict-mcp-config");
        None
    };
    if launch.prompt_as_file {
        let file = scratch.0.join("prompt.txt");
        std::fs::write(&file, std::mem::take(&mut launch.stdin))
            .map_err(|error| Unanswered::NotStarted(error.to_string()))?;
        launch.args.push(file.to_string_lossy().into_owned());
    }
    let shim = &app.config.shim;
    let printed = run(shim, &launch, &reading.cwd, within, (backend, prompt)).await?;
    let said = read_out(&printed, interpreter.as_mut())?;
    last(said.replies)
}

/// What a tool said in one run.
pub(super) struct ReadOut {
    /// Each whole message, in the order they were said.
    pub(super) replies: Vec<String>,
    /// It stopped at a limit of the tool's, in the middle of what it had to say.
    pub(super) cut: bool,
}

fn last(mut replies: Vec<String>) -> Result<String, Unanswered> {
    replies
        .pop()
        .ok_or_else(|| Unanswered::NoAnswer("the tool said nothing".into()))
}

/// Reads all a run printed. The driver's own last line holds only the beginning of a long
/// answer, so the messages are read as they were written.
pub(super) fn read_out(
    printed: &str,
    interpreter: &mut dyn Interpreter,
) -> Result<ReadOut, Unanswered> {
    let mut said = ReadOut {
        replies: Vec::new(),
        cut: false,
    };
    let mut signals = Vec::new();
    let mut lines = printed.lines();
    let ended = Entry::Shim(clarp_spool::ShimEvent::Exited {
        code: Some(0),
        signal: None,
    });
    loop {
        let line = lines.next();
        let entry = line.map_or_else(|| ended.clone(), |line| Entry::Out(line.to_owned()));
        interpreter.on_record(&Record { t: 0, entry }, &mut signals);
        for signal in signals.drain(..) {
            match signal {
                Signal::Reply(reply) if !reply.text.trim().is_empty() => {
                    said.replies.push(reply.text);
                }
                Signal::Notice(notice) if notice.code == TURN_LIMIT => said.cut = true,
                // It named another provider than the agent's own.
                Signal::Halt => {
                    return Err(Unanswered::NoAnswer("the tool had to be stopped".into()));
                }
                Signal::Ended(
                    RunOutcome::Failed { reason } | RunOutcome::Interrupted { reason },
                ) => return Err(Unanswered::NoAnswer(reason)),
                _ => {}
            }
        }
        if line.is_none() {
            return Ok(said);
        }
    }
}
