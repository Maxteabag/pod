//! Photos that are written into a page, a drawing or another text.
//!
//! A text is gone through once, letter by letter, whichever way each of them is written: as a page,
//! a style or a script does it. A photo is found by how it begins, wherever it stands in base64,
//! and by the address that says a picture follows. What is found is read like a file and written
//! back without its notes; all other letters stay as they are.
//!
//! A drawing or a page inside an address is gone through too, and nothing that is inside of that
//! one again. What is not understood, or lies deeper, is told, and never taken for clean. What a
//! script puts together from pieces when it runs is not found.

use std::cell::Cell;
use std::io::Read as _;

use base64::Engine as _;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use sha2::{Digest as _, Sha256};

use super::picture::PNG;
use super::{Bare, Part, begins_like_one, look};

/// So few bytes are no more than how a picture begins: a place with the note it stands in takes
/// more. A text that only explains such addresses has these.
const BEGINNING: usize = 100;
/// So many letters in a row are no word, where no address stands before them.
const NO_WORD: usize = 40;
/// Enough to see how a file begins.
const PEEK: usize = 18;

/// What was found in a text.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InText {
    /// How it goes out. `None`: as it is.
    pub parts: Option<Vec<Part>>,
    /// Each picture in it that could not be looked through, by what it is: another one has
    /// another word. They go out as they are.
    pub unchecked: Vec<String>,
}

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

/// Looks through the pictures in a text.
pub fn in_text(text: &str) -> InText {
    Text::new(text, false).look_through()
}

/// Where something stands next in the text. Whoever goes forward looks for it once.
#[derive(Default)]
struct Next(Cell<Option<(usize, usize)>>);

impl Next {
    fn after(&self, from: usize, find: impl FnOnce() -> usize) -> usize {
        if let Some((since, at)) = self.0.get()
            && (since..=at).contains(&from)
        {
            return at;
        }
        let at = find();
        self.0.set(Some((from, at)));
        at
    }
}

/// What stands between `data:` and the comma.
struct Head {
    begins: usize,
    said: String,
}

impl Head {
    fn kind(&self) -> &str {
        self.said.split(';').next().unwrap_or_default()
    }

    fn in_base64(&self) -> bool {
        self.said.ends_with(";base64")
    }
}

/// What became of one place in the text. All but the first say where to go on.
enum Became {
    Nothing,
    Clean(usize),
    New {
        from: usize,
        to: usize,
        written: String,
        unchecked: usize,
    },
    Unchecked(usize),
}

struct Text<'a> {
    text: &'a str,
    /// It stands in an address itself.
    inside: bool,
    quotes: [Next; QUOTES.len() + 1],
    percent: Next,
    narrow: Next,
    wide: Next,
    /// Up to here a text in an address was read, and did not come to one.
    tried: Cell<usize>,
    /// The same of base64.
    all: Cell<usize>,
}

impl<'a> Text<'a> {
    fn new(text: &'a str, inside: bool) -> Self {
        Self {
            text,
            inside,
            quotes: Default::default(),
            percent: Next::default(),
            narrow: Next::default(),
            wide: Next::default(),
            tried: Cell::new(0),
            all: Cell::new(0),
        }
    }

