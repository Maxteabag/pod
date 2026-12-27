//! Transcript and preview text rules. Port of the free functions in
//! the C++ client's `ProtocolTypes.cpp`.

use std::sync::LazyLock;

// Patterns here read text of any length, so they use the engine that never
// backtracks: one that does gives up on a long text, or never ends.
use regex::{Captures, Regex};

mod code_spans;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern compiles")
}

fn replace_all(regex: &Regex, text: &str, replacement: &str) -> String {
    regex.replace_all(text, replacement).into_owned()
}

fn starts_with_ignore_ascii_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.is_char_boundary(prefix.len())
        && text[..prefix.len()].eq_ignore_ascii_case(prefix)
}

/// Case-insensitive first, like QString::localeAwareCompare for en_US names
/// (not full ICU collation).
pub fn name_order(left: &str, right: &str) -> std::cmp::Ordering {
    if left.is_ascii() && right.is_ascii() {
        left.bytes()
            .map(|b| b.to_ascii_lowercase())
            .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
            .then_with(|| left.cmp(right))
    } else {
        left.chars()
            .flat_map(char::to_lowercase)
            .cmp(right.chars().flat_map(char::to_lowercase))
            .then_with(|| left.cmp(right))
    }
}

/// What separates the facts of one line ("Host, model, 3 min") in the app's
/// language.
pub fn list_comma() -> &'static str {
    if crate::i18n::current() == "zh-Hans" {
        "，"
    } else {
        ", "
    }
}

/// The text with its first letter as a capital; the rest stays as it is.
pub fn sentence_case(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// The text with its first letter small, for the middle of a sentence.
pub fn lower_first(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_lowercase().chain(letters).collect()
    })
}

/// A line the Host wrote with dots between its facts, with commas instead.
pub fn dots_as_commas(text: &str) -> String {
    if !text.contains('·') {
        return text.to_owned();
    }
    text.split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(list_comma())
}

/// Qt's QString::simplified: trim, then collapse inner whitespace runs.
pub fn simplified(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

fn write_html_escaped(out: &mut String, text: &str) {
    let bytes = text.as_bytes();
    let mut last = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let rep = match b {
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'&' => "&amp;",
            b'"' => "&quot;",
            _ => continue,
        };
        if last < i {
            out.push_str(&text[last..i]);
        }
        out.push_str(rep);
        last = i + 1;
    }
    if last < text.len() {
        out.push_str(&text[last..]);
    }
}

/// Qt's QString::toHtmlEscaped.
pub fn html_escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    write_html_escaped(&mut out, text);
    out
}

const FILLER: char = '\u{E000}';
const PAUSE: char = '\u{E001}';
const SOFT_MARKS: &str = ",;:—–";
const END_MARKS: &str = ".!?…";
const WORD_STOPS: &str = "—–,;:!?…()[]\"“”<";

/// A pause marker sits where a `<break/>` was; around a filler it counts as
/// the space it will become.
fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t' || c == PAUSE
}

fn gap_text(gap: &[char]) -> String {
    if gap.contains(&PAUSE) {
        PAUSE.to_string()
    } else if gap.is_empty() {
        String::new()
    } else {
        " ".to_owned()
    }
}

/// Only a plain lowercase word: "iOS", "npm" in backticks, file.py stay as written.
fn capitalize_sentence(rest: &[char]) -> Vec<char> {
    let end = rest
        .iter()
        .position(|c| c.is_whitespace() || WORD_STOPS.contains(*c))
        .unwrap_or(rest.len());
    let mut word = &rest[..end];
    while let [head @ .., last] = word {
        if !".'’*_".contains(*last) {
            break;
        }
        word = head;
    }
    let plain = word.first().is_some_and(|c| c.is_lowercase())
        && word.iter().all(|c| c.is_lowercase() || "'’-".contains(*c));
    if !plain {
        return rest.to_vec();
    }
    rest[0]
        .to_uppercase()
        .chain(rest[1..].iter().copied())
        .collect()
}

