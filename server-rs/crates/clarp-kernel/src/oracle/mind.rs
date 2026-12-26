//! A call in which an agent has two parts (`agent_mind`): a live voice model that speaks at
//! once, and the agent's own tool, with its whole conversation and its tools, which hears
//! everything the user says and thinks behind the voice.
//!
//! Here is what the two are told, and in which form the talk reaches the agent. What is worth
//! looking up, saying, dropping or leaving to the voice is for the two models to judge:
//! nothing here decides it.

use serde::{Deserialize, Serialize};

use crate::python;

/// How a strategy of this kind is named, and what the voice costs its owner by the minute.
pub const WORD: &str = "agent_mind";
pub const VOICE_USD_PER_MINUTE: f64 = super::usage::ACTIVE_USD_PER_MINUTE;

/// What the agent writes when the voice needs nothing more from it. Only this exact word is
/// not passed on.
const NOTHING_MORE: &str = "SILENT";

/// The most of the talk one turn is told, in signs, the newest kept. And the most of the
/// written chat the voice begins with, of one message and of all.
const TALK_SIGNS_MOST: usize = 12_000;
const CHAT_MESSAGE_SIGNS_MOST: usize = 1_200;
const CHAT_SIGNS_MOST: usize = 6_000;

const ON_THE_CALL: &str = "What you say is heard, not read, so talk the way a sharp colleague \
    talks on the phone. The user thinks out loud, interrupts, changes direction and stacks up \
    requests; keep up with them. Find things out instead of guessing, and do what they ask for.";

const VOICE: &str = "You are the voice of a mind in two parts. The other part, still you, hears \
    every word of the call, has the tools and the files, and does the looking up, the doing and \
    the careful thinking; that takes it some seconds. Its messages reach you as commentary; the \
    user does not see them, so tell the user what they say, in your own way. You are told when it \
    has finished. You yourself see no files, logs, settings or state, and you cannot change \
    anything: about those you know only what the deeper mind has told you. Until it has, keep the \
    user company honestly.";

const MIND: &str = "You are the deeper mind of the agent on this call. A quick voice, still you, \
    talks with the user and has already answered them by the time you read this. It sees no files \
    and can do nothing; you have the tools and do the looking up, the doing and the careful \
    thinking. You hear everything the user says and what the voice has said. Each message you \
    write is passed to the voice to say aloud, so write it short and to be heard. You are told \
    what the user actually heard and what they never did; decide yourself what is still worth \
    saying. If the voice needs nothing more from you, write only SILENT.";

/// One thing of the talk that was not the user's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Line {
    /// The voice said it. `cut`: the user spoke over it, and it stopped there.
    Heard {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cut: bool,
    },
    /// The agent wrote it, and it was given to the voice.
    Given { text: String },
}

impl Line {
    fn written(&self) -> String {
        match self {
            Self::Heard { text, cut: false } => format!("- Heard by the user: \"{}\"", text.trim()),
            Self::Heard { text, cut: true } => format!(
                "- Heard by the user, until they spoke over it: \"{}\"",
                text.trim()
            ),
            Self::Given { text } => {
                format!(
                    "- Written by you and given to the voice: \"{}\"",
                    text.trim()
                )
            }
        }
    }
}

/// What the agent is told with the user's words: the talk since their last ones, the oldest
/// first. `stopped` and `unanswered` are what its turn before came to.
pub fn note(talk: &[&Line], stopped: bool, unanswered: &[&str]) -> String {
    let (mut kept, mut signs) = (Vec::new(), 0);
    for line in talk.iter().rev() {
        let line = line.written();
        signs += line.chars().count();
        if signs > TALK_SIGNS_MOST && !kept.is_empty() {
            break;
        }
        kept.push(line);
    }
    let left_out = talk.len() - kept.len();
    let mut told = format!(
        "You are on a live voice call with the user. {ON_THE_CALL}\n{MIND}\n\nSince the user's \
         last words, oldest first:"
    );
    if left_out > 0 {
        told += &format!("\n({left_out} earlier lines left out)");
    }
    if kept.is_empty() {
        told += "\n- Nothing yet.";
    }
    for line in kept.iter().rev() {
        told += "\n";
        told += line;
    }
    if stopped {
        told += "\n\nYou were still at work when the user spoke, and that was stopped there. What \
                 you had not finished writing was not given to the voice, and a tool that was \
                 running may not have finished.";
    }
    if !unanswered.is_empty() {
        told += "\n\nWhat they said before that, which you had not begun to answer:";
        for words in unanswered {
            told += &format!("\n- \"{}\"", words.trim());
        }
    }
    told + "\n\nWhat the user just said follows."
}