    fn look_through(&self) -> InText {
        const DATA: &[u8] = b"data:";
        let (mut parts, mut kept, mut unchecked) = (Vec::new(), 0, Vec::new());
        let keep = |from: usize, to: usize| Part::Kept {
            from: from as u64,
            len: (to - from) as u64,
        };
        let (mut at, mut matched, mut begins) = (0, 0, 0);
        let (mut head, mut in_word) = (None::<Head>, false);
        while let Some((letter, len)) = letter_at(&self.text[at..]) {
            let (from, to) = (at, at + len);
            at = to;
            let Some(letter) = letter else { continue };
            let mut became = Became::Nothing;
            let starts = !in_word && of_base64(letter);
            in_word = of_base64(letter);
            if letter == ','
                && let Some(head) = head.take()
            {
                became = self.address(&head, from, to);
            } else if starts {
                became = self.without_address(from);
            }
            let blank = letter.is_ascii_whitespace();
            if !blank && let Some(head) = &mut head {
                head.said.push(letter.to_ascii_lowercase());
            }
            if DATA.get(matched) == Some(&(letter.to_ascii_lowercase() as u8)) && letter.is_ascii()
            {
                if matched == 0 {
                    begins = from;
                }
                matched += 1;
            } else if !blank {
                matched = usize::from(letter.eq_ignore_ascii_case(&'d'));
                begins = from;
            }
            if matched == DATA.len() {
                matched = 0;
                head = Some(Head {
                    begins,
                    said: String::new(),
                });
            }
            let (from, go_on, lost) = match became {
                Became::Nothing => continue,
                Became::Clean(to) => (from, to, 0),
                Became::Unchecked(to) => (from, to, 1),
                Became::New {
                    from,
                    to,
                    written,
                    unchecked,
                } => {
                    parts.push(keep(kept, from));
                    parts.push(Part::Written(written.into_bytes()));
                    kept = to;
                    (from, to, unchecked)
                }
            };
            if lost > 0 {
                let word = format!("{:x}", Sha256::digest(&self.text[from..go_on]));
                unchecked.extend(std::iter::repeat_n(word, lost));
            }
            (at, matched, head, in_word) = (go_on.max(at), 0, None, false);
        }
        if !parts.is_empty() {
            parts.push(keep(kept, self.text.len()));
        }
        InText {
            parts: (!parts.is_empty()).then_some(parts),
            unchecked,
        }
    }

    /// A photo in base64 that no address stands before: a script or a list may have it so.
    fn without_address(&self, from: usize) -> Became {
        if !begins_like_one(&self.peek(from, true)) || self.end_of_line(from) - from < NO_WORD {
            return Became::Nothing;
        }
        self.photo(from, "", from)
    }

    fn address(&self, head: &Head, comma: usize, content: usize) -> Became {
        let kind = head.kind();
        let drawn = kind.starts_with("image/svg");
        let shown = !drawn && (kind.starts_with("image/") || kind.starts_with("video/"));
        if head.in_base64() {
            let rest = &self.text[content..];
            let blank = rest.len() - rest.trim_ascii_start().len();
            let content = content + blank;
            if shown || begins_like_one(&self.peek(content, true)) {
                return self.photo(content, kind, self.narrow(content));
            }
            return self.text_in_base64(content, drawn);
        }
        // Without a byte that is written in two digits it is no photo, and as a text it is gone
        // through with the one it stands in.
        let percent = self.percent(content);
        let peek = self.peek(content, false);
        if begins_like_one(&peek) || (shown && percent < content + PEEK) {
            return self.photo_by_percent(comma, content, kind, head.begins);
        }
        if percent < self.text.len() && is_kind(kind) {
            return self.text_by_percent(comma, content, drawn, head.begins);
        }
        Became::Nothing
    }

    /// A photo in base64. It ends where it is whole: on its line, with the lines after it that
    /// belong to it, or with all that could be more of it. Words on the next line may look like it.
    /// A film may look whole where it is not, so there the longest comes first.
    /// `cut`: where its address ends, also with letters in it that are none of base64.
    fn photo(&self, from: usize, kind: &str, cut: usize) -> Became {
        let line = self.end_of_line(from);
        let ways = match ends_by_itself(&self.peek(from, true)) {
            true => [0, 1, 2, 3],
            false => [2, 1, 0, 3],
        };
        let (mut most, mut last) = (0, from);
        for way in ways {
            let to = match way {
                0 => line,
                1 => self.end_of_lines(line),
                2 => self.end_of_all(from),
                _ => cut,
            };
            if to <= from || (way == 2 && !self.is_new(to)) {
                continue;
            }
            last = last.max(to);
            let (bytes, whole) = from_base64(self.bytes(from, to));
            most = most.max(bytes.len());
            match read(&bytes, kind).filter(|_| whole) {
                None => {}
                Some(None) => return Became::Clean(to),
                Some(Some(bare)) => {
                    return Became::New {
                        from,
                        to,
                        written: base64().encode(bare),
                        unchecked: 0,
                    };
                }
            }
        }
        match most < BEGINNING {
            true => Became::Nothing,
            false => Became::Unchecked(last),
        }
    }

