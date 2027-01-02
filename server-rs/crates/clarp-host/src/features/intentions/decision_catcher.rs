//! Turns a question an agent left in its chat, or a form it needs filled in, into a native card,
//! and takes back a card, whoever asked it, that what the user said has left behind.
//!
//! Whether something waits on the user is for the janitor to judge: a real Pod agent
//! (`clarp-decision-catcher-janitor`, `is_janitor: true`) on the Fast Janitor Default. This
//! module gives it every reply and note since the user last spoke and what the agent made
//! ([`made`]), with the open cards and the user's words since ([`open_cards`]). It holds what must
//! be exact: one run of a chat at a time, one card for a reply or a form, no card once the user or
//! the chat has moved on, and an open card is only ever withdrawn, never answered.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::artifacts::form_cards::{FORM, unanswered};
use clarp_kernel::artifacts::shared::Side;
use clarp_protocol::module_policy::{Hook, JanitorConfig};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::janitor::{self, shown_end, trigger_prompt};
use crate::edge::App;
use crate::features::janitor_defaults::Tier;
use crate::features::package_control::{record, runtime_config};
use crate::fleet::{AgentRecord, Member};
use crate::janitors::agent_runner::{self, JanitorIdentity};
use crate::janitors::reading;
use crate::library::{self, DecisionGuard, DecisionRequest, asked_of};

pub(super) mod made;
pub(super) mod open_cards;
mod verdict;

const ID: &str = "decision_catcher";
/// How many rows of a chat are read at a time, back to where the user last spoke.
const PAGE: usize = 128;
/// How many messages from before the new replies are shown with them.
const EARLIER: usize = 10;
const READS: Which = Which::WithoutAutomatedOrCoordination;

const IDENTITY: JanitorIdentity = JanitorIdentity {
    agent_id: "c9a5f3b2-8d4e-5a0b-b2c3-d4e5f607189a",
    session: "clarp-decision-catcher-janitor",
    persona: "Decision Catcher",
    trigger_prefix: "decision-catcher",
    tier: Tier::Fast,
    session_tokens: agent_runner::EACH_BY_ITSELF,
};

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Tool(String),
    Skipped(&'static str),
    Error(&'static str),
}

type Check<T> = Result<T, Failure>;

/// What the runs of the model have cost and which cards they withdrew, with why: kept also when
/// no card comes of them.
struct Spent {
    tokens: Option<u64>,
    latency_ms: u64,
    withdrew: Vec<String>,
}

impl Spent {
    fn outcome(&self, created: bool) -> &'static str {
        match (created, self.withdrew.is_empty()) {
            (true, _) => "created",
            (_, false) => "withdrew",
            _ => "ignored",
        }
    }
}

fn config(app: &App) -> Check<JanitorConfig> {
    let (config, _) = runtime_config(app, "intentions", ID).ok_or(Failure::Skipped("disabled"))?;
    match config.hook {
        Hook::OnTurnFinished | Hook::OnMessageOrTurnSettled => Ok(config),
        _ => Err(Failure::Skipped("inactive_hook")),
    }
}

fn eligible(agent: &AgentRecord) -> bool {
    agent.deleted_at_ms.is_none()
        && agent.archived_at_ms.is_none()
        && !agent.is_janitor
        && !agent.is_hidden()
}

/// The part of a chat that is judged, with what was said just before it.
#[derive(Debug, PartialEq)]
struct Window {
    conversation: Vec<Value>,
    /// The replies and notes to judge, oldest first.
    new: Vec<String>,
    /// When the first message shown was written, if any is.
    begins_ms: Option<i64>,
}

impl Window {
    /// Those of these words that are shown.
    fn of(&self, mut words: Vec<(String, i64)>) -> Vec<(String, i64)> {
        words.retain(|(id, _)| self.conversation.iter().any(|row| row["id"] == id.as_str()));
        words
    }
}

