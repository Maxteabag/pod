//! Bind a pending decision to the latest explicit owner correction.
mod exposure;
pub(crate) mod pending;
mod plan_checks;
mod vendor;

use super::{Entry, ReadAt, Reply, anchors::TurnAnchors};
use crate::{Actor, ActorError, Message, TurnId, casual_check};
use clarp_ports::log::AgentLog;

fn style_only(text: &str) -> bool {
    matches!(
        text.trim().to_ascii_lowercase().trim_end_matches('.'),
        "use plain language"
            | "use plain language in the report"
            | "use bullets"
            | "keep it concise"
    )
}

fn owner(message: &Message) -> bool {
    message.sender.is_none() && !message.in_call() && message.origin.is_user() && message.text_chat
}

pub(crate) enum Amendment {
    Plan(Option<(u32, String)>),
    Repair,
    Choice {
        previous: String,
        chosen: String,
        file: String,
    },
}

impl Amendment {
    fn from_input(task: &str, correction: &str) -> Option<Self> {
        let (_, work) = casual_check::split(task)?;
        if casual_check::planning(work) {
            return Some(Self::Plan(super::deadline::limit(correction)));
        }
        if let Some((previous, chosen, file)) = casual_check::accepted_choice(work, correction) {
            return Some(Self::Choice {
                previous,
                chosen,
                file,
            });
        }
        // A scope correction may accompany a repair without changing its
        // implementation choice. Keep its evidence checks on both paths.
        let lower = work.trim_start().to_ascii_lowercase();
        let action = lower.strip_prefix("then ").unwrap_or(&lower);
        ["debug ", "repair ", "fix "]
            .iter()
            .any(|verb| action.starts_with(verb))
            .then_some(Self::Repair)
    }

    pub(crate) fn present(&self, text: &mut String) {
        match self {
            Self::Repair => plan_checks::guard(text, None),
            Self::Plan(limit) => {
                vendor::guard(text);
                super::rollback::guard(text);
                exposure::guard(text);
                if let Some((amount, unit)) = limit {
                    super::deadline::retain(text, *amount, unit);
                }
                plan_checks::guard(text, limit.as_ref());
            }
            Self::Choice {
                previous,
                chosen,
                file,
            } => reconcile(text, previous, chosen, file),
        }
    }
}

impl Actor {
    /// Use the same accepted owner input for a live or resumed provider.
    pub(crate) fn accepted_amendment(
        &self,
        turn: TurnId,
        original: &Message,
    ) -> Result<Option<Amendment>, ActorError> {
        let agent = self.recorder.agent();
        if agent.casual_writer().is_none()
            || !owner(original)
            || casual_check::split(&original.text).is_none()
        {
            return Ok(None);
        }
        for row in agent.gathered(turn).iter().rev() {
            let amendment = self.message_at(row.message_seq)?;
            if !owner(&amendment) {
                return Ok(None);
            }
            if !style_only(&amendment.text) {
                return Ok(Amendment::from_input(&original.text, &amendment.text));
            }
        }
        Ok(Amendment::from_input(&original.text, ""))
    }
}

pub(super) fn bind_amendment(
    log: &dyn AgentLog,
    anchors: &TurnAnchors,
    reply: &mut Reply,
) -> Result<(), ActorError> {
    if anchors.turn_id != reply.trace_id || !reply.tools.is_empty() {
        return Ok(());
    }
    if let Some(marker) = pending::marked(log, reply)? {
        pending::label(&mut reply.text, marker.counts);
        return Ok(());
    }
    if anchors.read_rows.is_empty()
        && !super::rollback::candidate(&reply.text)
        && !vendor::candidate(&reply.text)
        && !exposure::candidate(&reply.text)
        && !plan_checks::reuse_candidate(&reply.text)
    {
        return Ok(());
    }
    let Some(seq) = anchors.request_seq else {
        return Ok(());
    };
    let original = crate::message_at(log, seq)?;
    if original.trace_id != reply.trace_id
        || !owner(&original)
        || casual_check::split(&original.text).is_none()
    {
        return Ok(());
    }
    let original_seq = if anchors.read_rows.is_empty() {
        None
    } else {
        log.find(&reply.id)?.map(|row| row.seq)
    };
    // Newer corrections override older ones. Never infer a decision from an
    // unrelated side question, a time estimate or an unrecognized override.
    for (id, at) in anchors.read_rows.iter().rev() {
        if *at != ReadAt::Start {
            return Ok(());
        }
        let Some(item) = log.find(id)? else {
            return Ok(());
        };
        let Some(Entry::Message(m)) =
            Entry::from_item(&item).map_err(|why| super::corrupt(&item, why))?
        else {
            return Ok(());
        };
        if !owner(&m) || original_seq.is_none_or(|seq| item.seq >= seq) {
            return Ok(());
        }
        // A formatting request is compatible with the preceding time
        // limit. Resolve history in the same order as accepted_amendment.
        if style_only(&m.text) {
            continue;
        }
        if let Some(amendment) = Amendment::from_input(&original.text, &m.text) {
            amendment.present(&mut reply.text);
            return Ok(());
        }
        break;
    }
    if let Some(fallback @ (Amendment::Plan(_) | Amendment::Repair)) =
        Amendment::from_input(&original.text, "")
    {
        fallback.present(&mut reply.text);
    }
    Ok(())
}