    fn photo_by_percent(&self, comma: usize, from: usize, kind: &str, begins: usize) -> Became {
        let closes = self.closes(begins, from).unwrap_or(usize::MAX);
        let (mut most, mut last) = (0, from);
        for way in 0..3 {
            let to = match way {
                0 => self.narrow(from).min(closes),
                1 => self.wide(from).min(closes),
                _ if closes == usize::MAX => break,
                _ => closes,
            };
            if to <= last {
                continue;
            }
            last = to;
            let bytes = from_percent(self.bytes(from, to));
            most = most.max(bytes.len());
            match read(&bytes, kind) {
                None => {}
                Some(None) => return Became::Clean(to),
                Some(Some(bare)) => {
                    return Became::New {
                        from: comma,
                        to,
                        written: format!(";base64,{}", base64().encode(bare)),
                        unchecked: 0,
                    };
                }
            }
        }
        match most < BEGINNING {
            true => Became::Nothing,
            false => Became::Unchecked(last),
        }
    }

    /// A drawing or another text in base64. What is cut off in one cannot be told, so the longest
    /// comes first here.
    fn text_in_base64(&self, from: usize, drawn: bool) -> Became {
        let line = self.end_of_line(from);
        let (mut most, all) = (0, self.end_of_all(from));
        for to in [all, self.end_of_lines(line), line] {
            if to == all && !self.is_new(to) {
                continue;
            }
            let (bytes, whole) = from_base64(self.bytes(from, to));
            most = most.max(bytes.len());
            let Some(text) = str::from_utf8(&bytes).ok().filter(|_| whole) else {
                continue;
            };
            if !drawn || text.trim_end().ends_with('>') {
                return self.within(text, from, to, "");
            }
        }
        match drawn && most >= BEGINNING {
            true => Became::Unchecked(all.max(line)),
            false => Became::Nothing,
        }
    }

    fn text_by_percent(&self, comma: usize, from: usize, drawn: bool, begins: usize) -> Became {
        let closes = self.closes(begins, from);
        let narrow = self.narrow(from).min(closes.unwrap_or(usize::MAX));
        if from < self.tried.get() {
            return match drawn && self.percent(from) < narrow {
                true => Became::Unchecked(narrow),
                false => Became::Nothing,
            };
        }
        let mut text = None;
        for to in [Some(narrow), closes] {
            let Some(to) = to.filter(|to| self.percent(from) < *to) else {
                continue;
            };
            self.tried.set(self.tried.get().max(to));
            let Ok(read) = String::from_utf8(from_percent(self.bytes(from, to))) else {
                continue;
            };
            let whole = read.trim_end().ends_with('>');
            text = Some((read, to));
            if whole {
                break;
            }
        }
        match text {
            Some((text, to)) => self.within(&text, comma, to, ";base64,"),
            None if drawn && self.percent(from) < narrow => Became::Unchecked(narrow),
            None => Became::Nothing,
        }
    }

    /// The text in an address. One that stands in such a text itself is not gone through.
    fn within(&self, text: &str, from: usize, to: usize, before: &str) -> Became {
        if self.inside {
            return match text.len() < BEGINNING {
                true => Became::Nothing,
                false => Became::Unchecked(to),
            };
        }
        let found = Text::new(text, true).look_through();
        let unchecked = found.unchecked.len();
        match found.parts.map(|parts| without(text.as_bytes(), parts)) {
            None if unchecked == 0 => Became::Clean(to),
            None | Some(None) => Became::Unchecked(to),
            Some(Some(bare)) => Became::New {
                from,
                to,
                written: format!("{before}{}", base64().encode(bare)),
                unchecked,
            },
        }
    }