/// Where the replies to judge begin: after the user's last words and the last reply judged.
struct Since<'a> {
    judged: Option<&'a str>,
    /// The Host's start, or the user's newest message that still waits to be read.
    ms: i64,
}

impl Since<'_> {
    fn begins_after(&self, row: &Versioned) -> bool {
        reading::by_user(row) || row.ts_ms <= self.ms || self.judged == Some(row.entry.id())
    }
}

/// Every reply and every note the user was shown counts, whatever began its turn: the answer
/// to a card, a goal's wake and another agent's message begin turns too. `running`: the turn
/// that is not over, which may still settle what it asked. `form_ms`: when the first of the
/// forms to judge was made. What was said to other agents from then on is shown with it, as it
/// may be all that was said of the form. `unjudged`: the user's words an open card is to be held
/// against, which are shown however far back they are.
fn window(
    rows: &[Versioned],
    running: Option<u64>,
    since: &Since<'_>,
    form_ms: Option<i64>,
    unjudged: &[String],
) -> Window {
    let mut said = Vec::new();
    let mut from = 0;
    for row in rows {
        if let Some(one) = reading::said(row)
            && (one.by_user || running.is_none() || one.turn != running)
            && (!one.to_another_agent || form_ms.is_some_and(|made| row.ts_ms >= made))
        {
            let role = if one.by_user { "user" } else { "assistant" };
            said.push((one.id, role, one.text, row.ts_ms, one.to_another_agent));
        }
        if since.begins_after(row) {
            from = said.len();
        }
    }
    let new: Vec<String> = said[from..]
        .iter()
        .filter(|(_, role, _, _, to_agent)| *role == "assistant" && !to_agent)
        .map(|(id, ..)| (*id).to_owned())
        .collect();
    let words = said
        .iter()
        .position(|(id, ..)| unjudged.iter().any(|w| w == id));
    let begins = from.saturating_sub(EARLIER).min(words.unwrap_or(from));
    let shown = &said[begins..];
    let earlier = from - begins;
    Window {
        begins_ms: shown.first().map(|first| first.3),
        conversation: shown
            .iter()
            .enumerate()
            .map(|(at, (id, role, text, _, to_agent))| {
                if at < earlier {
                    return json!({"id": id, "role": role, "text": janitor::shown(text, 4000)});
                }
                // The question is often the last line of a long summary.
                let end = shown_end(text, 16_000);
                let mark = if *to_agent { "to_another_agent" } else { "new" };
                json!({"id": id, "role": role, "text": end, mark: true})
            })
            .collect(),
        new,
    }
}

/// A chat as it is now, and what the janitor is asked about it.
struct Look {
    member: Arc<Member>,
    model: String,
    new: Vec<String>,
    /// The forms no run has judged yet.
    forms: Vec<String>,
    /// The user's words no run has held against the open cards yet.
    words: Vec<String>,
    /// The decisions that are open.
    open: Vec<String>,
    prompt: String,
    guard: DecisionGuard,
}

struct Chat {
    agent: String,
    started_ms: i64,
    /// The newest reply that was judged. One whose run failed is judged with the next.
    judged: Option<String>,
    judged_forms: HashSet<String>,
    judged_words: HashSet<String>,
}