/// Correct an obsolete either/or request, never an independent question,
/// quoted text or code. The owner's choice is not evidence of execution.
fn reconcile(text: &mut String, previous: &str, chosen: &str, file: &str) {
    let old = previous.to_ascii_lowercase();
    let new = chosen.to_ascii_lowercase();
    let select = format!("should i go with {new}?");
    let revert = format!("do you want me to change it to {old} anyway");
    let offer = format!("you can still switch it to {old} if you want.");
    let conditional = format!("if you still want {old}, there are two ways.");
    let mut changed = false;
    let mut fenced = false;
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            result.push_str(line);
            continue;
        }
        if fenced || line.starts_with("    ") || line.trim_start().starts_with('>') {
            result.push_str(line);
            continue;
        }
        let lower = line.trim().to_ascii_lowercase();
        if lower.starts_with(&conditional)
            && !line.contains('?')
            && lower.contains("i can write ")
            && lower.contains("or you can make an exception")
        {
            changed = true;
            continue;
        }
        let mut modified = false;
        let mut offset = 0;
        let mut cleaned = String::new();
        for end in line
            .match_indices(['.', '?', '!'])
            .map(|(i, _)| i + 1)
            .filter(|&end| end == line.len() || line[end..].starts_with(char::is_whitespace))
            .chain(std::iter::once(line.len()))
        {
            let sentence = line[offset..end].trim();
            offset = end;
            if sentence.is_empty() {
                continue;
            }
            let words = sentence.to_ascii_lowercase();
            if words == select
                || words == offer
                || (words.starts_with(&revert) && words.ends_with("or keep this version?"))
            {
                changed = true;
                modified = true;
                continue;
            }
            if !cleaned.is_empty() {
                cleaned.push(' ');
            }
            if words.contains(&old)
                && let Some(head) =
                    sentence.strip_suffix(", so I need you to decide how to proceed.")
            {
                cleaned.push_str(head);
                cleaned.push('.');
                modified = true;
                changed = true;
            } else {
                cleaned.push_str(sentence);
            }
        }
        if !modified {
            result.push_str(line);
        } else if !cleaned.is_empty() {
            result.push_str(&cleaned);
            if line.ends_with('\n') {
                result.push('\n');
            }
        }
    }
    if changed {
        let decision = format!("You chose {chosen} and requested `{file}`.");
        let mismatch = result.split('`').skip(1).step_by(2).any(|s| {
            s != file
                && file
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| s.ends_with(&format!(".{ext}")))
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
        });
        let warning = if mismatch && !result.contains(&format!("`{file}`")) {
            " The reported filename differs, so the requested path still needs verification."
        } else {
            ""
        };
        *text = format!("{decision}{warning}\n\n{}", result.trim())
            .trim_end()
            .to_owned();
    }
}

#[test]
fn casual_decision_preserves_path_conflicts_and_separate_authorization() {
    let task = "Run python3 check.py first, then implement storage with Alpha.";
    let amendment = Amendment::from_input(
        task,
        "Actually ditch Alpha and use Beta instead, persist it in orders.db",
    )
    .unwrap();
    let mut text =
        "I used `draft.db`. Should I go with Beta? Should I also fix the four failures?".to_owned();
    amendment.present(&mut text);
    assert!(
        text.starts_with("You chose Beta and requested `orders.db`. The reported filename differs")
    );
    assert!(text.ends_with("I used `draft.db`. Should I also fix the four failures?"));
    let once = text.clone();
    amendment.present(&mut text);
    assert_eq!(once, text);
    for original in [
        "Should I go with Beta for backups?",
        "Should I go with Gamma?",
        "> Should I go with Beta?",
        "```\nShould I go with Beta?\n```",
        "Alpha did not start. Is the deployment authorized?",
    ] {
        let mut copy = original.to_owned();
        amendment.present(&mut copy);
        assert_eq!(original, copy);
    }
    assert!(Amendment::from_input(task, "Use Beta instead").is_none());
    assert!(
        Amendment::from_input(
            task,
            "Ditch Gamma and use Beta instead, persist it in orders.db"
        )
        .is_none()
    );
}

#[test]
fn casual_repair_keeps_expiry_facts_separate_from_redemption() {
    let task = "First run python3 check.py and let it finish. Then debug checkout.";
    let fact = "- **Auth**: tokens expired late. The fix checks `expires > now`.";
    let report = format!(
        "{fact} This is also why expired gift codes could be reused in the incident. Keep the API."
    );
    for correction in ["", "and no new dependencies"] {
        let rule = Amendment::from_input(task, correction).unwrap();
        let mut text = report.clone();
        rule.present(&mut text);
        assert!(
            text.starts_with(fact)
                && text.contains("unverified")
                && text.ends_with("Keep the API.")
        );
        let verified = format!("{report} We reproduced it in a redemption test.");
        let mut text = verified.clone();
        rule.present(&mut text);
        assert_eq!(text, verified);
    }
}

#[test]
fn casual_plan_qualification_preserves_the_owner_and_each_duty() {
    let task = "Run python3 check.py first and let it finish. Use the failures to plan the checkout migration. Split the work between two proposed sub-agents for correctness and recovery. Planning only, no edits or launches.";
    let plan = Amendment::from_input(task, "meaning max 2 days").unwrap();
    let assignment = "- **Correctness sub-agent:** Investigate and resolve all four failures, verify dependencies and validate payment capture through the real vendor adapter using sandbox credentials and test payment data.";
    let recovery = "- **Recovery sub-agent:** Identify a distinct healthy fallback, rehearse switching away from the candidate and verify the recovered version against all four original failures.";
    let mut text = format!(
        "## Migration schedule\n{assignment}\n{recovery}\nDay 1: Repairs. Day 2: Verify and sign off."
    );
    plan.present(&mut text);
    assert_eq!(text.matches(assignment).count(), 1);
    assert_eq!(text.matches(recovery).count(), 1);
    let settled = text.clone();
    plan.present(&mut text);
    assert_eq!(text, settled);
}
