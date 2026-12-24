//! The names a conversation holds, found without a model.
//!
//! What an agent's engine is told to listen for until a curated list is there
//! ([`crate::curator`]), and always for an agent whose words may not go to one. It only copies
//! what is already written in the chat: names inside sentences, identifiers and quoted words.
//! Ordinary words fall out because the same chat also writes them in small letters.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

/// Who said a thing in an agent's chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The user: typed, or what a speech engine wrote for them.
    User,
    /// Anyone else who writes to the agent: another agent, a schedule.
    Incoming,
    Assistant,
}

/// One thing said in an agent's chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Said {
    pub role: Role,
    pub text: String,
    /// Where it stands in the conversation.
    pub revision: u64,
}

/// The most terms any engine is given.
pub const MOST_TERMS: usize = 100;
/// The messages that count as what is spoken of now.
const RECENT: usize = 8;
/// The most that is read of one message.
const MESSAGE_CHARS: usize = 4_000;

const STOPWORDS: &str = "The This That These Those There Their They What When Where Which While With \
Without Would Could Should About After Before Because Between Done Good Great Here Just Like Make \
More Most Next Note Only Other Over Right Some Sure Then Very Well Will Your You From Into Have Been \
Were Also Still Okay Yeah Please Thanks Thank Hello Updated Running Check Start Stop Open Close Read \
Write Edit File Code Line List Show Need Want Think Know Look Take Give Find Keep Work Time Part Step \
Plan Goal Task Item User Agent Host True False None Null Error Status Result Output Input Ingen Det \
Den Der Som Med For Fra Til Har Var Kan Skal Vil Ikke Men Eller Hvis Alle";
static STOP: LazyLock<HashSet<&str>> = LazyLock::new(|| STOPWORDS.split_whitespace().collect());

#[allow(clippy::expect_used)]
fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("a name pattern")
}

/// Addresses and fenced code: nobody says them.
static UNSAID: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)https?://\S+|```.*?```"));
/// A capitalised word or identifier, with up to two more after it.
static NAME: LazyLock<Regex> = LazyLock::new(|| {
    const W: &str = "[A-Za-zÆØÅæøåÉé0-9]";
    pattern(&format!(
        r"[A-ZÆØÅ]{W}*(?:[-.]?{W}+)*(?: (?:[A-ZÆØÅ]{W}+|\d(?:\.\d)?)){{0,2}}"
    ))
});
static WORD: LazyLock<Regex> = LazyLock::new(|| pattern(r"\w+"));
static QUOTED: LazyLock<Regex> = LazyLock::new(|| pattern(r"`([A-Za-z][\w.-]{2,28})`"));
/// Words a sentence puts before a name.
static LEADING: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^(?:(?:The|From|For|With|At|Why|And|No|Your|Every|Have|Move|Keep|Like|Send|Not|But|If|In|On|A|An|All|Both|Any|Is|Are|Do|DO)\s+)+",
    )
});
static NUMBERED: LazyLock<Regex> = LazyLock::new(|| pattern(r"^(\w{1,3}) \d$"));
/// Commit ids, numbers and file names.
static UNSPOKEN: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"^(?:[0-9a-f]{6,}|[\d.]+|.*\.(?:py|rs|json|md|swift|ts|html|sh|mp4|png))$")
});

fn capital(c: char) -> bool {
    c.is_ascii_uppercase() || matches!(c, 'Æ' | 'Ø' | 'Å')
}

/// Whether what stands before a name is the beginning of a sentence, a line or a list item,
/// where any word has a capital.
fn begins_sentence(before: &str) -> bool {
    before
        .trim_end_matches([' ', '*', '_', '"', '\'', '`', '(', '«'])
        .chars()
        .next_back()
        .is_none_or(|c| {
            matches!(
                c,
                '.' | '!' | '?' | ':' | '\n' | '•' | '-' | '|' | '#' | '>'
            )
        })
}

fn capitalised(text: &str, found: &mut HashSet<String>) {
    let mut from = 0;
    while let Some(at) = NAME.find_at(text, from) {
        let before = &text[..at.start()];
        // Inside a path, an address or a longer word: the next letter may begin a name.
        if before
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '/' | '.' | '@' | '-'))
        {
            from = at.start() + at.as_str().chars().next().map_or(1, char::len_utf8);
            continue;
        }
        from = at.end();
        let name = LEADING.replace(at.as_str().trim_matches(['.', '-', ' ']), "");
        let name = NUMBERED.replace(&name, "$1");
        let plain = !name.contains(' ') && name.chars().filter(|c| capital(*c)).count() < 2;
        if name.is_empty() || (plain && begins_sentence(before)) {
            continue;
        }
        found.insert(name.into_owned());
    }
}

/// Every name in these messages with its weight: how many messages hold it, a message of the
/// user counted three times.
fn weighed<'a>(said: impl IntoIterator<Item = &'a Said>) -> HashMap<String, usize> {
    let mut messages: HashMap<String, (usize, usize)> = HashMap::new();
    let mut small: HashMap<String, usize> = HashMap::new();
    for one in said {
        let end = one
            .text
            .char_indices()
            .nth(MESSAGE_CHARS)
            .map_or(one.text.len(), |(at, _)| at);
        let text = UNSAID.replace_all(&one.text[..end], "");
        for word in WORD.find_iter(&text).map(|word| word.as_str()) {
            let first = word.chars().next().unwrap_or('_');
            if (first.is_ascii_lowercase() || matches!(first, 'æ' | 'ø' | 'å'))
                && word.chars().nth(2).is_some()
            {
                *small.entry(word.to_lowercase()).or_default() += 1;
            }
        }
        let mut found = HashSet::new();
        capitalised(&text, &mut found);
        found.extend(
            QUOTED
                .captures_iter(&text)
                .map(|quoted| quoted[1].to_string()),
        );
        for name in found {
            let seen = messages.entry(name).or_default();
            seen.0 += 1;
            seen.1 += usize::from(one.role == Role::User);
        }
    }
    messages
        .into_iter()
        .filter(|(name, (count, _))| {
            let length = name.chars().count();
            (3..=40).contains(&length)
                && !STOP.contains(name.as_str())
                && !UNSPOKEN.is_match(name)
                && (name.contains(' ')
                    || small.get(&name.to_lowercase()).copied().unwrap_or(0) <= *count)
        })
        .map(|(name, (count, users))| (name, count + 2 * users))
        .collect()
}

