//! Offline history, shared by the About section and Settings search.
use super::{SettingRow, SettingScope, is_disclosure_expanded};
use clarp_core::{i18n, tr};
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

pub(super) const ID: &str = "disclosure:changelog";

#[derive(Deserialize)]
struct History {
    entries: Vec<Release>,
}

#[derive(Deserialize)]
struct Release {
    version: String,
    build: Option<String>,
    date: String,
    highlights: Vec<HashMap<String, String>>,
}

static HISTORY: LazyLock<History> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../CHANGELOG.json")).expect("bundled release history")
});

fn release_text(language: &str) -> String {
    let mut releases = Vec::new();
    for entry in &HISTORY.entries {
        let mut heading = entry.version.clone();
        if let Some(build) = &entry.build {
            // i18n: Settings > What’s New, badge for the installed desktop build.
            heading += &format!(" ({build}) · {}", tr!("Current build"));
        }
        let mut lines = vec![format!("{heading} · {}", entry.date)];
        for highlight in &entry.highlights {
            if let Some(line) = highlight.get(language).or_else(|| highlight.get("en")) {
                lines.push(format!("• {line}"));
            }
        }
        releases.push(lines.join("\n"));
    }
    releases.join("\n\n")
}

pub(super) fn row() -> SettingRow {
    let expanded = is_disclosure_expanded(ID);
    SettingRow {
        id: ID.into(),
        kind: "changelog".into(),
        // i18n: Settings > About, disclosure that shows the release history.
        label: tr!("What’s New").into(),
        description: if expanded {
            release_text(i18n::current()).into()
        } else {
            Default::default()
        },
        on: expanded,
        scope: SettingScope::Client.wire().into(),
        scope_label: SettingScope::Client.badge_label().into(),
        ..SettingRow::default()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{collapse_all_disclosures, filter, toggle_disclosure};
    use super::*;

    #[test]
    fn history_is_searchable_and_translated_in_every_language() {
        assert!(!HISTORY.entries.is_empty());
        for lang in i18n::LANGUAGES {
            for label in ["What’s New", "Current build"] {
                if lang.tag != "en" {
                    assert_ne!(
                        i18n::translate_in(lang.tag, "", label, "", None, &[]),
                        label
                    );
                }
            }
            for entry in &HISTORY.entries {
                assert!(!entry.highlights.is_empty());
                for item in &entry.highlights {
                    assert!(!item[lang.tag].trim().is_empty());
                }
            }
            assert!(release_text(lang.tag).contains("• "));
        }
        collapse_all_disclosures();
        assert!(row().description.is_empty());
        assert_eq!(filter(vec![row()], "changelog").len(), 1);
        toggle_disclosure(ID);
        assert!(row().description.contains("• "));
        collapse_all_disclosures();
    }
}