/// Remove the filler marker at `i` with the punctuation that only it needed.
/// Mirrors `server/lib/voice_markup.py`; `contract/fixtures/voice-display.json`
/// is the contract every client runs.
fn close_vox_gap(s: &[char], i: usize) -> Vec<char> {
    static LINE_OPENING: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"^[ \t\x{E001}]*(?:(?:[-*+>]|\d+[.)]|#{1,6})[ \t\x{E001}]+)*(?:\*\*|__|\*|_)?[ \t\x{E001}]*$",
        )
    });
    let blank_at = |k: usize| s.get(k).is_some_and(|c| is_blank(*c));
    let mut j = i;
    while j > 0 && is_blank(s[j - 1]) {
        j -= 1;
    }
    let mut m = i + 1;
    while blank_at(m) {
        m += 1;
    }
    let space: Vec<char> = gap_text(&[&s[j..i], &s[i + 1..m]].concat())
        .chars()
        .collect();
    let right = s.get(m).copied();
    let mut after = m + 1;
    enum Kind {
        Soft,
        EndMark,
        LineEnd,
        Word,
    }
    let kind = match right {
        Some(c)
            if SOFT_MARKS.contains(c) || (c == '-' && (after >= s.len() || blank_at(after))) =>
        {
            while blank_at(after) {
                after += 1;
            }
            Kind::Soft
        }
        Some(c) if END_MARKS.contains(c) => Kind::EndMark,
        None | Some('\n') => Kind::LineEnd,
        Some(_) => Kind::Word,
    };
    let left = j.checked_sub(1).map(|k| s[k]);
    let line_start = s[..i].iter().rposition(|c| *c == '\n').map_or(0, |k| k + 1);
    let line_before: String = s[line_start..i].iter().collect();
    let mut out: Vec<char>;
    if LINE_OPENING.is_match(&line_before)
        || left.is_some_and(|c| ".!?".contains(c))
    {
        // The filler opened a sentence: its comma or stop goes with it and
        // the next word starts the sentence.
        if matches!(kind, Kind::EndMark) {
            while s
                .get(after)
                .is_some_and(|c| END_MARKS.contains(*c) || is_blank(*c))
            {
                after += 1;
            }
        }
        let rest = if matches!(kind, Kind::Soft | Kind::EndMark) {
            &s[after.min(s.len())..]
        } else {
            &s[m..]
        };
        out = s[..j].to_vec();
        if j < i && rest.first().is_some_and(|c| *c != '\n') {
            out.extend(gap_text(&s[j..i]).chars());
        }
        out.extend(capitalize_sentence(rest));
        return out;
    }
    if left.is_some_and(|c| SOFT_MARKS.contains(c))
        || (left == Some('-') && j > 1 && is_blank(s[j - 2]))
    {
        if matches!(kind, Kind::EndMark | Kind::LineEnd) {
            // A comma left dangling before a stop or a line end goes too.
            let mut k = j - 1;
            while k > 0 && is_blank(s[k - 1]) {
                k -= 1;
            }
            out = s[..k].to_vec();
            out.extend_from_slice(&s[m..]);
            return out;
        }
        // The mark before the filler is the sentence's own; keep it and drop
        // the filler's second one.
        out = s[..j].to_vec();
        out.push(' ');
        out.extend_from_slice(if matches!(kind, Kind::Soft) {
            &s[after..]
        } else {
            &s[m..]
        });
        return out;
    }
    let rest = if matches!(kind, Kind::Soft) && right == Some(',') {
        &s[after..]
    } else {
        &s[m..]
    };
    out = s[..j].to_vec();
    if rest
        .first()
        .is_some_and(|c| *c != '\n' && !",;:.!?…".contains(*c))
    {
        out.extend(space);
    }
    out.extend_from_slice(rest);
    out
}

