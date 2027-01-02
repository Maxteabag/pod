//! What the organization's rule on contact details is about: an email address, and a number that
//! somebody can call, also with something between its characters that nobody sees.
use crate::{DlpRule, Rules};
use std::net::Ipv4Addr;
use std::ops::Range;
use std::sync::OnceLock;

pub(crate) fn rules() -> &'static [DlpRule] {
    static RULES: Rules = OnceLock::new();
    RULES.get_or_init(|| {
        let address = r"[\w.+%\p{Cf}-]+(?:@|%40)[\w\p{Cf}-]+(?:\.[\w\p{Cf}-]+)+";
        let number = r"\+\p{Cf}*[1-9](?:[\p{Zs}\p{Pd}.()/\p{Cf}]{0,3}[0-9]){7,14}\b";
        let rules = [
            DlpRule::new(address, "[REDACTED:EMAIL]", is_address),
            DlpRule::new(number, "[REDACTED:PHONE]", is_number),
        ];
        rules.into_iter().flatten().collect()
    })
}

/// Somebody can be reached there. `git@` is how a program signs in.
fn is_address(text: &str, found: Range<usize>) -> Result<(), usize> {
    // A link may have several in a row: `help%40example.test+tool%401.2.0`.
    let parts = text[found.clone()].split('@');
    let mut parts = parts.flat_map(|part| part.split("%40"));
    let mut name = parts.next().unwrap_or_default();
    for place in parts {
        if name.trim_matches('_') != "git" && is_somewhere(place) {
            return Ok(());
        }
        name = place;
    }
    Err(found.end - name.len())
}

/// Whether somebody has mail there, or a name on a computer that goes by its number. A package
/// with its version and a picture with its size only have the sign in common with that.
fn is_somewhere(place: &str) -> bool {
    let place = place.chars().take_while(|ch| !matches!(ch, '+' | '%'));
    let is_seen = |ch: &char| ch.is_alphanumeric() || matches!(ch, '.' | '-' | '_');
    let place: String = place.filter(is_seen).collect();
    // A domain ends with letters. What was written right behind them does not make it none.
    let is_ending = |part: &str| {
        let begin = part.chars().take(2);
        begin.filter(|ch| ch.is_alphabetic()).count() == 2
    };
    let is_domain = place.split('.').skip(1).any(is_ending);
    is_domain && !is_version(&place) && !is_picture(&place) || place.parse::<Ipv4Addr>().is_ok()
}

fn is_numbered(part: &str) -> bool {
    part.starts_with(|ch: char| ch.is_ascii_digit())
}

/// `18.2.0`, `v4.1.1` or `1.0.0-rc.1`: which one of something it is. Where somebody has mail may be
/// called by a number, and not by two.
fn is_version(text: &str) -> bool {
    let mut parts = text.trim_start_matches('v').split('.');
    parts.next().is_some_and(is_numbered) && parts.next().is_some_and(is_numbered)
}

/// `2x.png`: how large a picture is, and what kind of file.
fn is_picture(text: &str) -> bool {
    const KINDS: [&str; 13] = [
        "avif", "bmp", "gif", "heic", "icns", "ico", "jpeg", "jpg", "pdf", "png", "svg", "tiff",
        "webp",
    ];
    let mut parts = text.split('.');
    let is_sized = parts.next().is_some_and(is_numbered);
    let kind = parts.next().unwrap_or_default();
    let kind = kind.split(|ch: char| !ch.is_ascii_alphabetic()).next();
    is_sized && kind.is_some_and(|kind| KINDS.iter().any(|one| one.eq_ignore_ascii_case(kind)))
}

/// Somebody can be called there. Right behind a version a plus says which build it is, and behind
/// `UTC` or in front of a date how far a clock is off.
fn is_number(text: &str, found: Range<usize>) -> Result<(), usize> {
    let (before, from) = text.split_at(found.start);
    let is_beside = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_');
    let beside = &before[before.trim_end_matches(is_beside).len()..];
    let is_build = beside.ends_with(|ch: char| ch.is_ascii_alphanumeric())
        && beside.split(['-', '_']).any(is_version);

    let digits = from[1..].split(|ch: char| !ch.is_ascii_digit()).next();
    let digits = digits.unwrap_or_default();
    let hours = match digits.len() {
        1 | 2 => digits,
        4 => &digits[..2],
        _ => "",
    };
    let is_offset = hours.parse::<u8>().is_ok_and(|hours| hours <= 14);
    let is_behind_zone = before.ends_with("UTC") || before.ends_with("GMT");
    let is_between = |ch: char| ch.is_whitespace() || matches!(ch, '(' | ')');
    let rest = from[1 + digits.len()..].trim_start_matches(is_between);
    match is_build || is_offset && (is_behind_zone || is_date(rest)) {
        true => Err(found.end),
        false => Ok(()),
    }
}

/// `2027-01-02`
fn is_date(text: &str) -> bool {
    let mut words = text.split(|ch: char| !ch.is_ascii_digit() && ch != '-');
    let parts = words.next().unwrap_or_default().split('-');
    let mut parts = parts.map(|part| (part.len(), part.parse().unwrap_or(0)));
    let mut next = || parts.next().unwrap_or_default();
    matches!(
        (next(), next(), next()),
        ((4, 1900..=2099), (2, 1..=12), (2, 1..=31))
    )
}
