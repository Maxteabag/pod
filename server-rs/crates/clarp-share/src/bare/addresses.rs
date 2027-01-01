//! Photos that are written into a page, a drawing or another text: as an address that is the whole
//! file.
//!
//! Such an address is taken apart as a browser does, and not looked for in one spelling. The text
//! may write any letter of it in the way of a page, a style or a script, and the address may write
//! any byte with a `%`. What a script puts together from pieces is not found.

use std::io::Read as _;

use base64::Engine as _;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

use super::{Bare, Part, Unread, begins_like_one, look};

/// So few bytes are no more than how a picture begins: a place with the note it stands in takes
/// more. A text that only explains such addresses has these.
const BEGINNING: usize = 100;

/// How a quote may be written in front of an address. It ends where the same stands again.
const QUOTES: [&str; 14] = [
    "&amp;quot;",
    "&amp;#34;",
    "&amp;#39;",
    "&quot;",
    "&#34;",
    "&#x22;",
    "&apos;",
    "&#39;",
    "&#x27;",
    "\\\"",
    "\\'",
    "\"",
    "'",
    "`",
];

/// How a text goes out. `None`: as it is.
///
/// # Errors
/// A picture in it is not understood.
pub fn in_text(text: &str) -> Result<Option<Vec<Part>>, Unread> {
    let (mut parts, mut kept, mut at) = (Vec::new(), 0, 0);
    let keep = |from: usize, to: usize| Part::Kept {
        from: from as u64,
        len: (to - from) as u64,
    };
    while let Some((begins, after)) = next_address(text, at) {
        at = after;
        if let Some(new) = Address::new(text, begins, after).and_then(|one| one.without_notes()) {
            let new = new?;
            parts.push(keep(kept, new.from));
            parts.push(Part::Written(new.written.into_bytes()));
            (kept, at) = (new.to, new.to);
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    parts.push(keep(kept, text.len()));
    Ok(Some(parts))
}

/// Where the next `data:` begins, and where it ends.
fn next_address(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes().iter().enumerate().skip(from);
    let mut begins = bytes.filter(|(_, byte)| matches!(byte, b'd' | b'D' | b'&' | b'\\'));
    begins.find_map(|(begins, _)| {
        let mut at = begins;
        for (count, letter) in "data:".chars().enumerate() {
            loop {
                let (read, len) = letter_at(&text[at..])?;
                at += len;
                match read {
                    Some(read) if read.eq_ignore_ascii_case(&letter) => break,
                    None => {}
                    Some(read) if read.is_ascii_whitespace() && count > 0 => {}
                    Some(_) => return None,
                }
            }
        }
        Some((begins, at))
    })
}

/// The letter a text begins with, whichever way it is written, and how long that is. It may be
/// none: the sign that a line of a style goes on.
fn letter_at(text: &str) -> Option<(Option<char>, usize)> {
    let first = text.chars().next()?;
    let (mut letter, mut len) = (first, first.len_utf8());
    // A page within a page writes the sign itself as one.
    while letter == '&' {
        let Some((read, more)) = entity(&text[len..]) else {
            break;
        };
        (letter, len) = (read, len + more);
    }
    if letter != '\\' {
        return Some((Some(letter), len));
    }
    Some(match escaped(&text[len..]) {
        Some((read, more)) => (read, len + more),
        None => (Some('\\'), len),
    })
}

/// What stands behind `&`.
fn entity(text: &str) -> Option<(char, usize)> {
    const NAMES: [(&str, char); 23] = [
        ("amp;", '&'),
        ("quot;", '"'),
        ("lt;", '<'),
        ("gt;", '>'),
        ("amp", '&'),
        ("quot", '"'),
        ("lt", '<'),
        ("gt", '>'),
        ("apos;", '\''),
        ("sol;", '/'),
        ("plus;", '+'),
        ("equals;", '='),
        ("comma;", ','),
        ("colon;", ':'),
        ("semi;", ';'),
        ("percnt;", '%'),
        ("num;", '#'),
        ("bsol;", '\\'),
        ("lpar;", '('),
        ("rpar;", ')'),
        ("period;", '.'),
        ("Tab;", '\t'),
        ("NewLine;", '\n'),
    ];
    let Some(number) = text.strip_prefix('#') else {
        let mut names = NAMES.iter();
        let (name, letter) = names.find(|(name, _)| text.starts_with(name))?;
        return Some((*letter, name.len()));
    };
    let (digits, base) = match number.strip_prefix(['x', 'X']) {
        Some(digits) => (digits, 16),
        None => (number, 10),
    };
    let end = digits.find(|ch: char| !ch.is_digit(base));
    let (digits, rest) = digits.split_at(end.unwrap_or(digits.len()));
    let letter = char::from_u32(u32::from_str_radix(digits, base).ok()?)?;
    let rest = rest.strip_prefix(';').unwrap_or(rest);
    Some((letter, text.len() - rest.len()))
}

/// What stands behind a backslash, in a style or in a script.
fn escaped(text: &str) -> Option<(Option<char>, usize)> {
    let hex = |digits: &str| {
        u32::from_str_radix(digits, 16)
            .ok()
            .and_then(char::from_u32)
    };
    let first = text.chars().next()?;
    for (sign, len) in [('u', 5), ('x', 3)] {
        let digits = text.get(1..len).filter(|_| first == sign);
        if let Some(letter) = digits.and_then(hex) {
            return Some((Some(letter), len));
        }
    }
    let digits = text.bytes().take(6).take_while(u8::is_ascii_hexdigit);
    let digits = digits.count();
    if digits > 0 {
        let rest = &text[digits..];
        let space = match rest.strip_prefix("\r\n") {
            Some(_) => 2,
            None => usize::from(rest.starts_with(|ch: char| ch.is_ascii_whitespace())),
        };
        return Some((hex(&text[..digits]), digits + space));
    }
    Some(match first {
        '\r' if text.starts_with("\r\n") => (None, 2),
        '\n' | '\r' | '\x0c' => (None, 1),
        'n' | 'r' | 't' => (Some('\n'), 1),
        other => (Some(other), other.len_utf8()),
    })
}

/// The letters of a text, each with where it begins and ends.
fn letters(text: &str) -> impl Iterator<Item = (Option<char>, usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let (letter, len) = letter_at(&text[at..])?;
        at += len;
        Some((letter, at - len, at))
    })
}

