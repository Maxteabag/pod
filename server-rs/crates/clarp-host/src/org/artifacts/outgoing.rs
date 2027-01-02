//! What of an artifact goes to an organization.
//!
//! It goes as what it is: its kind, everything its kind shows, and all of its files. Who made it
//! here, in which conversation, in which folder and what else its row holds stays here. Keys,
//! tokens, invitations and home paths are taken out of every text, also of a file that is one;
//! e-mail addresses and phone numbers too, unless the organization and the owner both let them
//! stay ([`super::super::settings`]). A picture, a recording or a PDF goes as it is.

use std::collections::BTreeSet;

use clarp_kernel::artifacts::history::{LABEL_MOST, shown_payload};
use clarp_kernel::artifacts::shared::Says;
use clarp_kernel::artifacts::{self, FromOutside};
use clarp_kernel::media::{Asset, MediaBook};
use clarp_org::said::File;
use clarp_org::{OrgLink, Said, Scrub, TakenOut, Upload};
use clarp_ports::blobs::Blobs;
use serde_json::{Map, Value, json};

use super::names;
use crate::library::sides;
use crate::org::server::{Card, OrgRefusal, Server, too_long};

/// The largest payload an organization's server takes.
const PAYLOAD_MOST: usize = 1024 * 1024;
/// The fields that are one whole: chapters belong to their recording.
const WHOLE: [&str; 5] = [
    "artifact_kind",
    "content_type",
    "content",
    "media_id",
    "payload",
];
/// Those an organization's server has no word for before it keeps what an artifact is.
const ONLY_LATER: [&str; 3] = ["artifact_kind", "payload", "version_label"];

/// The organization's server, with what is needed to bring it something.
pub(super) struct Way<'a> {
    pub server: &'a Server,
    pub card: Card,
    pub blobs: &'a dyn Blobs,
    /// What the artifact's agent has published itself: nothing else of this Host goes along.
    pub published: &'a MediaBook,
    pub scrub: Scrub,
    /// The chat that the artifact belongs to. Its files are that chat's then, and nobody else can
    /// open them, not even by their names.
    pub chat: Option<String>,
}

/// The room that an artifact with this scope belongs to.
pub(super) fn chat_of(scope: &Value) -> Option<String> {
    scope
        .as_str()?
        .trim()
        .strip_prefix("room:")
        .map(str::to_owned)
}

/// Whether an artifact of this kind is for others at all. `from`: where it came by a link. What is
/// told of a page that did is a note in its place, so that one goes nowhere by this way.
pub(super) fn shareable(kind: &str, from: Option<&FromOutside>) -> Result<(), OrgRefusal> {
    let why = if !artifacts::for_others(kind) {
        format!(
            "An artifact of the kind {kind} cannot be shared with an organization: it asks the \
             owner something, or works on this computer alone. Share a document, a report or a \
             file."
        )
    } else if from.is_some_and(|from| from.page.is_some()) {
        "This page came to you by a link and cannot be shared with an organization yet. Send it on \
         with a link."
            .to_owned()
    } else {
        return Ok(());
    };
    Err(OrgRefusal::new(409, "not_shareable", why))
}

/// What of an artifact is for others, by the names its files have here. Nothing is taken out of
/// it yet.
pub(super) fn for_others(says: &Says, page: Option<String>, published: &MediaBook) -> Said {
    let says = Says {
        payload: shown_payload(&says.kind, says.payload.clone(), published),
        ..says.clone()
    };
    sides::said(&says, page).for_others()
}

/// An artifact as an organization gets it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Outgoing {
    pub said: Said,
    pub taken_out: TakenOut,
}

impl Outgoing {
    /// `whole` is what is for others by the names of the organization, and `there` what the others
    /// have of it now: contact details that stand in that are known to them already.
    pub(super) fn of(whole: &Said, link: &OrgLink, scrub: Scrub, there: Option<&Said>) -> Self {
        let known = there.map(texts).unwrap_or_default();
        let (said, mut taken_out) = whole.scrubbed(scrub, &|found| known.contains(found));
        let names: BTreeSet<String> = super::media::named(whole).collect();
        for upload in link
            .files
            .values()
            .filter(|upload| names.contains(&upload.media_id))
        {
            taken_out.and(&upload.taken_out);
        }
        Self { said, taken_out }
    }