/// What the voice is told when the call begins. `name` is the agent's, and `chat` the newest
/// of its written conversation with the user, the oldest first: whether the agent wrote it, and
/// its words.
pub fn voice(name: &str, chat: &[(bool, String)]) -> String {
    let mut told = format!(
        "You are {name}, an AI agent of the user's, on a live voice call with them. \
         {ON_THE_CALL}\n{VOICE}"
    );
    let (mut kept, mut signs) = (Vec::new(), 0);
    for (yours, text) in chat.iter().rev() {
        let text = python::strip(text);
        if text.is_empty() {
            continue;
        }
        let shown = python::first(text, CHAT_MESSAGE_SIGNS_MOST);
        let cut = if shown.len() < text.len() {
            " […]"
        } else {
            ""
        };
        let who = if *yours { "You" } else { "The user" };
        let line = format!("\n- {who}: {shown}{cut}");
        signs += line.chars().count();
        if signs > CHAT_SIGNS_MOST {
            break;
        }
        kept.push(line);
    }
    if !kept.is_empty() {
        told += "\n\nThe newest of your written chat with the user before this call, oldest first. \
                 It is background, not something to read out:";
        told.extend(kept.iter().rev().map(String::as_str));
    }
    told
}

/// Whether the agent wrote that the voice needs nothing more from it.
pub fn is_silent(text: &str) -> bool {
    text.trim_matches(|sign: char| sign.is_whitespace() || sign == '.') == NOTHING_MORE
}

/// A text in pieces of at most `most` signs, cut at a blank where there is one: nothing of what
/// the agent wrote is left out.
pub fn pieces(text: &str, most: usize) -> Vec<&str> {
    let mut rest = text.trim();
    let mut pieces = Vec::new();
    while !rest.is_empty() {
        let Some((end, _)) = rest.char_indices().nth(most.max(1)) else {
            pieces.push(rest);
            break;
        };
        let cut = rest[..end]
            .rfind(char::is_whitespace)
            .filter(|cut| *cut > 0)
            .unwrap_or(end);
        pieces.push(rest[..cut].trim_end());
        rest = rest[cut..].trim_start();
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(text: &str, cut: bool) -> Line {
        Line::Heard {
            text: text.into(),
            cut,
        }
    }

    #[test]
    fn the_mind_is_told_the_talk_in_its_order_and_what_became_of_its_work() {
        let given = Line::Given {
            text: "The build is green.".into(),
        };
        let talk = [
            heard(" One moment.", false),
            given,
            heard("The build is", true),
        ];
        let told = note(&talk.iter().collect::<Vec<_>>(), true, &["And the tests?"]);
        let lines: Vec<&str> = told.lines().filter(|line| line.starts_with("- ")).collect();
        assert_eq!(
            lines,
            [
                "- Heard by the user: \"One moment.\"",
                "- Written by you and given to the voice: \"The build is green.\"",
                "- Heard by the user, until they spoke over it: \"The build is\"",
                "- \"And the tests?\"",
            ]
        );
        assert!(told.contains("that was stopped there"));
        let first = note(&[], false, &[]);
        assert!(first.contains("- Nothing yet."));
        assert!(!first.contains("stopped there") && !first.contains("not begun to answer"));
    }

    #[test]
    fn a_long_talk_keeps_its_newest_lines_and_says_what_it_left_out() {
        let long = "word ".repeat(1_000);
        let mut talk = vec![heard(&long, false); 4];
        talk.push(heard("The newest.", false));
        let told = note(&talk.iter().collect::<Vec<_>>(), false, &[]);
        assert!(told.contains("The newest.") && told.contains("(2 earlier lines left out)"));
    }

    #[test]
    fn only_the_exact_word_is_silence() {
        for text in ["SILENT", " SILENT.\n"] {
            assert!(is_silent(text));
        }
        for text in ["", "Silent.", "SILENT, but the build broke.", "Say nothing"] {
            assert!(!is_silent(text), "{text}");
        }
    }

    #[test]
    fn a_long_text_is_given_whole_in_pieces() {
        let text = "Så neste steg er å kjøre testen";
        let parts = pieces(text, 10);
        assert!(parts.iter().all(|part| part.chars().count() <= 10));
        assert_eq!(parts.join(" "), text);
        assert_eq!(pieces("abcdefghijkl", 5), ["abcde", "fghij", "kl"]);
        assert_eq!(pieces("  ", 5), Vec::<&str>::new());
    }

    #[test]
    fn the_voice_begins_with_the_newest_of_the_chat() {
        let chat = [
            (false, "Ship it when green.".to_owned()),
            (true, "x".repeat(CHAT_MESSAGE_SIGNS_MOST + 1)),
        ];
        let told = voice("Theo", &chat);
        assert!(told.starts_with("You are Theo,"));
        let (user, own) = (told.find("The user: Ship it"), told.find("You: xxx"));
        assert!(user.is_some() && user < own && told.ends_with("x […]"));
        assert!(!voice("Theo", &[]).contains("written chat"));
    }
}
