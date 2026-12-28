//! The vocabulary an engine is given: a list a model curated, as it is, or the packs of what
//! the user wrote down.
use super::{Pack, Term, rarity};
use crate::python;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Sources {
    pub project_name: String,
    pub identifiers: Vec<String>,
    pub branches: Vec<String>,
    pub commit_subjects: Vec<String>,
    pub corrections: Vec<(String, String)>,
}

pub fn term(text: &str, pack: &str) -> Term {
    Term {
        text: text.into(),
        pack: pack.into(),
        rarity: rarity(text),
        recency: 0.0,
        confusable: false,
        say_as: None,
    }
}

/// A list a model curated, in its own order. Every term is the pack's floor, so none is ranked
/// against another or left out for what it looks like: only what the engine takes limits it.
pub fn curated_pack(name: &str, terms: &[String]) -> Pack {
    let count = terms.len() as f64;
    Pack {
        name: name.into(),
        terms: terms
            .iter()
            .enumerate()
            .map(|(at, text)| Term {
                rarity: 0.9,
                recency: 1.0 - at as f64 / count,
                ..term(text, name)
            })
            .collect(),
        priority: 1.0,
        floor: i64::try_from(terms.len()).unwrap_or(i64::MAX),
        enabled: true,
    }
}

fn unique(words: Vec<Term>) -> Vec<Term> {
    let mut seen = HashSet::new();
    words
        .into_iter()
        .filter(|t| seen.insert(python::casefold(&t.text)))
        .collect()
}

impl Sources {
    pub fn packs(&self) -> Vec<Pack> {
        let mut packs = Vec::new();
        let mut append = |name: &str, priority, floor, terms: Vec<Term>| {
            if !terms.is_empty() {
                packs.push(Pack {
                    name: name.into(),
                    terms,
                    priority,
                    floor,
                    enabled: true,
                });
            }
        };
        let corrections = self
            .corrections
            .iter()
            .filter_map(|(heard, intended)| {
                let value = python::strip(intended);
                if value.is_empty() {
                    return None;
                }
                let mut t = term(value, "corrections");
                t.rarity = t.rarity.max(0.9);
                t.confusable = true;
                t.say_as = Some(python::strip(heard))
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                Some(t)
            })
            .collect();
        append("corrections", 3.0, 2, unique(corrections));
        // While waiting for curation, preserve the explicitly enabled workspace
        // source without inferring which words are names from spelling or rarity.
        let workspace = std::iter::once(&self.project_name)
            .chain(&self.identifiers)
            .map(|name| name.trim())
            .filter(|name| !name.is_empty())
            .map(|name| Term {
                rarity: 1.0,
                ..term(name, "workspace")
            })
            .collect();
        append("workspace", 1.2, 0, unique(workspace));
        packs
    }
}

pub const SKIP: &[&str] = &[
    "node_modules/",
    ".git/",
    "dist/",
    "build/",
    "vendor/",
    ".venv/",
    "linuxbrew/",
    ".linuxbrew/",
    "site-packages/",
    "dist-packages/",
    ".cache/",
    ".local/share/",
    ".rustup/",
    ".cargo/registry/",
    "toolchains/",
    "DerivedData/",
    ".build/",
    "target/debug/",
    "target/release/",
];
pub fn identifiers(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter_map(|path| {
            std::path::Path::new(path)
                .file_stem()?
                .to_str()
                .map(str::to_owned)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::curated_pack;
    use crate::vocabulary::{DEEPGRAM_KEYTERM_TOKENS, budget_for, compile};
    use serde_json::Value;

    fn listed(audit: &Value) -> Vec<&str> {
        let included = audit["included"].as_array().into_iter().flatten();
        included.filter_map(|term| term["text"].as_str()).collect()
    }

    #[test]
    fn a_curated_list_is_given_as_the_model_wrote_it() {
        // Words a ranking would put last or leave out are among them, and stay in their place.
        let mut terms: Vec<String> = (0..97).map(|n| format!("Term{n}")).collect();
        terms.insert(0, "voice".into());
        terms.insert(50, "agent".into());
        terms.push("the".into());
        for (provider, model) in [
            ("elevenlabs", "scribe_v2"),
            ("elevenlabs", "scribe_v3_live"),
            ("google", "gemini-transcribe-1"),
            ("google", "gemini-transcribe-live-1"),
        ] {
            let budget = budget_for(provider, model);
            let audit = compile(&[curated_pack("curated", &terms)], &budget);
            assert_eq!(listed(&audit), terms, "{provider}:{model}");
        }
    }

    #[test]
    fn openrouter_and_scribe_v3_take_words_as_scribe_v2_does() {
        let scribe = budget_for("elevenlabs", "scribe_v2");
        for (provider, model) in [
            ("elevenlabs", "scribe_v3"),
            ("elevenlabs", "scribe_v3_live"),
            ("openrouter", "microsoft/mai-transcribe-2.5"),
            ("openrouter", "elevenlabs/scribe-v3"),
        ] {
            let budget = budget_for(provider, model);
            assert_eq!(
                (budget.provider.as_str(), budget.model.as_str()),
                (provider, model)
            );
            assert_eq!(
                (
                    budget.unit.as_str(),
                    budget.capacity,
                    budget.max_term_chars,
                    budget.supports_prose
                ),
                (
                    scribe.unit.as_str(),
                    scribe.capacity,
                    scribe.max_term_chars,
                    scribe.supports_prose
                ),
                "{provider}:{model}"
            );
        }
    }

    #[test]
    fn a_list_for_scribe_live_stays_within_its_thousand_characters() {
        let budget = budget_for("elevenlabs", "scribe_v3_live");
        let long: Vec<String> = (0..100).map(|n| format!("Rimfrostskraft{n:03}")).collect();
        let chosen = listed(&compile(&[curated_pack("curated", &long)], &budget)).join("");
        assert!(
            chosen.len() <= 1000 && chosen.len() > 950,
            "{}",
            chosen.len()
        );
        assert_eq!(budget_for("elevenlabs", "scribe_v3").max_bytes, None);
    }

    #[test]
    fn a_list_for_deepgram_stays_within_its_terms_and_its_tokens() {
        let budget = budget_for("deepgram", "nova-3");
        let short: Vec<String> = (0..80).map(|n| format!("Ab{n}")).collect();
        assert_eq!(
            listed(&compile(&[curated_pack("curated", &short)], &budget)),
            short[..50]
        );
        let long: Vec<String> = (0..80).map(|n| format!("Rimfrostskraft{n:02}")).collect();
        let audit = compile(&[curated_pack("curated", &long)], &budget);
        let kept = listed(&audit);
        assert_eq!(kept, long[..31]);
        assert!(kept.iter().map(|term| term.len()).sum::<usize>() <= DEEPGRAM_KEYTERM_TOKENS);
        assert_eq!(audit["dropped"][0]["reason"], "over budget");
    }
}