impl Chat {
    async fn look(&self, app: &App) -> Check<Look> {
        let config = config(app)?;
        let member = app
            .fleet
            .directory()
            .anyone(&self.agent)
            .cloned()
            .filter(|m| eligible(&m.record))
            .ok_or(Failure::Skipped("not_user_facing"))?;
        if member.record.bound() {
            return Err(Failure::Skipped("bound_agent"));
        }
        if member.record.org_id.is_some() {
            return Err(Failure::Skipped("organization_agent"));
        }
        let view = member.agent.view();
        if member.agent.is_dormant() || view.status.moved.is_some() {
            return Err(Failure::Skipped("inactive_chat"));
        }
        let now = app.clock.now_ms();
        let forms: Vec<_> = made::new_forms(&view, self.started_ms, now)
            .into_iter()
            .filter(|form| !self.judged_forms.contains(&form.artifact_id))
            .collect();
        let book = &view.books.artifacts;
        let open = open_cards::open_in(book, now);
        // What a helper says is its maker's to read. A form or a card of its own only the user
        // can answer.
        let only_cards = member.record.parent_agent_id.is_some() && forms.is_empty();
        if only_cards && open.is_empty() {
            return Err(Failure::Skipped("not_user_facing"));
        }
        let form_ms = forms.iter().map(|form| form.created_at).min();
        let forms: Vec<String> = forms.iter().map(|f| f.artifact_id.clone()).collect();
        // A message of the user's need not have a row until a turn reads it.
        let mut spoke_ms = if only_cards {
            i64::MAX
        } else {
            self.started_ms
        };
        let mut waiting = Vec::new();
        if view.status.queue_depth > 0 {
            (waiting, _) = member
                .agent
                .queue()
                .await
                .map_err(|_| Failure::Error("queue_unavailable"))?;
            spoke_ms = waiting
                .iter()
                .filter(|w| w.origin.is_user_send())
                .map(|w| w.accepted_at_ms)
                .fold(spoke_ms, i64::max);
        }
        let since = Since {
            judged: self.judged.as_deref(),
            ms: spoke_ms,
        };
        let reads = if form_ms.is_some() {
            Which::WithoutAutomated
        } else {
            READS
        };
        let (mut rows, head) = rows(&member, &since, reads).await?;
        open_cards::with_waiting(&mut rows, &waiting);
        let said = open_cards::words(&rows);
        let words = open_cards::unjudged(&said, &open, &self.judged_words, self.started_ms);
        let running = view.status.live.as_ref().map(|live| live.turn.0);
        let window = window(&rows, running, &since, form_ms, &words);
        // On a hook that waits for the reply, the words are judged with it.
        let spoken = config.hook == Hook::OnMessageOrTurnSettled && !words.is_empty();
        if window.new.is_empty() && forms.is_empty() && !spoken {
            return Err(Failure::Skipped("nothing_new_since_user"));
        }
        let begins_ms = window.begins_ms.into_iter().chain(form_ms).min();
        let begins_ms = begins_ms.unwrap_or(now);
        let (artifacts, not_shown) = made::rows(book, &forms, begins_ms, now);
        let mut payload = json!({
            "conversation": window.conversation,
            "artifacts": artifacts,
            "cards": open_cards::cards(book, begins_ms, now, &window.of(said)),
        });
        if not_shown > 0 {
            payload["older_artifacts_not_shown"] = json!(not_shown);
        }
        let prompt = trigger_prompt(
            &config.prompt,
            include_str!("decision-catcher-trigger.txt"),
            &[
                ("{session}", &member.record.session),
                ("{cwd}", &member.record.cwd),
            ],
            &payload,
        );
        let guard = DecisionGuard {
            conversation: member.record.conversation_id.clone(),
            head,
            queue_revision: view.status.queue_revision,
            shown: DecisionGuard::open_in(book, now),
        };
        Ok(Look {
            model: config.model,
            new: window.new,
            forms,
            words,
            open: open.into_iter().map(|(id, _)| id).collect(),
            prompt,
            guard,
            member,
        })
    }

    fn settled(&mut self, look: Look) {
        self.judged = look.new.last().cloned().or(self.judged.take());
        self.judged_forms.extend(look.forms);
        self.judged_words.extend(look.words);
    }

