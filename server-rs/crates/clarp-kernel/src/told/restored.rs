//! The Host's own record of a conversation, put before a turn's message for a tool that has no
//! session of it: one that let go of it, one the conversation moved to, one that answers beside
//! the main turn. Where the record is not all of the conversation, it says so.

/// The marks around the Host's own record of a conversation its tool has let go of, as it
/// is put before a turn's message (the Python Host's `RESTORED_CONTEXT_OPEN` and `_CLOSE`):
/// what stands between them is no part of what the user said.
pub const RESTORED_OPEN: &str = "--- Clarp restored conversation ---";
pub const RESTORED_CLOSE: &str = "--- End Clarp restored conversation ---";
/// How much of the record is carried over, in bytes (it travels on a command line), and
/// how much of one thing that was said, in signs.
pub const RESTORED_MOST: usize = 60_000;
pub const RESTORED_OF_ONE: usize = 4_000;
/// The same for the record of a conversation that moved from another tool ([`carried`]),
/// where an answer comes with the tools it used and what they gave back: room for a few of
/// those in one answer.
pub const CARRIED_MOST: usize = RESTORED_MOST;
pub const CARRIED_OF_ONE: usize = 16_000;

/// The recent journal carried into a fresh session that will answer beside the main turn.
pub fn fork_opening(said: &[(bool, &str)], message: &str) -> String {
    let note = "Recent conversation from the main session, most recent last. This is context;                 the new message follows the record.";
    opened(
        record(note, None, said, RESTORED_OF_ONE, RESTORED_MOST).as_deref(),
        message,
    )
}

/// A turn's message with the most recent part of its conversation before it, as the Host
/// recorded it: for a tool that no longer has the conversation and continues it in a new
/// one. `said`: what was said, the oldest first, each with whether the user said it. Of
/// one thing that was said both ends are kept, since how a long answer ends matters most;
/// of all of it, what is most recent. Where nothing was said, the message is itself. As
/// the Python Host does it (`backend/agy.py`, `_restore_prompt`), with the tool by its name.
pub fn restored(tool: &str, said: &[(bool, &str)], message: &str) -> String {
    let note = format!(
        "{tool} no longer has this conversation (it prunes old ones), so it continues in a new \
         one. Below is Clarp's record of it, most recent last; carry on from it. The new message \
         follows the record."
    );
    opened(
        record(&note, None, said, RESTORED_OF_ONE, RESTORED_MOST).as_deref(),
        message,
    )
}

/// A turn's message with the most recent part of the conversation before it, for an agent
/// that changed its tool from `from` to `tool` and whose new tool has no session of the
/// conversation: its first turn there opens with the Host's record, as [`restored`] does.
pub fn carried(tool: &str, from: &str, said: &[(bool, &str)], message: &str) -> String {
    opened(
        carried_opening(tool, from, None, said, CARRIED_MOST).as_deref(),
        message,
    )
}

/// What the first turn of such an agent opens with, before its message: the record of the
/// conversation, its newest part within `most` bytes under `head` (what stands for its older
/// part), which is kept whole. `None` where nothing was said.
pub fn carried_opening(
    tool: &str,
    from: &str,
    head: Option<&str>,
    said: &[(bool, &str)],
    most: usize,
) -> Option<String> {
    let note = format!(
        "This conversation moved from {from} to {tool}, which continues it in a new session. \
         Below is Clarp's record of it, most recent last; carry on from it. The new message \
         follows the record."
    );
    record(&note, head, said, CARRIED_OF_ONE, most)
}

/// A turn's message after what it opens with.
pub fn opened(opening: Option<&str>, message: &str) -> String {
    match opening {
        Some(opening) if !opening.is_empty() => format!("{opening}\n\n{message}"),
        _ => message.to_string(),
    }
}

fn record(
    note: &str,
    head: Option<&str>,
    said: &[(bool, &str)],
    of_one: usize,
    most: usize,
) -> Option<String> {
    let mut blocks: Vec<(String, bool)> = Vec::new();
    for (by_user, text) in said {
        let shown = clarp_speech::markup::clean_for_display(text, false);
        let body = crate::python::strip(&shown);
        if body.is_empty() {
            continue;
        }
        let signs = body.chars().count();
        let who = if *by_user { "User" } else { "Assistant" };
        if signs > of_one {
            let half = of_one / 2;
            let begins: String = body.chars().take(half).collect();
            let ends: String = body.chars().skip(signs - half).collect();
            blocks.push((format!("{who}: {begins}\n[\u{2026}]\n{ends}"), true));
        } else {
            blocks.push((format!("{who}: {body}"), false));
        }
    }
    let head = head.filter(|head| !head.trim().is_empty());
    let mut kept: Vec<&str> = Vec::new();
    let mut any_cut = false;
    let mut size = head.map_or(0, |head| head.len() + 2);
    for (block, cut) in blocks.iter().rev() {
        let cost = block.len() + 2;
        if size + cost > most {
            break;
        }
        kept.push(block);
        any_cut |= cut;
        size += cost;
    }
    // Said only where it is so: what is not here did happen, and can be read.
    let older = kept.len() < blocks.len();
    let missing = match (older, any_cut) {
        (false, false) => "",
        (true, false) => " Older messages are left out",
        (false, true) => " The middle of each message marked [\u{2026}] is left out",
        (true, true) => {
            " Older messages, and the middle of each message marked [\u{2026}], are left out"
        }
    };
    let missing = match missing {
        "" => String::new(),
        what => format!("{what}; `pod-admin search \"<words>\"` finds them."),
    };
    if kept.is_empty() && head.is_none() {
        return None;
    }
    kept.extend(head);
    kept.reverse();
    Some(format!(
        "{RESTORED_OPEN}\n[{note}{missing}]\n\n{}\n{RESTORED_CLOSE}",
        kept.join("\n\n")
    ))
}

/// A user's words without the Host's own record of a conversation before them: what stands
/// between the two marks was told to the tool and is no part of what the user said. So a
/// conversation that began as the continuation of another is read back from its tool's own
/// transcript. A record without its end takes everything after its beginning with it. As
/// the Python Host does it (`message_text._strip_block`).
pub fn without_restored(text: &str) -> String {
    let mut out = text.to_string();
    while let Some(at) = out.find(RESTORED_OPEN) {
        let (before, rest) = (&out[..at], &out[at + RESTORED_OPEN.len()..]);
        let Some(end) = rest.find(RESTORED_CLOSE) else {
            return before.trim_end_matches(crate::python::blank).to_string();
        };
        let after = &rest[end + RESTORED_CLOSE.len()..];
        out = crate::python::strip(&format!("{before}{after}")).to_string();
    }
    out
}
