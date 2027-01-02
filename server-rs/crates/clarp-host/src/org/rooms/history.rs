//! What was said in a room, as its organization's server tells it: in pages, each with its oldest
//! message first.

use serde_json::Value;

use crate::org::server::{OrgRefusal, Server};

/// The most messages the server gives at once.
pub(super) const PAGE: usize = 500;

/// One page of a room's messages.
struct Page {
    messages: Vec<Value>,
    /// Whether there are more beyond it. A server that does not say so is an older one, and reads
    /// a room from its oldest message on, whatever it is asked.
    more: Option<bool>,
}

fn seq(message: &Value) -> Option<u64> {
    message["seq"].as_u64()
}

fn page(server: &Server, room_id: &str, part: &str, most: usize) -> Result<Page, OrgRefusal> {
    let most = most.clamp(1, PAGE);
    let path = format!("/v1/rooms/{room_id}/history?{part}&limit={most}");
    let mut said = server.get(&path)?;
    let Value::Array(messages) = said["messages"].take() else {
        return Err(OrgRefusal::unreadable(server.base()));
    };
    Ok(Page {
        messages,
        more: said["has_more"].as_bool(),
    })
}

/// The messages of a room after `after`, the oldest first, and no more than `most` of them.
pub(super) fn since(
    server: &Server,
    room_id: &str,
    mut after: u64,
    most: usize,
) -> Result<Vec<Value>, OrgRefusal> {
    let mut messages: Vec<Value> = Vec::new();
    loop {
        let page = page(server, room_id, &format!("after_seq={after}"), PAGE)?;
        let more = page.more.unwrap_or(page.messages.len() >= PAGE);
        let last = page.messages.last().and_then(seq);
        messages.extend(page.messages);
        match last.filter(|last| *last > after && more && messages.len() < most) {
            Some(last) => after = last,
            None => {
                messages.truncate(most);
                return Ok(messages);
            }
        }
    }
}

/// Reads a room from its end, or from before `before`, towards its beginning, for as long as
/// `goes_on` with each page. `false`: its server knows no such way.
pub(super) fn back(
    server: &Server,
    room_id: &str,
    mut before: Option<u64>,
    most: usize,
    mut goes_on: impl FnMut(Vec<Value>) -> bool,
) -> Result<bool, OrgRefusal> {
    loop {
        let part = match before {
            Some(before) => format!("before_seq={before}"),
            None => "tail=1".to_string(),
        };
        let page = page(server, room_id, &part, most)?;
        let Some(more) = page.more else {
            return Ok(false);
        };
        let first = page.messages.first().and_then(seq);
        let on = goes_on(page.messages) && more;
        // A page that leads no further back is the last one, whatever its server says.
        let first = first.filter(|first| on && before.is_none_or(|before| *first < before));
        match first {
            Some(first) => before = Some(first),
            None => return Ok(true),
        }
    }
}

/// The last `most` messages of a room, the oldest of them first; those up to and with `upto`,
/// where a message is named.
pub(super) fn last(
    server: &Server,
    room_id: &str,
    upto: Option<u64>,
    most: usize,
) -> Result<Vec<Value>, OrgRefusal> {
    let mut found: Vec<Value> = Vec::new();
    let before = upto.map(|upto| upto.saturating_add(1));
    let read = back(server, room_id, before, most, |mut page| {
        page.append(&mut found);
        found = page;
        found.len() < most
    })?;
    if !read {
        found = match upto {
            Some(upto) => from_the_front(server, room_id, upto, most)?,
            None => since(server, room_id, 0, usize::MAX)?,
        };
    }
    let skipped = found.len().saturating_sub(most);
    Ok(found.split_off(skipped))
}

/// At least the last `most` messages up to and with `upto`, where there are that many, from a
/// server that lists them from the oldest on alone. It numbers those of all its rooms together: so
/// it is asked from a place shortly before, and from further back until there are enough.
fn from_the_front(
    server: &Server,
    room_id: &str,
    upto: u64,
    most: usize,
) -> Result<Vec<Value>, OrgRefusal> {
    let mut back = PAGE as u64;
    loop {
        let from = upto.saturating_sub(back);
        let mut found = since(server, room_id, from, usize::MAX)?;
        found.retain(|message| seq(message).is_some_and(|seq| seq <= upto));
        if found.len() >= most || from == 0 {
            return Ok(found);
        }
        back = back.saturating_mul(8);
    }
}

/// One message of a room, by its id. It is looked for from the newest on: what is answered was
/// mostly said lately.
pub(super) fn find(server: &Server, room_id: &str, id: &str) -> Result<Value, OrgRefusal> {
    let named = |messages: Vec<Value>| {
        let mut newest_first = messages.into_iter().rev();
        newest_first.find(|message| message["id"] == id)
    };
    let mut found = None;
    let read = back(server, room_id, None, PAGE, |page| {
        found = named(page);
        found.is_none()
    })?;
    if !read {
        found = named(since(server, room_id, 0, usize::MAX)?);
    }
    found.ok_or_else(|| {
        let why = format!("There is no message {id} in this room.");
        OrgRefusal::new(404, "message_not_found", why)
    })
}
