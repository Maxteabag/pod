//! What is taken out of text before it leaves this computer for a room or an organization.
//!
//! These are known kinds of keys, tokens, invitations and home paths, and contact details. A
//! password looks like any other word and is not known here, and nothing in a picture, a recording
//! or a PDF is looked at: whoever tells somebody what was taken out must not promise more.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Result of running the outbound Egress DLP scrubber before posting to a Room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressDlpResult {
    pub scrubbed: String,
    pub redactions_count: usize,
    pub redacted_categories: Vec<String>,
    /// How many of each category.
    pub by_category: BTreeMap<String, usize>,
}

/// How much is taken out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scrub {
    /// Everything that is known here.
    #[default]
    Everything,
    /// Everything but e-mail addresses and phone numbers: where the organization leaves those to
    /// its members, and the owner of this computer does not have them taken out.
    AllButContactDetails,
    /// Only e-mail addresses and phone numbers: where the owner turned off scrubbing of keys,
    /// tokens, invitations and home paths, while contact details are still taken out.
    ContactDetailsOnly,
    /// Nothing is taken out: both contact details and secrets stay as written.
    Nothing,
}

/// One kind of thing that is taken out.
struct Rule {
    category: &'static str,
    /// Where it has a group, that is what was found. Around it stands what may be right beside such
    /// a thing: an underscore, as around words in italics, is no letter of it, and neither is one
    /// of a text that is written without spaces.
    pattern: Regex,
    instead: &'static str,
    /// It says how to reach somebody, and is no key to anything.
    contact: bool,
    really: Really,
    /// What a Host from before this one looked for, where that was something else.
    before: Option<Regex>,
}

/// How much of what a pattern found in this text is really of its kind. `Err`: none of it, and
/// from where on the next one is looked for. The number says where the last one ended that was.
type Really = fn(&str, usize, Range<usize>) -> Result<Range<usize>, usize>;

/// Everything the pattern found.
fn all(_: &str, _: usize, found: Range<usize>) -> Result<Range<usize>, usize> {
    Ok(found)
}

type Spec = (&'static str, &'static str, &'static str, bool, Really);

const SPECS: [Spec; 14] = [
    (
        "private_key",
        concat!(
            r"-{5}BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-{5}[\s\S]*?",
            r"-{5}END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-{5}",
        ),
        "[REDACTED:PRIVATE_KEY]",
        false,
        all,
    ),
    // What a tool wrote is often cut off, and a key without its last line is a key all the same.
    // Only rows of one are taken, whatever a tool put before each, so that a text that merely
    // names the first line keeps what it says next.
    (
        "private_key",
        concat!(
            r"-{5}BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-{5}",
            r"(?:(?:\\[nr]|[\s>|])*(?:Proc-Type|DEK-Info|Version|Comment):[^\n\\]*)*",
            r"(?:(?:\\[nrt]|[^A-Za-z0-9+/=\\]|[0-9]{1,6}[^A-Za-z0-9+/=\\])*[A-Za-z0-9+/=]{32,})+",
            r"(?:(?:\\[nr]|[\r\n])+[\t >|]*[A-Za-z0-9+/=]{1,31}\z)?",
        ),
        "[REDACTED:PRIVATE_KEY]",
        false,
        all,
    ),
    (
        "bearer_token",
        r"(?i)(?:(?-u:\b)|_)(Bearer\s+[A-Za-z0-9._~+/=-]{8,})",
        "Bearer [REDACTED:TOKEN]",
        false,
        all,
    ),
    // Every sign-in an organization gives: to people, Hosts, runners, its gateway and whatever
    // manages its members. And an invitation that still opens one. What a program calls something
    // may have the same letters in its midst.
    (
        "org_token",
        r"(?-u:\b)_*(pod_(?:at|rt|ht|rtk|gw|scim|boot|enr)_[A-Za-z0-9_-]{8,})",
        "[REDACTED:ORG_TOKEN]",
        false,
        all,
    ),
    (
        "org_invitation",
        r"(?i)(?:(?-u:\b)|_)((?:pod|clarp)://org-join\?[^\s\x22'`<>)]+)",
        "[REDACTED:ORG_INVITATION]",
        false,
        all,
    ),
    // The same as a page somebody opens in a browser: the code stands behind the `#`.
    (
        "org_invitation",
        concat!(
            r"(?i)(?:(?-u:\b)|_)(https?://[^\s\x22'`<>)#]+/join[^\s\x22'`<>)#]*",
            r"#[^\s\x22'`<>)]*\bcode=[^\s\x22'`<>)]+)",
        ),
        "[REDACTED:ORG_INVITATION]",
        false,
        all,
    ),
    // It lets a device into the owner's own computer, or signs one in at an organization as them.
    // To whoever reads what was taken out, all of these are links that invite.
    (
        "org_invitation",
        r"(?i)(?:(?-u:\b)|_)((?:pod|clarp)://(?:pair|org-device)\?[^\s\x22'`<>)]+)",
        "[REDACTED:PAIRING_LINK]",
        false,
        all,
    ),
    (
        "api_secret_key",
        r"(?-u:\b)_*(sk-[A-Za-z0-9_-]{12,})(?-u:\b)",
        "[REDACTED:API_KEY]",
        false,
        all,
    ),
    (
        "github_token",
        r"(?:(?-u:\b)|_)(gh[oprsu]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{20,})",
        "[REDACTED:GITHUB_TOKEN]",
        false,
        all,
    ),
    (
        "slack_token",
        r"(?:(?-u:\b)|_)(xox[baprs]-[A-Za-z0-9-]{10,})(?:(?-u:\b)|_)",
        "[REDACTED:SLACK_TOKEN]",
        false,
        all,
    ),
    (
        "aws_access_key",
        r"(?:(?-u:\b)|_)(AKIA[0-9A-Z]{16})(?:(?-u:\b)|_)",
        "[REDACTED:AWS_KEY]",
        false,
        all,
    ),
    (
        "email_address",
        r"[\w.+%-]+@[\w-]+(?:\.[\w-]+)+",
        "[REDACTED:EMAIL]",
        true,
        address,
    ),
    (
        "international_phone",
        r"(\+[1-9](?:[ -]?[0-9]){7,14})(?:[^0-9]|\z)",
        "[REDACTED:PHONE]",
        true,
        phone,
    ),
    (
        "local_home_path",
        r"(?:/home/[A-Za-z0-9._-]+|/Users/[A-Za-z0-9._-]+)(?:/[^\s\x22'`<>|;)]*)?",
        "[REDACTED:LOCAL_PATH]",
        false,
        all,
    ),
];

/// How a Host from before this one looked for an address and for a number. It took all that it
/// found for one.
const BEFORE: [(&str, &str); 2] = [
    ("email_address", r"(?i)\b[\w.+%-]+@[\w-]+(?:\.[\w-]+)+\b"),
    ("international_phone", r"\+[1-9](?:[ -]?[0-9]){7,14}\b"),
];

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |(category, pattern, instead, contact, really): Spec| {
        let before = BEFORE.iter().find(|(of, _)| *of == category);
        Some(Rule {
            category,
            pattern: Regex::new(pattern).ok()?,
            instead,
            contact,
            really,
            before: before.and_then(|(_, pattern)| Regex::new(pattern).ok()),
        })
    };
    SPECS.into_iter().filter_map(rule).collect()
});

