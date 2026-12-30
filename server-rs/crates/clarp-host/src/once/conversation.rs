//! One question to an agent in a copy of its own conversation, for a tool whose sessions cannot
//! be forked ([`clarp_backend::Backend::copy_of`]). It knows all the agent knows, may change
//! nothing, and leaves the conversation as it was.

use std::path::Path;
use std::time::Duration;

use clarp_backend::Question;

use super::copied::read_out;
use super::{Scratch, Unanswered, private_place, run_with};
use crate::fleet::AgentRecord;

/// Where the copies lie, in the Host's data directory: a conversation can be larger than a
/// machine keeps in memory for its temporary files.
const COPIES: &str = "conversation-copies";

/// Takes away what a Host that was ended in the middle of a question left. For the start of a
/// Host, which asks nothing yet.
pub fn clear_copies(data_dir: &Path) {
    let copies = data_dir.join(COPIES);
    if let Err(error) = std::fs::remove_dir_all(&copies)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("clarp-host: {} stays: {error}", copies.display());
    }
}

/// Asks the agent `prompt`, and answers all it said. `None`: its tool has no conversation of
/// this name that can be copied, and nobody was asked.
pub(crate) async fn ask_conversation(
    app: &crate::edge::App,
    record: &AgentRecord,
    session: &str,
    prompt: String,
    within: Duration,
) -> Option<Result<String, Unanswered>> {
    let binding = match record.binding() {
        Ok(binding) => binding,
        Err(why) => return Some(Err(Unanswered::NotStarted(why))),
    };
    let bound = binding.is_some();
    let tool = match binding {
        Some(binding) => match super::reader::bound(binding).await {
            Ok(tool) => tool,
            Err(why) => return Some(Err(why)),
        },
        None => clarp_backend::by_id(&record.backend)?,
    };
    let copy = tool.copy_of(session)?;
    let answered = async {
        // A bound agent has a login of its own, which this Host never changes.
        let _login = if bound {
            None
        } else {
            crate::pool::Service::use_login(app, tool.id())
                .await
                .map_err(|_| Unanswered::NotStarted("The login lock is unavailable".into()))?
        };
        if let Some(why) = crate::tool_check::missing(tool.id()) {
            return Err(Unanswered::NotStarted(why));
        }
        let failed = |why: String| Unanswered::NotStarted(why);
        let copies = app.config.data_dir.join(COPIES);
        // The directory goes with whoever holds it: given up in the middle of the copying, the
        // copy is taken away when that ends.
        let (copy, scratch) = tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&copies).map_err(|error| failed(error.to_string()))?;
            let scratch = Scratch(private_place(&copies, "copy")?);
            copy.make(&scratch.0).map_err(failed)?;
            Ok::<_, Unanswered>((copy, scratch))
        })
        .await
        .map_err(|error| Unanswered::NotStarted(error.to_string()))??;
        let named = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
        let question = Question {
            prompt,
            model: named(&record.model),
            effort: named(&record.effort),
        };
        let cwd = Path::new(&record.cwd);
        let asked = copy.asks(&question, cwd, &scratch.0);
        let printed = run_with(
            &app.config.shim,
            &asked.launch,
            cwd,
            within,
            Some(&asked.keeps),
            (tool.id(), &question.prompt),
        )
        .await?;
        let said = read_out(&printed, tool.interpreter(0, "copy").as_mut())?;
        if said.cut {
            return Err(Unanswered::NoAnswer(
                "the answer was cut off at a limit of the tool's".into(),
            ));
        }
        if said.replies.is_empty() {
            return Err(Unanswered::NoAnswer("the tool said nothing".into()));
        }
        Ok(said.replies.join("\n\n"))
    };
    Some(answered.await)
}
