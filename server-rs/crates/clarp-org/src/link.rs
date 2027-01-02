//! Where an artifact of this computer is shared, and how far it and the organization's record of
//! it are apart.
//!
//! The organization's record is the one that counts: this computer shows a revision of it, and at
//! most one change of its own that is not there yet. How the two stand is one [`State`], so that
//! no link says two things at once.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::said::TakenOut;

/// The field of a written link that is only for this computer. What is told of a link leaves it
/// out.
pub const INTERNAL: &str = "kept";
/// The field in there that has what is told in the place of what stands in the row itself.
pub const SO: &str = "so";

/// What this member may do with it there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// It is theirs: they also say who can read it.
    #[default]
    Owner,
    Edit,
    View,
}

/// A change made here that the organization does not have yet. What it says is what is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    /// The revision it was made from.
    pub base_revision: u64,
    /// `human`, or `agent:<name>`.
    pub author: String,
    /// When the first change was made that is not there yet.
    pub since: i64,
}

/// A change made there that does not go together with the one that waits here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conflict {
    /// The revision the organization has.
    pub org_revision: u64,
    /// What both changed, each in its own way.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub places: Vec<String>,
}

/// The request that shares it for the first time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Begun {
    pub since: i64,
    /// Who is to read it.
    pub asked: Map<String, Value>,
    /// What went out without an answer that is known here. `None`: nothing did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<First>,
    /// Its owner took it back since. If it turns out to be there, it ends there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ends: bool,
    /// It was refused there, and not only for now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refused: bool,
}

/// A first version as it was sent. Where no answer came, what was made of it is known by its name
/// there. A server that takes none is asked for an artifact of this member's that says this and was
/// not there before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct First {
    /// What this computer calls it to the organization's server, which makes one of that name and no
    /// second. `None`: that server takes no names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The revision here that it says.
    pub number: u64,
    pub title: String,
    /// The digest of its text.
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    /// What this member had there before.
    pub known: Vec<String>,
}

/// How what is shown here and what the organization has stand to each other.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// They say the same.
    Live,
    /// A change made here is not there yet.
    Sending(Pending),
    /// A change made here and one made there do not go together. Both are kept, and a person says
    /// which of the two stands.
    Conflict(Pending, Conflict),
    /// It is to be shared, and is not known to be there.
    Beginning(Begun),
    /// Its owner ended that it is shared. `private`: nobody else can read it any more, and only
    /// the record there is still to be removed.
    Stopping { private: bool },
    /// This member cannot read it there any more.
    Revoked,
    /// An older Host wrote this link. What the two say was never compared.
    Uncompared { conflict: Option<u64> },
}

/// A file of it that the organization has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Upload {
    pub media_id: String,
    /// What was taken out of it on its way, where it is a text.
    pub taken_out: TakenOut,
}

/// Where an artifact is shared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "Row", into = "Row")]
pub struct OrgLink {
    pub org_id: String,
    /// Empty while it is on its way there for the first time.
    pub org_artifact_id: String,
    /// Whether a change made here is sent on its own.
    pub auto_push: bool,
    /// The revision there that what is shown here is made from.
    pub revision: u64,
    /// Where others had a part in that one: the last revision there that says no more than what
    /// the artifact's agent has of it. `0`: none does.
    pub own_revision: Option<u64>,
    pub role: Role,
    pub sharing_revision: u64,
    pub state: State,
    /// What the others do not see of what is shown here.
    pub taken_out: TakenOut,
    /// Why the organization could not be asked the last time, or what it refused, by its code.
    pub failed: Option<String>,
    /// The refusal of what waits that its owner was told of last, by its code.
    pub told_of: Option<String>,
    /// The owner shared it in person, and no agent on its own.
    pub by_owner: bool,
    /// The last revision here that says what the owner wrote where others wrote something else
    /// since, and could not see what stood there. In no version of theirs is it to be found.
    pub written_over: Option<u64>,
    /// The files of it the organization has, by the id each has here: none is sent twice.
    pub files: BTreeMap<String, Upload>,
}

impl OrgLink {
    /// One that is about to be shared.
    pub fn begun(org_id: &str, auto_push: bool, by_owner: bool, begun: Begun) -> Self {
        Self {
            org_id: org_id.to_owned(),
            org_artifact_id: String::new(),
            auto_push,
            revision: 0,
            own_revision: None,
            role: Role::Owner,
            sharing_revision: 0,
            state: State::Beginning(begun),
            taken_out: TakenOut::default(),
            failed: None,
            told_of: None,
            by_owner,
            written_over: None,
            files: BTreeMap::new(),
        }
    }

