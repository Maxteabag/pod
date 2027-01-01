//! What is taken out of text before it leaves this computer for a room or an organization.
//!
//! These are known kinds of keys, tokens, invitations and home paths, and contact details. A
//! password looks like any other word and is not known here, and nothing in a picture, a recording
//! or a PDF is looked at: whoever tells somebody what was taken out must not promise more.

use std::collections::BTreeMap;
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
    /// Everything that is known here. Whatever an agent sends by itself, and everything said in a
    /// room, goes through this one.
    #[default]
    Everything,
    /// Everything but e-mail addresses and phone numbers: for what the owner shares in person,
    /// where the organization leaves that to them and they chose it.
    AllButContactDetails,
}

/// One kind of thing that is taken out.
struct Rule {
    category: &'static str,
    pattern: Regex,
    instead: &'static str,
    /// It says how to reach somebody, and is no key to anything.
    contact: bool,
    /// How much of what the pattern found is really of this kind.
    really: fn(&str, Range<usize>) -> Option<Range<usize>>,
}

/// Everything the pattern found.
fn all(_: &str, found: Range<usize>) -> Option<Range<usize>> {
    Some(found)
}

type Spec = (
    &'static str,
    &'static str,
    &'static str,
    bool,
    fn(&str, Range<usize>) -> Option<Range<usize>>,
);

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
        r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]{8,}",
        "Bearer [REDACTED:TOKEN]",
        false,
        all,
    ),
    // Every sign-in an organization gives: to people, Hosts, runners, its gateway and whatever
    // manages its members. And an invitation that still opens one.
    (
        "org_token",
        r"\bpod_(?:at|rt|ht|rtk|gw|scim|boot|enr)_[A-Za-z0-9_-]{8,}",
        "[REDACTED:ORG_TOKEN]",
        false,
        all,
    ),
    (
        "org_invitation",
        r"(?i)\b(?:pod|clarp)://org-join\?[^\s\x22'`<>)]+",
        "[REDACTED:ORG_INVITATION]",
        false,
        all,
    ),
    // The same as a page somebody opens in a browser: the code stands behind the `#`.
    (
        "org_invitation",
        r"(?i)\bhttps?://[^\s\x22'`<>)#]+/join[^\s\x22'`<>)#]*#[^\s\x22'`<>)]*\bcode=[^\s\x22'`<>)]+",
        "[REDACTED:ORG_INVITATION]",
        false,
        all,
    ),
    // It lets a device into the owner's own computer. To whoever reads what was taken out, both
    // are links that invite.
    (
        "org_invitation",
        r"(?i)\b(?:pod|clarp)://pair\?[^\s\x22'`<>)]+",
        "[REDACTED:PAIRING_LINK]",
        false,
        all,
    ),
    (
        "api_secret_key",
        r"\bsk-[A-Za-z0-9_-]{12,}\b",
        "[REDACTED:API_KEY]",
        false,
        all,
    ),
    (
        "github_token",
        r"\bgh[oprsu]_[A-Za-z0-9]{16,}\b|\bgithub_pat_[A-Za-z0-9_]{20,}\b",
        "[REDACTED:GITHUB_TOKEN]",
        false,
        all,
    ),
    (
        "slack_token",
        r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b",
        "[REDACTED:SLACK_TOKEN]",
        false,
        all,
    ),
    (
        "aws_access_key",
        r"\bAKIA[0-9A-Z]{16}\b",
        "[REDACTED:AWS_KEY]",
        false,
        all,
    ),
    (
        "email_address",
        r"(?i)\b[\w.+%-]+@[\w-]+(?:\.[\w-]+)+\b",
        "[REDACTED:EMAIL]",
        true,
        address,
    ),
    (
        "international_phone",
        r"\+[1-9](?:[ -]?[0-9]){7,14}\b",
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

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |(category, pattern, instead, contact, really): Spec| {
        let pattern = Regex::new(pattern).ok()?;
        Some(Rule {
            category,
            pattern,
            instead,
            contact,
            really,
        })
    };
    SPECS.into_iter().filter_map(rule).collect()
});

/// The part of what looks like an e-mail address that is one. A picture's name with a scale in
/// it, a package with its version and a size with a scale only have the sign in common with it.
fn address(text: &str, found: Range<usize>) -> Option<Range<usize>> {
    let at = found.start + text[found.clone()].find('@')? + 1;
    let mut domain = &text[at..found.end];
    if is_scaled_picture(domain) {
        return None;
    }
    // What was written right behind an address does not make it none.
    loop {
        let (before, last) = domain.rsplit_once('.')?;
        if ends_a_domain(last) {
            return Some(found.start..at + domain.len());
        }
        domain = before;
    }
}

fn ends_a_domain(label: &str) -> bool {
    let letters = label.chars().count();
    label.starts_with("xn--")
        || ((2..=24).contains(&letters) && label.chars().all(char::is_alphabetic))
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

/// A number somebody can call. A plus right behind a letter or a digit joins a version to its
/// build, or two numbers of a sum.
fn phone(text: &str, found: Range<usize>) -> Option<Range<usize>> {
    let before = text[..found.start].chars().next_back();
    let joins = before.is_some_and(|ch| ch.is_alphanumeric() || ch == '+');
    (!joins).then_some(found)
}

impl Scrub {
    /// Takes out what is to be taken out.
    pub fn done(self, text: &str) -> EgressDlpResult {
        self.done_but_for(text, &|_| false)
    }

    /// The same, but for the contact details `there` knows: those that stand in what the others
    /// read already. A key is taken out wherever it stands.
    pub fn done_but_for(self, text: &str, there: &dyn Fn(&str) -> bool) -> EgressDlpResult {
        self.done_where(text, |rule, text, found| {
            let found = (rule.really)(text, found)?;
            let known = rule.contact && there(&text[found.clone()]);
            (!known).then_some(found)
        })
    }

    /// Takes out of each place that a pattern found what `takes` has of it.
    fn done_where(
        self,
        text: &str,
        takes: impl Fn(&Rule, &str, Range<usize>) -> Option<Range<usize>>,
    ) -> EgressDlpResult {
        let mut current = text.to_string();
        let mut redactions_count = 0usize;
        let mut redacted_categories: Vec<String> = Vec::new();
        let mut by_category: BTreeMap<String, usize> = BTreeMap::new();
        for rule in RULES.iter() {
            if rule.contact && self == Self::AllButContactDetails {
                continue;
            }
            let mut left = String::new();
            let (mut count, mut done) = (0usize, 0usize);
            for found in rule.pattern.find_iter(&current) {
                let Some(found) = takes(rule, &current, found.range()) else {
                    continue;
                };
                left.push_str(&current[done..found.start]);
                left.push_str(rule.instead);
                (count, done) = (count + 1, found.end);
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
    let all = |_: &Rule, _: &str, found| Some(found);
    Scrub::Everything.done_where(text, all).scrubbed
}

/// Takes out keys, tokens, invitations and home paths, and leaves e-mail addresses and phone
/// numbers where they are.
pub fn scrub_all_but_contact_details(text: &str) -> EgressDlpResult {
    Scrub::AllButContactDetails.done(text)
}