    /// How a file begins that is written there.
    fn peek(&self, from: usize, in_base64: bool) -> Vec<u8> {
        // A byte takes three letters with a `%`, and in base64 no more than twice as many as that.
        let most = if in_base64 { 6 * PEEK } else { 3 * PEEK };
        let mut bytes = Vec::with_capacity(most);
        for (letter, ..) in letters(&self.text[from..]) {
            let Some(letter) = letter else { continue };
            if in_base64 && letter.is_ascii_whitespace() {
                continue;
            }
            if bytes.len() >= most || (in_base64 && !of_base64(letter)) {
                break;
            }
            bytes.extend_from_slice(letter.encode_utf8(&mut [0; 4]).as_bytes());
        }
        let mut bytes = from_percent(bytes);
        if in_base64 {
            bytes.truncate(PEEK * 4 / 3 / 4 * 4);
            bytes = from_base64(bytes).0;
        }
        bytes
    }

    fn percent(&self, from: usize) -> usize {
        let is_digit = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_hexdigit);
        self.percent.after(from, || {
            let bytes = self.text.as_bytes();
            let mut found = (from..bytes.len()).filter(|at| bytes[*at] == b'%');
            let found = found.find(|at| is_digit(bytes.get(at + 1)) && is_digit(bytes.get(at + 2)));
            found.unwrap_or(bytes.len())
        })
    }

    /// Where the quote closes that an address stands in.
    fn closes(&self, begins: usize, from: usize) -> Option<usize> {
        let before = self.text[..begins].trim_ascii_end();
        let quote = QUOTES.iter().position(|quote| before.ends_with(*quote));
        let quote = quote.or(before.ends_with('<').then_some(QUOTES.len()))?;
        let sign = QUOTES.get(quote).unwrap_or(&">");
        let at = self.quotes[quote].after(from, || {
            let found = self.text[from..].find(*sign);
            found.map_or(usize::MAX, |len| from + len)
        });
        (at != usize::MAX).then_some(at)
    }

    /// Where the first letter stands that ends an address. It is asked with whether the letter is
    /// written as itself.
    fn end(&self, from: usize, ends: impl Fn(char, bool) -> bool) -> usize {
        let mut all = letters(&self.text[from..]);
        let end = all.find(|(letter, from, to)| {
            letter.is_some_and(|letter| ends(letter, to - from == letter.len_utf8()))
        });
        end.map_or(self.text.len(), |(_, at, _)| from + at)
    }

    /// Where an address ends that stands in no quotes.
    fn narrow(&self, from: usize) -> usize {
        self.narrow.after(from, || {
            self.end(from, |letter, as_itself| {
                as_itself && (letter.is_ascii_whitespace() || "\"'`<>)".contains(letter))
            })
        })
    }

    /// The same where the signs that may stand in an address themselves do not end it.
    fn wide(&self, from: usize) -> usize {
        self.wide.after(from, || {
            self.end(from, |letter, as_itself| {
                as_itself && (letter.is_ascii_whitespace() || "\"<>".contains(letter))
            })
        })
    }

    /// A line that is broken in the way of a page or a script goes on.
    fn end_of_line(&self, from: usize) -> usize {
        self.end(from, |letter, as_itself| {
            !of_base64(letter) && letter != '=' && (as_itself || !letter.is_ascii_whitespace())
        })
    }

    fn end_of_all(&self, from: usize) -> usize {
        let end = self.end(from, |letter, _| {
            !of_base64(letter) && letter != '=' && !letter.is_ascii_whitespace()
        });
        from + self.text[from..end].trim_ascii_end().len()
    }

    /// Whether nothing was read up to there yet. A text of many that begin and do not end is not
    /// read to its end for each of them.
    fn is_new(&self, to: usize) -> bool {
        self.all.replace(to.max(self.all.get())) < to
    }

    /// The end of the lines after the first that belong to it: all are of one length but the last.
    fn end_of_lines(&self, line: usize) -> usize {
        let (mut to, mut wide) = (line, usize::MAX);
        loop {
            let rest = &self.text[to..];
            let next = rest.trim_ascii_start();
            let between = &rest[..rest.len() - next.len()];
            let from = to + between.len();
            let end = self.end_of_line(from);
            let len = end - from;
            if between.matches('\n').count() != 1 || len == 0 || len > wide {
                return to;
            }
            to = end;
            if wide != usize::MAX && len < wide {
                return to;
            }
            wide = len;
        }
    }

    /// The letters up to there, each as what it means.
    fn bytes(&self, from: usize, to: usize) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(to - from);
        for letter in letters(&self.text[from..to]).filter_map(|(letter, ..)| letter) {
            bytes.extend_from_slice(letter.encode_utf8(&mut [0; 4]).as_bytes());
        }
        bytes
    }
}

