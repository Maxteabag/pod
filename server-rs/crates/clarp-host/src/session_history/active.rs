//! The running chat's line in `GET /agents/{session}/sessions`: how many messages it has, when
//! it began and was last written to, and its preview.
//!
//! The line says something of the whole chat, but a chat only grows at its end. What was read
//! of it once is kept, without its newest page, and the next request reads what came since:
//! its cost is that of the new rows, however long the chat is.

use super::*;

/// What a stretch of a chat adds to its line. `user` and `any` are the previews of its newest
/// message of the user's and of its newest message at all, of those that are chat text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Line {
    pub(super) message_count: usize,
    pub(super) started_at_ms: Option<i64>,
    pub(super) updated_at_ms: Option<i64>,
    user: Option<String>,
    any: Option<String>,
}

impl Line {
    pub(super) fn of(messages: &[SessionMessage]) -> Self {
        let preview = |message: &SessionMessage| {
            truncate_chars(&collapse_whitespace(&message.text), PREVIEW_MAX_CHARS)
        };
        let mut chat = messages.iter().rev().filter(|m| m.is_chat_text());
        let any = chat.clone().next().map(preview);
        Self {
            message_count: messages.len(),
            started_at_ms: messages.first().map(|m| m.timestamp_ms),
            updated_at_ms: messages.last().map(|m| m.timestamp_ms),
            user: chat.find(|m| m.role == "user").map(preview),
            any,
        }
    }

    /// This stretch with the one written after it.
    pub(super) fn then(self, newer: Self) -> Self {
        Self {
            message_count: self.message_count + newer.message_count,
            started_at_ms: self.started_at_ms.or(newer.started_at_ms),
            updated_at_ms: newer.updated_at_ms.or(self.updated_at_ms),
            user: newer.user.or(self.user),
            any: newer.any.or(self.any),
        }
    }

    pub(super) fn preview(self) -> String {
        self.user.or(self.any).unwrap_or_default()
    }
}

/// The part of a chat that was read before, up to and with the message `through`.
#[derive(Clone)]
struct Settled {
    conversation_id: String,
    /// Where in the agent's log this conversation begins ([`Page::begins_after`]).
    ///
    /// [`Page::begins_after`]: clarp_actor::conversation::Page::begins_after
    begins_after: u64,
    /// A message is written once, where a tool's call is written again when it ends: only a
    /// message marks a place that stays.
    through: String,
    line: Line,
}

static SETTLED: OnceLock<Mutex<HashMap<String, Settled>>> = OnceLock::new();

fn settled() -> std::sync::MutexGuard<'static, HashMap<String, Settled>> {
    SETTLED
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The line of the agent's running chat. It is read to its end though the client that asked
/// goes: the first reading of a long chat can outlast a phone's patience, and one that was
/// given up on would be begun again by every try.
pub(super) async fn line(member: Arc<Member>) -> Result<Line, ApiError> {
    let read = tokio::spawn(async move {
        let record = &member.record;
        read(&member.agent, &record.agent_id, &record.conversation_id).await
    });
    read.await.unwrap_or_else(|_| {
        Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the chat could not be read",
        ))
    })
}

async fn read(
    agent: &AgentHandle,
    agent_id: &str,
    conversation_id: &str,
) -> Result<Line, ApiError> {
    let known = settled()
        .get(agent_id)
        .cloned()
        .filter(|known| known.conversation_id == conversation_id);
    let walk = Walk::of(agent, known).await?;
    #[cfg(debug_assertions)]
    walk.is_that_of_the_whole_chat(agent).await?;
    if let Some((through, line)) = walk.settles {
        settled().insert(
            agent_id.to_owned(),
            Settled {
                conversation_id: conversation_id.to_owned(),
                begins_after: walk.begins_after,
                through,
                line,
            },
        );
    }
    Ok(walk.line)
}

/// One reading of a chat, from its newest page back to what was known of it.
struct Walk {
    line: Line,
    /// What of it can be kept: up to and with which message, and the line of that.
    settles: Option<(String, Line)>,
    begins_after: u64,
    /// The chat's newest change when the reading began.
    #[cfg(debug_assertions)]
    head_revision: u64,
}

impl Walk {
    async fn of(agent: &AgentHandle, known: Option<Settled>) -> Result<Self, ApiError> {
        let mut page = agent
            .tail(EXTRACT_PAGE_SIZE, Which::All)
            .await
            .map_err(ApiError::from)?;
        let begins_after = page.begins_after;
        #[cfg(debug_assertions)]
        let head_revision = page.head_revision;
        let known = known.filter(|known| known.begins_after == begins_after);
        // The newest page is read each time: a reply is still being written there.
        let mut newest: Option<Line> = None;
        let mut older = Line::default();
        let mut through: Option<String> = None;
        let mut met = false;
        let mut pages_read = 0usize;
        let mut prev_oldest: Option<String> = None;
        loop {
            pages_read += 1;
            let known_at = known.as_ref().and_then(|known| {
                page.entries
                    .iter()
                    .rposition(|row| row.entry.id() == known.through)
            });
            met = met || known_at.is_some();
            let messages: Vec<SessionMessage> = page.entries[known_at.map_or(0, |at| at + 1)..]
                .iter()
                .filter_map(versioned_to_message)
                .collect();
            let part = Line::of(&messages);
            if newest.is_none() {
                newest = Some(part);
            } else {
                through = through.or_else(|| messages.last().map(|m| m.id.clone()));
                older = part.then(older);
            }
            if met || !page.has_more || pages_read >= EXTRACT_MAX_PAGES {
                break;
            }
            let Some(oldest) = page.entries.first().map(|row| row.entry.id().to_string()) else {
                break;
            };
            if prev_oldest.as_deref() == Some(oldest.as_str()) {
                break;
            }
            prev_oldest = Some(oldest.clone());
            match agent
                .before(oldest, EXTRACT_PAGE_SIZE, Which::All)
                .await
                .map_err(ApiError::from)?
            {
                Some(next) if !next.entries.is_empty() => page = next,
                _ => break,
            }
        }
        if let Some(known) = known.filter(|_| met) {
            older = known.line.then(older);
        }
        Ok(Self {
            settles: through.map(|through| (through, older.clone())),
            line: older.then(newest.unwrap_or_default()),
            begins_after,
            #[cfg(debug_assertions)]
            head_revision,
        })
    }

    /// In a debug build every reading is held against one that knows nothing beforehand, when
    /// the chat did not change between the two.
    #[cfg(debug_assertions)]
    async fn is_that_of_the_whole_chat(&self, agent: &AgentHandle) -> Result<(), ApiError> {
        let whole = Box::pin(Self::of(agent, None)).await?;
        if (whole.begins_after, whole.head_revision) == (self.begins_after, self.head_revision) {
            assert_eq!(
                self.line, whole.line,
                "what was kept of a chat is not the chat"
            );
        }
        Ok(())
    }
}