/// What is written in place of a part of the text.
struct New {
    from: usize,
    to: usize,
    written: String,
}

/// What one way to read an address comes to.
enum Read {
    /// There is nothing to take out.
    Clean {
        picture: bool,
    },
    New(New),
    /// It is a picture that is not understood, or no more than how one begins.
    Not {
        beginning: bool,
    },
}

struct Address<'a> {
    text: &'a str,
    /// Where it ends, if it stands in quotes.
    closes: Option<usize>,
    kind: String,
    in_base64: bool,
    comma: usize,
    content: usize,
}

impl<'a> Address<'a> {
    fn new(text: &'a str, begins: usize, after: usize) -> Option<Self> {
        let before = text[..begins].trim_end_matches(|ch: char| ch.is_ascii_whitespace());
        let quote = QUOTES.iter().find(|quote| before.ends_with(**quote));
        let quote = quote.or(before.ends_with('<').then_some(&">"));
        let closes = quote.and_then(|quote| text[after..].find(quote));
        let closes = closes.map(|len| after + len);
        let mut head = String::new();
        for (letter, from, to) in letters(&text[after..closes.unwrap_or(text.len())]) {
            match letter {
                Some(',') => {
                    let kind = head.split(';').next().unwrap_or_default();
                    return Some(Self {
                        text,
                        closes,
                        kind: kind.to_owned(),
                        in_base64: head.ends_with(";base64"),
                        comma: after + from,
                        content: after + to,
                    });
                }
                Some(letter) if letter.is_ascii_whitespace() => {}
                Some(letter) => {
                    let plain = letter.is_ascii_alphanumeric() || "/+.;=-_".contains(letter);
                    if closes.is_none() && !plain {
                        return None;
                    }
                    head.push(letter.to_ascii_lowercase());
                }
                None => {}
            }
        }
        None
    }

    /// `None`: it stays as it is.
    fn without_notes(&self) -> Option<Result<New, Unread>> {
        let mut beginning = true;
        if let Some(to) = self.closes {
            match self.read(to) {
                Read::Clean { .. } => return None,
                Read::New(new) => return Some(Ok(new)),
                Read::Not { beginning: no_more } => beginning = no_more,
            }
        }
        // Without quotes, or where several stand in one pair of them.
        let (line, lines) = self.ends();
        // Words on the next line may look like more of it: a picture that is whole without them
        // is taken without them. What is cut off in a drawing cannot be told.
        let mut ways = vec![line, lines];
        if self.is_text() {
            ways.reverse();
        }
        ways.dedup();
        for to in ways {
            match self.read(to) {
                // A part of what was not understood has to be a picture to settle it.
                Read::Clean { picture } if picture || beginning => return None,
                Read::Clean { .. } => {}
                Read::New(new) => return Some(Ok(new)),
                Read::Not { beginning: no_more } => beginning &= no_more,
            }
        }
        (!beginning).then_some(Err(Unread::Unknown))
    }

    fn is_text(&self) -> bool {
        let kind = &self.kind;
        kind.starts_with("text/") || kind.starts_with("image/svg")
    }

    /// Where it ends where no quote says so: on its line, and with the lines after it that belong
    /// to it. They are all of one length but the last.
    fn ends(&self) -> (usize, usize) {
        let first = self.end_of_line(self.content);
        let (mut to, mut wide) = (first, usize::MAX);
        loop {
            let rest = &self.text[to..];
            let next = rest.trim_start_matches(|ch: char| ch.is_ascii_whitespace());
            let between = &rest[..rest.len() - next.len()];
            let from = to + between.len();
            let end = self.end_of_line(from);
            let len = end - from;
            if between.matches('\n').count() != 1 || len == 0 || len > wide {
                return (first, to);
            }
            to = end;
            if wide != usize::MAX && len < wide {
                return (first, to);
            }
            wide = len;
        }
    }

