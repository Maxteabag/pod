//! The words a live engine is told to listen for. It reads them all before it hears anything,
//! so a stream is given those that are likely to be said and no fleet's worth of names.

use clarp_heard::{GEMINI_TRANSCRIBE_LIVE, SCRIBE_V3_LIVE};
use clarp_kernel::vocabulary::{GEMINI_LIVE_TERMS, guidance as rules};

use crate::fleet::Directory;
use crate::heard::guidance;

/// The agent names `engine` may be told of: a live one is not told those of helpers.
pub(crate) fn names(directory: &Directory, engine: &str) -> Vec<String> {
    if matches!(engine, GEMINI_TRANSCRIBE_LIVE | SCRIBE_V3_LIVE) {
        guidance::top_level_names(directory)
    } else {
        guidance::active_names(directory)
    }
}

/// What a stream listens for: the words `compiled` for its chat, the name of the agent it
/// speaks to (`own`, empty for no chat), the owner's glossary, and the agents a user may name,
/// the latest active first, in what room is left.
pub(super) fn for_stream(directory: &Directory, own: &str, compiled: &str) -> Vec<String> {
    let glossary = directory.setting(rules::GLOSSARY_KEY).unwrap_or("");
    let names = guidance::top_level_names(directory);
    in_order(compiled, own, &rules::clean(glossary), &names)
}

fn in_order(compiled: &str, own: &str, glossary: &str, names: &[String]) -> Vec<String> {
    let all = [compiled, own, glossary, &names.join("\n")].join("\n");
    let mut words = clarp_speech::gemini_transcribe::parse_custom_vocabulary(&all);
    words.truncate(GEMINI_LIVE_TERMS);
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chats_words_come_first_and_a_large_fleet_fills_only_the_room_left() {
        let compiled: Vec<String> = (0..100).map(|n| format!("Term{n}")).collect();
        let names: Vec<String> = (0..321).map(|n| format!("Agent{n}")).collect();
        let words = in_order(&compiled.join(", "), "Koko", "Kestrelite\nMosswort", &names);
        assert_eq!(words.len(), GEMINI_LIVE_TERMS);
        assert_eq!(words[..100], compiled);
        assert_eq!(words[100..103], ["Koko", "Kestrelite", "Mosswort"]);
        // The latest active of the agents, in their order.
        assert_eq!(words[103..], names[..17]);
    }

    #[test]
    fn a_stream_of_no_chat_has_the_glossary_and_the_names_and_a_word_is_given_once() {
        let names = ["Koko".to_string(), "Hobbles".to_string()];
        assert_eq!(
            in_order("", "", "hobbles", &names),
            ["hobbles", "Koko"].map(str::to_string)
        );
        assert_eq!(
            in_order("Koko, Ringerikskraft", "Koko", "", &names),
            ["Koko", "Ringerikskraft", "Hobbles"].map(str::to_string)
        );
        assert!(in_order("", "", "", &[]).is_empty());
    }
}
