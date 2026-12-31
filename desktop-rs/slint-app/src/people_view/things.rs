//! What was shared in a chat, as the cards an agent's artifacts have. An
//! organization's artifact can have the same ID as a Host's, or as another
//! organization's, so the window calls it by a name of its own.

use std::cell::RefCell;

use clarp_core::org_client::{OrgArtifactSummary, OrgKey};
use clarp_core::tr;
use serde_json::{Value, json};

const START: &str = "shared:";

thread_local! {
    static NAMES: RefCell<Vec<(OrgKey, String)>> = const { RefCell::new(Vec::new()) };
}

/// What the window calls artifact `id` of `org`.
pub(crate) fn name(org: &OrgKey, id: &str) -> String {
    NAMES.with_borrow_mut(|names| {
        let at = names.iter().position(|(owner, known)| owner == org && known == id).unwrap_or_else(|| {
            names.push((org.clone(), id.to_owned()));
            names.len() - 1
        });
        format!("{START}{at}")
    })
}

/// The artifact the window means by `text`.
pub(crate) fn named(text: &str) -> Option<(OrgKey, String)> {
    let at: usize = text.strip_prefix(START)?.parse().ok()?;
    NAMES.with_borrow(|names| names.get(at).cloned())
}

/// The kind of card for what is in it.
fn kind(content_type: &str) -> &'static str {
    match content_type.split([';', '/']).next().unwrap_or_default().trim() {
        "image" => "image",
        "text" => "document",
        _ => "file",
    }
}

/// The card of an artifact, in the form of a Host's. `artifact` is None for
/// one that is not shared with the person any more.
pub(crate) fn card(org: &OrgKey, id: &str, artifact: Option<&OrgArtifactSummary>) -> Value {
    let name = name(org, id);
    let Some(artifact) = artifact else {
        return json!({
            "artifact_id": name, "type": "document",
            // i18n: card in a chat between people, in place of an artifact that the person may not see any more
            "title": tr!("No longer shared with you"),
        });
    };
    let kind = kind(&artifact.content_type);
    json!({
        "artifact_id": name, "type": kind, "title": artifact.title, "summary": artifact.summary,
        "file_name": if kind == "file" { artifact.title.as_str() } else { "" },
        "content_type": artifact.content_type, "updated_at": format!("{}@{}", artifact.revision, artifact.updated_at),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_id_in_two_organizations_is_two_artifacts() {
        let (alpha, beta) = (OrgKey::new("org-alpha", "https://alpha.example.test"), OrgKey::new("org-beta", "https://beta.example.test"));
        let (one, other) = (name(&alpha, "art_plan"), name(&beta, "art_plan"));
        assert_ne!(one, other);
        assert_eq!(name(&alpha, "art_plan"), one, "it keeps its name");
        assert_eq!(named(&other), Some((beta, "art_plan".into())));
        for text in ["", "art_plan", "shared:", "shared:x", "shared:9999"] {
            assert_eq!(named(text), None, "{text}");
        }
        assert!(!one.contains("art_plan"), "whoever hears the name learns nothing");
    }

    #[test]
    fn a_card_is_of_the_kind_of_what_is_in_it() {
        let org = OrgKey::new("org-alpha", "https://alpha.example.test");
        let artifact = |content_type: &str| OrgArtifactSummary { title: "Plan".into(), content_type: content_type.into(), revision: 3, ..Default::default() };
        for (content_type, wanted) in [("text/markdown", "document"), ("text/html; charset=utf-8", "document"), ("image/png", "image"), ("application/pdf", "file"), ("audio/mpeg", "file"), ("", "file")] {
            assert_eq!(card(&org, "art_plan", Some(&artifact(content_type)))["type"], wanted, "{content_type}");
        }
        let gone = card(&org, "art_plan", None);
        assert_eq!(gone["artifact_id"], card(&org, "art_plan", Some(&artifact("image/png")))["artifact_id"]);
        assert!(gone.get("summary").is_none());
    }
}
