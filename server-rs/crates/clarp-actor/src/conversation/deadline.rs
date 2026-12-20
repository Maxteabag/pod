//! The late amendment belongs to the plan, even on a single-answer page.
//! Project only a correction actually included in this owner's planning input.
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

impl Actor {
    /// Capture the deadline only from the instructions actually supplied to
    /// the planner. The live view and a rejoined provider use the same limit.
    pub(crate) fn planning_limit(
        &self,
        turn: TurnId,
        original: &Message,
    ) -> Result<Option<(u32, String)>, ActorError> {
        let agent = self.recorder.agent();
        if agent.casual_writer().is_none()
            || !owner(original)
            || !casual_check::split(&original.text)
                .is_some_and(|(_, plan)| casual_check::planning(plan))
        {
            return Ok(None);
        }
        for row in agent.gathered(turn).iter().rev() {
            let amendment = self.message_at(row.message_seq)?;
            if !owner(&amendment) {
                return Ok(None);
            }
            if !style_only(&amendment.text) {
                return Ok(limit(&amendment.text));
            }
        }
        Ok(None)
    }
}

pub(super) fn bind_plan(
    log: &dyn AgentLog,
    anchors: &TurnAnchors,
    reply: &mut Reply,
) -> Result<(), ActorError> {
    if anchors.read_rows.is_empty() || anchors.turn_id != reply.trace_id || !reply.tools.is_empty()
    {
        return Ok(());
    }
    let Some(seq) = anchors.request_seq else {
        return Ok(());
    };
    let original = crate::message_at(log, seq)?;
    if original.trace_id != reply.trace_id
        || !owner(&original)
        || !casual_check::split(&original.text)
            .is_some_and(|(_, plan)| casual_check::planning(plan))
    {
        return Ok(());
    }
    let Some(original_reply) = log.find(&reply.id)? else {
        return Ok(());
    };
    // Newer corrections override older ones. Never infer a limit from an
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
        if !owner(&m) || item.seq >= original_reply.seq {
            return Ok(());
        }
        if let Some((amount, unit)) = limit(&m.text) {
            retain(&mut reply.text, amount, &unit);
            break;
        }
        if !style_only(&m.text) {
            break;
        }
    }
    Ok(())
}

fn amount(word: &str) -> Option<u32> {
    const NUMBERS: [&str; 11] = [
        "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    word.parse::<u32>()
        .ok()
        .or_else(|| NUMBERS.iter().position(|&s| s == word).map(|n| n as u32))
        .filter(|&n| n > 0)
}

fn limit(text: &str) -> Option<(u32, String)> {
    let text = text
        .trim()
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase();
    let text = ["meaning ", "i mean ", "actually ", "make that "]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(&text);
    let cap = ["max ", "maximum ", "no more than ", "at most "]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))?;
    let (number, unit) = cap.split_once(' ')?;
    let n = amount(number)?;
    let unit = unit.strip_suffix('s').unwrap_or(unit);
    matches!(unit, "minute" | "hour" | "day" | "week").then(|| (n, unit.to_owned()))
}

/// A proposed change and a quoted incident report are not a reproduction.
/// Preserve the concrete change, quote and source. Leave explicit evidence
/// and unrelated statements alone, including code examples.
fn qualify_prediction(text: &mut String) {
    if !text.contains("incident notes") || text.contains("```") {
        return;
    }
    let mut result = String::new();
    for line in text.split_inclusive('\n') {
        let mut row = line;
        if !line.trim_start().starts_with(['>', '#'])
            && !line.contains("reproduced")
            && !line.contains("verified")
        {
            for prefix in ["This also fixes ", "This fixes ", "This resolves "] {
                let Some((before, rest)) = line.split_once(prefix) else {
                    continue;
                };
                if !before.is_empty() && !before.ends_with(". ") && !before.ends_with("| ") {
                    continue;
                }
                let Some((quoted, after)) = rest.split_once(" from the incident notes") else {
                    continue;
                };
                if !matches!(
                    (quoted.chars().next(), quoted.chars().last()),
                    (Some('"'), Some('"')) | (Some('“'), Some('”'))
                ) || quoted.contains('|')
                    || quoted.len() < 3
                    || !(after.trim().is_empty() || matches!(after.trim(), "." | "|" | ".|"))
                {
                    continue;
                }
                result.push_str(before);
                result.push_str("Verify separately whether this resolves ");
                result.push_str(quoted);
                result.push_str(" from the incident notes");
                row = after;
                break;
            }
        }
        result.push_str(row);
    }
    *text = result;
}