    /// Takes a card back on the way an agent takes back its own. One that ended since the look
    /// needs nothing more.
    async fn withdraw(
        &mut self,
        app: &App,
        look: &Look,
        one: &verdict::Withdrawal,
        spent: &mut Spent,
    ) -> Check<()> {
        let id = &one.decision_id;
        let view = look.member.agent.view();
        let Some(card) = view.books.artifacts.of_decision(id) else {
            return Ok(());
        };
        let mut body = Map::new();
        body.insert("session".into(), json!(card.session));
        let path = format!("{id}/withdraw");
        let done = library::decide(app, &path, (None, Side::Agent), None, &body).await;
        if done.is_err() {
            let view = look.member.agent.view();
            let open = open_cards::open_in(&view.books.artifacts, app.clock.now_ms());
            return if open.iter().any(|(still, _)| still == id) {
                Err(Failure::Error("withdrawal_failed"))
            } else {
                Ok(())
            };
        }
        // Without its card the form would be new again.
        self.judged_forms
            .extend(card.form_asked().map(str::to_owned));
        spent
            .withdrew
            .push(format!("withdrew {id}: {}", one.reason));
        Ok(())
    }

    /// Judges the chat until there is nothing more to ask of the user. A card is made or
    /// withdrawn only by a verdict on the chat as it still is; when that changed meanwhile, it
    /// is judged again.
    async fn run(&mut self, app: &App, spent: &mut Spent) -> Check<&'static str> {
        let mut created = false;
        let mut verdict: Option<(String, Value)> = None;
        loop {
            let look = match self.look(app).await {
                Err(Failure::Skipped(_)) if created || !spent.withdrew.is_empty() => {
                    return Ok(spent.outcome(created));
                }
                look => look?,
            };
            let answer = match verdict.take() {
                Some((prompt, answer)) if prompt == look.prompt => answer,
                _ => {
                    let answer = judge(app, &look, spent).await?;
                    if answer["action"] != "ignore"
                        || !verdict::withdrawals(&answer, &look.open)?.is_empty()
                    {
                        verdict = Some((look.prompt, answer));
                        continue;
                    }
                    self.settled(look);
                    return Ok(spent.outcome(created));
                }
            };
            for one in verdict::withdrawals(&answer, &look.open)? {
                self.withdraw(app, &look, &one, spent).await?;
            }
            if answer["action"] == "ignore" {
                self.settled(look);
                return Ok(spent.outcome(created));
            }
            if look.new.is_empty() && look.forms.is_empty() {
                // Only the user has spoken: there is nothing here a card could be of.
                self.settled(look);
                return Err(Failure::Error("card_of_nothing_new"));
            }
            let mut fields = verdict::card(&answer)?;
            let asks = look
                .new
                .iter()
                .find(|id| answer["message_id"] == id.as_str());
            let form = verdict::form(&answer);
            // A card is one of a reply, or of a form when that is what is new.
            let source = match form {
                Some(id) if look.forms.iter().any(|new| new == id) => Some(id),
                _ => asks.or(look.new.last()).map(String::as_str),
            };
            let source = source.or(look.forms.first().map(String::as_str));
            let source = source.unwrap_or_default();
            let reference = format!("decision-catcher:{}:{source}", self.agent);
            let view = look.member.agent.view();
            let book = &view.books.artifacts;
            let asked = form.is_some_and(|id| book.forms_asked(app.clock.now_ms()).contains(id));
            if asked || book.artifacts().any(|item| item.reference_id == reference) {
                self.settled(look);
                return if created {
                    Ok("created")
                } else {
                    Err(Failure::Skipped("already_asked"))
                };
            }
            let message = match form {
                Some(_) => asks.cloned().unwrap_or_default(),
                None => source.to_owned(),
            };
            let mut payload = json!({"source": ID, "source_message_id": message});
            if let Some(id) = form {
                if !book.get(id).is_some_and(unanswered) {
                    return Err(Failure::Error("no_such_form"));
                }
                payload[FORM] = json!(id);
            }
            fields.insert("reference_id".into(), json!(reference));
            fields.insert("payload".into(), payload);
            let request = DecisionRequest {
                fields: &fields,
                guard: Some(look.guard.clone()),
                host_managed_answer: false,
            };
            let said = asked_of(app, &look.member, request).await;
            if said.is_ok() {
                // Discarding its card must not make the form new again.
                self.judged_forms.extend(form.map(str::to_owned));
            }
            match said {
                // Another of the replies or forms may ask something too.
                Ok(_) if look.new.len() + look.forms.len() > 1 => created = true,
                Ok(_) => {
                    self.settled(look);
                    return Ok("created");
                }
                Err(e) if e.message() == "decision source changed" => {
                    verdict = Some((look.prompt, answer));
                }
                Err(_) => return Err(Failure::Error("decision_creation_failed")),
            }
        }
    }
}

