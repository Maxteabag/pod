//! Deep research after a Second Thought corrected an answer: an answer that had to be corrected
//! once has more to it than it seemed, so the same model digs further by itself, with all an
//! agent's turn may use, and tells the user only what the correction did not cover.
//!
//! It follows a correction that reached the chat, in place or as a message, once for each turn
//! ([`super::ledger::first_research`], kept over a restart). What it says itself is followed by
//! nothing. It has no switch of its own: it runs where Second Thought does, on the same tool and
//! model, and thinks as hard as that tool can be told to ([`effort`]).

use std::sync::Arc;
use std::time::Instant;

use super::audit::{self, Entry, Verdict};
use super::held::Held;
use super::second_thought::{Found, Looked, SCHEMA, Thought, conclude, limits, workspace};
use super::steps::Steps;
use super::wake::WAKE;
use super::{Settings, Track, ledger};
use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::fleet::Member;
use crate::once;

const PROMPT: &str = "You're one of the user's AI agents, and a sharp teammate. You gave them an \
answer, and on a second look you corrected it. Below are the conversation up to that first answer, \
and your correction. You run in your own workspace, outside that conversation.

{voice}

You just had to correct yourself here, which means there's real nuance worth verifying deeply. Dig \
into primary sources, workspace files, and edge cases, and take the time this run has. The \
correction itself may be wrong or incomplete too.

{reach}

{limits}

Stay silent if the correction already covered everything accurately; only message the user if deep \
research uncovers genuinely important nuance, caveats, or further corrections they should know. If \
you do, write the exact message they would get: short, in the language they were using, with what is \
new and where you found it. {delivered}

{wake}

<conversation>
{transcript}
</conversation>

<correction>
{correction}
</correction>";

/// How the user got the correction, as the model is told it.
const IN_PLACE: &str = "The first answer was corrected in place before they opened the chat, so \
they read the text under <correction> as the answer and may never see the first one.";
const AS_MESSAGE: &str = "They have the first answer, and the correction as a message after it.";

/// A correction that reached the chat.
#[derive(Debug, Clone)]
pub(super) struct Corrected {
    pub conversation_id: String,
    pub turn: u64,
    pub ended_at_ms: i64,
    /// The conversation as the check read it: the question, and the first answer whole.
    pub checked: String,
    pub correction: String,
    /// It stands in place of the first answer, and is no message of its own.
    pub in_place: bool,
}

pub(super) fn prompt(corrected: &Corrected, persona: &str, limits: &str) -> String {
    let delivered = if corrected.in_place {
        IN_PLACE
    } else {
        AS_MESSAGE
    };
    PROMPT
        .replace("{voice}", &super::voice(persona))
        .replace("{reach}", super::REACH)
        .replace("{limits}", limits)
        .replace("{delivered}", delivered)
        .replace("{wake}", WAKE)
        .replace("{correction}", &corrected.correction)
        .replace("{transcript}", &corrected.checked)
}

/// How hard deep research thinks: `max`, or the most its tool can be told where it has no such
/// word, whatever the Deep tier is set to. The checks of that tier are asked often and their answer
/// is waited for; this runs once, after a mistake, and nobody waits. Only an effort the owner set
/// above that, or one the Host has no word for, stays as it is.
pub(super) fn effort(settings: &Settings) -> Option<String> {
    let set = settings.effort_asked();
    // Agent mode has already picked the highest level supported by this particular model.
    if settings.follow_agent {
        return set;
    }
    let words = clarp_backend::efforts(&settings.provider);
    let place = |word: &str| words.iter().position(|known| *known == word);
    let Some(most) = place("max").or_else(|| words.len().checked_sub(1)) else {
        return set;
    };
    set.filter(|word| place(word).is_none_or(|at| at > most))
        .or_else(|| words.get(most).map(|word| (*word).to_owned()))
}

/// Starts the research a correction calls for, beside everything else, unless this turn had it.
pub(super) fn follow(app: &App, member: &Arc<Member>, corrected: Corrected) {
    let about = &member.record.agent_id;
    let key = format!("{about}:{}:{}", corrected.conversation_id, corrected.turn);
    if ledger::first_research(app, &key) {
        tokio::spawn(research(app.clone(), member.clone(), corrected));
    }
}

async fn research(app: App, member: Arc<Member>, corrected: Corrected) {
    let began = Instant::now();
    let settings = Settings::for_check(&app, &member.record.agent_id).await;
    let verdict = run(&app, &settings, &member, &corrected).await;
    eprintln!(
        "clarp-host: deep research for {} turn {} at {} effort: {}",
        member.record.session,
        corrected.turn,
        effort(&settings).as_deref().unwrap_or("its tool's own"),
        verdict.outcome
    );
    let about = Some(&member.record);
    let mut entry = Entry::of(&app, &settings, Track::DeepResearch, about, began, &verdict);
    entry.effort = Some(effort(&settings).unwrap_or_default());
    entry.turn_id = Some(corrected.turn);
    audit::record(&app, &entry);
}

async fn run(
    app: &App,
    settings: &Settings,
    member: &Arc<Member>,
    corrected: &Corrected,
) -> Verdict {
    if !super::still_on(app, member, Track::DeepResearch) {
        return "skipped: turned off".into();
    }
    if EffectiveGateway::for_app(app).profiles_only() {
        return "skipped: managed gateway".into();
    }
    // The correction itself is in the chat already, and is nothing that came since.
    let since_ms = app.clock.now_ms() + 1;
    let Some(workspace) = workspace(app, member, corrected.turn).await else {
        return "error: agent unavailable".into();
    };
    let question = clarp_backend::Question {
        prompt: prompt(corrected, &member.record.persona, &limits(app, settings)),
        model: settings.model_asked(),
        effort: effort(settings),
    };
    let provider = &settings.provider;
    let acted =
        match once::act_on(app, provider, &question, SCHEMA, &workspace, super::WITHIN).await {
            Ok(acted) => acted,
            Err(why) => {
                eprintln!(
                    "clarp-host: deep research was not answered: {}",
                    why.words()
                );
                return "error: no answer".into();
            }
        };
    let steps = Steps::of(provider, &acted).await;
    let answer = acted.answer;
    let Some(thought) = Thought::read(&answer) else {
        return Verdict {
            steps,
            ..Verdict::from("error: unreadable answer")
        };
    };
    let mut verdict = Verdict {
        outcome: "silent",
        note: thought.note,
        steps,
        ..Verdict::default()
    };
    if thought.message.is_none() {
        return verdict;
    }
    // It looked for long: the user may have begun a new conversation meanwhile, and the agent
    // may have been put away.
    let now = app
        .fleet
        .directory()
        .named(&member.record.agent_id)
        .cloned();
    let Some(member) = now.as_ref() else {
        verdict.outcome = "skipped: agent gone";
        return verdict;
    };
    let looked = Looked {
        since_ms,
        checked: Some(&corrected.checked),
        found: &answer,
    };
    let finding = Held {
        agent_id: member.record.agent_id.clone(),
        conversation_id: corrected.conversation_id.clone(),
        turn: corrected.turn,
        ended_at_ms: corrected.ended_at_ms,
        deep_research: true,
        ..Held::default()
    };
    let found = Found {
        message: thought.message,
        language: thought.language,
        rewritten: None,
        for_agent: thought.for_agent,
        wake: thought.wake,
    };
    conclude(app, settings, member, &looked, found, finding, &mut verdict).await;
    verdict
}