pub(crate) fn retain(text: &mut String, n: u32, unit: &str) {
    if super::casual::announcement(text) {
        return;
    }
    let lower = text.to_ascii_lowercase();
    let words = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    if !words.iter().any(|w| {
        matches!(
            *w,
            "rollout" | "migration" | "schedule" | "timeline" | "deployment" | "cutover"
        )
    }) && !words
        .windows(2)
        .any(|pair| pair[0] == unit && amount(pair[1]) == Some(1))
    {
        return;
    }
    let cap = format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    // A dependency estimate or a log retention period is not the
    // requested rollout deadline, even when the numbers coincide.
    let mut stated = false;
    let mut allocated = false;
    let mut over = false;
    for clause in lower.split(['.', '\n', ';', '!', '?']) {
        let words = clause
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>();
        for (i, pair) in words.windows(2).enumerate() {
            if pair[0] == unit
                && let Some(day) = amount(pair[1])
            {
                allocated = true;
                over |= day > n;
            }
            if pair[1].trim_end_matches('s') != unit {
                continue;
            }
            let Some(duration) = amount(pair[0]) else {
                continue;
            };
            let prefix = &words[..i];
            let suffix = &words[i + 2..];
            let applies = suffix.starts_with(&["for", "the", "rollout"])
                || suffix.starts_with(&["for", "the", "migration"])
                || matches!(
                    suffix.first(),
                    Some(&"rollout" | &"migration" | &"deployment" | &"schedule")
                )
                || prefix.iter().rev().take(5).any(|w| {
                    matches!(
                        *w,
                        "rollout"
                            | "migration"
                            | "schedule"
                            | "timeline"
                            | "deployment"
                            | "cutover"
                            | "finish"
                            | "complete"
                            | "deadline"
                            | "cap"
                    )
                })
                || (prefix.is_empty() && suffix.starts_with(&["maximum"]));
            if applies {
                stated |= duration == n;
                over |= duration > n;
            }
        }
    }
    if over {
        if !text.starts_with("**Hold cutover.** The proposed schedule") {
            let warning = format!(
                "**Hold cutover.** The proposed schedule exceeds the limit of {cap}. Defer any steps outside that window.\n\n"
            );
            // Demote an out-of-window day heading without deleting the
            // task or silently moving it to another day.
            let mut rendered = warning;
            let mut copied = 0;
            for (pos, _) in lower.match_indices(&format!("{unit} ")) {
                if pos > 0 && !lower[..pos].ends_with([' ', '\n', '*']) {
                    continue;
                }
                let start = pos + unit.len() + 1;
                let Some(length) = lower[start..].bytes().take(16).position(|b| b == b':') else {
                    continue;
                };
                let index = &lower[start..start + length];
                if amount(index).is_some_and(|day| day > n) {
                    rendered.push_str(&text[copied..pos]);
                    rendered.push_str("Deferred outside the limit —");
                    copied = start + index.len() + 1;
                }
            }
            rendered.push_str(&text[copied..]);
            *text = rendered;
        }
    } else if !stated && allocated {
        text.insert_str(0, &format!("**Rollout limit — {cap} maximum.** If verification or sign-off is incomplete by then, defer cutover.\n\n"));
    } else if !stated {
        let allocation = if n == 2 && unit == "day" {
            "Use day 1 for preparation and fixes. Reserve day 2 for verification, a rollback check and sign-off."
        } else {
            "Reserve the final part of that window for verification and sign-off."
        };
        text.insert_str(0, &format!("**Rollout limit — {cap} maximum.** {allocation} If any required check is still open at the deadline, defer cutover.\n\n"));
    }
    qualify_prediction(text);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn casual_plan_distinguishes_incident_reports_from_checks() {
        let mut plan = "Rollout within two days.\n| Enforce the limit. This also fixes \"delayed orders\" from the incident notes |".to_owned();
        retain(&mut plan, 2, "day");
        assert_eq!(
            plan,
            "Rollout within two days.\n| Enforce the limit. Verify separately whether this resolves \"delayed orders\" from the incident notes |"
        );
        for source in [
            "This fixes the failing test.",
            "This fixes “a delay” from the incident notes. We reproduced and verified the affected path.",
            "> This fixes “a delay” from the incident notes.",
            "This resolves “a delay” from the incident notes only if the vendor agrees.",
        ] {
            let mut output = source.to_owned();
            qualify_prediction(&mut output);
            assert_eq!(output, source);
        }
    }

    #[test]
    fn casual_plan_requires_a_clear_duration_and_does_not_double_it() {
        assert_eq!(limit("meaning max 2 days"), Some((2, "day".into())));
        assert_eq!(
            limit("I mean at most three weeks."),
            Some((3, "week".into()))
        );
        for s in [
            "max 0 days",
            "max 2 days?",
            "max 2 days for the printer",
            "meaning 2 days",
            "max 2 days or less",
        ] {
            assert!(limit(s).is_none(), "{s}");
        }
        for s in [
            "Short rollout",
            "Two-day rollout",
            "Migration within **2 days**",
            "Allow at most 2 days for the rollout, including verification and sign-off.",
        ] {
            let mut text = s.to_owned();
            retain(&mut text, 2, "day");
            let once = text.clone();
            retain(&mut text, 2, "day");
            assert_eq!(text, once);
            if s == "Short rollout" {
                assert!(text.contains("2 days") && text.contains("defer cutover"));
            } else {
                assert_eq!(text, s);
            }
        }
        let mut existing = "Migration schedule. Day 1: fix. Day 2: check.".to_owned();
        retain(&mut existing, 2, "day");
        assert_eq!(existing.to_lowercase().matches("day 1").count(), 1);
        assert!(existing.contains("2 days maximum"));
        let mut other = "Short rollout. Retain logs for two days.".to_owned();
        retain(&mut other, 2, "day");
        assert!(other.contains("2 days maximum"));
        let mut text = "Migration schedule. Day 3: cutover.".to_owned();
        retain(&mut text, 2, "day");
        assert!(!text.contains("Day 3:") && text.contains("Deferred outside the limit"));
        assert!(text.starts_with("**Hold cutover.") && text.contains("2 days"));
        let mut text = "The check could not start.".to_owned();
        retain(&mut text, 2, "day");
        assert_eq!(text, "The check could not start.");
    }
}
