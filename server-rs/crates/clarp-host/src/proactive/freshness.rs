//! What a finding is held against right before it is said: where its chat stands by now.
//!
//! A check, its deep research and a sweep all take minutes, and the chat goes on meanwhile. So
//! what they found is never said from what they read. The Host looks at what came into the chat
//! since ([`Stands`]) and whether the user is in a call with the agent. Where nothing came and
//! nobody is in a call, the message goes out as it was written and no model is asked. Otherwise
//! the model that found it reads all that came since and says what is to become of it: nothing,
//! the same words, or new ones. What it answers is held against the chat once more, since the chat
//! went on while it thought ([`settle`]).
//!
//! In a call it also says how the finding is to reach the user, by how the call stands
//! ([`super::call`]). Nothing is said there that it did not choose: where it gives no answer the
//! finding waits.
//!
//! The Host only sees *that* something came, and when a turn ends. What that means for the finding
//! is the model's to judge, always.

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::artifacts::ArtifactBook;
use clarp_kernel::spoken::Aloud;

use super::call::{self, Moment, Talk, When};
use super::exchanges::{self, ReadTo};
use super::held::Held;
use super::second_thought::Thought;
use super::{Settings, answering};
use crate::calls::InCall;
use crate::edge::App;
use crate::fleet::Member;
use crate::once;
use crate::redaction::without_secrets;

/// How the model weighs a finding against what came since, whichever way it is asked.
pub(super) const WEIGH: &str = "What came since is newer than what you found, and it wins where the \
two disagree. What the agent did there counts as done, whether the user asked for it or not.
- It is moot, already answered, fixed or done, or the user was told it already: stay silent.
- A part of it was dealt with: say only what is left, and leave out the rest.
- It stands exactly as you wrote it, and all of it is you talking to the user: give it back word for \
word, and your `note_for_agent` with it.
- It still matters, but the conversation is somewhere else now: write it anew so that it fits there.
That they went on to something else does not make it moot: a mistake or a risk that nobody there has \
noticed is still worth saying.";

/// What the model is told besides while the user is in a call with the agent.
pub(super) const IN_A_CALL: &str = "The user is in a live voice call with this agent right now. \
<call_now> says how that call stands this moment. If you speak, say in `delivery` how it is to reach \
them. That is your call, as it would be for a person on the phone: what it is worth to them now, \
against what it would break into.
- `now`: said aloud in the call, in these words, at the first moment their phone can play it. It is \
never played over them: while they talk it waits, and it comes as soon as they are done, whatever \
they said by then. For what cannot wait, such as a mistake they are about to act on.
- `next_pause`: not yet. You are asked again once nobody talks and nothing is left to be played, with \
what was said by then. For what is worth their ear but not worth breaking in for, or may be settled \
by what is being said now, or by the answer they wait for: said ahead of that, they hear it twice. If \
this is such a pause already and no answer is on its way, `now` is how to use it.
- `with_next_reply`: your session is given it with the user's next words and works it into its answer \
to those. Nothing is said or written apart from that. For what belongs to what they are talking \
about, or only adds to it.
- `chat_only`: as text in the chat, and not aloud. For what is better read than heard, or not worth \
their ear.
What is worth none of these is not worth saying: stay silent. What was said aloud before and not \
heard was not told: weigh it by that.

With `now` and `next_pause`, `message` is said in that call in the agent's voice, and with `now` the \
same words are kept in the chat. So write it to be heard, once, by someone in the middle of a \
conversation: one to three short sentences, the way a person would say it on the phone, with the \
point first. No Markdown, lists, headings, emoji, code, links or file paths; say what a thing is \
called instead of where it is, and that the details are in the chat only if you know that they are \
there. What you found was written to be read, so word it anew even where nothing else changed. With \
`with_next_reply` it is what your session is to get across, and with `chat_only` it is written to be \
read. Either way write it in the language the two of you are speaking in that call now, whatever \
language you found it in, and name that one in `language`.";

/// The chat as it stands where nothing came since.
pub(super) const NOTHING_SINCE: &str = "(Nothing was said in the chat since.)";
/// What came since, first of all, where the finding is of an earlier conversation.
const NEW_CHAT: &str = "(The user began a new conversation with this agent.)";
/// And where more came than was read.
const NEWEST_PART: &str = "(Only the newest part of what came since is here.)";

/// How many rows of the chat are read for what came since.
const ROWS: usize = 1_000;
/// How many times the model is asked about one finding while the chat goes on as it thinks. What it
/// answers last is done: a chat that never rests does not keep it from the user. In a call it is
/// told so before it answers.
const ASKED_AT_MOST: usize = 3;

