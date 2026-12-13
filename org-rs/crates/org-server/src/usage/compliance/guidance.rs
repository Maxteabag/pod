//! Only compiled-in copy can reach a finding. Never interpolate an identifier.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize, Serialize)]
pub(super) struct Guidance {
    where_to_change: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_tab: Option<&'static str>,
    action_steps: &'static str,
    example_risk: &'static str,
    example_compliant: &'static str,
}

static GUIDE: LazyLock<BTreeMap<&str, Guidance>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("guidance.json")).expect("built-in compliance guide")
});

pub(super) fn lookup(key: &str) -> Option<&'static Guidance> {
    GUIDE.get(key).or_else(|| {
        GUIDE.iter().find_map(|(pattern, guidance)| {
            let (prefix, suffix) = pattern.split_once('*')?;
            let id = key.strip_prefix(prefix)?.strip_suffix(suffix)?;
            (!id.is_empty()).then_some(guidance)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::compliance::{evaluate::Finding, profile::Profile, PACKS};
    use serde_json::json;

    #[test]
    fn covers_reviews_and_scoped_keys_without_exposing_identifiers() {
        let profile = Profile {
            frameworks: PACKS.iter().map(|id| id.to_string()).collect(),
            ..Default::default()
        };
        for key in profile.gates().keys() {
            assert!(lookup(key).is_some(), "{key}");
        }
        for pattern in GUIDE.keys() {
            let key = pattern.replace('*', "team.with.dots");
            let text = serde_json::to_string(lookup(&key).unwrap()).unwrap();
            assert!(!text.contains("team.with.dots"));
        }
        let mut row = Finding::technical(
            "mcps.private.https",
            json!(false),
            json!(true),
            Some(false),
            &[],
            "Check transport",
        );
        assert_eq!(json!(row)["target_tab"], "mcp");
        row.protect_identifier(None);
        let result = json!(row);
        assert!(result.get("action_steps").is_none());
        assert!(result.get("target_tab").is_none());
        assert!(!result.to_string().contains("private."));
    }
}
