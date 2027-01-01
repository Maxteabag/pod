//! What the files of a shared artifact are called: here, and at its organization.
//!
//! A text names a file by its address. Here that is one of this Host's, there one of the
//! organization's server, and on its way a text is turned from the one into the other. A file
//! others brought is one of theirs here: it has the address this Host fetches it at with its
//! sign-in ([`address`]).
//!
//! What others write may also name a file the way their own computer does, or the way this one
//! would. Neither leads to their file, and here it could lead to another one. Such a name is
//! marked, so that it leads nowhere, and loses the mark when the text goes back.

use std::collections::BTreeSet;

use clarp_org::said::{File, Named, files_in, renamed, value_rewritten};
use clarp_org::{OrgLink, Said};
use serde_json::Value;

/// What stands before the id in a name that others wrote and that means nothing here.
const THEIRS: &str = "theirs-";
/// What an id stands behind, wherever a text names a file by one.
const BEFORE_ID: [&str; 2] = ["/media/", "clarp-media://asset/"];

/// Where this Host serves a file of an organization's artifact.
pub(super) fn address(org_id: &str, artifact_id: &str, media_id: &str) -> String {
    format!("/orgs/{org_id}/artifacts/{artifact_id}/media/{media_id}")
}

/// Whether this is the name of a file that others wrote and that means nothing here.
pub(super) fn leads_nowhere(media_id: &str) -> bool {
    media_id.starts_with(THEIRS)
}

/// What a file of the organization is called there.
fn there(media_id: &str) -> String {
    format!("/v1/media/{media_id}")
}

/// A file of this artifact that is named by its address here, by its name there.
fn through(named: Named<'_>, (of_org, of_artifact): (&str, &str)) -> Option<String> {
    match named {
        Named::Through {
            org_id,
            artifact_id,
            media_id,
        } if (org_id, artifact_id) == (of_org, of_artifact) && !leads_nowhere(media_id) => {
            Some(there(media_id))
        }
        _ => None,
    }
}

/// The text without the marks of names that lead nowhere here.
fn unmarked(text: &str) -> String {
    let bare = |text: String, before: &str| text.replace(&format!("{before}{THEIRS}"), before);
    BEFORE_ID.into_iter().fold(text.to_owned(), bare)
}

/// What is written here, by the names the organization has for its files. One that it does not
/// have keeps its own.
pub(super) fn outwards(said: &Said, link: &OrgLink) -> Said {
    let of = (link.org_id.as_str(), link.org_artifact_id.as_str());
    let named = said.with_files(&mut |named| match named {
        Named::Here(id) => link.files.get(id).map(|upload| there(&upload.media_id)),
        named => through(named, of),
    });
    named.rewritten(&mut unmarked)
}

/// A text of an artifact of the organization ([`shown_here`]) after somebody here changed it, as
/// it goes back.
pub(super) fn sent_back(text: &str, org_id: &str, artifact_id: &str) -> String {
    unmarked(&renamed(text, &mut |named| {
        through(named, (org_id, artifact_id))
    }))
}

/// An artifact of the organization, as its server answered with it, for somebody who is shown it
/// here: its files are at the addresses of this Host.
pub(super) fn shown_here(artifact: &mut Value, org_id: &str, artifact_id: &str) {
    let mut write = |text: &str| {
        let theirs = |media_id: &str| address(org_id, artifact_id, media_id);
        written_here(text, &BTreeSet::new(), &theirs)
    };
    for name in ["content", "payload"] {
        if let Some(value) = artifact.get_mut(name) {
            *value = value_rewritten(value, &mut write);
        }
    }
}

/// What the organization has, as it is written here. `own` is the version it was made from, and
/// `there` the same by the names of the organization: what stands in both is written as it was.
pub(super) fn inwards(said: &Said, own: &Said, there: &Said, link: &OrgLink) -> Said {
    // A file that was not brought there yet has no name but its own, on both sides.
    let not_there = own.files().into_iter().filter_map(|file| match file {
        File::Here(id) if !link.files.contains_key(&id) => Some(id),
        _ => None,
    });
    let not_there: BTreeSet<String> = not_there.collect();
    said.written_as(own, there, &mut |line| {
        written_here(line, &not_there, &|media_id| file_here(link, media_id))
    })
}

/// A text of the organization as it is written here. `theirs`: where a file of theirs is found.
/// `own`: the files of this computer that may stand in it by their own names. Any other one that
/// is named as a Host names its files is marked.
fn written_here(text: &str, own: &BTreeSet<String>, theirs: &dyn Fn(&str) -> String) -> String {
    let mut here = String::with_capacity(text.len());
    let mut done = 0;
    for (at, named) in files_in(text) {
        here.push_str(&text[done..at.start]);
        let whole = &text[at.clone()];
        match named {
            Named::There(media_id) => here.push_str(&theirs(media_id)),
            Named::Here(id) if own.contains(id) => here.push_str(whole),
            Named::Here(id) | Named::Through { media_id: id, .. } => {
                here.push_str(&whole[..whole.len() - id.len()]);
                here.push_str(THEIRS);
                here.push_str(id);
            }
        }
        done = at.end;
    }
    here.push_str(&text[done..]);
    here
}

