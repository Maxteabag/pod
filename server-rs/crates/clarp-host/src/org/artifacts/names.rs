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

use clarp_org::said::{Named, files_in};
use clarp_org::{OrgLink, Said};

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

/// What is written here, by the names the organization has for its files. One that it does not
/// have keeps its own.
pub(super) fn outwards(said: &Said, link: &OrgLink) -> Said {
    let there = |media_id: &str| format!("/v1/media/{media_id}");
    let named = said.with_files(&mut |named| match named {
        Named::Here(id) => link.files.get(id).map(|upload| there(&upload.media_id)),
        Named::Through {
            org_id,
            artifact_id,
            media_id,
        } if org_id == link.org_id
            && artifact_id == link.org_artifact_id
            && !leads_nowhere(media_id) =>
        {
            Some(there(media_id))
        }
        _ => None,
    });
    named.rewritten(&mut |text| {
        let bare = |text: String, before: &str| {
            text.replace(&format!("{before}{THEIRS}"), before)
        };
        BEFORE_ID.into_iter().fold(text.to_owned(), bare)
    })
}

/// What the organization has, as it is written here. `own` is the version it was made from, and
/// `there` the same by the names of the organization: what stands in both is written as it was.
pub(super) fn inwards(said: &Said, own: &Said, there: &Said, link: &OrgLink) -> Said {
    said.written_as(own, there, &mut |line| {
        let mut here = String::with_capacity(line.len());
        let mut done = 0;
        for (at, named) in files_in(line) {
            here.push_str(&line[done..at.start]);
            let whole = &line[at.clone()];
            match named {
                Named::There(media_id) => here.push_str(&file_here(link, media_id)),
                Named::Here(id) | Named::Through { media_id: id, .. } => {
                    here.push_str(&whole[..whole.len() - id.len()]);
                    here.push_str(THEIRS);
                    here.push_str(id);
                }
            }
            done = at.end;
        }
        here.push_str(&line[done..]);
        here
    })
}

/// A file of the organization, as it is named here: one this computer brought there is its own.
fn file_here(link: &OrgLink, media_id: &str) -> String {
    let own = link.files.iter().find(|(_, upload)| upload.media_id == media_id);
    match own {
        Some((id, _)) => format!("/media/{id}"),
        None => address(&link.org_id, &link.org_artifact_id, media_id),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use clarp_org::{Begun, Upload};

    use super::*;

    fn link() -> OrgLink {
        let begun = Begun {
            since: 1,
            asked: serde_json::Map::new(),
            sent: None,
            ends: false,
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
        let theirs = text(&there.text.clone().unwrap().replace("End", "![b](/v1/media/med_b) ![a](/v1/media/med_a)"));
        let here = inwards(&theirs, &own, &there, &link);
        let added = "\n![b](/orgs/org-alpha/artifacts/art_1/media/med_b) ![a](/media/asset_a)";
        assert!(here.text.as_deref().unwrap().ends_with(added), "{here:?}");
        assert_eq!(outwards(&here, &link), theirs);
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
