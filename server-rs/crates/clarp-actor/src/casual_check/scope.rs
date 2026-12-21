//! Acknowledging an edit boundary and handing it to the editor are
//! separate observations. Both leave the owner's messages intact.
use crate::{AgentNote, Message, TurnId};

fn topic(text: &str) -> Option<&str> {
    let text = text.trim().trim_end_matches('.');
    let lower = text.to_ascii_lowercase();
    let subject = lower.strip_prefix("fix ")?.strip_suffix(" too")?;
    (subject.len() <= 48
        && subject.split_whitespace().count() <= 3
        && subject
            .split_whitespace()
            .all(|w| !matches!(w, "if" | "unless" | "or" | "and" | "not" | "only"))
        && !subject.trim().is_empty()
        && subject
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" _-".contains(&b)))
    .then(|| &text[4..4 + subject.len()])
}

/// Restrict the short form to a single filename and an explicit exclusion.
pub(crate) fn exclusive(text: &str) -> Option<&str> {
    let request = text.trim().trim_end_matches('.');
    let lower = request.to_ascii_lowercase();
    let file = lower.strip_prefix("just ")?;
    let file = [
        " — no other edits",
        " – no other edits",
        " - no other edits",
        ", no other edits",
    ]
    .iter()
    .find_map(|suffix| file.strip_suffix(suffix))?;
    let path = request.get(5..5 + file.len())?;
    let path = path
        .strip_prefix('`')
        .and_then(|s| s.strip_suffix('`'))
        .unwrap_or(path);
    let (stem, ext) = path.rsplit_once('.')?;
    (!stem.is_empty()
        && !ext.is_empty()
        && !path.starts_with('.')
        && !path.contains("..")
        && path.len() <= 120
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    .then_some(path)
}

pub fn ordered_scope_note(brief: &str, text: &str) -> Option<String> {
    let (_, work) = super::split(brief)?;
    receipt(work, text)
}

pub(crate) fn withdraws_edits(text: &str) -> bool {
    let normalized = text
        .trim()
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase()
        .replace('’', "'");
    let request = normalized.strip_prefix("actually ").unwrap_or(&normalized);
    matches!(
        request,
        "no edits at all"
            | "no edits"
            | "don't edit anything"
            | "do not edit anything"
            | "leave all files unchanged"
    )
}

fn receipt(work: &str, text: &str) -> Option<String> {
    if super::planning(work) {
        return None;
    }
    if withdraws_edits(text) {
        return Some("I’ll let the check finish and leave the files unchanged.".into());
    }
    if let Some(path) = exclusive(text) {
        return Some(format!("I’ll limit edits to `{path}`."));
    }
    if let Some(subject) = topic(text) {
        return Some(format!("I’ll include {subject} in the fix."));
    }
    let lower = text.trim().trim_end_matches('.').to_ascii_lowercase();
    let scope = lower
        .strip_prefix("actually leave ")?
        .strip_suffix(" alone")?;
    if !scope.bytes().all(|b| b.is_ascii_alphanumeric())
        || scope.is_empty()
        || !work
            .split_whitespace()
            .any(|w| w.eq_ignore_ascii_case(scope))
    {
        return None;
    }
    Some(format!("I’ll leave {scope} alone."))
}

/// Called only for the accepted group at the end of a prerequisite.
/// Never derive an edit from a restriction alone or reach past another
/// objective. Unknown follow-ups are still delivered to the editor.
pub(crate) fn handoff(
    turn: TurnId,
    owner: &Message,
    group: &[(TurnId, Message)],
) -> Option<AgentNote> {
    let (_, work) = super::split(&owner.text)?;
    if super::planning(work)
        || group.iter().any(|(_, m)| {
            !m.origin.is_user_send() || m.sender.is_some() || m.in_call() || !m.text_chat
        })
    {
        return None;
    }
    let ((_, last), prior) = group.split_last()?;
    let file = exclusive(&last.text)?;
    let subject = match prior {
        [(_, edit)] => topic(&edit.text)?,
        [(_, edit), (_, withdraw)]
            if receipt(work, &withdraw.text).is_some()
                && withdraw
                    .text
                    .trim()
                    .to_ascii_lowercase()
                    .starts_with("actually leave ") =>
        {
            let subject = topic(&edit.text)?;
            if withdraw
                .text
                .split_whitespace()
                .any(|s| s.eq_ignore_ascii_case(subject))
            {
                return None;
            }
            subject
        }
        _ => return None,
    };
    if [file, subject].iter().any(|s| {
        s.to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|w| {
                matches!(
                    w,
                    "fork" | "session" | "lane" | "compaction" | "busy" | "worker"
                )
            })
    }) {
        return None;
    }
    Some(AgentNote {
        id: format!("casual-handoff-{}", turn.0),
        turn: 0,
        trace_id: owner.trace_id.clone(),
        text: format!("Next I’ll fix {subject} in `{file}` only."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn withdrawal_is_explicit_and_unconditional() {
        for sentence in [
            "actually no edits at all",
            "No edits!",
            "Don’t edit anything.",
        ] {
            assert!(withdraws_edits(sentence));
            assert!(
                receipt("Then fix the code.", sentence)
                    .unwrap()
                    .contains("unchanged")
            );
        }
        for sentence in [
            "No edits?",
            "No edits until it finishes",
            "no edits outside auth.py",
            "actually leave tax alone",
            "Do not edit anything unless approved",
        ] {
            assert!(!withdraws_edits(sentence));
        }
    }

    #[test]
    fn exclusive_scope_never_implies_an_edit_by_itself() {
        let msg = |text: &str| Message {
            text: text.into(),
            text_chat: true,
            ..Default::default()
        };
        let owner = msg(
            "Run python3 check.py and let it finish before editing. Then fix totals in invoice.py.",
        );
        let edit = (TurnId(2), msg("fix expiry too"));
        let scope = (TurnId(3), msg("just `Token.py` — no other edits"));
        assert_eq!(exclusive(&scope.1.text), Some("Token.py"));
        assert!(handoff(TurnId(1), &owner, std::slice::from_ref(&scope)).is_none());
        for next in ["stop", "actually leave expiry alone", "instead fix totals"] {
            assert!(
                handoff(
                    TurnId(1),
                    &owner,
                    &[edit.clone(), (TurnId(3), msg(next)), scope.clone()]
                )
                .is_none()
            );
        }
        let note = handoff(
            TurnId(1),
            &owner,
            &[edit, (TurnId(3), msg("actually leave totals alone")), scope],
        )
        .unwrap();
        assert_eq!(note.text, "Next I’ll fix expiry in `Token.py` only.");
        for phrase in [
            "just a.py and b.py — no other edits",
            "just a.py — no other edits if ready",
            "just ../a.py — no other edits",
        ] {
            assert!(exclusive(phrase).is_none());
        }
    }
}
