//! What the janitors read of a chat, in one way for all of them: who said a row and what it says,
//! and what the user was already brought from the chat besides its messages.
//!
//! Several janitors look at the same finished turn, each for a reason of its own. What one of them
//! put before the user is a fact the others are told. What to make of it is for each to judge: no
//! janitor is held back here because another one spoke.

use std::borrow::Cow;

use clarp_actor::conversation::Versioned;
use clarp_kernel::artifacts::shared::Side;
use clarp_kernel::artifacts::{Artifact, ArtifactBook};
use clarp_kernel::conversation::Entry;
use clarp_speech::markup::clean_for_display;
use serde_json::{Value, json};

use crate::proactive::exchanges::cut;
use crate::redaction::without_secrets;

/// How far back a janitor is told what the user was brought.
pub(crate) const BROUGHT_MS: i64 = 86_400_000;
/// How much is shown of one thing the user was brought.
const BROUGHT_CHARS: usize = 600;

/// Something that was said in a chat, by the user or by its agent.
pub(crate) struct Said<'a> {
    pub(crate) id: &'a str,
    pub(crate) by_user: bool,
    /// As a chat shows it.
    pub(crate) text: String,
    /// The turn it was said in, or that read it.
    pub(crate) turn: Option<u64>,
    /// A remark on the way to tool work, and not what the turn had to say.
    pub(crate) remark: bool,
    /// It answers another agent. A note is the user's to read, whomever its turn answers.
    pub(crate) to_another_agent: bool,
}

/// Whether the user said this row themselves.
pub(crate) fn by_user(row: &Versioned) -> bool {
    matches!(&row.entry, Entry::Message(m)
        if row.coordination.is_none() && !m.unminted && m.sender.is_none() && m.origin.is_user_send())
}

/// What a finished row says. `None` where it is still being written, says nothing, or is neither
/// the user's words nor the agent's.
pub(crate) fn said(row: &Versioned) -> Option<Said<'_>> {
    let (by_user, text, turn) = match &row.entry {
        Entry::Message(m) if by_user(row) => {
            let read_into = row.read_into.as_ref().map(|into| into.turn);
            (true, &m.text, read_into.or(row.turn_number))
        }
        Entry::Reply(r) => (false, &r.text, Some(r.turn)),
        Entry::Note(n) => (false, &n.text, Some(n.turn)),
        _ => return None,
    };
    let text = clean_for_display(text, false).trim().to_owned();
    (!row.live && !text.is_empty()).then(|| Said {
        id: row.entry.id(),
        by_user,
        text,
        turn,
        remark: row.commentary,
        to_another_agent: row.coordination.is_some() && !matches!(row.entry, Entry::Note(_)),
    })
}

/// The cards the user has open, and those that ended since, each with how it stands. People are in
/// them by name, as the user is to read of them in what is made of this.
pub(crate) fn cards(
    book: &ArtifactBook,
    since_ms: i64,
    now: i64,
) -> impl Iterator<Item = (Cow<'_, Artifact>, &str)> {
    let kept = book.artifacts().filter(|item| item.deleted_at.is_none());
    kept.filter_map(move |item| {
        let d = item.decision.as_ref()?;
        let status = if d.open(now) {
            "open"
        } else {
            d.resolved_at.filter(|at| *at >= since_ms)?;
            d.resolved_choice.as_str()
        };
        Some((item.for_side(Side::Narrator), status))
    })
}

/// What the user was brought from this chat besides its messages, the newest first: the cards that
/// are open or ended since, whoever asked them, and the Stories posted since.
pub(crate) fn brought(book: &ArtifactBook, since_ms: i64, now: i64) -> Vec<Value> {
    let found = brought_at(book, since_ms, now).into_iter();
    found.map(|(_, told)| told).collect()
}

