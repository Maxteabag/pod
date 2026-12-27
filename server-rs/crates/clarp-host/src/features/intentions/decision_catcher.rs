//! Turns a question an agent left in its chat, or a form it needs filled in, into a native card.
//!
//! Whether something waits on the user is for the janitor to judge: a real Pod agent
//! (`clarp-decision-catcher-janitor`, `is_janitor: true`) on the Fast Janitor Default. This
//! module gives it every reply and note since the user last spoke and what the agent made
//! ([`made`]), and holds what must be exact: one run of a chat at a time, one card for a reply
//! or a form, and no card once the user or the chat has moved on.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::artifacts::ArtifactBook;
use clarp_kernel::artifacts::form_cards::{FORM, unanswered};
use clarp_kernel::conversation::Entry;
use clarp_protocol::module_policy::{Hook, JanitorConfig};
use clarp_speech::markup::clean_for_display;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::janitor::{self, shown_end, trigger_prompt};
use crate::edge::App;
use crate::features::janitor_defaults::Tier;
use crate::features::package_control::{record, runtime_config};
use crate::fleet::{AgentRecord, Member};
use crate::janitors::agent_runner::{self, JanitorIdentity};
use crate::library::{DecisionGuard, DecisionRequest, asked_of};

pub(super) mod made;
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
    Skipped(&'static str),
    Error(&'static str),
}

type Check<T> = Result<T, Failure>;

/// What the runs of the model have cost, kept also when no card comes of them.
struct Spent {
    tokens: Option<u64>,
    latency_ms: u64,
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
        && !agent.is_oracle_internal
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

/// Where the replies to judge begin: after the user's last words and the last reply judged.
struct Since<'a> {
    judged: Option<&'a str>,
    /// The Host's start, or the user's newest message that still waits to be read.
    ms: i64,
}

impl Since<'_> {
    fn begins_after(&self, row: &Versioned) -> bool {
        by_user(row) || row.ts_ms <= self.ms || self.judged == Some(row.entry.id())
    }
}

fn by_user(row: &Versioned) -> bool {
    matches!(&row.entry, Entry::Message(m)
        if row.coordination.is_none() && !m.unminted && m.sender.is_none() && m.origin.is_user_send())
}

