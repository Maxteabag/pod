//! One question to an agent's own tool, held to reading ([`clarp_actor::fork::reading`]).

use std::time::Duration;

use clarp_backend::Signal;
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
    let (mut answer, mut signals) = (None, Vec::new());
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
                Signal::Reply(reply) if !reply.text.trim().is_empty() => answer = Some(reply.text),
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
            break;
        }
    }
    answer.ok_or_else(|| Unanswered::NoAnswer("the tool said nothing".into()))
}