fn brought_at(book: &ArtifactBook, since_ms: i64, now: i64) -> Vec<(i64, Value)> {
    let told = |item: &Artifact, kind: &str, says: &str| {
        let minutes = now.saturating_sub(item.created_at).max(0) / 60_000;
        let shown = |text: &str| cut(&without_secrets(text), BROUGHT_CHARS);
        json!({"kind": kind, "title": shown(&item.title), "says": shown(says), "minutes_ago": minutes})
    };
    let mut found: Vec<(i64, Value)> = cards(book, since_ms, now)
        .filter_map(|(item, status)| {
            let question = &item.decision.as_ref()?.question;
            let about_a_goal = crate::keeper::question::is_card(&item);
            let kind = if about_a_goal {
                "question about a goal"
            } else {
                "card"
            };
            let mut card = told(&item, kind, question);
            card["status"] = json!(status);
            Some((item.created_at, card))
        })
        .collect();
    let stories = book.artifacts().filter(|item| {
        item.kind == "story" && item.deleted_at.is_none() && item.created_at >= since_ms
    });
    found.extend(stories.map(|item| (item.created_at, told(item, "story", &item.summary))));
    found.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    found
}

/// What of it was made since, as lines of text, the oldest first: for a janitor that reads a chat
/// as text.
pub(crate) fn brought_said(book: &ArtifactBook, since_ms: i64, now: i64) -> Vec<String> {
    let found = brought_at(book, since_ms, now).into_iter().rev();
    let made_since = found.filter(|(at, _)| *at >= since_ms);
    let lines = made_since.map(|(_, told)| {
        let word = |key: &str| told[key].as_str().unwrap_or_default().to_owned();
        let status = match word("status") {
            none if none.is_empty() => none,
            status => format!(", {status}"),
        };
        let (kind, title, says) = (word("kind"), word("title"), word("says"));
        format!(
            "[{} min ago] The user was shown a {kind}{status}: {title}. {says}",
            told["minutes_ago"]
        )
    });
    lines.collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod tests {
    use clarp_kernel::artifacts::decisions::{Ask, ByName, CardSaid, ForAgent};
    use clarp_kernel::artifacts::{Ctx, Maker};
    use clarp_kernel::turn_error::Said as InBoth;

    use super::*;

    /// A book with this request in it, asked at 42.
    pub(crate) fn book_of(ask: &Ask) -> (ArtifactBook, Artifact) {
        let mut book = ArtifactBook::new();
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
            body: &|_| None,
        };
        let made = book.ask(maker, ask, &mut ctx).unwrap();
        book.apply(&ArtifactBook::record(&made, 42));
        (book, made)
    }

    /// A request in the Host's own words. They say who somebody is and how they are reached.
    pub(crate) fn of_somebody() -> Ask {
        let both = |text: &str| InBoth::new(text, text);
        let card = CardSaid {
            key: "org.ask.change_readers".into(),
            params: json!({}),
            title: both("Let “Bob” read it?"),
            question: both("“Otto” asks that “Bob” bob@example.test reads it."),
            context: both("Now “Carol” carol@example.test reads it."),
            yes_label: both("Change"),
            no_label: both("Leave it"),
        };
        Ask {
            by_host: true,
            by_name: Some(ByName {
                question: both("“Otto” asks that “Bob” reads it."),
                context: both("Now “Carol” reads it."),
            }),
            ..card.ask(ForAgent {
                question: "Let usr-bob read it?".into(),
                context: "Now usr-carol reads it.".into(),
            })
        }
    }

    /// What is told of it has the names that the user knows people by, and neither their ids nor
    /// how they are reached.
    pub(crate) fn goes_by_name(told: &str) {
        assert!(told.contains("“Otto” asks that “Bob” reads it."), "{told}");
        for other in ["usr-", "example.test"] {
            assert!(!told.contains(other), "{told}");
        }
    }

    #[test]
    fn what_the_user_was_asked_is_told_by_name() {
        let (book, _) = book_of(&of_somebody());
        goes_by_name(&json!(brought(&book, 0, 44)).to_string());
        goes_by_name(&brought_said(&book, 0, 44).join("\n"));
    }
}