/// Every reply and every note the user was shown counts, whatever began its turn: the answer
/// to a card, a goal's wake and another agent's message begin turns too. `running`: the turn
/// that is not over, which may still settle what it asked. `form_ms`: when the first of the
/// forms to judge was made. What was said to other agents from then on is shown with it, as it
/// may be all that was said of the form.
fn window(
    rows: &[Versioned],
    running: Option<u64>,
    since: &Since<'_>,
    form_ms: Option<i64>,
) -> Window {
    let mut said = Vec::new();
    let mut from = 0;
    for row in rows {
        // A note is the user's to read, whomever its turn answers.
        let to_agent = row.coordination.is_some() && !matches!(row.entry, Entry::Note(_));
        if row.live || to_agent && form_ms.is_none_or(|made| row.ts_ms < made) {
            continue;
        }
        let (role, text) = match &row.entry {
            Entry::Message(m) if by_user(row) => ("user", &m.text),
            Entry::Reply(r) if running != Some(r.turn) => ("assistant", &r.text),
            Entry::Note(n) if running != Some(n.turn) => ("assistant", &n.text),
            _ => continue,
        };
        let text = clean_for_display(text, false);
        if !text.is_empty() {
            said.push((row.entry.id(), role, text, row.ts_ms, to_agent));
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
    let shown = &said[from.saturating_sub(EARLIER)..];
    let earlier = from.min(EARLIER);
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

/// The cards the user has open, and those that ended while what is shown was said.
fn cards(book: &ArtifactBook, begins_ms: i64, now: i64) -> Vec<Value> {
    book.artifacts()
        .filter(|item| item.deleted_at.is_none())
        .filter_map(|item| Some((item, item.decision.as_ref()?)))
        .filter(|(_, d)| d.open(now) || d.resolved_at.is_some_and(|at| at >= begins_ms))
        .map(|(item, d)| {
            let status = if d.open(now) {
                "open"
            } else {
                &d.resolved_choice
            };
            let mut card = json!({"title": item.title, "question": d.question, "status": status});
            if let Some(form) = item.form_asked() {
                card["form_id"] = json!(form);
            }
            card
        })
        .collect()
}

/// A chat as it is now, and what the janitor is asked about it.
struct Look {
    member: Arc<Member>,
    model: String,
    new: Vec<String>,
    /// The forms no run has judged yet.
    forms: Vec<String>,
    prompt: String,
    guard: DecisionGuard,
}

struct Chat {
    agent: String,
    started_ms: i64,
    /// The newest reply that was judged. One whose run failed is judged with the next.
    judged: Option<String>,
    judged_forms: HashSet<String>,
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
        let view = member.agent.view();
        if member.agent.is_dormant() || view.status.moved.is_some() {
            return Err(Failure::Skipped("inactive_chat"));
        }
        let now = app.clock.now_ms();
        let forms: Vec<_> = made::new_forms(&view, self.started_ms, now)
            .into_iter()
            .filter(|form| !self.judged_forms.contains(&form.artifact_id))
            .collect();
        // What a helper says is its maker's to read. A form of its own only the user can answer.
        if member.record.parent_agent_id.is_some() && forms.is_empty() {
            return Err(Failure::Skipped("not_user_facing"));
        }
        let form_ms = forms.iter().map(|form| form.created_at).min();
        let forms: Vec<String> = forms.iter().map(|f| f.artifact_id.clone()).collect();
        // A message of the user's need not have a row until a turn reads it.
        let mut spoke_ms = self.started_ms;
        if view.status.queue_depth > 0 {
            let (waiting, _) = member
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
        let (rows, head) = rows(&member, &since, reads).await?;
        let running = view.status.live.as_ref().map(|live| live.turn.0);
        let window = window(&rows, running, &since, form_ms);
        if window.new.is_empty() && forms.is_empty() {
            return Err(Failure::Skipped("nothing_new_since_user"));
        }
        let book = &view.books.artifacts;
        let begins_ms = window.begins_ms.into_iter().chain(form_ms).min();
        let begins_ms = begins_ms.unwrap_or(now);
        let (artifacts, not_shown) = made::rows(book, &forms, begins_ms, now);
        let mut payload = json!({
            "conversation": window.conversation,
            "artifacts": artifacts,
            "cards": cards(book, begins_ms, now),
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
            prompt,
            guard,
            member,
        })
    }

    fn settled(&mut self, look: Look) {
        self.judged = look.new.last().cloned().or(self.judged.take());
        self.judged_forms.extend(look.forms);
    }

    /// Judges the chat until there is nothing more to ask of the user. A card is made only of
    /// a verdict on the chat as it still is; when that changed meanwhile, it is judged again.
    async fn run(&mut self, app: &App, spent: &mut Spent) -> Check<&'static str> {
        let mut created = false;
        let mut verdict: Option<(String, Value)> = None;
        loop {
            let look = match self.look(app).await {
                Err(Failure::Skipped(_)) if created => return Ok("created"),
                look => look?,
            };
            let answer = match verdict.take() {
                Some((prompt, answer)) if prompt == look.prompt => answer,
                _ => {
                    let answer = judge(app, &look, spent).await?;
                    if answer["action"] != "ignore" {
                        verdict = Some((look.prompt, answer));
                        continue;
                    }
                    self.settled(look);
                    return Ok(if created { "created" } else { "ignored" });
                }
            };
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
        return Err(Failure::Error("agent_run_failed"));
    }
    let reply = receipt.reply_text.ok_or(Failure::Error("empty_verdict"))?;
    clarp_kernel::router::extract_json(&reply)
        .map(Value::Object)
        .map_err(|_| Failure::Error("invalid_decision"))
}

/// Judges one chat each time turns of it settle or a form is made, once it has been quiet for
/// the debounce.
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
    };
    while settled.recv().await.is_some() {
        if let Ok(config) = config(&app) {
            let quiet = Duration::from_secs(config.debounce_seconds);
            while let Ok(Some(())) = tokio::time::timeout(quiet, settled.recv()).await {}
        }
        let mut spent = Spent {
            tokens: Some(0),
            latency_ms: 0,
        };
        let (outcome, reason) = match chat.run(&app, &mut spent).await {
            Ok(outcome) => (outcome, None),
            Err(Failure::Skipped(reason)) => ("skipped", Some(reason)),
            Err(Failure::Error(reason)) => ("error", Some(reason)),
        };
        record(
            &app,
            "intentions",
            ID,
            outcome,
            spent.tokens,
            spent.latency_ms,
            reason,
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