    fn end_of_line(&self, from: usize) -> usize {
        let goes_on = |letter: char| match self.in_base64 {
            true => letter.is_ascii_alphanumeric() || "+/=%#".contains(letter),
            false => !letter.is_ascii_whitespace() && !"\"'`<>)".contains(letter),
        };
        let mut all = letters(&self.text[from..]);
        let end = all.find(|(letter, from, to)| {
            // What is written in another way than itself ends nothing.
            to - from == 1 && !letter.is_some_and(goes_on)
        });
        end.map_or(self.text.len(), |(_, at, _)| from + at)
    }

    /// The bytes of it up to there, and where they really end: what follows a `#` is no part of
    /// the file.
    fn bytes(&self, to: usize) -> (Vec<u8>, usize) {
        let (mut bytes, mut end) = (Vec::new(), to);
        for (letter, from, _) in letters(&self.text[self.content..to]) {
            match letter {
                Some('#') if self.in_base64 || !self.is_text() => {
                    end = self.content + from;
                    break;
                }
                // A drawing would lose the space between two words of it.
                Some('\t' | '\n' | '\r') if !self.is_text() => {}
                Some(letter) => {
                    bytes.extend_from_slice(letter.encode_utf8(&mut [0; 4]).as_bytes());
                }
                None => {}
            }
        }
        (from_percent(bytes), end)
    }

    fn read(&self, to: usize) -> Read {
        let (mut bytes, to) = self.bytes(to);
        let mut whole = true;
        if self.in_base64 {
            (bytes, whole) = from_base64(bytes);
        }
        // A text may begin with any letters.
        let words = self.is_text() && str::from_utf8(&bytes).is_ok();
        let like_one = begins_like_one(&bytes) && !words;
        let drawn = self.kind.starts_with("image/svg");
        let shown = self.kind.starts_with("image/") || self.kind.starts_with("video/");
        let not = || Read::Not {
            beginning: bytes.len() < BEGINNING,
        };
        if !whole {
            return if like_one || shown {
                not()
            } else {
                Read::Clean { picture: false }
            };
        }
        let bare = if like_one || (shown && !drawn) {
            match look(&bytes[..], bytes.len() as u64, &self.kind) {
                Ok(found) => found.parts,
                Err(_) => return not(),
            }
        } else if let Ok(text) = str::from_utf8(&bytes) {
            // A sentence with a comma in it is no file.
            if !self.in_base64 && !is_kind(&self.kind) {
                return Read::Clean { picture: false };
            }
            match in_text(text) {
                Ok(parts) => parts,
                Err(_) => return Read::Not { beginning: false },
            }
        } else if drawn {
            return not();
        } else {
            None
        };
        let Some(parts) = bare else {
            return Read::Clean { picture: like_one };
        };
        let mut bare = Vec::new();
        if Bare::new(&bytes[..], parts).read_to_end(&mut bare).is_err() {
            return Read::Not { beginning: false };
        }
        let bare = base64().encode(bare);
        Read::New(match self.in_base64 {
            true => New {
                from: self.content,
                to,
                written: bare,
            },
            false => New {
                from: self.comma,
                to,
                written: format!(";base64,{bare}"),
            },
        })
    }
}

/// Whether it is the name of a kind of file. None at all is one too.
fn is_kind(kind: &str) -> bool {
    let word = |word: &str| {
        let mut letters = word.chars();
        !word.is_empty() && letters.all(|ch| ch.is_ascii_alphanumeric() || "+.-".contains(ch))
    };
    kind.is_empty()
        || kind
            .split_once('/')
            .is_some_and(|(a, b)| word(a) && word(b))
}

fn from_percent(mut bytes: Vec<u8>) -> Vec<u8> {
    let (mut read, mut write) = (0, 0);
    while let Some(byte) = bytes.get(read).copied() {
        let digit = |at: usize| bytes.get(at).and_then(|ch| char::from(*ch).to_digit(16));
        let (byte, len) = match (byte, digit(read + 1), digit(read + 2)) {
            (b'%', Some(high), Some(low)) => ((high * 16 + low) as u8, 3),
            _ => (byte, 1),
        };
        bytes[write] = byte;
        (read, write) = (read + len, write + 1);
    }
    bytes.truncate(write);
    bytes
}

fn base64() -> GeneralPurpose {
    let as_browsers = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    GeneralPurpose::new(&STANDARD, as_browsers)
}

/// The bytes, and whether all of it could be read. What could not is left out, to tell what it was
/// to be.
fn from_base64(mut written: Vec<u8>) -> (Vec<u8>, bool) {
    written.retain(|byte| !byte.is_ascii_whitespace());
    if let Ok(bytes) = base64().decode(&written) {
        return (bytes, true);
    }
    written.retain(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'));
    written.truncate(written.len() / 4 * 4);
    (base64().decode(&written).unwrap_or_default(), false)
}
