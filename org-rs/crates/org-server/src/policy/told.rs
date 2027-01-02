//! What a policy tells the agents of everybody for whom it holds, word for word: its rules, and the
//! prompts that janitors go by. Nobody of them sees it come.
use org_core::models::{ModulePolicy, PolicyRule};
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
