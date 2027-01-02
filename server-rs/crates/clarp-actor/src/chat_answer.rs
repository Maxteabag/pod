//! Find the user's own words on the actor thread, before the same actor
//! commits an answer to the current revision of a card.
use super::*;
use clarp_kernel::artifacts::decisions::ChatAnswer;

// Keep byte positions in the original words so a differently capitalized
// quote never replaces the text the person actually wrote.
fn excerpt<'a>(text: &'a str, quote: &str) -> Option<&'a str> {
    let wanted = quote
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if !wanted.chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut folded = String::new();
    let mut offsets = Vec::new();
    for (byte, c) in text.char_indices() {
        if c.is_whitespace() {
            if folded.ends_with(' ') {
                continue;
            }
            folded.push(' ');
        } else {
            folded.extend(c.to_lowercase());
        }
        offsets.resize(folded.len(), byte);
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // Advance by a character, allowing overlapping occurrences of a phrase.
    for (start, _) in folded.char_indices() {
        let Some(tail) = folded[start..].strip_prefix(&wanted) else {
            continue;
        };
        if (wanted.starts_with(word) && folded[..start].ends_with(word))
            || (wanted.ends_with(word) && tail.starts_with(word))
        {
            continue;
        }
        let end = offsets[start + wanted.len() - 1];
        return text.get(offsets[start]..end + text[end..].chars().next()?.len_utf8());
    }
    None
}

pub fn proof(message: &Message, at: i64, after: i64, quote: &str) -> Option<ChatAnswer> {
    let sent = message.sent_at_ms.unwrap_or(at);
    if sent <= after
        || !message.in_person
        || message.origin != Origin::User
        || message.sender.is_some()
        || message.card.is_some()
        || message.unminted
    {
        return None;
    }
    Some(ChatAnswer {
        agent_id: String::new(),
        through_app: false,
        message_id: message.id.clone(),
        sent_at_ms: sent,
        quote: excerpt(&message.text, quote)?.to_owned(),
    })
}

impl Actor {
    /// Only conversation rows count. A waiting draft is not a chat answer.
    pub fn chat_answer(&self, after: i64, quote: &str) -> Result<Option<ChatAnswer>, ActorError> {
        let log = self.recorder.log();
        let mut before = Seq::MAX;
        let floor = self.recorder.floor();
        loop {
            let rows = log.read_before(before, Kinds::only(kind::MESSAGE), MESSAGES_AT_A_TIME)?;
            let Some(first) = rows.first() else {
                return Ok(None);
            };
            before = first.seq;
            for row in rows.iter().rev() {
                if row.seq <= floor {
                    return Ok(None);
                }
                let message: Message = serde_json::from_slice(&row.body).map_err(|e| {
                    ActorError::Corrupt(format!("invalid message at {}: {e}", row.seq))
                })?;
                if let Some(answer) = proof(&message, row.ts_ms, after, quote) {
                    return Ok(Some(answer));
                }
                if message.sent_at_ms.is_none() && row.ts_ms <= after {
                    return Ok(None);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_whole_quote_from_a_new_user_message_is_evidence() {
        let mut m = Message {
            id: "u-answer".into(),
            text: "Yesterday I said YES,\n   go Ahead!".into(),
            in_person: true,
            ..Default::default()
        };
        assert_eq!(
            proof(&m, 50, 20, " yes, go ahead ").map(|a| a.quote),
            Some("YES,\n   go Ahead".to_owned())
        );
        assert_eq!(excerpt("now or yesterday", "no"), None);
        assert_eq!(excerpt("yesterday", "yes"), None);
        assert_eq!(excerpt("Var det Ås?", "ås"), Some("Ås"));
        assert_eq!(excerpt("yes!", "!"), None);
        assert!(proof(&m, 50, 50, "yes").is_none());
        m.sent_at_ms = Some(10);
        assert!(proof(&m, 50, 20, "yes").is_none());
        m.sent_at_ms = None;
        m.sender = Some(Default::default());
        assert!(proof(&m, 50, 20, "yes").is_none());
        m.sender = None;
        m.origin = Origin::Agent {
            agent_id: "writer".into(),
        };
        assert!(proof(&m, 50, 20, "yes").is_none());
        m.origin = Origin::User;
        m.in_person = false;
        assert!(proof(&m, 50, 20, "yes").is_none());
    }
}