/// Where a chat stands, as a finding of it is held against it. Two that are equal mean that
/// nothing happened there between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stands {
    /// All that came since; `None` where nothing did.
    pub since: Option<String>,
    /// The call the user is in with the agent.
    pub call: Option<InCall>,
}

/// A chat as it was read just now.
pub(super) struct ReadNow {
    pub stands: Stands,
    /// How that call stands, where there is one.
    pub talk: Option<Talk>,
    pub rows: Vec<Versioned>,
}

impl ReadNow {
    /// Reads the chat for what came after `read`. `None` where it cannot be read.
    pub(super) async fn of(
        app: &App,
        member: &Member,
        finding: &Held,
        since_ms: i64,
    ) -> Option<Self> {
        // The turns the agent began by itself are among them: what a job of its own finished is
        // news as much as an answer is. What it does for other agents is not in this chat.
        let page = member.agent.tail(ROWS, Which::WithoutCoordination).await;
        let page = page.ok()?;
        let same_chat = member.record.conversation_id == finding.conversation_id;
        let read = finding.read_to(same_chat, since_ms);
        let mut told: Vec<String> = Vec::new();
        if !same_chat {
            told.push(NEW_CHAT.to_owned());
        }
        let oldest = page.entries.first();
        if page.has_more && oldest.is_some_and(|row| row.ts_ms >= since_ms) {
            told.push(NEWEST_PART.to_owned());
        }
        let receipts = app.audio.playback_if_kept(app).await;
        let agent_id = &member.record.agent_id;
        let own = super::row_id(finding.track(), agent_id, &finding.row_name(same_chat));
        let heard = |row_id: &str| {
            // Its own row is told as what was tried, not as something that came since.
            if row_id == own && !finding.tries.is_empty() {
                return None;
            }
            Some(match call::row_heard(receipts, member, row_id) {
                None => "",
                Some(Aloud::Heard) => " aloud in the call",
                Some(Aloud::Waiting) => " (to be said aloud in the call, not played yet)",
                Some(Aloud::Cut) => " (aloud in the call, cut off before its end; also as text)",
                Some(Aloud::NotPlayed) => " (as text only: it was never played in the call)",
            })
        };
        let entries = &page.entries;
        told.extend(exchanges::since_as_heard(
            entries,
            read,
            super::written,
            heard,
        ));
        let books = member.agent.view().books.clone();
        told.extend(made(&books.artifacts, since_ms, app.clock.now_ms()));
        let call = app.calls.call_with(app, agent_id).await;
        let talk = match &call {
            Some(call) => Some(Talk {
                call: call.clone(),
                moment: Moment::of(app, member, call).await,
            }),
            None => None,
        };
        Some(Self {
            stands: Stands {
                since: (!told.is_empty()).then(|| told.join("\n\n")),
                call,
            },
            talk,
            rows: page.entries,
        })
    }
}

/// What the agent made for the user since, or the user decided, the oldest first.
pub(super) fn made(book: &ArtifactBook, since_ms: i64, now: i64) -> Vec<String> {
    let mut found: Vec<(i64, String)> = Vec::new();
    for item in book.artifacts().filter(|item| item.deleted_at.is_none()) {
        let at = item
            .decision
            .as_ref()
            .and_then(|decision| decision.resolved_at)
            .unwrap_or(item.updated_at)
            .max(item.created_at);
        if at < since_ms {
            continue;
        }
        let (says, stands) = match &item.decision {
            Some(decision) if decision.open(now) => (&decision.question, "open".to_owned()),
            Some(decision) => {
                let mut ended = format!("over: {}", decision.resolved_choice);
                if !decision.answer.is_null() {
                    ended.push_str(&format!(", {}", decision.answer));
                }
                (&decision.question, ended)
            }
            None => (&item.summary, item.status.clone()),
        };
        let line = format!(
            "[{}] The user has from this chat, as a {} ({stands}): {}. {says}",
            super::written(at),
            item.kind,
            item.title
        );
        found.push((at, without_secrets(line.trim())));
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, line)| line).collect()
}

/// A message as it is to be said where the chat is now.
#[derive(Debug, Clone)]
pub(super) struct Worded {
    pub message: String,
    /// The language the model says it wrote it in, which it is said aloud in.
    pub language: Option<String>,
    /// What only the agent is told with it.
    pub for_agent: String,
    /// The agent itself is to act on it at once.
    pub wake: bool,
    /// The model's line on why it still matters; empty where it was not asked.
    pub note: String,
    /// What became of the words the finding was written in, for the log: empty where the model was
    /// not asked again, else `unchanged` or `recalibrated`.
    pub freshness: &'static str,
    /// How it is to reach the user where they are in a call with the agent; else it says nothing.
    pub when: When,
}