/// The part of what looks like an e-mail address that is one. A picture's name with a scale in
/// it, a package with its version and a size with a scale only have the sign in common with it.
fn address(text: &str, _: usize, found: Range<usize>) -> Result<Range<usize>, usize> {
    let (name, place) = text[found.clone()].split_once('@').unwrap_or_default();
    let at = found.start + name.len() + 1;
    // Neither the signs before a name nor the underscores of words in italics are part of it.
    let begins = name
        .find(char::is_alphanumeric)
        .or_else(|| name.find('_'))
        .ok_or(at)?;
    let ends = somewhere(place).ok_or(at)?;
    Ok(found.start + begins..at + ends)
}

/// How much of this says where somebody has mail, or has a name on a computer that goes by its
/// number. What was written right behind it does not make it none.
fn somewhere(place: &str) -> Option<usize> {
    let mut parts = place;
    while let Some((before, last)) = parts.rsplit_once('.') {
        if let Some(letters) = ending(last).filter(|_| !is_version(before)) {
            let ends = before.len() + 1 + letters;
            return (!is_scaled_picture(&place[..ends])).then_some(ends);
        }
        parts = before;
    }
    let digits = place.find(|ch: char| !ch.is_ascii_digit() && ch != '.');
    let number = place[..digits.unwrap_or(place.len())].trim_end_matches('.');
    number.parse::<Ipv4Addr>().ok().map(|_| number.len())
}

/// How much of the last part of a domain ends one: its letters. In a text without spaces those of
/// the next word stand right behind them, and are of another script.
fn ending(part: &str) -> Option<usize> {
    let until = |is_its: fn(char) -> bool| part.find(|ch| !is_its(ch)).unwrap_or(part.len());
    let is_spelled = part
        .get(..4)
        .is_some_and(|begin| begin.eq_ignore_ascii_case("xn--"));
    if is_spelled {
        return Some(until(|ch| ch.is_ascii_alphanumeric() || ch == '-'));
    }
    let letters = match until(|ch| ch.is_ascii_alphabetic()) {
        0 | 1 => until(char::is_alphabetic),
        latin => latin,
    };
    (part[..letters].chars().count() > 1).then_some(letters)
}

/// `7.1.0`: which one of something it is. Where somebody has mail may be called by a number, and
/// not by several.
fn is_version(text: &str) -> bool {
    let numbers = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_digit());
    numbers.contains('.') && numbers.split('.').all(is_number)
}

