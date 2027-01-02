//! What a policy tells the agents of everybody for whom it holds, word for word: its rules, and the
//! prompts that janitors go by. Nobody of them sees it come.
use org_core::act_cards::{self, whole};
use org_core::models::{ModulePolicy, PolicyRule};
use org_core::{ApiError, Principal};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(untagged)]
pub(super) enum Told {
    /// All three stand in the prompt of every agent, also where there is no text.
    Rule {
        id: String,
        enforcement: String,
        text: String,
    },
    Prompt {
        janitor: String,
        prompt: String,
    },
}

impl Told {
    fn in_words(&self) -> String {
        match self {
            Self::Rule {
                id,
                enforcement,
                text,
            } => {
                let text = match text.trim() {
                    "" => "nothing but".to_string(),
                    _ => format!("{}, as", whole(text)),
                };
                let (id, enforcement) = (whole(id), whole(enforcement));
                format!("every agent: {text} the rule {id} with {enforcement}")
            }
            Self::Prompt { janitor, prompt } => {
                format!("the janitor {}: {}", whole(janitor), whole(prompt))
            }
        }
    }
}

pub(super) fn told(
    rules: &[PolicyRule],
    modules: Option<&BTreeMap<String, ModulePolicy>>,
) -> BTreeSet<Told> {
    let rules = rules.iter().map(|rule| Told::Rule {
        id: rule.id.clone(),
        enforcement: rule.enforcement.clone(),
        text: rule.text.clone(),
    });
    let prompts = modules.into_iter().flatten().flat_map(|(module, policy)| {
        let janitors = policy.janitor_defaults.iter();
        let janitors = janitors.filter(|(_, config)| !config.prompt.trim().is_empty());
        janitors.map(move |(janitor, config)| Told::Prompt {
            janitor: format!("{janitor} of {module}"),
            prompt: config.prompt.clone(),
        })
    });
    rules.chain(prompts).collect()
}

/// Whoever changes it for everybody in there says yes to each of them that is new, as it stands.
pub(super) fn require_a_yes(
    conn: &Connection,
    who: &Principal,
    there: &str,
    now: BTreeSet<Told>,
    before: &BTreeSet<Told>,
) -> Result<(), ApiError> {
    let new: Vec<_> = now.difference(before).collect();
    if new.is_empty() {
        return Ok(());
    }
    let says = new.iter().map(|one| one.in_words()).collect::<Vec<_>>();
    let question = format!(
        "Tell the agents of everybody in {there} this? To {}",
        says.join("; ")
    );
    let about = json!({"for":there,"new":new,"before":before});
    act_cards::only_with_a_yes(conn, who, question, about)
}