/// What is to become of a finding.
pub(super) enum Fate {
    /// It is brought to the user, in the call they are in where there is one.
    Say(Worded, Option<Talk>),
    /// The model lets it go, or for `later` asks for another day, and why.
    Silent { note: String, later: bool },
    /// The agent answers a newer message of the user's: it is looked at once that is there.
    Answering,
    /// The model gave no answer that can be read, in this call where there is one.
    Unanswered(Option<Talk>),
    /// The chat could not be read.
    Unreadable,
}

/// How the model is asked about a finding.
pub(super) struct Asking {
    pub instructions: String,
    pub asked: String,
    pub schema: String,
}

/// Settles what is to become of a finding by where its chat stands now. `draft` is what may be
/// said as it is while nothing came since and nobody is in a call; without one the model is always
/// asked. `asking` writes the question from the chat as it was read.
pub(super) async fn settle(
    app: &App,
    settings: &Settings,
    member: &Member,
    finding: &Held,
    since_ms: i64,
    draft: Option<Worded>,
    asking: impl Fn(&ReadNow) -> Asking,
) -> Fate {
    let mut judged: Option<(Stands, Worded)> = None;
    let mut asked = 0;
    loop {
        // What is worth saying depends on the answer that is on its way. In a call the model is
        // told of that answer and says itself whether to wait for it.
        let in_call = || app.calls.call_with(app, &member.record.agent_id);
        if finding.waits_for_the_answer() && answering(member).await && in_call().await.is_none() {
            return Fate::Answering;
        }
        let Some(now) = ReadNow::of(app, member, finding, since_ms).await else {
            return Fate::Unreadable;
        };
        let talk = now.talk.clone();
        match (&judged, &draft) {
            (Some((on, worded)), _) if *on == now.stands || asked >= ASKED_AT_MOST => {
                return Fate::Say(worded.clone(), talk);
            }
            (None, Some(draft)) if now.stands.since.is_none() && talk.is_none() => {
                return Fate::Say(draft.clone(), None);
            }
            _ => {}
        }
        let mut question = asking(&now);
        question.instructions.push_str("\n\n");
        question.instructions.push_str(WEIGH);
        if let Some(talk) = &talk {
            question.instructions.push_str("\n\n");
            question.instructions.push_str(IN_A_CALL);
            question.schema = call::with_delivery(&question.schema);
            let last_time = asked + 1 == ASKED_AT_MOST;
            let stands = call::told(app.clock.now_ms(), talk, finding, &now.rows, last_time);
            question
                .asked
                .push_str(&format!("\n\n<call_now>\n{stands}\n</call_now>"));
            let said = app.calls.said_live(&talk.call).await;
            if !said.is_empty() {
                question
                    .asked
                    .push_str(&format!("\n\n<call>\n{said}\n</call>"));
            }
        }
        asked += 1;
        let Some(thought) = ask(app, settings, question).await else {
            return Fate::Unanswered(talk);
        };
        let (note, later) = (thought.note, thought.later);
        let Some(message) = thought.message else {
            return Fate::Silent { note, later };
        };
        let freshness = if message == finding.message.trim() {
            "unchanged"
        } else {
            "recalibrated"
        };
        let worded = Worded {
            message,
            language: thought.language,
            for_agent: thought.for_agent,
            wake: thought.wake,
            note,
            freshness,
            when: thought.when,
        };
        judged = Some((now.stands, worded));
    }
}

/// Asks the model that found it. It is shown all it needs, so it has nothing to act with and is
/// quick.
async fn ask(app: &App, settings: &Settings, asking: Asking) -> Option<Thought> {
    let reading = clarp_backend::Reading {
        instructions: asking.instructions,
        asked: asking.asked,
        schema: asking.schema,
        model: settings.model_asked(),
        effort: settings.effort_asked(),
        ..clarp_backend::Reading::default()
    };
    let within = super::second_thought::JUDGED_WITHIN;
    match once::read_on(app, &settings.provider, &reading, within).await {
        Ok(answer) => Thought::read(&answer),
        Err(why) => {
            eprintln!(
                "clarp-host: whether a finding still matters was not answered: {}",
                why.words()
            );
            None
        }
    }
}

/// What a finding that was let go for what came since is logged as.
pub(super) const DROPPED: &str = "dropped";

impl Held {
    /// How far the chat was read when this was found. The turns of another conversation are none
    /// of this one's: all of it came since.
    pub(super) fn read_to(&self, same_chat: bool, since_ms: i64) -> ReadTo {
        match &self.sweep {
            Some(sweep) => ReadTo::Revision(sweep.revision),
            None => ReadTo::Turn {
                turn: if same_chat { self.turn } else { u64::MAX },
                ended_ms: since_ms,
            },
        }
    }
}