/// The chat's rows back to where the replies to judge begin, and its head as they were read.
async fn rows(member: &Member, since: &Since<'_>, reads: Which) -> Check<(Vec<Versioned>, u64)> {
    let unread = |_| Failure::Error("conversation_unavailable");
    let page = member.agent.tail(PAGE, reads).await.map_err(unread)?;
    let (mut rows, mut more) = (page.entries, page.has_more);
    while more && !rows.iter().any(|row| since.begins_after(row)) {
        let Some(first) = rows.first().map(|row| row.entry.id().to_owned()) else {
            break;
        };
        let older = member.agent.before(first, PAGE, reads).await;
        let Some(older) = older.map_err(unread)? else {
            break;
        };
        more = older.has_more && !older.entries.is_empty();
        rows.splice(0..0, older.entries);
    }
    Ok((rows, page.head_revision))
}

async fn judge(app: &App, look: &Look, spent: &mut Spent) -> Check<Value> {
    let prompt = look.prompt.clone();
    let receipt =
        agent_runner::run_trigger(app, IDENTITY, "turn", prompt, "", &look.model, "").await;
    spent.latency_ms += receipt.latency_ms;
    spent.tokens = spent.tokens.zip(receipt.tokens).map(|(a, b)| a + b);
    if receipt.outcome != "completed" {
        return Err(Failure::Tool(
            receipt.reason.unwrap_or_else(|| "agent_run_failed".into()),
        ));
    }
    let reply = receipt.reply_text.ok_or(Failure::Error("empty_verdict"))?;
    clarp_kernel::router::extract_json(&reply)
        .map(Value::Object)
        .map_err(|_| Failure::Error("invalid_decision"))
}

/// Judges one chat each time turns of it settle, a form is made, or the user speaks while a card
/// is open, once it has been quiet for the debounce.
pub(super) async fn run_chat(
    app: App,
    agent: String,
    started_ms: i64,
    mut settled: mpsc::UnboundedReceiver<()>,
) {
    let mut chat = Chat {
        agent,
        started_ms,
        judged: None,
        judged_forms: HashSet::new(),
        judged_words: HashSet::new(),
    };
    while settled.recv().await.is_some() {
        if let Ok(config) = config(&app) {
            let quiet = Duration::from_secs(config.debounce_seconds);
            while let Ok(Some(())) = tokio::time::timeout(quiet, settled.recv()).await {}
        }
        let mut spent = Spent {
            tokens: Some(0),
            latency_ms: 0,
            withdrew: Vec::new(),
        };
        let (outcome, reason) = match chat.run(&app, &mut spent).await {
            Ok(outcome) => (outcome, None),
            Err(Failure::Skipped(reason)) => ("skipped", Some(reason.to_owned())),
            Err(Failure::Error(reason)) => ("error", Some(reason.to_owned())),
            Err(Failure::Tool(reason)) => ("error", Some(reason)),
        };
        let mut told = spent.withdrew;
        told.splice(0..0, reason);
        record(
            &app,
            "intentions",
            ID,
            outcome,
            spent.tokens,
            spent.latency_ms,
            (!told.is_empty()).then(|| told.join("; ")).as_deref(),
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
