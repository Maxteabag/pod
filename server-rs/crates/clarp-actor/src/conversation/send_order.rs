//! Casual history uses the original queue position for display only.
//! Execution still appends the authoritative message when it is read.
//! Resolve that row by key so delivery, trace, and later edits survive.
use super::{CHUNK, Which, reader::Reader};
use crate::ActorError;
use clarp_kernel::agent::Agent;
use clarp_kernel::journal::kind;
use clarp_ports::log::{Item, Kinds, Seq};
use serde::Deserialize;

#[derive(Deserialize)]
struct Position {
    #[serde(rename = "_casual_order")]
    seq: Option<Seq>,
    #[serde(default, rename = "_casual_reworded")]
    reworded: bool,
}

fn position(item: &Item) -> Option<Seq> {
    if !matches!(item.kind, kind::MESSAGE | kind::WAITING) {
        return None;
    }
    serde_json::from_slice::<Position>(&item.body).ok()?.seq
}

pub(crate) fn cursor(item: &Item, which: Which, floor: Seq) -> Seq {
    if which.in_send_order()
        && let Some(seq) = position(item).filter(|seq| *seq > floor)
    {
        return seq.min(item.seq);
    }
    item.seq
}

fn pending(agent: Option<&Agent>, item: &Item) -> bool {
    agent.is_some_and(|a| {
        a.waiting().any(|q| {
            q.message_seq == item.seq && Some(q.id.0) == item.turn && q.origin.is_user_send()
        })
    })
}

fn materialize(
    reader: &Reader<'_>,
    item: Item,
    floor: Seq,
    agent: Option<&Agent>,
) -> Result<Option<Item>, ActorError> {
    // A receipt belongs to its original words. Hiding it here also
    // handles pages where the user row is outside the requested window.
    if item.kind == kind::AGENT_NOTE
        && let Some(key) = item
            .key
            .as_deref()
            .and_then(|id| id.strip_prefix("casual-"))
        && key.starts_with("u-")
        && let Some(current) = reader.log.find(key)?
        && let Ok(position) = serde_json::from_slice::<Position>(&current.body)
        && position.seq.is_some()
        && (position.reworded || (current.kind == kind::WAITING && !pending(agent, &current)))
    {
        return Ok(None);
    }
    // A queued request carried across a fresh chat cannot appear
    // before that chat starts. Keep its eventual execution row instead.
    let Some(sent) = position(&item).filter(|seq| *seq > floor) else {
        return Ok((item.kind != kind::WAITING).then_some(item));
    };
    // Never emit a second copy at execution time.
    if item.kind != kind::WAITING || sent != item.seq {
        return Ok(None);
    }
    let Some(key) = item.key.as_deref() else {
        return Ok(None);
    };
    let Some(mut current) = reader.log.find(key)? else {
        return Ok(None);
    };
    if current.turn != item.turn || position(&current) != Some(sent) {
        return Ok(None);
    }
    if current.kind == kind::MESSAGE {
        // Preserve execution metadata and add send time for steered reads.
        let mut body: serde_json::Value = serde_json::from_slice(&current.body)
            .map_err(|e| ActorError::Corrupt(e.to_string()))?;
        body["sent_at_ms"] = item.ts_ms.into();
        current.ts_ms = item.ts_ms;
        current.body = serde_json::to_vec(&body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
        return Ok(Some(current));
    }
    // A withdrawn message must disappear. Consult the same actor snapshot
    // that supplies the page rather than racing another queue request.
    if current.kind != kind::WAITING || !pending(agent, &current) {
        return Ok(None);
    }
    // Edits have a newer revision, but occupy the same send position.
    current.ts_ms = item.ts_ms;
    current.kind = kind::MESSAGE;
    Ok(Some(current))
}

pub(super) fn before(
    reader: &mut Reader<'_>,
    mut cursor: Seq,
    floor: Seq,
    limit: usize,
    which: Which,
    agent: Option<&Agent>,
) -> Result<(Vec<Item>, bool), ActorError> {
    let mut kept = Vec::new();
    // Merge two ordered streams before applying the limit. Sorting only
    // the returned page loses rows when an edit waits across a page edge.
    while cursor > floor && kept.len() <= limit {
        let mut items = reader.log.read_before(cursor, kind::ROWS, CHUNK)?;
        items.extend(
            reader
                .log
                .read_before(cursor, Kinds::only(kind::WAITING), CHUNK)?,
        );
        items.sort_unstable_by_key(|i| std::cmp::Reverse(i.seq));
        let more = items.len() >= CHUNK;
        for item in items.into_iter().take(CHUNK) {
            cursor = item.seq;
            if cursor <= floor || kept.len() > limit {
                break;
            }
            if let Some(row) = materialize(reader, item, floor, agent)?
                && reader.keeps_item(&row, which)?
            {
                kept.push(row);
            }
        }
        if !more {
            break;
        }
    }
    let more = kept.len() > limit;
    kept.truncate(limit);
    kept.reverse();
    Ok((kept, more))
}