    /// What is shown here was changed here. The change waits on the revision it was made from,
    /// together with one that waits already.
    pub fn edited(&mut self, author: &str, now: i64) {
        match &mut self.state {
            State::Live => {
                self.state = State::Sending(Pending {
                    base_revision: self.revision,
                    author: author.to_owned(),
                    since: now,
                });
            }
            State::Sending(pending) | State::Conflict(pending, _) => {
                author.clone_into(&mut pending.author);
            }
            State::Beginning(_)
            | State::Stopping { .. }
            | State::Revoked
            | State::Uncompared { .. } => {}
        }
    }

    /// What waits here was made from this revision there, and not from what others made of it since.
    pub fn based_on(&mut self, revision: u64) {
        if let State::Sending(pending) | State::Conflict(pending, _) = &mut self.state {
            pending.base_revision = revision;
        }
    }

    /// A Host from before this one has written the artifact since, and left this link as it was. It
    /// keeps nothing of what others made: what stands in the artifact now was made from the last
    /// revision there that says no more than its agent has of it. `None`: there is nothing of that
    /// to be said of this one.
    pub fn left_behind(&self) -> Option<Self> {
        let conflict = match &self.state {
            State::Conflict(_, theirs) => Some(theirs.org_revision),
            State::Uncompared { conflict } => *conflict,
            _ => None,
        };
        let state = match &self.state {
            State::Beginning(_) | State::Revoked => return None,
            // Whoever wrote that one did not write down that something waits.
            State::Live => State::Uncompared { conflict },
            _ if self.own_revision.is_none() => return None,
            // That it ends is its owner's word, whatever it says by now.
            State::Stopping { private } => State::Stopping { private: *private },
            State::Sending(_) | State::Conflict(..) | State::Uncompared { .. } => {
                State::Uncompared { conflict }
            }
        };
        Some(Self {
            revision: self.own_revision.unwrap_or(self.revision),
            own_revision: None,
            state,
            ..self.clone()
        })
    }

    /// The same, where its artifact comes to another computer that has nothing else to go by. What it
    /// says there is compared with what the organization has before anything is sent: it may have
    /// been changed on the way. What the other computer called it to the server says nothing here:
    /// each has names of its own.
    pub fn comes_along(&self) -> Self {
        let state = match &self.state {
            State::Live | State::Sending(_) => State::Uncompared { conflict: None },
            State::Conflict(_, theirs) => State::Uncompared {
                conflict: Some(theirs.org_revision),
            },
            State::Beginning(begun) => {
                let mut begun = begun.clone();
                if let Some(sent) = &mut begun.sent {
                    sent.name = None;
                }
                State::Beginning(begun)
            }
            other => other.clone(),
        };
        Self {
            state,
            failed: None,
            ..self.clone()
        }
    }

    /// The organization has what was sent, as this revision. `since`: who has changed it here
    /// after that, where somebody has. Their change waits on that revision.
    pub fn accepted(&mut self, revision: u64, since: Option<&str>, now: i64) {
        self.taken(revision);
        if let Some(author) = since {
            self.edited(author, now);
        }
    }

    /// What was made there up to this revision is told here. What waits goes on top of it.
    pub fn follows(&mut self, revision: u64) {
        let state = std::mem::replace(&mut self.state, State::Live);
        let told_of = self.told_of.take();
        self.taken(revision);
        if let State::Sending(pending) | State::Conflict(pending, _) = state {
            self.state = State::Sending(Pending {
                base_revision: revision,
                ..pending
            });
            self.told_of = told_of;
        }
    }

    /// What is shown here is this revision there.
    pub fn taken(&mut self, revision: u64) {
        self.revision = revision;
        self.state = State::Live;
        self.failed = None;
        self.told_of = None;
    }

    /// What is shown here does not go together with what the organization has. It waits, also
    /// where it did not before: then it is by whoever wrote it, on the revision it was made from.
    pub fn conflicted(&mut self, author: &str, now: i64, theirs: Conflict) {
        self.failed = None;
        let state = std::mem::replace(&mut self.state, State::Live);
        let pending = match state {
            State::Sending(pending) | State::Conflict(pending, _) => pending,
            _ => Pending {
                base_revision: self.revision,
                author: author.to_owned(),
                since: now,
            },
        };
        self.state = State::Conflict(pending, theirs);
    }

