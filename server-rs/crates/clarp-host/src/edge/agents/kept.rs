//! The rows of a list of agents, kept as they were last told.
//!
//! An app reads the whole list again when one agent moves, and nearly every row of it is then
//! what it was. So each row is kept as its JSON, with what it was made from: its member's record
//! and view (the same `Arc`s, as either is replaced whole when anything in it changes) and what
//! is around it ([`RowAround`], worked out anew for each list and compared). A row is made again
//! only where one of the three is another one. Nothing here expires and nothing has to be told
//! of a change: what a row is made from is looked at each time.

use std::collections::BTreeMap;
use std::sync::{OnceLock, Weak};

use axum::body::Bytes;
use clarp_kernel::voice_profile::{HostView, Sharing, Spoken};

use super::super::*;
use super::AgentRowContext;
use super::around::{Before, Call, Pictures, RowAround};
use super::rows::agent_row_from;
use crate::faces::Shelf;

/// A row as an app is told it.
#[derive(Clone)]
pub(super) struct ToldRow {
    /// Where its member stands among all of the directory, the janitors last.
    place: usize,
    pub(super) json: Bytes,
    pub(super) digest: [u8; 32],
}

impl ToldRow {
    /// Whose row it is, in the directory it was told from.
    pub(super) fn agent_id<'a>(&self, directory: &'a Directory) -> &'a str {
        let mut members = directory.members.iter().chain(&directory.janitors);
        members
            .nth(self.place)
            .map_or("", |member| &member.record.agent_id)
    }
}

/// The Host's view every profile is resolved from, and what a list says of it at its head.
pub(super) struct Voices {
    view: HostView,
    head: OnceLock<(Value, String)>,
}

impl Voices {
    /// [`crate::profile::head`].
    pub(super) fn head(&self) -> &(Value, String) {
        self.head.get_or_init(|| crate::profile::head(&self.view))
    }
}

/// What parts of many rows are worked out from. A part is not worked out again while its
/// source is the same one.
#[derive(Clone)]
struct Sources {
    settings: Arc<BTreeMap<String, String>>,
    owners: Arc<toml::Table>,
    /// The pictures there are, where the context looks them up on a shelf.
    shelf: Option<Arc<Shelf>>,
    voices: Arc<Voices>,
}

struct KeptRow {
    member: Weak<Member>,
    view: Weak<crate::agent::View>,
    around: RowAround,
    sources: Arc<Sources>,
    told: ToldRow,
}

/// An agent's place in the list, whether or not its row was ever asked for.
struct Seat {
    agent_id: String,
    row: Option<KeptRow>,
}

/// The rows of every agent and janitor, in the directory's order. A list without the agents put
/// away leaves theirs as they were.
#[derive(Default)]
pub(in crate::edge) struct KeptRows {
    seats: Vec<Seat>,
    sources: Option<Arc<Sources>>,
}

/// Which rows are asked for, and what is known of all of them beside the context.
pub(super) struct Asked<'a> {
    pub(super) without_archived: bool,
    /// For a device paired with limited access ([`wire::WireAgentRow::limit`]).
    pub(super) limited: bool,
    pub(super) calls: &'a dyn Fn(&str) -> Call,
    /// The job of each janitor, by its id.
    pub(super) jobs: &'a BTreeMap<String, String>,
    /// How the making of a contact's picture goes, by the contact's name in small letters.
    pub(super) pictures_made: &'a HashMap<String, String>,
}

fn same_shelf(one: Option<&Arc<Shelf>>, other: Option<&Arc<Shelf>>) -> bool {
    matches!((one, other), (Some(one), Some(other)) if Arc::ptr_eq(one, other))
}

fn active(member: &Member) -> bool {
    member.record.archived_at_ms.is_none()
}