/// Hide `<vox>` fillers from the written text, with the punctuation only the
/// filler needed.
fn drop_vox_for_display(text: &str) -> String {
    static VOX_CONTENT: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<vox(?-u:\b)[^>]*>(.*?)</vox>"));
    static VOX_EDGE: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?s)^([\s,.;:!?…—–-]*)(.*?)([\s,.;:!?…—–-]*)$"));
    static VOX_RUN: LazyLock<Regex> =
        // ui-text: allow (a pattern that reads punctuation, never drawn)
        LazyLock::new(|| re(r"\x{E000}(?:[ \t\x{E001}]*[,;:—–]?[ \t\x{E001}]*\x{E000})+"));
    let marked = VOX_CONTENT
        .replace_all(text, |caps: &Captures| {
            // Punctuation written inside the filler ("<vox>um,</vox>") belongs
            // to the sentence around it, so it moves outside the hidden part.
            let edge = VOX_EDGE
                .captures(&caps[1])
                .expect("edge pattern matches anything");
            if edge[2].is_empty() {
                format!("{}{}", &edge[1], &edge[3])
            } else {
                format!("{}{FILLER}{}", &edge[1], &edge[3])
            }
        })
        .into_owned();
    if !marked.contains(FILLER) {
        return marked;
    }
    let mut s: Vec<char> = replace_all(&VOX_RUN, &marked, &FILLER.to_string())
        .chars()
        .collect();
    while let Some(i) = s.iter().position(|c| *c == FILLER) {
        s = close_vox_gap(&s, i);
    }
    s.into_iter().collect()
}

/// Writes a spoken pause as a comma between two words and as a space between
/// other text; one beside a space or before punctuation leaves nothing.
fn close_pauses(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        if c != PAUSE {
            out.extend((c != FILLER).then_some(c));
            continue;
        }
        while rest.next_if_eq(&PAUSE).is_some() {}
        let (Some(before), Some(&after)) = (out.chars().next_back(), rest.peek()) else { continue };
        if before.is_whitespace() || after.is_whitespace() || ",.;:!?)".contains(after) {
            continue;
        }
        out.push_str(if before.is_alphanumeric() && after.is_alphanumeric() { ", " } else { " " });
    }
    out
}

/// Stands for one piece of code while voice markup is read: this mark, the
/// piece's number, this mark.
const CODE: char = '\u{E002}';

/// `text` with its fenced blocks and inline code set aside, so a tag shown as
/// code (`<speak>` in an example) is never read as voice markup. A fence that
/// is still open runs to the end, as it is drawn.
fn set_code_aside(text: &str) -> (String, Vec<String>) {
    let mut code = Vec::new();
    // Already set aside by the caller, or text with the mark of its own.
    if text.contains(CODE) || !(text.contains('`') || text.contains("~~~")) {
        return (text.to_owned(), code);
    }
    let kept = code_spans::replace(text, |piece| {
        code.push(piece.to_owned());
        format!("{CODE}{}{CODE}", code.len() - 1)
    });
    (kept, code)
}

fn put_code_back(text: String, code: &[String]) -> String {
    static MARK: LazyLock<Regex> = LazyLock::new(|| re(r"\x{E002}(\d+)\x{E002}"));
    if code.is_empty() {
        return text;
    }
    MARK.replace_all(&text, |caps: &Captures| {
        caps[1].parse::<usize>().ok().and_then(|at| code.get(at)).cloned().unwrap_or_default()
    })
    .into_owned()
}

/// Whether a row's raw text carried speech: a `<speak>` block with words
/// in it, which the Host speaks to the user (#653: such a commentary row
/// stays in view). Read from the markup itself, never guessed from words.
pub fn has_speech(text: &str) -> bool {
    static SPEAK_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<speak(?-u:\b)[^>]*>(.*?)(?:</speak\s*>|$)"));
    static ANY_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]*>"));
    if !carries_speech(text) {
        return false;
    }
    let (text, _) = set_code_aside(text);
    SPEAK_BLOCK.captures_iter(&text).any(|c| {
        c.get(1).is_some_and(|words| !replace_all(&ANY_TAG, words.as_str(), "").trim().is_empty())
    })
}

/// Fast zero-allocation prefilter for [`cleaned_display_text`]: true when `text`
/// may contain any voice tag, private marker, or (while streaming) an unclosed
/// trailing `<` tag. Skips eight backtracking regex passes on code/HTML text
/// containing `<` (e.g. `Vec<String>`, `a < b`).
fn may_carry_voice_markup(text: &str, streaming: bool) -> bool {
    if text.contains([FILLER, PAUSE]) {
        return true;
    }
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut last_lt = None;
    while let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') {
        let at = i + rel;
        last_lt = Some(at);
        let after = &bytes[at + 1..];
        let tag = after.strip_prefix(b"/").unwrap_or(after);
        for name in [
            b"speak".as_slice(),
            b"vox".as_slice(),
            b"break".as_slice(),
            b"speed".as_slice(),
            b"volume".as_slice(),
            b"emotion".as_slice(),
        ] {
            if tag.len() >= name.len() && tag[..name.len()].eq_ignore_ascii_case(name) {
                return true;
            }
        }
        i = at + 1;
    }
    if streaming && let Some(at) = last_lt {
        return !bytes[at + 1..].contains(&b'>');
    }
    false
}