/// A file of the organization, as it is named here: one this computer brought there is its own.
fn file_here(link: &OrgLink, media_id: &str) -> String {
    let own = link
        .files
        .iter()
        .find(|(_, upload)| upload.media_id == media_id);
    match own {
        Some((id, _)) => format!("/media/{id}"),
        None => address(&link.org_id, &link.org_artifact_id, media_id),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use clarp_org::{Begun, Upload};
    use serde_json::json;

    use super::*;

    fn link() -> OrgLink {
        let begun = Begun {
            since: 1,
            asked: serde_json::Map::new(),
            sent: None,
            ends: false,
            refused: false,
        };
        let mut link = OrgLink::begun("org-alpha", true, true, begun);
        link.org_artifact_id = "art_1".into();
        let upload = Upload {
            media_id: "med_a".into(),
            ..Upload::default()
        };
        link.files.insert("asset_a".into(), upload);
        link
    }

    fn text(text: &str) -> Said {
        Said {
            kind: "document".into(),
            title: "Plan".into(),
            text: Some(text.into()),
            ..Said::default()
        }
    }

    /// There and back it is what was written, letter by letter, and nothing of this Host is told.
    #[test]
    fn a_text_goes_there_and_comes_back_as_it_was() {
        let link = link();
        let own = text(
            "![a](clarp-media://asset/asset_a)\n![a](https://host.example.test/media/asset_a)\n\
             ![b](/orgs/org-alpha/artifacts/art_1/media/med_b)\nEnd",
        );
        let there = outwards(&own, &link);
        assert_eq!(
            there.text.as_deref(),
            Some("![a](/v1/media/med_a)\n![a](/v1/media/med_a)\n![b](/v1/media/med_b)\nEnd")
        );
        assert_eq!(inwards(&there, &own, &there, &link), own);
        // What others add names their file through this Host, and this one's own as its own.
        let theirs = text(
            &there
                .text
                .clone()
                .unwrap()
                .replace("End", "![b](/v1/media/med_b) ![a](/v1/media/med_a)"),
        );
        let here = inwards(&theirs, &own, &there, &link);
        let added = "\n![b](/orgs/org-alpha/artifacts/art_1/media/med_b) ![a](/media/asset_a)";
        assert!(here.text.as_deref().unwrap().ends_with(added), "{here:?}");
        assert_eq!(outwards(&here, &link), theirs);
    }

    /// What was made here and is still to be brought there is no stranger's, also where it was put
    /// together with what others made.
    #[test]
    fn a_file_that_is_not_there_yet_keeps_its_name() {
        let link = link();
        let own = text("![a](/media/asset_new)\nEnd");
        let there = outwards(&own, &link);
        assert_eq!(there, own);
        let together =
            text("![a](/media/asset_new)\nEnd\n![b](/v1/media/med_b) ![c](/media/asset_secret)");
        let here = inwards(&together, &own, &there, &link).text.unwrap();
        let (first, last) = here.rsplit_once('\n').unwrap();
        assert_eq!(first, "![a](/media/asset_new)\nEnd");
        assert_eq!(
            last,
            "![b](/orgs/org-alpha/artifacts/art_1/media/med_b) ![c](/media/theirs-asset_secret)"
        );
    }

    /// Whoever is shown one of the organization's here finds its files here, and what they send
    /// back names them as it did.
    #[test]
    fn the_files_of_an_artifact_are_shown_here_and_go_back_as_they_were() {
        let there = json!({
            "title": "Plan", "content": "![b](/v1/media/med_b) ![x](/media/asset_secret)",
            "media_id": "med_b",
            "payload": { "url": "/v1/media/med_b", "chapters": [{ "url": "/v1/media/med_c" }] },
        });
        let mut here = there.clone();
        shown_here(&mut here, "org-alpha", "art_1");
        let at = |media_id: &str| address("org-alpha", "art_1", media_id);
        assert_eq!(
            (&here["title"], &here["media_id"]),
            (&there["title"], &there["media_id"])
        );
        assert_eq!(
            here["payload"],
            json!({ "url": at("med_b"), "chapters": [{ "url": at("med_c") }] })
        );
        let content = here["content"].as_str().unwrap();
        assert_eq!(
            content,
            format!("![b]({}) ![x](/media/theirs-asset_secret)", at("med_b"))
        );
        assert_eq!(
            sent_back(content, "org-alpha", "art_1"),
            there["content"].as_str().unwrap()
        );
        // One of another artifact is not this one's.
        let other = address("org-alpha", "art_2", "med_b");
        assert_eq!(sent_back(&other, "org-alpha", "art_1"), other);
    }

    /// Whoever writes the address of a file that is only here, or of another artifact's, is shown
    /// nothing at it, and has what they wrote again when it comes back to them.
    #[test]
    fn what_others_call_a_file_of_this_host_leads_nowhere() {
        let link = link();
        let own = text("One");
        let there = outwards(&own, &link);
        for theirs in [
            "/media/asset_secret",
            "clarp-media://asset/asset_secret",
            "https://host.example.test/media/asset_secret",
            "/orgs/org-alpha/artifacts/art_2/media/med_secret",
            "/orgs/org-alpha/artifacts/art_1/media/med_b",
        ] {
            let now = text(&format!("One\n![x]({theirs})"));
            let here = inwards(&now, &own, &there, &link);
            let shown = here.text.clone().unwrap();
            assert!(!shown.contains(theirs), "{shown}");
            let leads = here.files().into_iter().any(|file| match file {
                clarp_org::said::File::Here(_) => true,
                clarp_org::said::File::Through { media_id, .. } => !leads_nowhere(&media_id),
                clarp_org::said::File::There(_) => true,
            });
            assert!(!leads, "{shown}");
            assert_eq!(outwards(&here, &link), now, "{theirs}");
        }
    }
}
