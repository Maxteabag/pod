//! Turns a question an agent left in its chat into a native card the user can answer with a tap.
//!
//! Whether something waits on the user is for the janitor to judge: a real Pod agent
//! (`clarp-decision-catcher-janitor`, `is_janitor: true`) on the Fast Janitor Default. This
//! module gives it every reply and note since the user last spoke, and holds what must be exact:
//! one run of a chat at a time, one card for a reply, and no card once the user or the chat has
//! moved on.

use std::sync::Arc;
use std::time::Duration;

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::artifacts::ArtifactBook;
use clarp_kernel::conversation::Entry;
use clarp_protocol::module_policy::{Hook, JanitorConfig};
use clarp_speech::markup::clean_for_display;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::janitor::{self, clip, shown_end, trigger_prompt};
use crate::edge::App;
use crate::features::janitor_defaults::Tier;
use crate::features::package_control::{record, runtime_config};
use crate::fleet::{AgentRecord, Member};
use crate::janitors::agent_runner::{self, JanitorIdentity};
use crate::library::{DecisionGuard, DecisionRequest, asked_of};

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
        && agent.parent_agent_id.is_none()
}

/// The part of a chat that is judged, with what was said just before it.
#[derive(Debug, PartialEq)]
struct Window {
    conversation: Vec<Value>,
    /// The replies and notes to judge, oldest first.
    new: Vec<String>,
    /// When the first message shown was written.
    begins_ms: i64,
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
/// that is not over, which may still settle what it asked.
fn window(rows: &[Versioned], running: Option<u64>, since: &Since<'_>) -> Check<Window> {
    let mut said = Vec::new();
    let mut from = 0;
    for row in rows {
        if row.live || row.coordination.is_some() {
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
            said.push((row.entry.id(), role, text, row.ts_ms));
        }
        if since.begins_after(row) {
            from = said.len();
        }
    }
    let new: Vec<String> = said[from..]
        .iter()
        .filter(|(_, role, ..)| *role == "assistant")
        .map(|(id, ..)| (*id).to_owned())
        .collect();
    if new.is_empty() {
        return Err(Failure::Skipped("nothing_new_since_user"));
    }
    let shown = &said[from.saturating_sub(EARLIER)..];
    let earlier = from.min(EARLIER);
    Ok(Window {
        begins_ms: shown[0].3,
        conversation: shown
            .iter()
            .enumerate()
            .map(|(at, (id, role, text, _))| {
                if at < earlier {
                    return json!({"id": id, "role": role, "text": janitor::shown(text, 4000)});
                }
                // The question is often the last line of a long summary.
                let end = shown_end(text, 16_000);
                json!({"id": id, "role": role, "text": end, "new": true})
            })
            .collect(),
        new,
    })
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
            json!({"title": item.title, "question": d.question, "status": status})
        })
        .collect()
}

/// A chat as it is now, and what the janitor is asked about it.
struct Look {
    member: Arc<Member>,
    model: String,
    new: Vec<String>,
    prompt: String,
    guard: DecisionGuard,
}

