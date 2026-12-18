use super::*;

impl Conversation {
    /// The function marks which user turn was open, even when it waited
    /// behind another route. Earlier answers still separate ordinary turns.
    pub(super) fn gemini_direct_words(&self, route: &Route, current: &[usize]) -> Option<String> {
        let seen = self.pending_revision(route.ident())?;
        if self.withdrawn_direct_prefix() {
            return None;
        }
        let mut boundary = self.routed_revision;
        // A withdrawal may have removed the prefix. Even without a withdrawal,
        // a function first seen after a split cannot identify which words it
        // meant. Ask before treating the reply as a turn boundary.
        if self.direct_reply.is_some_and(|reply| {
            reply.routed_revision != boundary
                || (reply.revision < seen && reply.audio != DirectAudio::Separate)
        }) {
            return None;
        }
        for row in &route.talk[self.history_len..] {
            if row.role != "assistant" || !row.says_something() {
                continue;
            }
            let revision = row.revision?;
            if revision < seen {
                boundary = boundary.max(revision);
            } else if revision < route.revision {
                // Cross output only for audio already waiting at that reply.
                // A later function may be a separate turn. Neither joining
                // the two nor handing off only the suffix is safe then.
                let reply = self.direct_reply?;
                if reply.revision != revision
                    || reply.audio != DirectAudio::Pending
                    || self
                        .wanted()
                        .iter()
                        .any(|id| self.pending_revision(id).is_some_and(|at| at > revision))
                {
                    return None;
                }
            }
        }
        if self.evicted_user_revision > boundary {
            return None;
        }
        let words = current
            .iter()
            .map(|&at| &route.talk[at])
            .filter(|row| row.revision.is_some_and(|at| at > boundary))
            .map(|row| python::strip(&row.text))
            .collect::<Vec<_>>()
            .join(" ");
        (!words.is_empty()).then_some(words)
    }

    /// The one action of a turn in which everything goes to the contact: the user's words
    /// are handed to it, unread by the Host.
    pub(super) fn direct_proposal(
        &self,
        route: &Route,
        contact_there: bool,
        current: &[usize],
    ) -> Result<Value, Failed> {
        // A contact can be gone after the call began.
        if self.contact.is_empty() || !contact_there {
            return Err(Failed);
        }
        // Even when the voice spoke last, the fallback must be one of
        // the eligible user fragments, never the newest row of history.
        let newest = current.last().map(|&at| route.talk[at].text.as_str());
        let turn = if self.item_bound_realtime() {
            // One final transcript per confirmed input item. Older speech
            // stays in the transcript as context and cannot extend a command.
            newest.ok_or(Failed)?.to_owned()
        } else if self.voice_protocol == VoiceProtocol::Gemini {
            let Some(words) = self.gemini_direct_words(route, current) else {
                let content = json!([{ "type": "output_text", "text": UNCLEAR_REQUEST }]);
                return Ok(json!({ "type": "message", "content": content }));
            };
            words
        } else {
            current_utterance(&route.talk, current)
        };
        let latest = if turn.is_empty() {
            newest.unwrap_or("")
        } else {
            turn.as_str()
        };
        if latest.is_empty() {
            let content = json!([{ "type": "output_text", "text": NOTHING_TO_HAND }]);
            return Ok(json!({ "type": "message", "content": content }));
        }
        let words = if latest.chars().count() <= WORDS_HANDED {
            latest
        } else {
            TOO_MANY_WORDS
        };
        let request = format!("{TO_THE_CONTACT}{OWN_WORDS}{words}");
        Ok(json!({
            "type": "function_call",
            "name": "investigate_with_oracle",
            "call_id": format!("direct-{}-{}", self.direct_prefix, route.revision),
            "arguments": { "request": request },
        }))
    }
}