fn heaviest_first(weights: HashMap<String, usize>) -> Vec<String> {
    let mut ranked: Vec<_> = weights.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked.into_iter().map(|(name, _)| name).collect()
}

/// The names of a whole history, the most used first.
pub fn recurring(said: &[Said]) -> Vec<String> {
    heaviest_first(weighed(said))
}

/// What to listen for in the next message to an agent, the most likely first and at most
/// `most`: the names of its last messages, its folder (`place`), the agents that were active
/// (`peers`), then the names of its older history.
pub fn listen_for(said: &[Said], place: &[String], peers: &[String], most: usize) -> Vec<String> {
    let most = most.min(MOST_TERMS);
    let all = weighed(said);
    // A name of the last messages counts for more when the history knows it too.
    let recent: HashMap<_, _> = weighed(&said[said.len().saturating_sub(RECENT)..])
        .into_iter()
        .map(|(name, weight)| {
            let known = all.get(&name).copied().unwrap_or(0).min(20);
            (name, weight * 4 + known)
        })
        .collect();
    let older = all
        .into_iter()
        .filter(|(name, _)| !recent.contains_key(name))
        .collect();
    let mut seen = HashSet::new();
    heaviest_first(recent)
        .into_iter()
        .take(most * 45 / 100)
        .chain(place.iter().take(2).cloned())
        .chain(peers.iter().take(most / 5).cloned())
        .chain(heaviest_first(older))
        .filter(|term| seen.insert(term.to_lowercase()))
        .take(most)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(lines: &[(Role, &str)]) -> Vec<Said> {
        let numbered = lines.iter().zip(1..);
        numbered
            .map(|((role, text), revision)| Said {
                role: *role,
                text: (*text).to_string(),
                revision,
            })
            .collect()
    }

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|word| (*word).to_string()).collect()
    }

    #[test]
    fn names_are_found_and_ordinary_words_commit_ids_and_files_are_not() {
        let said = chat(&[
            (
                Role::User,
                "I told Knut Thomas that Ringerikskraft wants the MaxTeaBag demo",
            ),
            (
                Role::Assistant,
                "Yesterday the work on `clarp-host` landed as `51d1d267de`, see `main.rs` and \
                 https://example.com/Hidden/Path. We asked for Approval, and approval came: \
                 approval is done. Look in src/Internal/Thing too.\n```\nlet Fenced = 1;\n```",
            ),
        ]);
        let found = recurring(&said);
        for name in ["Knut Thomas", "Ringerikskraft", "MaxTeaBag", "clarp-host"] {
            assert!(found.contains(&name.to_string()), "{name}: {found:?}");
        }
        // The user's own words come first.
        assert_eq!(found.last().map(String::as_str), Some("clarp-host"));
        assert_eq!(found.len(), 4, "{found:?}");
    }

    #[test]
    fn a_capital_that_only_begins_a_sentence_is_no_name() {
        let said = chat(&[(
            Role::Assistant,
            "Deploying now. Finished!\n- Restarted it\n**Verified** by ECIT and GitHub",
        )]);
        assert_eq!(recurring(&said), ["ECIT", "GitHub"]);
    }

    #[test]
    fn a_name_inside_a_path_or_a_longer_word_is_not_cut_out_of_it() {
        let said = chat(&[(
            Role::User,
            "it is in a/Cartesia and x@Example and also Deepgram",
        )]);
        assert_eq!(recurring(&said), ["Deepgram"]);
    }

    #[test]
    fn the_last_messages_lead_then_the_folder_the_agents_and_the_older_history() {
        let mut lines = vec![(Role::User, "we spoke of Tromsø once")];
        lines.extend([(Role::Assistant, "nothing here"); RECENT - 1]);
        lines.push((Role::User, "ask about Elitebook"));
        let listed = listen_for(
            &chat(&lines),
            &words(&["pod", "work", "third"]),
            &words(&["Hobbles", "elitebook"]),
            100,
        );
        assert_eq!(listed, ["Elitebook", "pod", "work", "Hobbles", "Tromsø"]);
    }

    #[test]
    fn agents_are_never_crowded_out_and_the_engines_count_is_kept() {
        let text: String = (0..200).map(|n| format!("and Name{n}Corp ")).collect();
        let said = chat(&[(Role::User, &text)]);
        let peers: Vec<String> = (0..60).map(|n| format!("Agent {n}")).collect();
        for most in [50, 100] {
            let listed = listen_for(&said, &[], &peers, most);
            let agents = listed.iter().filter(|name| name.starts_with("Agent"));
            assert_eq!(agents.count(), most / 5);
            assert!(listed.len() <= most);
        }
        assert!(listen_for(&said, &[], &peers, 1_000).len() <= MOST_TERMS);
    }
}
