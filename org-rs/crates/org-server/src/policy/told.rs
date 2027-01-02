//! What a policy tells the agents of everybody for whom it holds, word for word: its rules, and the
//! prompts that janitors go by. Nobody of them sees it come.
use org_core::act_cards::{self, whole};
use org_core::models::{ModulePolicy, PolicyRule};
use org_core::{ApiError, Principal};
use rusqlite::Connection;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Who is told it, if that is a janitor, and the text.
type Told = BTreeSet<(Option<String>, String)>;

pub(super) fn told(rules: &[PolicyRule], modules: Option<&BTreeMap<String, ModulePolicy>>) -> Told {
    let rules = rules.iter().map(|rule| (None, rule.text.clone()));
    let prompts = modules.into_iter().flatten().flat_map(|(module, policy)| {
        let janitors = policy.janitor_defaults.iter();
        janitors.map(move |(janitor, config)| {
            let who = format!("{janitor} of {module}");
            (Some(who), config.prompt.clone())
        })
    });
    let all = rules.chain(prompts);
    all.filter(|(_, text)| !text.trim().is_empty()).collect()
}

/// Whoever changes it for everybody in there says yes to each text that is new, as it stands.
pub(super) fn require_a_yes(
    conn: &Connection,
    who: &Principal,
    there: &str,
    now: Told,
    before: &Told,
) -> Result<(), ApiError> {
    let new: Vec<_> = now.difference(before).collect();
    if new.is_empty() {
        return Ok(());
    }
    let says = new.iter().map(|(janitor, text)| match janitor {
        Some(janitor) => format!("the janitor {janitor}: {}", whole(text)),
        None => format!("every agent: {}", whole(text)),
    });
    let says = says.collect::<Vec<_>>().join("; ");
    let question = format!("Tell the agents of everybody in {there} this? To {says}");
    let texts = |told: &Told| json!(told.iter().collect::<Vec<_>>());
    let about = json!({"for":there,"new":texts(&new.into_iter().cloned().collect()),
        "before":texts(before)});
    act_cards::only_with_a_yes(conn, who, question, about)
}
