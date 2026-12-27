use super::*;

/// A restored row has no original turn journal. Preserve why it was left
/// out of a branch even if the user archives and restores it more than once.
/// Do not carry sender identities or the agent's private routing details.
fn restricted_origin(row: &Versioned) -> Option<&str> {
    let origin = row.entry.origin_name();
    // A watcher can address another agent. Its kind still determines the
    // placeholder. The separate audience determines who may see the row.
    if row.entry.is_goal_wake()
        || !row.entry.automation_kind().is_empty()
        || clarp_kernel::turn::left_out_of_chats(origin)
    {
        return Some(origin);
    }
    if let Entry::Imported(m) = &row.entry
        && let Some(kind) = m.row["automation_kind"].as_str()
        && !clarp_kernel::turn::automation_kind(kind).is_empty()
    {
        return Some(kind);
    }
    if row.coordination.is_some() || origin == "agent" {
        return Some("agent");
    }
    match &row.entry {
        Entry::Message(m) if m.sender.is_some() => Some("agent"),
        Entry::Message(m) if !m.origin.is_users_words() => Some("automation"),
        Entry::Reply(r) if !r.origin.is_user_send() => Some("automation"),
        Entry::Imported(m) => {
            let fields = &m.row;
            if fields["audience"] == clarp_kernel::coordination::AGENTS
                || ["sender_agent_id", "reply_to_agent_id"]
                    .iter()
                    .any(|key| fields[*key].as_str().is_some_and(|id| !id.is_empty()))
            {
                Some("agent")
            } else if origin == "system" {
                Some("system")
            } else if fields["automated"] == true
                || fields["automation_kind"]
                    .as_str()
                    .is_some_and(|kind| !kind.is_empty())
                || !matches!(origin, "" | "user" | "assistant" | "oracle" | "note")
            {
                Some("automation")
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(super) fn versioned_to_message(row: &Versioned) -> Option<SessionMessage> {
    let mut message = message_contents(row)?;
    if let Some(origin) = restricted_origin(row) {
        message.origin = origin.to_owned();
    }
    if row.coordination.is_some()
        || matches!(&row.entry, Entry::Imported(m) if m.row["audience"] == clarp_kernel::coordination::AGENTS)
    {
        message.audience = Some(clarp_kernel::coordination::AGENTS.into());
    }
    // A restored import bypasses the normal rendering of native prompts.
    // Keep the same public text that /log showed before the switch.
    let kind = clarp_kernel::turn::message_automation_kind(&message.origin, &message.id);
    let shown = match message.role.as_str() {
        "user" => wire::automated_prompt(kind),
        "assistant" => wire::automated_reply(kind, &message.text),
        _ => None,
    };
    if let Some(text) = shown {
        message.text = text.to_owned();
    }
    Some(message)
}

fn message_contents(row: &Versioned) -> Option<SessionMessage> {
    match &row.entry {
        Entry::Message(message) => {
            if matches!(
                &message.origin,
                Origin::Trigger { name } if name == COMPACTION || name == TRANSIT_SUMMARY
            ) {
                return None;
            }
            let text = markup::strip_hidden_blocks(&message.text);
            if text.trim().is_empty() {
                return None;
            }
            Some(SessionMessage {
                id: message.id.clone(),
                role: "user".to_string(),
                text,
                timestamp_ms: row.ts_ms,
                audience: None,
                origin: "user".to_string(),
            })
        }
        Entry::Reply(reply) => {
            if matches!(&reply.origin, Origin::Trigger { name } if name == TRANSIT_SUMMARY) {
                return None;
            }
            let text = markup::strip_hidden_blocks(&reply.text);
            if text.trim().is_empty() {
                return None;
            }
            Some(SessionMessage {
                id: reply.id.clone(),
                role: "assistant".to_string(),
                text,
                timestamp_ms: row.ts_ms,
                audience: None,
                origin: "assistant".to_string(),
            })
        }
        Entry::Note(note) => {
            if note.text.trim().is_empty() {
                return None;
            }
            Some(SessionMessage {
                id: note.id.clone(),
                role: "assistant".to_string(),
                text: note.text.clone(),
                timestamp_ms: row.ts_ms,
                audience: None,
                origin: "assistant".to_string(),
            })
        }
        Entry::Notice(notice) => {
            if notice.text.trim().is_empty() {
                return None;
            }
            Some(SessionMessage {
                id: notice.id.clone(),
                role: "system".to_string(),
                text: notice.text.clone(),
                timestamp_ms: row.ts_ms,
                audience: None,
                origin: "system".to_string(),
            })
        }
        Entry::Imported(imported) => {
            let text = imported.row["text"].as_str().unwrap_or_default();
            if text.trim().is_empty() {
                return None;
            }
            if imported.row["tool_name"]
                .as_str()
                .is_some_and(|name| !name.is_empty())
            {
                return None;
            }
            let raw_role = imported.row["role"].as_str();
            let raw_origin = imported.row["origin"].as_str();
            let (role, origin) = match raw_role {
                Some("user") => ("user", "user"),
                Some("system") => ("system", "system"),
                Some("assistant") if raw_origin == Some("system") => ("system", "system"),
                Some("assistant") => ("assistant", "assistant"),
                _ => return None,
            };
            Some(SessionMessage {
                id: imported.id.clone(),
                role: role.to_string(),
                text: text.to_string(),
                timestamp_ms: row.ts_ms,
                audience: None,
                origin: origin.to_string(),
            })
        }
        Entry::Tool(_) | Entry::TurnEnd(_) | Entry::Commentary(_) | Entry::Edit(_) => None,
    }
}