    /// The change that waits, where one does.
    pub fn pending(&self) -> Option<&Pending> {
        match &self.state {
            State::Sending(pending) | State::Conflict(pending, _) => Some(pending),
            _ => None,
        }
    }

    /// Whether there is something to be done about it that this computer does by itself. Of one
    /// that could not be asked about the last time nobody knows how it stands, until it is.
    pub fn waits(&self) -> bool {
        match self.state {
            State::Live => self.failed.is_some(),
            State::Sending(_) => self.auto_push,
            State::Beginning(_) => !self.is_refused(),
            State::Stopping { .. } | State::Uncompared { .. } => true,
            State::Conflict(..) | State::Revoked => false,
        }
    }

    /// Whether it was refused when it was to be shared. It stays as it was wanted, and nothing of
    /// it goes out until somebody wants it anew.
    pub fn is_refused(&self) -> bool {
        matches!(&self.state, State::Beginning(begun) if begun.refused && !begun.ends)
    }

    /// Whether its owner has said that it is to be shared no more, and that is not through yet.
    pub fn is_ending(&self) -> bool {
        match &self.state {
            State::Stopping { .. } => true,
            State::Beginning(begun) => begun.ends,
            _ => false,
        }
    }

    /// Whether the organization has a record of it, or may have one.
    pub fn is_there(&self) -> bool {
        match &self.state {
            State::Revoked => false,
            State::Beginning(begun) => begun.sent.is_some(),
            _ => true,
        }
    }

    /// Whether others can still read it there, as far as is known.
    pub fn is_shared(&self) -> bool {
        self.state != State::Revoked && !self.is_closed()
    }

    /// Whether nobody else can read it there any more, and what is left of it there is still to be
    /// saved here and removed.
    pub fn is_closed(&self) -> bool {
        self.state == State::Stopping { private: true }
    }

    /// What anybody may be told of it. `null` once nobody else can read it there: what is still to
    /// be done about it then is this computer's alone.
    pub fn told(&self) -> Value {
        if self.is_closed() {
            return Value::Null;
        }
        let mut told = serde_json::to_value(self).unwrap_or_default();
        if let Some(fields) = told.as_object_mut()
            && let Some(mut kept) = fields.remove(INTERNAL)
            && let Value::Object(so) = kept[SO].take()
        {
            fields.extend(so);
        }
        told
    }

    /// The word the state is told by.
    fn word(&self) -> &'static str {
        match &self.state {
            State::Beginning(begun) if begun.ends => "stopping",
            State::Live if self.failed.is_some() => "unreachable",
            State::Live => "live",
            State::Sending(_) | State::Beginning(_) => "sending",
            State::Conflict(..) | State::Uncompared { conflict: Some(_) } => "conflict",
            State::Stopping { .. } => "stopping",
            State::Revoked => "revoked",
            State::Uncompared { conflict: None } => "unreachable",
        }
    }
}

/// A link as it is written down, and as it is told but for [`Kept`].
///
/// A Host from before this one reads it too, should its owner go back to that. It knows no state:
/// it sends what stands in the artifact's own fields, as it starts, on top of
/// `last_pushed_revision` and wherever `auto_push` says so. So these two say there what has it do
/// no harm, and [`Told`] has them as they are.
#[derive(Serialize, Deserialize)]
struct Row {
    org_id: String,
    org_artifact_id: String,
    /// `false` while it is on its way there for the first time and while its end is under way,
    /// whatever the owner chose before.
    auto_push: bool,
    #[serde(default)]
    revision: u64,
    /// The name `revision` had, which apps of before read. Where others had a part in that one it
    /// is an earlier one, so that the organization's server refuses what would be sent over theirs.
    #[serde(default)]
    last_pushed_revision: u64,
    #[serde(default)]
    role: Role,
    #[serde(default)]
    sharing_revision: u64,
    #[serde(default)]
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Pending>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conflict: Option<Conflict>,
    #[serde(default)]
    taken_out: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written_over: Option<u64>,
    /// As an older Host wrote it.
    #[serde(default, skip_serializing)]
    media: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept: Option<Kept>,
}

/// What is told of a link where its row says something else, for a Host from before this one.
#[derive(Serialize, Deserialize)]
struct Told {
    auto_push: bool,
    last_pushed_revision: u64,
}