/// The written form of a reply: voice markup removed, and the gaps a spoken
/// pause or filler leaves closed only where they were. A still-streaming
/// reply also hides a voice tag that has not finished arriving.
pub fn cleaned_display_text(text: &str, streaming: bool) -> String {
    static SPEAK_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)</?speak(?-u:\b)[^>]*>"));
    static AUDIO_TAG: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?i)</?(?:break|speed|volume|emotion)(?-u:\b)[^>]*/?>"));
    // A spoken pause often stands in for a comma ("Sure <break/> here's"):
    // mark where it was, then close the gap there only; spacing elsewhere
    // (code, tables) stays.
    static PAUSE_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[ \t]*<break(?-u:\b)[^>]*/?>[ \t]*"));

    // Most text has no voice markup: skip the regex passes (previews, code
    // generics, a streaming reply every frame).
    if !may_carry_voice_markup(text, streaming) {
        return text.trim().to_owned();
    }
    let (mut text, code) = set_code_aside(text);
    if streaming {
        let lower = text.to_ascii_lowercase();
        let open_vox = lower.rfind("<vox");
        let close_vox = lower.rfind("</vox>");
        if let Some(open) = open_vox.filter(|open| close_vox.is_none_or(|close| *open > close)) {
            text.truncate(open);
        }
        if let Some(marker) = text.rfind('<') {
            let tail = text[marker..].to_lowercase();
            const PREFIXES: [&str; 12] = [
                "<speak",
                "</speak",
                "<vox",
                "</vox",
                "<break",
                "</break",
                "<speed",
                "</speed",
                "<volume",
                "</volume",
                "<emotion",
                "</emotion",
            ];
            let incomplete = !tail.contains('>')
                && PREFIXES
                    .iter()
                    .any(|p| p.starts_with(&tail) || tail.starts_with(p));
            if incomplete {
                text.truncate(marker);
            }
        }
    }
    text = replace_all(&PAUSE_TAG, &text, &PAUSE.to_string());
    text = replace_all(&SPEAK_TAG, &text, "");
    text = replace_all(&AUDIO_TAG, &text, "");
    text = drop_vox_for_display(&text);
    text = close_pauses(&text);
    put_code_back(text.trim().to_owned(), &code)
}

/// A reply split into what the Host speaks and what it writes (#823): the
/// cleaned words of its `<speak>` block(s), drawn as a quiet summary line,
/// and the cleaned text outside them, drawn as the reply's Markdown. A reply
/// that is only spoken has no summary: its spoken words are its text. A
/// reply with no speech is all written. While a reply streams, a speak block
/// that has not closed yet runs to the end of what has arrived.
pub fn reply_parts(text: &str, streaming: bool) -> (String, String) {
    static SPEAK_BLOCK: LazyLock<Regex> = LazyLock::new(|| re(r"(?is)<speak(?-u:\b)[^>]*>(.*?)(?:</speak\s*>|$)"));
    if !carries_speech(text) {
        return (String::new(), cleaned_display_text(text, streaming));
    }
    let (text, code) = set_code_aside(text);
    let text = text.as_str();
    let mut spoken: Vec<String> = Vec::new();
    let mut rest = String::with_capacity(text.len());
    let mut last = 0;
    for caps in SPEAK_BLOCK.captures_iter(text) {
        let (Some(whole), Some(words)) = (caps.get(0), caps.get(1)) else { continue };
        rest.push_str(&text[last..whole.start()]);
        // A block inside a line leaves a space so the words around it stay
        // apart; one on its own line leaves nothing (a heading after it
        // stays a heading).
        let before = text[..whole.start()].chars().next_back();
        let after = text[whole.end()..].chars().next();
        if before.is_some_and(|c| c != '\n') && after.is_some_and(|c| c != '\n') {
            rest.push(' ');
        }
        last = whole.end();
        // Only the block still arriving can have an unfinished tag inside it.
        let words = cleaned_display_text(words.as_str(), streaming && whole.end() == text.len());
        if !words.is_empty() {
            spoken.push(words);
        }
    }
    rest.push_str(&text[last..]);
    let spoken = put_code_back(spoken.join(" "), &code);
    let written = put_code_back(cleaned_display_text(&rest, streaming), &code);
    if written.is_empty() {
        (String::new(), spoken)
    } else {
        (spoken, written)
    }
}