/// A photo as it goes out: `Some(None)` is as it is. `None`: it is not understood, or not whole.
#[allow(clippy::option_option)]
pub(super) fn read(bytes: &[u8], kind: &str) -> Option<Option<Vec<u8>>> {
    let found = look(bytes, bytes.len() as u64, kind).ok()?;
    let bare = match found.parts {
        Some(parts) => Some(without(bytes, parts)?),
        None => None,
    };
    let goes_out = bare.as_deref().unwrap_or(bytes);
    // One that breaks off may be a file, but here it says that it goes on behind.
    let breaks_off = match bytes {
        [0xff, 0xd8, ..] => !goes_out.ends_with(b"\xff\xd9"),
        // The last piece has a checksum behind its name.
        _ if bytes.starts_with(PNG) => !goes_out[..goes_out.len() - 4].ends_with(b"IEND"),
        _ if bytes.starts_with(b"GIF8") => !goes_out.ends_with(b";"),
        _ => false,
    };
    (!breaks_off).then_some(bare)
}

fn without(bytes: &[u8], parts: Vec<Part>) -> Option<Vec<u8>> {
    let mut bare = Vec::new();
    Bare::new(bytes, parts).read_to_end(&mut bare).ok()?;
    Some(bare)
}

/// Whether it can be told of a photo that begins like this where it ends.
fn ends_by_itself(head: &[u8]) -> bool {
    [&b"\xff\xd8\xff"[..], PNG, b"RIFF", b"GIF8"]
        .iter()
        .any(|begins| head.starts_with(begins))
}

/// Whether it may be a letter of base64. Any may be written with a `%`.
fn of_base64(letter: char) -> bool {
    letter.is_ascii_alphanumeric() || matches!(letter, '+' | '/' | '%')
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
    const NAMES: [(&str, char); 31] = [
        ("amp;", '&'),
        ("quot;", '"'),
        ("lt;", '<'),
        ("gt;", '>'),
        ("amp", '&'),
        ("quot", '"'),
        ("lt", '<'),
        ("gt", '>'),
        ("AMP;", '&'),
        ("QUOT;", '"'),
        ("LT;", '<'),
        ("GT;", '>'),
        ("AMP", '&'),
        ("QUOT", '"'),
        ("LT", '<'),
        ("GT", '>'),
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
fn from_base64(written: Vec<u8>) -> (Vec<u8>, bool) {
    let mut written = from_percent(written);
    written.retain(|byte| !byte.is_ascii_whitespace());
    if let Ok(bytes) = base64().decode(&written) {
        return (bytes, true);
    }
    written.retain(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/'));
    written.truncate(written.len() / 4 * 4);
    (base64().decode(&written).unwrap_or_default(), false)
}