impl KeptRows {
    /// The rows asked for, in the directory's order, the voices they were told with, and how long
    /// all of them stay what they are by the clock alone.
    pub(super) fn told(
        &mut self,
        context: &AgentRowContext<'_>,
        owners: &Arc<toml::Table>,
        voices: HostView,
        asked: &Asked<'_>,
    ) -> Result<(Vec<ToldRow>, Arc<Voices>, i64), serde_json::Error> {
        let directory = context.directory;
        let now_ms = context.at.now_ms;
        self.seat(directory);
        let sources = self.sources_now(context, owners, voices);
        let members = || directory.members.iter().chain(&directory.janitors);
        let voiced = self.voiced(members(), &sources);
        let sharing = Sharing::of(members().zip(&voiced).filter_map(|(member, voice)| {
            let voice = voice.as_deref()?;
            Some((voice, member.record.is_janitor))
        }));
        let mut rows = Vec::with_capacity(self.seats.len());
        let mut ttl_ms = SNAPSHOT_TTL_QUIET_MS;
        for (place, (member, seat)) in members().zip(&mut self.seats).enumerate() {
            let record = &member.record;
            if asked.without_archived && !active(member) {
                continue;
            }
            let view = member.agent.view();
            let kept = seat
                .row
                .take()
                .filter(|kept| weak_arc_eq(&kept.member, member));
            let before = kept.as_ref().map(|kept| Before {
                around: &kept.around,
                view_stands: weak_arc_eq(&kept.view, &view),
                settings_stand: Arc::ptr_eq(&kept.sources.settings, &sources.settings),
                pictures_stand: same_shelf(kept.sources.shelf.as_ref(), sources.shelf.as_ref())
                    && Arc::ptr_eq(&kept.sources.owners, &sources.owners),
            });
            let call = if record.is_janitor {
                Call::CLASSIC
            } else {
                (asked.calls)(&record.session)
            };
            let around_now = |before: Option<&Before<'_>>, voice: Option<Arc<Spoken>>| {
                let mut around = RowAround::of(member, &view, context, call, before);
                if record.is_janitor {
                    let job = asked.jobs.get(&record.agent_id).map_or("", String::as_str);
                    around.pictures = Pictures::of_janitor(job, context);
                } else if !asked.pictures_made.is_empty()
                    && record.avatar.is_none()
                    && record.avatar_symbol.is_empty()
                {
                    let name = record.persona.to_lowercase();
                    around.picture_status = asked.pictures_made.get(&name).cloned();
                }
                around.voice = voice.map(|voice| {
                    let shared = sharing.others(&voice, record.is_janitor);
                    (voice, shared)
                });
                around
            };
            let row_now = |around: &RowAround| {
                let mut row = agent_row_from(member, &view, around);
                if asked.limited {
                    row.limit();
                }
                serde_json::to_vec(&row)
            };
            let around = around_now(before.as_ref(), voiced[place].clone());
            ttl_ms = ttl_ms.min(row_ttl_ms(
                member,
                around.snoozed_until,
                around.decisions.until_ms,
                around.availability.as_ref(),
                view.status.live.is_some(),
                now_ms,
            ));
            let same = kept
                .filter(|kept| weak_arc_eq(&kept.view, &view) && kept.around == around)
                .map(|kept| ToldRow { place, ..kept.told });
            let told = match same {
                Some(told) => {
                    // A debug build holds every kept row against one made of nothing kept.
                    #[cfg(debug_assertions)]
                    {
                        let voice = active(member).then(|| {
                            Arc::new(crate::profile::spoken(&sources.voices.view, member))
                        });
                        let mut anew = around_now(None, voice);
                        // The one thing not read from the context: it may have moved since.
                        anew.transit.clone_from(&around.transit);
                        let read = |json: &[u8]| serde_json::from_slice::<Value>(json);
                        assert_eq!(
                            read(&told.json)?,
                            read(&row_now(&anew)?)?,
                            "a kept row is not what it would be made now"
                        );
                    }
                    told
                }
                None => {
                    let json = row_now(&around)?;
                    ToldRow {
                        place,
                        digest: crate::delta::digest_bytes(&json),
                        json: json.into(),
                    }
                }
            };
            rows.push(told.clone());
            seat.row = Some(KeptRow {
                member: Arc::downgrade(member),
                view: Arc::downgrade(&view),
                around,
                sources: sources.clone(),
                told,
            });
        }
        Ok((rows, sources.voices.clone(), ttl_ms))
    }

    /// Gives every member of the directory its seat, and the row it had with it.
    fn seat(&mut self, directory: &Directory) {
        let ids = || {
            let members = directory.members.iter().chain(&directory.janitors);
            members.map(|member| &member.record.agent_id)
        };
        if self.seats.len() == directory.members.len() + directory.janitors.len()
            && self.seats.iter().map(|seat| &seat.agent_id).eq(ids())
        {
            return;
        }
        let mut known: HashMap<String, Option<KeptRow>> = std::mem::take(&mut self.seats)
            .into_iter()
            .map(|seat| (seat.agent_id, seat.row))
            .collect();
        self.seats = ids()
            .map(|id| Seat {
                agent_id: id.clone(),
                row: known.remove(id).flatten(),
            })
            .collect();
    }

    /// What the rows are worked out from now: each source the one kept, where it is the same.
    fn sources_now(
        &mut self,
        context: &AgentRowContext<'_>,
        owners: &Arc<toml::Table>,
        voices: HostView,
    ) -> Arc<Sources> {
        let settings = &context.directory.settings;
        let before = self.sources.as_deref();
        if let Some(before) = &self.sources
            && Arc::ptr_eq(&before.settings, settings)
            && before.owners == *owners
            && same_shelf(before.shelf.as_ref(), context.faces.shelf())
            && before.voices.view == voices
        {
            return before.clone();
        }
        let now = Arc::new(Sources {
            settings: settings.clone(),
            owners: match before {
                Some(before) if before.owners == *owners => before.owners.clone(),
                _ => owners.clone(),
            },
            shelf: context.faces.shelf().cloned(),
            voices: match before {
                Some(before) if before.voices.view == voices => before.voices.clone(),
                _ => Arc::new(Voices {
                    view: voices,
                    head: OnceLock::new(),
                }),
            },
        });
        self.sources = Some(now.clone());
        now
    }

    /// How each member sounds and is heard, by its place: none of one that is put away, which
    /// speaks to nobody.
    fn voiced<'a>(
        &self,
        members: impl Iterator<Item = &'a Arc<Member>>,
        sources: &Sources,
    ) -> Vec<Option<Arc<Spoken>>> {
        members
            .zip(&self.seats)
            .map(|(member, seat)| {
                if !active(member) {
                    return None;
                }
                let kept = seat.row.as_ref().filter(|kept| {
                    weak_arc_eq(&kept.member, member)
                        && Arc::ptr_eq(&kept.sources.voices, &sources.voices)
                });
                let known = kept.and_then(|kept| kept.around.voice.as_ref());
                Some(match known {
                    Some((voice, _)) => voice.clone(),
                    None => Arc::new(crate::profile::spoken(&sources.voices.view, member)),
                })
            })
            .collect()
    }

    /// Lets the rows live on in the answer they were told in ([`answer`]), which is kept anyway,
    /// so that they are not held twice.
    pub(super) fn settle(&mut self, rows: &[ToldRow], body: &Bytes) {
        let mut at = OPENING.len();
        for row in rows {
            let here = at..at + row.json.len();
            at = here.end + 1;
            let seat = self.seats.get_mut(row.place);
            // Another list may have been made since: its rows stay as they are.
            if let Some(kept) = seat.and_then(|seat| seat.row.as_mut())
                && std::ptr::eq(kept.told.json.as_ptr(), row.json.as_ptr())
                && kept.told.json.len() == row.json.len()
            {
                kept.told.json = body.slice(here);
            }
        }
    }
}