    /// The fields that make this of what the others have: nothing else is sent, and nothing at
    /// all where the two say the same.
    pub(super) fn over(&self, there: &Said, card: Card) -> Map<String, Value> {
        let (was, now) = (there.to_wire(), self.said.to_wire());
        let differs = |name: &str| was.get(name) != now.get(name);
        let known = |name: &&str| card.refs || !ONLY_LATER.contains(name);
        let mut names: Vec<&str> = ["title", "summary", "version_label"]
            .into_iter()
            .filter(|name| differs(name))
            .collect();
        if WHOLE
            .iter()
            .filter(|name| known(name))
            .any(|name| differs(name))
        {
            names.extend(WHOLE);
        }
        let fields = names.into_iter().filter(known);
        fields
            .filter_map(|name| Some((name.to_owned(), now.get(name)?.clone())))
            .collect()
    }

    /// Every field, for a server that has none of it.
    pub(super) fn whole(&self, card: Card) -> Map<String, Value> {
        let mut fields = self.said.to_wire();
        if !card.refs {
            fields.retain(|name, _| !ONLY_LATER.contains(&name.as_str()));
        }
        if fields.get("media_id") == Some(&Value::Null) {
            fields.remove("media_id");
        }
        fields
    }
}

/// The words the others have in an artifact, as its server answers with it.
pub(in crate::org) fn words_there(there: &Value) -> String {
    let says = ["title", "summary", "version_label", "content", "payload"];
    says.map(|name| there[name].to_string()).join("\n")
}

/// The fields of a change that somebody makes in what stands there, without what `scrub` takes out
/// of it. Of contact details that is what is new: the ones that stand there already, whoever reads
/// it has. `read` is the revision it was made from, which is only looked at where there is such a
/// thing in the change.
pub(super) fn over_what_was_read(
    mut fields: Map<String, Value>,
    scrub: Scrub,
    read: impl FnOnce() -> Result<Value, OrgRefusal>,
) -> Result<(Map<String, Value>, TakenOut), OrgRefusal> {
    let has_some = |value: &Value| {
        value
            .as_str()
            .is_some_and(|text| scrub.done(text).redactions_count > 0)
    };
    let mut taken_out = TakenOut::default();
    if !fields.values().any(has_some) {
        return Ok((fields, taken_out));
    }
    let known = match read() {
        Ok(read) => words_there(&read),
        // Nothing can be made from that one. What is wrong with it is told of the change itself.
        Err(why) if !why.passing() => String::new(),
        Err(why) => return Err(why),
    };
    for value in fields.values_mut() {
        if let Value::String(text) = value {
            let there = |found: &str| known.contains(found);
            *text = taken_out.note(scrub.done_but_for(text, &there));
        }
    }
    Ok((fields, taken_out))
}

fn texts(said: &Said) -> String {
    let mut all = String::new();
    said.each_text(&mut |text| {
        all.push_str(text);
        all.push('\n');
    });
    all
}

