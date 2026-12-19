//! Only settled, visible replies can lead to a card. Capture has its own
//! debounce and inference path and never waits for this one.

use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use clarp_actor::conversation::{Versioned, Which};
use clarp_kernel::conversation::Entry;
use clarp_protocol::module_policy::{Hook, JanitorConfig, ModulePolicy};
use clarp_speech::markup::clean_for_display;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::inference::{self, Failure};
use super::janitor::{Row, clip};
use crate::edge::App;
use crate::features::package_control::{record, runtime_config};
use crate::fleet::{AgentRecord, Member};
use crate::library::{DecisionGuard, DecisionRequest, asked_of};

const ID: &str = "decision_catcher";
type Check<T> = Result<T, Failure>;

fn config(app: &App) -> Check<(JanitorConfig, ModulePolicy)> {
    let pair = runtime_config(app, "intentions", ID).ok_or(Failure::Skipped("disabled"))?;
    match pair.0.hook {
        Hook::OnTurnFinished | Hook::OnMessageOrTurnSettled => Ok(pair),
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

fn visible(text: &str) -> String {
    clean_for_display(text, false)
}

#[allow(clippy::expect_used)]
fn actionable(text: &str) -> bool {
    static NOISE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?is)```.*?(?:```|$)|~~~.*?(?:~~~|$)|`[^`\n]*`|(?:\w+://|www\.)\S+|\]\([^)]*\)|\b(?:is there |want me to do |do you want me to do )?anything else(?: i can (?:help with|do(?: for you)?))?\s*\?|\blet me know if you (?:need|want|would like|'d like) anything else\s*\??"
    ).expect("constant markup and closing patterns")
    });
    static CUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)\?|\b(?:approve|approval|confirm|shall i|should i|would you like|do you want|which option|choose between|let me know which|godkjenn(?:e|ing)?|bekreft(?:e)?|skal jeg|vil du|hvilken)\b"
    ).expect("constant question patterns")
    });
    let plain = NOISE.replace_all(text, " ");
    plain.chars().any(char::is_alphabetic) && CUE.is_match(&plain)
}

fn recent(entries: &[Versioned], row: &Row) -> Check<Vec<Value>> {
    let mut messages = Vec::new();
    let mut found = false;
    for entry in entries {
        if entry.coordination.is_some() || entry.live || entry.commentary {
            continue;
        }
        let (role, text) = match &entry.entry {
            Entry::Message(m) if !m.unminted && m.sender.is_none() && m.origin.is_user_send() => {
                if found || entry.ts_ms > row.at_ms {
                    return Err(Failure::Skipped("user_replied"));
                }
                ("user", &m.text)
            }
            Entry::Reply(r) if r.origin.is_user_send() => {
                if r.id == row.id {
                    found = true;
                    continue;
                }
                ("assistant", &r.text)
            }
            _ => continue,
        };
        if !found {
            messages.push((role, text));
        }
    }
    if !found {
        return Err(Failure::Skipped("reply_not_visible"));
    }
    Ok(messages
        .iter()
        .rev()
        .take(3)
        .rev()
        .map(|(role, text)| json!({"role":role,"text":clip(&visible(text), 1200)}))
        .collect())
}

struct Candidate {
    agent: String,
    turn: u64,
    row: Row,
    reference: String,
}

impl Candidate {
    async fn snapshot(&self, app: &App) -> Check<(Arc<Member>, DecisionGuard, Value)> {
        let member = app
            .fleet
            .directory()
            .anyone(&self.agent)
            .cloned()
            .filter(|m| {
                m.record.agent_id == self.agent
                    && eligible(&m.record)
                    && m.record.conversation_id == self.row.conversation
                    && !m.agent.is_dormant()
                    && m.agent.view().status.moved.is_none()
            })
            .ok_or(Failure::Skipped("inactive_chat"))?;
        let page = member
            .agent
            .tail(64, Which::WithoutAutomatedOrCoordination)
            .await
            .map_err(|_| Failure::Error("conversation_unavailable", None))?;
        let messages = recent(&page.entries, &self.row)?;
        let view = member.agent.view();
        // Queued sends need not have a transcript row until the next
        // turn starts. Fence the queue revision alongside the transcript.
        if view.status.queue_depth > 0 {
            let (waiting, _) = member
                .agent
                .queue()
                .await
                .map_err(|_| Failure::Error("queue_unavailable", None))?;
            if waiting
                .iter()
                .any(|w| w.origin.is_user_send() && w.accepted_at_ms >= self.row.at_ms)
            {
                return Err(Failure::Skipped("user_replied"));
            }
        }
        let last = view
            .status
            .last
            .as_ref()
            .filter(|t| t.id.0 == self.turn && t.origin.is_user_send())
            .ok_or(Failure::Skipped("superseded_or_internal_turn"))?;
        let guard = DecisionGuard {
            conversation: self.row.conversation.clone(),
            head: page.head_revision,
            queue_revision: view.status.queue_revision,
            since_ms: last
                .accepted_at_ms
                .min(self.row.at_ms.saturating_sub(300_000)),
        };
        let book = &view.books.artifacts;
        let now = app.clock.now_ms();
        if guard.covered(book, &self.reference, now) {
            return Err(Failure::Skipped("already_asked"));
        }
        let titles = book
            .artifacts()
            .filter(|a| a.deleted_at.is_none() && a.decision.as_ref().is_some_and(|d| d.open(now)))
            .map(|a| clip(&a.title, 160))
            .collect::<Vec<_>>();
        // The question is often the last line of a long summary.
        let text = &self.row.text;
        let start = text.char_indices().rev().nth(15999).map_or(0, |(at, _)| at);
        let candidate = &text[start..];
        let input = json!({"recent":messages, "candidate":candidate, "pending_titles":titles});
        Ok((member, guard, input))
    }

    async fn run(
        &mut self,
        app: &App,
        tokens: &mut Option<u64>,
        latency: &mut u64,
    ) -> Check<&'static str> {
        let (settings, _) = config(app)?;
        if !app
            .fleet
            .directory()
            .by_id(&self.agent)
            .is_some_and(|m| eligible(&m.record))
        {
            return Err(Failure::Skipped("not_user_facing"));
        }
        self.row.text = visible(&self.row.text);
        if !actionable(&self.row.text) {
            return Err(Failure::Skipped("no_question"));
        }
        tokio::time::sleep(Duration::from_secs(settings.debounce_seconds)).await;
        let (member, _, input) = self.snapshot(app).await?;
        let (cfg, policy) = config(app)?;
        let start = Instant::now();
        let result = inference::evaluate(app, ID, &member.record, &cfg, &policy, &input).await;
        *latency = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let (answer, usage) = result?;
        *tokens = usage;
        let Some(mut fields) = sanitize(&answer)? else {
            return Ok("ignored");
        };
        fields.insert("reference_id".into(), json!(self.reference));
        fields.insert(
            "payload".into(),
            json!({"source":ID,"source_message_id":self.row.id}),
        );
        let (current, guard, _) = self.snapshot(app).await?;
        if config(app)? != (cfg, policy) || current.record.bound() {
            return Err(Failure::Skipped("settings_changed"));
        }
        let request = DecisionRequest {
            fields: &fields,
            guard: Some(guard),
        };
        match asked_of(app, &current, request).await {
            Ok(_) => Ok("created"),
            Err(e) if e.message() == "decision source changed" => {
                Err(Failure::Skipped("source_changed"))
            }
            Err(_) => Err(Failure::Error("decision_creation_failed", usage)),
        }
    }
}

pub(super) fn schedule(app: &App, agent: &str, row: &Row, turn: u64) {
    let app = app.clone();
    let mut candidate = Candidate {
        agent: agent.to_owned(),
        turn,
        row: row.clone(),
        reference: format!("decision-catcher:{agent}:{}", row.id),
    };
    tokio::spawn(async move {
        let (mut tokens, mut latency) = (None, 0);
        match candidate.run(&app, &mut tokens, &mut latency).await {
            Ok(outcome) => record(&app, ID, outcome, tokens, latency, None),
            Err(Failure::Skipped(reason)) => record(&app, ID, "skipped", Some(0), 0, Some(reason)),
            Err(Failure::Error(reason, usage)) => {
                record(&app, ID, "error", usage.or(tokens), latency, Some(reason))
            }
        }
    });
}

fn field(value: &Value, key: &str, max: usize) -> String {
    let raw = value[key].as_str().unwrap_or_default();
    clip(&clean_for_display(raw, true), max).trim().to_owned()
}

fn choices(answer: &Value) -> Vec<Value> {
    let mut options: Vec<Value> = Vec::new();
    for option in answer["options"].as_array().into_iter().flatten() {
        let id = field(option, "id", 81);
        let label = field(option, "label", 160);
        if id.is_empty()
            || id.len() > 80
            || label.is_empty()
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || options.iter().any(|o| o["id"] == id || o["label"] == label)
        {
            continue;
        }
        options.push(json!({"id":id,"label":label,"description":field(option,"description",400)}));
        if options.len() == 4 {
            break;
        }
    }
    options
}

fn sanitize(answer: &Value) -> Check<Option<Map<String, Value>>> {
    let invalid = Failure::Error("invalid_decision", None);
    match answer["action"].as_str() {
        Some("ignore") => return Ok(None),
        Some("create_decision") => {}
        _ => return Err(invalid),
    }
    let title = field(answer, "title", 120);
    let question = field(answer, "question", 600);
    let mut context = field(answer, "context", 1200);
    if title.is_empty() || question.is_empty() {
        return Err(invalid);
    }
    let mut fields = Map::new();
    match answer["response_type"].as_str() {
        Some("approval") => {
            fields.insert("yes_label".into(), json!(field(answer, "yes_label", 60)));
            fields.insert("no_label".into(), json!(field(answer, "no_label", 60)));
        }
        Some("single_choice") => {
            let mut options = choices(answer);
            // Native questions take two or three buttons and a free-text answer.
            if options.len() == 4 {
                let extra = options.remove(3);
                context.push_str(&format!("\n+ {}", field(&extra, "label", 160)));
            }
            if options.len() < 2 {
                // A malformed clarification is never permission for an action.
                let norwegian = question.split_whitespace().any(|w| {
                    matches!(
                        w.to_lowercase().as_str(),
                        "hvilken" | "hvilket" | "hva" | "skal" | "vil" | "jeg" | "du" | "hvor"
                    )
                });
                let (later, skip) = if norwegian {
                    ("Spør senere", "Hopp over")
                } else {
                    ("Ask later", "Skip")
                };
                options = vec![
                    json!({"id":"later","label":later}),
                    json!({"id":"skip","label":skip}),
                ];
            } else if options
                .iter()
                .any(|o| o["id"] == answer["recommended_option_id"])
            {
                fields.insert(
                    "recommended_option_id".into(),
                    answer["recommended_option_id"].clone(),
                );
            }
            fields.insert("options".into(), json!(options));
            fields.insert("allow_custom_text".into(), json!(true));
        }
        _ => return Err(invalid),
    }
    let blocking = answer["blocks_progress"].as_bool().unwrap_or(false);
    let urgent = answer["urgency"] == "high";
    if blocking || urgent {
        fields.insert(
            "priority_reason".into(),
            json!(if context.is_empty() {
                &question
            } else {
                &context
            }),
        );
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
    Ok(Some(fields))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clarp_kernel::artifacts::{ArtifactBook, Ctx, Maker, decisions::Ask};
    use clarp_kernel::conversation::{Message, Reply};

    #[test]
    fn cues_only_count_in_visible_prose() {
        for text in [
            "See https://example.org/p?approve=true",
            "[docs](/ref?x)",
            "```rust\nconfirm()?\n```",
            "Use `foo()?`.",
            "~~~\napprove?\n~~~",
            "<team>Confirm?</team>All done.",
            "Anything else I can help with?",
            "Done. Want me to do anything else?",
            "Is there anything else?",
            "Let me know if you need anything else",
            "Confirmed and approved.",
        ] {
            assert!(!actionable(&visible(text)), "{text}");
        }
        for text in [
            "<speak>Ready to ship?</speak>",
            "Which region?",
            "Please approve the spend.",
            "Confirm the change",
            "Skal jeg sende dette",
            "Godkjenn kjøpet",
            "Vil du vente?",
            "Which option works? Anything else I can help with?",
        ] {
            assert!(actionable(&visible(text)), "{text}");
        }
    }

    #[test]
    fn only_original_user_facing_threads() {
        let mut agent = AgentRecord::default();
        assert!(eligible(&agent));
        agent.parent_agent_id = Some("parent".into());
        assert!(!eligible(&agent));
        agent.parent_agent_id = None;
        agent.is_janitor = true;
        assert!(!eligible(&agent));
        agent.is_janitor = false;
        agent.archived_at_ms = Some(42);
        assert!(!eligible(&agent));
        agent.archived_at_ms = None;
        agent.deleted_at_ms = Some(42);
        assert!(!eligible(&agent));
    }

    #[test]
    fn new_user_send_supersedes_candidate_even_in_same_millisecond() {
        let row = Row {
            id: "a".into(),
            text: "Ship?".into(),
            conversation: "c".into(),
            at_ms: 10,
            user: false,
        };
        let mut entries = vec![Versioned::of(
            Entry::Reply(Reply {
                id: row.id.clone(),
                ..Default::default()
            }),
            1,
            10,
        )];
        assert!(recent(&entries, &row).is_ok());
        entries[0].commentary = true;
        assert!(recent(&entries, &row).is_err());
        entries[0].commentary = false;
        entries.push(Versioned::of(Entry::Message(Message::default()), 2, 10));
        for ts in [10, 11] {
            entries[1].ts_ms = ts;
            assert_eq!(
                recent(&entries, &row),
                Err(Failure::Skipped("user_replied"))
            );
        }
    }

    #[test]
    fn pending_turn_and_replayed_reference_are_both_covered() {
        let mut book = ArtifactBook::new();
        let mut card = book
            .ask(
                Maker {
                    agent_id: "a",
                    session: "alice",
                    persona: "Alice",
                },
                &Ask {
                    title: "Approval".into(),
                    question: json!("Ready?"),
                    reference_id: "source".into(),
                    ..Default::default()
                },
                &mut Ctx {
                    now_ms: 42,
                    token_hex: &mut |n| "ab".repeat(n),
                    taken: &|_| false,
                    published: &Default::default(),
                    elsewhere: &|_| false,
                    page: &|_| None,
                },
            )
            .unwrap();
        let mut guard = DecisionGuard {
            conversation: "c".into(),
            head: 1,
            queue_revision: 0,
            since_ms: 42,
        };
        book.apply(&ArtifactBook::record(&card, 42));
        assert!(guard.covered(&book, "other", 43));
        guard.since_ms = 43;
        assert!(!guard.covered(&book, "other", 44));
        card.decision.as_mut().unwrap().status = "accepted".into();
        book.apply(&ArtifactBook::record(&card, 44));
        assert!(guard.covered(&book, "source", 45));
    }

    #[test]
    fn strict_action_and_native_approval_fields() {
        assert_eq!(sanitize(&json!({"action":"ignore"})).unwrap(), None);
        assert!(sanitize(&json!({"action":"execute"})).is_err());
        let mut answer = json!({"action":"create_decision","response_type":"approval","question":"Skal jeg sende?",
            "yes_label":"Send","no_label":"Nei","title":" ","blocks_progress":true,"urgency":"high","payload":{"unsafe":true}});
        assert!(sanitize(&answer).is_err());
        answer["title"] = json!("ø".repeat(300));
        let fields = sanitize(&answer).unwrap().unwrap();
        assert_eq!(fields["title"].as_str().unwrap().chars().count(), 120);
        assert_eq!(fields["yes_label"], "Send");
        assert_eq!(fields["urgency"], "time_sensitive");
        assert_eq!(fields["priority_reason"], answer["question"]);
        assert!(!fields.contains_key("options") && !fields.contains_key("payload"));
        answer["question"] = json!("");
        assert!(sanitize(&answer).is_err());
    }

    #[test]
    fn choice_filters_invalid_options_and_never_converts_to_consent() {
        let mut answer = json!({"action":"create_decision","response_type":"single_choice",
            "title":"Choose a location","question":"Which region?","recommended_option_id":"east",
            "options":[{"id":"east","label":"East"},{"id":"east","label":"Duplicate"},
            {"id":"bad id","label":"Bad"},{"id":"west","label":"West","description":"Closer"}]});
        let fields = sanitize(&answer).unwrap().unwrap();
        assert_eq!(fields["options"].as_array().unwrap().len(), 2);
        assert_eq!(fields["recommended_option_id"], "east");
        assert_eq!(fields["allow_custom_text"], true);
        for bad in [
            Value::Null,
            json!("invalid"),
            json!([{"id":"east","label":"East"}]),
        ] {
            answer["options"] = bad;
            let fallback = sanitize(&answer).unwrap().unwrap();
            assert_eq!(fallback["response_type"], "single_choice");
            assert_eq!(fallback["options"].as_array().unwrap().len(), 2);
            assert!(!fallback.contains_key("recommended_option_id"));
        }
    }
}