/// `*word*` and `_word_` without their marks; `snake_case_name` stays.
fn drop_single_emphasis(text: &str) -> String {
    static EMPHASIS: LazyLock<Regex> =
        LazyLock::new(|| re(r"(?:^|\W)([*_])\S(?:[^*_]*\S)?([*_])(?:\W|$)"));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(caps) = EMPHASIS.captures_at(text, at) {
        let (Some(open), Some(close)) = (caps.get(1), caps.get(2)) else { break };
        out.push_str(&text[at..open.start()]);
        out.push_str(&text[open.end()..close.start()]);
        // What follows the closing mark may stand before the next opening one.
        at = close.end();
    }
    out.push_str(&text[at..]);
    out
}

/// One line of plain text for a sidebar preview: markdown tables, headings,
/// quotes, list markers, emphasis, code fences and link syntax are removed so
/// a reply that opens with a table reads as words, not pipes and dashes.
pub fn plain_preview_text(markdown: &str) -> String {
    // Also matches a separator the Host cut short with an ellipsis.
    static TABLE_SEPARATOR: LazyLock<Regex> = LazyLock::new(|| re(r"^[|:\s…-]*--[|:\s…-]*$"));
    static LINE_PREFIX: LazyLock<Regex> = LazyLock::new(|| re(r"^(#{1,6}\s+|>\s*|[-*+]\s+)"));
    static LINK: LazyLock<Regex> = LazyLock::new(|| re(r"!?\[([^\]]*)\]\([^)]*\)"));
    static EMPHASIS: LazyLock<Regex> = LazyLock::new(|| re(r"(\*\*|__|~~|`)"));
    let mut text = String::with_capacity(markdown.len());
    for line in markdown.split('\n') {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with("```")
            || (line.contains("--") && TABLE_SEPARATOR.is_match(line))
        {
            continue;
        }
        let cleaned = if matches!(line.as_bytes().first(), Some(b'#' | b'>' | b'-' | b'*' | b'+')) {
            LINE_PREFIX.replace_all(line, "")
        } else {
            std::borrow::Cow::Borrowed(line)
        };
        let piece = cleaned.as_ref();
        if piece.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push(' ');
        }
        if piece.starts_with('|') || piece.ends_with('|') {
            for ch in piece.chars() {
                text.push(if ch == '|' { ' ' } else { ch });
            }
        } else {
            text.push_str(piece);
        }
    }
    if text.contains('[') && text.contains("](") {
        text = replace_all(&LINK, &text, "$1");
    }
    if text.contains("**") || text.contains("__") || text.contains("~~") || text.contains('`') {
        text = replace_all(&EMPHASIS, &text, "");
    }
    if text.contains('*') || text.contains('_') {
        text = drop_single_emphasis(&text);
    }
    simplified(&text)
}

/// Links reach the transcript from model output, tool results and fetched web
/// pages, so the scheme is never trustworthy. Only hand the desktop handler the
/// schemes a chat link legitimately needs; anything else stays inert text.
pub fn is_openable_link(link: &str) -> bool {
    let link = link.trim();
    let Some((scheme, rest)) = link.split_once(':') else {
        return false;
    };
    let Ok(url) = url::Url::parse(link) else {
        return false;
    };
    match scheme.to_ascii_lowercase().as_str() {
        "mailto" => !url.path().is_empty(),
        // A host is required so "https:///etc/passwd" cannot reach the handler.
        // The WHATWG parser would repair that into host "etc", so check the
        // authority as written, as Qt's strict parser does.
        "http" | "https" => {
            rest.strip_prefix("//").is_some_and(|authority| {
                !authority.is_empty() && !authority.starts_with(['/', '?', '#'])
            }) && url.host_str().is_some_and(|host| !host.is_empty())
        }
        _ => false,
    }
}

mod report_find;
mod reports;
pub use report_find::ReportFind;
pub use reports::*;

#[cfg(test)]
mod tests;