/// What of a link only this computer reads.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// [`SO`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    so: Option<Told>,
    /// The two were never compared.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    uncompared: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    private: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    by_owner: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    told_of: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    begun: Option<Begun>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, UploadRow>,
}

#[derive(Serialize, Deserialize)]
struct UploadRow {
    media_id: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    taken_out: Value,
}

impl From<OrgLink> for Row {
    fn from(link: OrgLink) -> Self {
        let word = link.word().to_owned();
        let last_pushed_revision = link.own_revision.unwrap_or(link.revision);
        // Where nothing is there yet, such a Host has nowhere to send it, and would write over who
        // is to read it.
        let is_there = !matches!(link.state, State::Beginning(_));
        let auto_push = link.auto_push && is_there && !link.is_ending();
        let mut kept = Kept {
            by_owner: link.by_owner,
            told_of: link.told_of,
            ..Kept::default()
        };
        if auto_push != link.auto_push || last_pushed_revision != link.revision {
            kept.so = Some(Told {
                auto_push: link.auto_push,
                last_pushed_revision: link.revision,
            });
        }
        let (mut pending, mut conflict) = (None, None);
        match link.state {
            State::Live | State::Revoked => {}
            State::Sending(waits) => pending = Some(waits),
            State::Conflict(waits, theirs) => (pending, conflict) = (Some(waits), Some(theirs)),
            State::Beginning(begun) => kept.begun = Some(begun),
            State::Stopping { private } => kept.private = private,
            State::Uncompared { conflict: theirs } => {
                kept.uncompared = true;
                conflict = theirs.map(|org_revision| Conflict {
                    org_revision,
                    places: Vec::new(),
                });
            }
        }
        let files = link.files.into_iter().map(|(id, upload)| {
            let taken_out = match upload.taken_out.count {
                0 => Value::Null,
                _ => upload.taken_out.row(),
            };
            let media_id = upload.media_id;
            (
                id,
                UploadRow {
                    media_id,
                    taken_out,
                },
            )
        });
        kept.files = files.collect();
        Self {
            org_id: link.org_id,
            org_artifact_id: link.org_artifact_id,
            auto_push,
            revision: link.revision,
            last_pushed_revision,
            role: link.role,
            sharing_revision: link.sharing_revision,
            state: word,
            pending,
            conflict,
            taken_out: link.taken_out.row(),
            failed: link.failed,
            written_over: link.written_over,
            media: BTreeMap::new(),
            kept: Some(kept),
        }
    }
}

impl From<Row> for OrgLink {
    fn from(row: Row) -> Self {
        // An older Host wrote no state.
        let old = row.kept.is_none();
        let kept = row.kept.unwrap_or_default();
        let state = match (row.state.as_str(), row.pending, row.conflict) {
            _ if kept.begun.is_some() => State::Live,
            (_, _, conflict) if old || kept.uncompared => State::Uncompared {
                conflict: conflict.map(|conflict| conflict.org_revision),
            },
            ("stopping", ..) => State::Stopping {
                private: kept.private,
            },
            ("revoked", ..) => State::Revoked,
            (_, Some(pending), Some(conflict)) => State::Conflict(pending, conflict),
            (_, Some(pending), None) => State::Sending(pending),
            _ => State::Live,
        };
        let state = kept.begun.map_or(state, State::Beginning);
        let older = row.media.into_iter().map(|(id, media_id)| {
            let upload = Upload {
                media_id,
                taken_out: TakenOut::default(),
            };
            (id, upload)
        });
        let files = kept.files.into_iter().map(|(id, upload)| {
            let upload = Upload {
                media_id: upload.media_id,
                taken_out: TakenOut::read(&upload.taken_out),
            };
            (id, upload)
        });
        let (revision, own_revision) = match row.last_pushed_revision {
            last if old => (last, None),
            last => (row.revision, (last != row.revision).then_some(last)),
        };
        Self {
            org_id: row.org_id,
            org_artifact_id: row.org_artifact_id,
            auto_push: kept.so.map_or(row.auto_push, |so| so.auto_push),
            revision,
            own_revision,
            role: row.role,
            sharing_revision: row.sharing_revision,
            state,
            taken_out: TakenOut::read(&row.taken_out),
            failed: row.failed,
            told_of: kept.told_of,
            by_owner: kept.by_owner,
            written_over: row.written_over,
            files: older.chain(files).collect(),
        }
    }
}