struct Chat {
    agent: String,
    started_ms: i64,
    /// The newest reply that was judged. One whose run failed is judged with the next.
    judged: Option<String>,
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
        let (rows, head) = rows(&member, &since).await?;
        let running = view.status.live.as_ref().map(|live| live.turn.0);
        let window = window(&rows, running, &since)?;
        let book = &view.books.artifacts;
        let now = app.clock.now_ms();
        let payload = json!({
            "conversation": window.conversation,
            "cards": cards(book, window.begins_ms, now),
        });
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
            prompt,
            guard,
            member,
        })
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
                    self.judged = look.new.last().cloned();
                    return Ok(if created { "created" } else { "ignored" });
                }
            };
            let mut fields = card(&answer)?;
            let source = look
                .new
                .iter()
                .find(|id| answer["message_id"] == id.as_str())
                .or(look.new.last())
                .cloned()
                .unwrap_or_default();
            let reference = format!("decision-catcher:{}:{source}", self.agent);
            if look
                .member
                .agent
                .view()
                .books
                .artifacts
                .artifacts()
                .any(|item| item.reference_id == reference)
            {
                self.judged = look.new.last().cloned();
                return if created {
                    Ok("created")
                } else {
                    Err(Failure::Skipped("already_asked"))
                };
            }
            fields.insert("reference_id".into(), json!(reference));
            fields.insert(
                "payload".into(),
                json!({"source": ID, "source_message_id": source}),
            );
            let request = DecisionRequest {
                fields: &fields,
                guard: Some(look.guard),
            };
            match asked_of(app, &look.member, request).await {
                // Another of the replies may ask something too.
                Ok(_) if look.new.len() > 1 => created = true,
                Ok(_) => {
                    self.judged = look.new.last().cloned();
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
async fn rows(member: &Member, since: &Since<'_>) -> Check<(Vec<Versioned>, u64)> {
    let unread = |_| Failure::Error("conversation_unavailable");
    let page = member.agent.tail(PAGE, READS).await.map_err(unread)?;
    let (mut rows, mut more) = (page.entries, page.has_more);
    while more && !rows.iter().any(|row| since.begins_after(row)) {
        let Some(first) = rows.first().map(|row| row.entry.id().to_owned()) else {
            break;
        };
        let older = member.agent.before(first, PAGE, READS).await;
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

/// Judges one chat each time turns of it settle, once it has been quiet for the debounce.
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

fn field(value: &Value, key: &str, max: usize) -> String {
    let raw = value[key].as_str().unwrap_or_default();
    clip(&clean_for_display(raw, true), max).trim().to_owned()
}

/// The request a verdict describes, in the shape and the lengths a card takes.
fn card(answer: &Value) -> Check<Map<String, Value>> {
    let invalid = || Failure::Error("invalid_decision");
    let title = field(answer, "title", 120);
    let question = field(answer, "question", 600);
    let mut context = field(answer, "context", 1200);
    if answer["action"] != "create_decision" || title.is_empty() || question.is_empty() {
        return Err(invalid());
    }
    let mut fields = Map::new();
    match answer["response_type"].as_str() {
        Some("approval") => {
            for key in ["yes_label", "no_label"] {
                let label = field(answer, key, 60);
                if !label.is_empty() {
                    fields.insert(key.into(), json!(label));
                }
            }
        }
        Some("single_choice") => {
            let mut options = options(answer).ok_or_else(invalid)?;
            // A card has room for three; the free answer takes any of the others.
            for more in options.split_off(options.len().min(3)) {
                context.push_str(&format!("\n+ {}", field(&more, "label", 160)));
            }
            let recommended = &answer["recommended_option_id"];
            if options.iter().any(|o| o["id"] == *recommended) {
                fields.insert("recommended_option_id".into(), recommended.clone());
            }
            fields.insert("options".into(), json!(options));
            fields.insert("allow_custom_text".into(), json!(true));
        }
        _ => return Err(invalid()),
    }
    let blocking = answer["blocks_progress"].as_bool().unwrap_or(false);
    let urgent = answer["urgency"] == "high";
    if blocking || urgent {
        let reason = if context.is_empty() {
            &question
        } else {
            &context
        };
        fields.insert("priority_reason".into(), json!(reason));
    }
    fields.insert("title".into(), json!(title));
    fields.insert("question".into(), json!(question));
    fields.insert("context".into(), json!(context));
    fields.insert("response_type".into(), answer["response_type"].clone());
    fields.insert("response_effort".into(), json!("quick"));
    fields.insert("blocks_progress".into(), json!(blocking));
    fields.insert(
        "urgency".into(),
        json!(if urgent { "time_sensitive" } else { "normal" }),
    );
    Ok(fields)
}

/// The options as they were offered, each with an id a card accepts. `None`: not a choice.
fn options(answer: &Value) -> Option<Vec<Value>> {
    let mut options: Vec<Value> = Vec::new();
    for (at, option) in answer["options"].as_array()?.iter().enumerate() {
        let label = field(option, "label", 160);
        if label.is_empty() {
            return None;
        }
        let mut id = field(option, "id", 81);
        let fits = (1..=80).contains(&id.len())
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'));
        if !fits || options.iter().any(|o| o["id"] == id) {
            id = format!("option_{}", at + 1);
        }
        options.push(
            json!({"id": id, "label": label, "description": field(option, "description", 400)}),
        );
    }
    (options.len() >= 2).then_some(options)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clarp_kernel::artifacts::{Ctx, Maker, decisions::Ask};
    use clarp_kernel::conversation::{Message, Note, Reply};
    use clarp_kernel::turn::Origin;

    fn asks(id: &str, at: i64) -> Versioned {
        let entry = Entry::Message(Message {
            id: id.into(),
            text: format!("text of {id}"),
            ..Default::default()
        });
        Versioned::of(entry, 1, at)
    }

    fn says(id: &str, turn: u64, at: i64) -> Versioned {
        let entry = Entry::Reply(Reply {
            id: id.into(),
            turn,
            text: format!("text of {id}"),
            ..Default::default()
        });
        Versioned::of(entry, 1, at)
    }

    const START: Since<'static> = Since {
        judged: None,
        ms: 0,
    };

    fn new_of(rows: &[Versioned], running: Option<u64>, since: &Since<'_>) -> Vec<String> {
        window(rows, running, since).map_or_else(|_| Vec::new(), |w| w.new)
    }

    #[test]
    fn only_original_user_facing_threads() {
        let whole = AgentRecord::default();
        assert!(eligible(&whole));
        let changes: [fn(&mut AgentRecord); 4] = [
            |a| a.parent_agent_id = Some("parent".into()),
            |a| a.is_janitor = true,
            |a| a.archived_at_ms = Some(42),
            |a| a.deleted_at_ms = Some(42),
        ];
        for change in changes {
            let mut agent = whole.clone();
            change(&mut agent);
            assert!(!eligible(&agent));
        }
    }

    #[test]
    fn a_status_line_after_a_question_leaves_the_question_to_be_judged() {
        let rows = [
            says("before", 1, 5),
            asks("ask", 10),
            says("question", 2, 20),
            says("ack", 3, 22),
        ];
        let window = window(&rows, None, &START).unwrap();
        assert_eq!(window.new, ["question", "ack"]);
        assert_eq!(window.begins_ms, 5);
        let marked: Vec<_> = window
            .conversation
            .iter()
            .map(|m| (m["id"].as_str().unwrap(), m["new"] == true))
            .collect();
        assert_eq!(
            marked,
            [
                ("before", false),
                ("ask", false),
                ("question", true),
                ("ack", true)
            ]
        );
    }

    #[test]
    fn a_reply_counts_whatever_began_its_turn_and_also_when_work_followed_it() {
        let mut question = says("question", 2, 20);
        let Entry::Reply(reply) = &mut question.entry else {
            unreachable!()
        };
        reply.origin = Origin::Trigger {
            name: "decision".into(),
        };
        question.commentary = true;
        let rows = [asks("ask", 10), question.clone(), says("ack", 2, 22)];
        assert_eq!(new_of(&rows, None, &START), ["question", "ack"]);
        // What another agent was told is not the user's to answer.
        question.coordination = Some("other".into());
        assert_eq!(new_of(&[question], None, &START), [""; 0]);
    }

    #[test]
    fn nothing_is_left_to_judge_once_the_user_spoke() {
        let row = says("question", 2, 20);
        for after in [
            vec![asks("answer", 20)],
            vec![asks("answer", 21), says("answered", 3, 22)],
        ] {
            let rows = [vec![row.clone()], after].concat();
            assert_eq!(new_of(&rows, Some(3), &START), [""; 0]);
        }
        // A message that still waits to be read has no row yet.
        let waiting = |ms| Since { judged: None, ms };
        assert_eq!(
            new_of(std::slice::from_ref(&row), None, &waiting(20)),
            [""; 0]
        );
        assert_eq!(new_of(&[row], None, &waiting(19)), ["question"]);
    }

    #[test]
    fn a_running_turn_and_a_judged_reply_are_not_judged() {
        let rows = [
            asks("ask", 10),
            says("one", 2, 20),
            says("two", 3, 30),
            says("three", 4, 40),
        ];
        let since = Since {
            judged: Some("one"),
            ms: 0,
        };
        assert_eq!(new_of(&rows, None, &since), ["two", "three"]);
        assert_eq!(new_of(&rows, Some(4), &since), ["two"]);
        assert_eq!(
            window(&rows[..2], None, &since),
            Err(Failure::Skipped("nothing_new_since_user"))
        );
    }

    #[test]
    fn a_note_is_judged_as_a_reply_is() {
        let note = |id: &str, turn, at| {
            let text = format!("text of {id}");
            let trace_id = None;
            let id = id.into();
            Versioned::of(
                Entry::Note(Note {
                    id,
                    turn,
                    text,
                    trace_id,
                }),
                1,
                at,
            )
        };
        // The turn answered another agent: the note is all the user was shown of it.
        let rows = [asks("ask", 10), note("note", 2, 15)];
        assert_eq!(new_of(&rows, None, &START), ["note"]);
        assert_eq!(new_of(&rows, Some(2), &START), [""; 0]);
        let rows = [note("a", 1, 5), says("b", 2, 20), note("c", 3, 30)];
        assert_eq!(new_of(&rows, None, &START), ["a", "b", "c"]);
        let since = Since {
            judged: Some("b"),
            ms: 0,
        };
        assert_eq!(new_of(&rows, None, &since), ["c"]);
    }

    #[test]
    fn a_card_the_janitor_was_not_shown_and_a_used_reference_hold_a_card_back() {
        let mut book = ArtifactBook::new();
        let ask = Ask {
            title: "Approval".into(),
            question: json!("Ready?"),
            reference_id: "source".into(),
            ..Default::default()
        };
        let maker = Maker {
            agent_id: "a",
            session: "alice",
            persona: "Alice",
        };
        let mut ctx = Ctx {
            now_ms: 42,
            token_hex: &mut |n| "ab".repeat(n),
            taken: &|_| false,
            published: &Default::default(),
            elsewhere: &|_| false,
            page: &|_| None,
        };
        let mut made = book.ask(maker, &ask, &mut ctx).unwrap();
        let mut guard = DecisionGuard {
            conversation: "c".into(),
            head: 1,
            queue_revision: 0,
            shown: Vec::new(),
        };
        book.apply(&ArtifactBook::record(&made, 42));
        assert!(guard.covered(&book, "other", 43));
        guard.shown = DecisionGuard::open_in(&book, 43);
        assert!(!guard.covered(&book, "other", 44));
        assert!(guard.covered(&book, "source", 44));
        assert_eq!(cards(&book, 1_000, 44)[0]["status"], "open");

        let decision = made.decision.as_mut().unwrap();
        decision.status = "accepted".into();
        decision.resolved_choice = "accepted".into();
        decision.resolved_at = Some(50);
        book.apply(&ArtifactBook::record(&made, 50));
        assert!(guard.covered(&book, "source", 51));
        assert_eq!(cards(&book, 45, 51)[0]["status"], "accepted");
        assert!(cards(&book, 51, 52).is_empty());
    }

    #[test]
    fn an_approval_carries_only_what_a_card_takes() {
        let mut answer = json!({"action":"create_decision","response_type":"approval","question":"Skal jeg sende?",
            "yes_label":"Send","title":" ","blocks_progress":true,"urgency":"high","payload":{"unsafe":true}});
        assert!(card(&answer).is_err());
        answer["title"] = json!("ø".repeat(300));
        let fields = card(&answer).unwrap();
        assert_eq!(fields["title"].as_str().unwrap().chars().count(), 120);
        assert_eq!(fields["yes_label"], "Send");
        assert_eq!(fields["urgency"], "time_sensitive");
        assert_eq!(fields["priority_reason"], answer["question"]);
        for absent in ["no_label", "options", "payload"] {
            assert!(!fields.contains_key(absent), "{absent}");
        }
        answer["action"] = json!("execute");
        assert!(card(&answer).is_err());
    }

    #[test]
    fn a_choice_keeps_every_alternative_the_agent_offered() {
        let labels = |fields: &Map<String, Value>| -> Vec<String> {
            let options = fields["options"].as_array().unwrap();
            let label = |o: &Value| o["label"].as_str().unwrap().to_owned();
            options.iter().map(label).collect()
        };
        let mut answer = json!({"action":"create_decision","response_type":"single_choice",
            "title":"Choose a location","question":"Which region?","recommended_option_id":"east",
            "options":[{"id":"east","label":"East"},{"id":"east","label":"Skip for now"},
            {"id":"bad id","label":"Other"},{"id":"west","label":"West"}]});
        let fields = card(&answer).unwrap();
        assert_eq!(labels(&fields), ["East", "Skip for now", "Other"]);
        let ids = fields["options"].as_array().unwrap().iter();
        let ids: Vec<_> = ids.map(|o| o["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["east", "option_2", "option_3"]);
        assert_eq!(fields["context"], "\n+ West");
        assert_eq!(fields["recommended_option_id"], "east");
        assert_eq!(fields["allow_custom_text"], true);
        for bad in [
            Value::Null,
            json!("invalid"),
            json!([{"id":"east","label":"East"}]),
            json!([{"id":"east","label":"East"},{"id":"west"}]),
        ] {
            answer["options"] = bad;
            assert!(card(&answer).is_err());
        }
    }
}
