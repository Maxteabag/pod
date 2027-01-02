//! What comes from an organization, revision by revision.
//!
//! Others wrote it, on computers with other rules or none. It is shown as what it says it is where
//! it is that, and as its words where it is not.

use std::collections::{BTreeMap, HashMap, HashSet};

use clarp_kernel::artifacts::history::{Author, InOrg};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{self, Says};
use clarp_org::said::File;
use clarp_org::{Incoming, Said};
use serde_json::Value;

use super::access::Rooms;
use super::media::{Files, named};
use crate::library::sides;
use crate::org::server::{OrgRefusal, Server};

/// Everything that is read about one artifact of an organization goes through here.
pub(super) struct Source<'a> {
    pub server: &'a Server,
    pub files: &'a Files,
    pub artifact_id: &'a str,
    /// A text that lies in a file is read for somebody who may have what was sent into these.
    pub rooms: &'a Rooms,
}

/// One revision of an artifact, as its server has it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Revision {
    /// What it says, its files by the names they have there.
    pub said: Said,
    /// What it says beside that, where nobody here knows its kind ([`Incoming`]).
    pub otherwise: Option<String>,
    /// Which one it is, and who made it.
    pub by: InOrg,
    /// When, by the clock there.
    pub made_at: Option<i64>,
    /// The one it brought back.
    pub restored_from: Option<u64>,
}

/// Who made which of so many pages of an artifact's revisions, from the last one back, and whether
/// those were all.
pub(super) fn pages(
    server: &Server,
    artifact_id: &str,
    most: usize,
) -> Result<(BTreeMap<u64, Value>, bool), OrgRefusal> {
    let path = format!("/v1/artifacts/{artifact_id}/revisions?limit=100");
    let mut all = BTreeMap::new();
    let mut before = None;
    for _ in 0..most {
        let from = before.map_or_else(String::new, |before| format!("&before={before}"));
        let said = server.get(&format!("{path}{from}"))?;
        let known = all.len();
        for row in said["revisions"].as_array().into_iter().flatten() {
            if let Some(revision) = row["revision"].as_u64() {
                all.insert(revision, row.clone());
            }
        }
        before = all.keys().next().copied();
        let more = said["has_more"] == true;
        if !more || all.len() == known {
            return Ok((all, !more));
        }
    }
    Ok((all, false))
}

/// How many revisions up to `latest` are neither known here nor in the list. A server names that
/// number, so nothing counts up to it.
pub(super) fn untold(latest: u64, known: &HashSet<u64>, listed: &BTreeMap<u64, Value>) -> usize {
    let told = known.iter().chain(listed.keys());
    let told: HashSet<&u64> = told.filter(|one| (1..=latest).contains(*one)).collect();
    usize::try_from(latest).unwrap_or(usize::MAX) - told.len()
}

/// Whose change one is told as here that this one made there: somebody else's is told by their
/// name.
pub(super) fn author(by: &InOrg, user_id: &str) -> Author {
    match by.agent.as_str() {
        _ if by.user_id != user_id => Author::Unknown,
        "" => Author::Human,
        agent => Author::Agent(agent.to_owned()),
    }
}

impl Revision {
    /// Everything it says, in words.
    pub(super) fn in_words(&self) -> String {
        self.said.in_words(self.otherwise.as_deref())
    }
}

impl Source<'_> {
    fn at(&self, rest: &str) -> String {
        format!("/v1/artifacts/{}{rest}", self.artifact_id)
    }

    /// The artifact as it is now, as its server answers with it.
    pub(super) fn current(&self) -> Result<Value, OrgRefusal> {
        self.server.get(&self.at(""))
    }

    /// One of its revisions.
    pub(super) fn earlier(&self, revision: u64) -> Result<Value, OrgRefusal> {
        self.server.get(&self.at(&format!("/revisions/{revision}")))
    }

    /// Who made which of its last revisions, by their numbers.
    pub(super) fn rows(&self) -> Result<HashMap<u64, Value>, OrgRefusal> {
        let said = self.server.get(&self.at("/revisions?limit=100"))?;
        let rows = said["revisions"].as_array().cloned().unwrap_or_default();
        let by_number = |row: Value| Some((row["revision"].as_u64()?, row));
        Ok(rows.into_iter().filter_map(by_number).collect())
    }

    /// Who made which of so many pages of them, from the last one back, and whether those were all.
    pub(super) fn pages(&self, most: usize) -> Result<(BTreeMap<u64, Value>, bool), OrgRefusal> {
        pages(self.server, self.artifact_id, most)
    }

    /// Reads one revision. `before` is what was sent there last, or read from there: a server that
    /// does not keep all of an artifact is taken to have the rest as it was in that.
    pub(super) fn read(
        &self,
        there: &Value,
        before: &Said,
        rows: &HashMap<u64, Value>,
    ) -> Result<Revision, OrgRefusal> {
        let unreadable = || OrgRefusal::unreadable(self.server.base());
        let number = there["revision"].as_u64().ok_or_else(unreadable)?;
        let read = Said::read_over(before, there).ok_or_else(unreadable)?;
        let Incoming {
            mut said,
            text_in,
            otherwise,
        } = read;
        let shows: Vec<String> = named(&said).chain(text_in.clone()).collect();
        self.files.shown_by(self.artifact_id, shows)?;
        if let Some(media_id) = text_in {
            match self.files.text(self.server, &media_id, self.rooms) {
                Ok(text) => said.text = Some(text),
                // It is too long to be shown, not for whoever reads it, or not there any more.
                // Whatever others made of an artifact, it is in the way of nothing that its owner
                // does with it.
                Err(why) if why.about_the_file() => said = said.as_the_file(&media_id, there),
                Err(why) => return Err(why),
            }
        }
        let row = rows.get(&number);
        let field = |name: &str| {
            let told = row.map(|row| &row[name]).filter(|told| !told.is_null());
            told.unwrap_or(&there[name])
        };
        let text = |name: &str| field(name).as_str().unwrap_or_default().to_owned();
        Ok(Revision {
            said,
            otherwise,
            by: InOrg {
                artifact_id: self.artifact_id.to_owned(),
                revision: number,
                user_id: text("updated_by"),
                name: text("updated_by_name"),
                agent: text("updated_by_agent"),
            },
            made_at: field("updated_at").as_i64(),
            restored_from: field("restored_from").as_u64(),
        })
    }
}

/// What others made as it can be shown here: as what it says it is, or as its words.
pub(super) fn shown(said: Said) -> (Says, Option<(Page, String)>) {
    let plainly = said.plainly();
    let (says, page) = sides::says(said);
    if shared::fits(&says).is_ok() {
        return (says, page);
    }
    sides::says(plainly)
}

/// Whether it is shown as something else than it says it is.
pub(super) fn shown_plainly(said: &Said) -> bool {
    shared::fits(&sides::says(said.clone()).0).is_err()
}

/// The files of others a text shows by the addresses this Host serves them at.
pub(super) fn of_others(said: &Said) -> Vec<(String, String, String)> {
    let files = said.files().into_iter().filter_map(|file| match file {
        File::Through {
            org_id,
            artifact_id,
            media_id,
        } if !super::names::leads_nowhere(&media_id) => Some((org_id, artifact_id, media_id)),
        _ => None,
    });
    files.collect()
}
