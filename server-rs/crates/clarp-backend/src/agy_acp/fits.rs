//! A message as long as Antigravity passes on whole.

use clarp_kernel::told::{RESTORED_CLOSE, RESTORED_OPEN};

/// Antigravity gives its model the first 192,000 bytes of a message, all its text blocks
/// together, and `<truncated N bytes>` for the rest (measured on agy 1.6.6).
pub(super) const PASSED_ON: usize = 191_000;
const LEFT_OUT: &str = "[Older messages are left out here, as they did not fit; `pod-admin search \"<words>\"` finds them.]";
/// What each message of the Host's record begins with, after the one before it.
const SAID: [&str; 2] = ["\n\nUser: ", "\n\nAssistant: "];

/// `text` within `most` bytes, where it opens with the Host's record of a conversation: the
/// record gives up its oldest messages, no more than it must, since what would be left out
/// otherwise is its newest and the user's new message after it. Any other text, and one that
/// fits, is as it was.
pub(super) fn fitted(text: String, most: usize) -> String {
    if text.len() <= most {
        return text;
    }
    let next = |from: usize, until: usize| {
        let within = text.get(from..until)?;
        SAID.iter().filter_map(|said| within.find(said)).min()
    };
    let Some(open) = text.find(RESTORED_OPEN) else {
        return text;
    };
    let Some(close) = text[open..].find(RESTORED_CLOSE).map(|at| open + at) else {
        return text;
    };
    // What stands before the first message (the note, a summary of what is older) stays.
    let Some(first) = next(open, close).map(|at| open + at) else {
        return text;
    };
    let over = text.len() - most + LEFT_OUT.len() + 2;
    let least = text.ceil_char_boundary((first + over).min(close));
    let from = next(least, close).map_or(close, |at| least + at);
    let gap = if from == close { "\n" } else { "" };
    format!("{}\n\n{LEFT_OUT}{gap}{}", &text[..first], &text[from..])
}