impl Way<'_> {
    /// Refuses what the organization's server would not take whole. Nothing is ever left out of an
    /// artifact so that the rest gets through.
    pub(super) fn fits(&self, fields: &Map<String, Value>) -> Result<(), OrgRefusal> {
        let payload = fields
            .get("payload")
            .map_or(0, |payload| payload.to_string().len());
        if payload > PAYLOAD_MOST {
            let why = "The fields of this artifact are longer than an organization's server takes \
                       (1 MiB).";
            return Err(OrgRefusal::new(413, "payload_too_large", why));
        }
        let label = fields
            .get("version_label")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if label.chars().count() > LABEL_MOST {
            let why = format!("A version's name has at most {LABEL_MOST} characters there.");
            return Err(OrgRefusal::new(400, "version_label_too_long", why));
        }
        Ok(())
    }

    /// Brings the files a text names to the organization, those it does not have yet, and writes
    /// down on the link what each is called there. One that is not here any more, that is too
    /// large or that is not this agent's own stops all of it: half a podcast is worse than none.
    pub(super) fn bring_files(&self, said: &Said, link: &mut OrgLink) -> Result<(), OrgRefusal> {
        for file in said.files() {
            match file {
                File::Here(id) if link.files.contains_key(&id) => {}
                File::Here(id) => {
                    let asset = self.published.own(&id).ok_or_else(|| anothers(&id))?;
                    let upload = self.uploaded(asset)?;
                    link.files.insert(id, upload);
                }
                File::Through {
                    org_id,
                    artifact_id,
                    media_id,
                } if (&org_id, &artifact_id) != (&link.org_id, &link.org_artifact_id)
                    && !names::leads_nowhere(&media_id) =>
                {
                    return Err(anothers(&names::address(&org_id, &artifact_id, &media_id)));
                }
                File::Through { .. } | File::There(_) => {}
            }
        }
        Ok(())
    }

    fn uploaded(&self, asset: &Asset) -> Result<Upload, OrgRefusal> {
        let name = &asset.source_name;
        self.takes(asset.bytes, &format!("The file {name}"))?;
        let gone = || {
            let why = format!("The file {name} is no longer on this computer.");
            OrgRefusal::new(409, "file_gone", why)
        };
        let size = usize::try_from(asset.bytes).map_err(|_| gone())?;
        let bytes = self
            .blobs
            .read(&asset.blob(), 0, size)
            .map_err(|_| gone())?;
        if bytes.is_empty() || bytes.len() != size {
            return Err(gone());
        }
        let mut taken_out = TakenOut::default();
        let bytes = match String::from_utf8(bytes) {
            Ok(text) => taken_out.note(self.scrub.done(&text)).into_bytes(),
            Err(other) => other.into_bytes(),
        };
        Ok(Upload {
            media_id: self.sent_up(&asset.mime_type, &bytes)?,
            taken_out,
        })
    }

    fn takes(&self, size: u64, what: &str) -> Result<(), OrgRefusal> {
        let most = self.card.media_bytes;
        if size <= most {
            return Ok(());
        }
        let why = format!(
            "{what} is larger than this organization's server takes ({} MiB).",
            most / (1024 * 1024)
        );
        Err(OrgRefusal::new(413, "media_too_large", why))
    }

    /// Uploads these bytes. Answers what they are called there.
    fn sent_up(&self, content_type: &str, bytes: &[u8]) -> Result<String, OrgRefusal> {
        self.takes(bytes.len() as u64, "This artifact")?;
        let said = self
            .server
            .upload(content_type, bytes, self.chat.as_deref())?;
        let media_id = said["media_id"].as_str().unwrap_or_default().to_owned();
        // It goes into an address and into the text.
        if clarp_org::artifact_id(&media_id).as_deref() != Some(media_id.as_str()) {
            return Err(OrgRefusal::unreadable(self.server.base()));
        }
        Ok(media_id)
    }

    /// A report with its pictures in it can be longer than any request may be. It is a file there,
    /// and the artifact has nothing but that file for its text.
    pub(super) fn as_file(&self, fields: &mut Map<String, Value>) -> Result<(), OrgRefusal> {
        let text = fields
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !too_long(text) {
            return Ok(());
        }
        let kind = fields
            .get("content_type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let media_id = self.sent_up(kind, text.as_bytes())?;
        fields.insert("content".to_owned(), json!(""));
        fields.insert("media_id".to_owned(), json!(media_id));
        Ok(())
    }
}

fn anothers(file: &str) -> OrgRefusal {
    let why = format!(
        "This artifact shows the file {file}, which its agent did not publish. Nothing was shared: \
         publish the file with the agent whose artifact it is, or take it out of the artifact."
    );
    OrgRefusal::new(409, "file_of_another", why)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