/// `2x.png`: how large a picture is shown, and what kind of file it is.
fn is_scaled_picture(domain: &str) -> bool {
    const PICTURES: [&str; 13] = [
        "avif", "bmp", "gif", "heic", "ico", "icns", "jpeg", "jpg", "pdf", "png", "svg", "tiff",
        "webp",
    ];
    let scale = domain.trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == '.');
    let ending = scale
        .strip_prefix(['x', 'X'])
        .and_then(|rest| rest.strip_prefix('.'));
    scale.len() < domain.len()
        && ending.is_some_and(|ending| PICTURES.contains(&ending.to_ascii_lowercase().as_str()))
}

/// A number somebody can call. A plus right behind any other number joins the two, as in a sum, or
/// a version to its build.
fn phone(text: &str, last: usize, found: Range<usize>) -> Result<Range<usize>, usize> {
    let before = text[last..found.start].trim_end_matches('+');
    let is_beside = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_');
    let beside = &before[before.trim_end_matches(is_beside).len()..];
    // A build stands right behind its version. In `1.+12025550143` the dot ends the number of a list.
    let is_right_behind = beside.ends_with(|ch: char| ch.is_ascii_alphanumeric());
    match is_right_behind && beside.bytes().any(|ch| ch.is_ascii_digit()) {
        true => Err(found.end),
        false => Ok(found),
    }
}

impl Scrub {
    /// Takes out what is to be taken out.
    pub fn done(self, text: &str) -> EgressDlpResult {
        self.done_but_for(text, &|_| false)
    }

    /// The same, but for the contact details `there` knows: those that stand in what the others
    /// read already. A key is taken out wherever it stands.
    pub fn done_but_for(self, text: &str, there: &dyn Fn(&str) -> bool) -> EgressDlpResult {
        let pattern = |rule: &'static Rule| &rule.pattern;
        self.done_where(text, pattern, |rule, text, last, found| {
            let found = (rule.really)(text, last, found)?;
            match rule.contact && there(&text[found.clone()]) {
                true => Err(found.end),
                false => Ok(found),
            }
        })
    }

    /// Takes out of each place that a pattern finds what `takes` has of it.
    fn done_where(
        self,
        text: &str,
        pattern: impl Fn(&'static Rule) -> &'static Regex,
        takes: impl Fn(&Rule, &str, usize, Range<usize>) -> Result<Range<usize>, usize>,
    ) -> EgressDlpResult {
        let mut current = text.to_string();
        let mut redactions_count = 0usize;
        let mut redacted_categories: Vec<String> = Vec::new();
        let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
        if self == Self::Nothing {
            return EgressDlpResult {
                scrubbed: current,
                redactions_count,
                redacted_categories,
                by_category,
            };
        }
        for rule in RULES.iter() {
            let skip = match self {
                Self::Everything => false,
                Self::AllButContactDetails => rule.contact,
                Self::ContactDetailsOnly => !rule.contact,
                Self::Nothing => true,
            };
            if skip {
                continue;
            }
            let pattern = pattern(rule);
            let mut left = String::new();
            let (mut count, mut done, mut from) = (0usize, 0usize, 0usize);
            // Right behind one the next may begin: what stands between two belongs to both.
            while let Some(found) = pattern.captures_at(&current, from) {
                let Some(found) = found.get(1).or_else(|| found.get(0)) else {
                    break;
                };
                match takes(rule, &current, done, found.range()) {
                    Ok(found) => {
                        left.push_str(&current[done..found.start]);
                        left.push_str(rule.instead);
                        (count, done, from) = (count + 1, found.end, found.end);
                    }
                    Err(next) => from = next,
                }
            }
            if count == 0 {
                continue;
            }
            left.push_str(&current[done..]);
            current = left;
            redactions_count += count;
            *by_category.entry(rule.category.to_string()).or_default() += count;
            if !redacted_categories
                .iter()
                .any(|known| known == rule.category)
            {
                redacted_categories.push(rule.category.to_string());
            }
        }
        EgressDlpResult {
            scrubbed: current,
            redactions_count,
            redacted_categories,
            by_category,
        }
    }
}

/// Takes out everything that is known here: keys, tokens, invitations, home paths, e-mail
/// addresses and phone numbers. Passwords are not known, and neither is anything that is no text.
pub fn scrub_egress(text: &str) -> EgressDlpResult {
    Scrub::Everything.done(text)
}

/// What a Host from before this one left of a text. It took everything that looks like an address
/// or a number for one, and asked no second time. Nothing goes out by this: it is for knowing
/// again what that Host took out.
pub(crate) fn scrubbed_before(text: &str) -> String {
    let pattern = |rule: &'static Rule| rule.before.as_ref().unwrap_or(&rule.pattern);
    let all = |_: &Rule, _: &str, _, found| Ok(found);
    Scrub::Everything.done_where(text, pattern, all).scrubbed
}

/// Takes out keys, tokens, invitations and home paths, and leaves e-mail addresses and phone
/// numbers where they are.
pub fn scrub_all_but_contact_details(text: &str) -> EgressDlpResult {
    Scrub::AllButContactDetails.done(text)
}