const OPENING: &[u8] = br#"{"agents":["#;

/// The answer with these rows as its `agents`, before the fields of `rest`, which is an object
/// that has some.
pub(super) fn answer(rows: &[&Bytes], rest: &[u8]) -> Vec<u8> {
    let length: usize = rows.iter().map(|row| row.len() + 1).sum();
    let mut body = Vec::with_capacity(OPENING.len() + length + rest.len() + 1);
    body.extend_from_slice(OPENING);
    for (nth, row) in rows.iter().enumerate() {
        if nth > 0 {
            body.push(b',');
        }
        body.extend_from_slice(row);
    }
    body.extend_from_slice(b"],");
    body.extend_from_slice(rest.strip_prefix(b"{").unwrap_or(rest));
    body
}

/// The tag of such an answer ([`crate::tagged::snapshot_tag`]), each row standing in it by its
/// digest: another row is another digest, and the rows need not be gone through again.
pub(super) fn tag(
    caller: &crate::tagged::Caller,
    rows: &[ToldRow],
    rest: &[u8],
) -> (String, crate::tagged::ExactDigest) {
    let mut stand_in = Vec::with_capacity(rows.len() * 32 + rest.len());
    for row in rows {
        stand_in.extend_from_slice(&row.digest);
    }
    stand_in.extend_from_slice(rest);
    crate::tagged::snapshot_tag(caller, &stand_in)
}
