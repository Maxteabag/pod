//! What somebody looks for in the texts of the organization.
use crate::aside::{Aside, Turn};
use crate::ApiError;
use aho_corasick::{AhoCorasick, AhoCorasickKind};

/// A search may go through everything that was ever written here. It does that in parts, and between
/// two of them others have their turn.
pub static SEARCHES: Aside = Aside::new("searches");

/// Words, each by itself: in which order they stand in a text does not matter, nor does their case.
pub struct Sought(AhoCorasick);

impl Sought {
    /// What somebody looks for, and their turn to do that. `None`: there is no word in it.
    pub async fn read(
        whose: &str,
        words: String,
    ) -> Result<Option<(Self, Turn<'static>)>, ApiError> {
        if words.trim().is_empty() {
            return Ok(None);
        }
        let turn = SEARCHES.turn(whose).await;
        let sought = turn.run(move || Self::new(&words)).await??;
        Ok(Some((sought, turn)))
    }

    fn new(words: &str) -> Result<Self, ApiError> {
        let mut words: Vec<_> = words.split_whitespace().map(str::to_lowercase).collect();
        // Wherever a word is, those that it ends with are too. Without them no two words end at the
        // same place, and so a text is gone through once, however many of them there are.
        words.sort_unstable_by(|one, other| other.bytes().rev().cmp(one.bytes().rev()));
        words.dedup_by(|word, longer| longer.ends_with(&**word));
        // The other kinds are faster with a few words, and take a lot of memory for long ones.
        let words = AhoCorasick::builder()
            .kind(Some(AhoCorasickKind::ContiguousNFA))
            .build(words);
        let words = words.map_err(|err| ApiError::internal(format!("search: {err}")))?;
        Ok(Self(words))
    }

    /// Whether each of them is in one of these texts.
    pub fn is_in(&self, texts: &[impl AsRef<str>]) -> bool {
        let mut is_there = vec![false; self.0.patterns_len()];
        let mut missing = is_there.len();
        for text in texts {
            let text = text.as_ref().to_lowercase();
            for found in self.0.find_overlapping_iter(&text) {
                if !std::mem::replace(&mut is_there[found.pattern()], true) {
                    missing -= 1;
                }
                if missing == 0 {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn every_word_counts_wherever_it_is_and_within_others_too() {
        let text = "Planning the EXPLANATION:\nÅse und STRASSE, twice: twice";
        for (words, is_there) in [
            ("plan", true),
            ("explanation planning", true),
            // One is in another, at its beginning, at its end or in the middle of it.
            ("planning plan an lan nation ion", true),
            ("plan planets", false),
            ("nation nations", false),
            ("twice twice TWICE", true),
            ("åse Strasse", true),
            ("ase", false),
            // What stands between them belongs to them, as it does in something that was pasted.
            ("explanation: strasse,", true),
            ("twice,", false),
        ] {
            let sought = Sought::new(words).unwrap();
            assert_eq!(sought.is_in(&[text]), is_there, "{words}");
        }
    }

    #[test]
    fn fifty_times_the_words_take_hardly_longer() {
        let words: Vec<_> = (0..10_000).map(|n| format!("{n}w")).collect();
        let text = format!("{} {}", "0 of 1 it ".repeat(30_000), words.join(" "));
        let took = |words: &[String]| {
            let sought = Sought::new(&words.join(" ")).unwrap();
            let once = || {
                let began = Instant::now();
                assert!(sought.is_in(&[&text]));
                began.elapsed()
            };
            (0..3).map(|_| once()).min().unwrap()
        };
        let some: Vec<_> = words.iter().step_by(50).cloned().collect();
        let (few, all) = (took(&some), took(&words));
        assert!(all < few * 10, "{all:?}, and {few:?} for fewer");
    }
}
