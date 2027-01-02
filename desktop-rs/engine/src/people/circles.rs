//! Who can read what the person's own computers share with an organization,
//! and who changed it at the same time. Its card says both, and the computer
//! that keeps it knows neither.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::{OrgFailure, OrgKey, OrgMember, Sharing};
use clarp_core::versions::Version;
use clarp_net::sharing::{OrganizationSharing, SharingSource};

use super::{Link, People, PeopleChange};
use crate::sharing::Place;

/// So many members are read at a time to count them.
const PAGE: usize = 200;

/// What is asked about an artifact, once for each state it has been in.
#[derive(Clone, Copy)]
enum Want {
    /// Who can read it, after so many changes of that.
    Readers(u64),
    /// Who made this version of it.
    Rival(u64),
}

#[derive(Default)]
pub(super) struct Circles {
    known: HashMap<String, Known>,
    /// What is to be asked, the next one last.
    due: Vec<(String, Want)>,
    asking: bool,
    members: Option<usize>,
    counting: bool,
    /// Whose name was asked for since the last connection.
    named: HashSet<UserId>,
}

#[derive(Default)]
struct Known {
    /// Which change it was asked for last.
    readers_at: Option<u64>,
    sharing: Option<Sharing>,
    rival_at: Option<u64>,
    rival: Option<Version>,
}

impl Circles {
    fn want(&mut self, id: String, want: Want) {
        let known = self.known.entry(id.clone()).or_default();
        let (asked, now) = match want {
            Want::Readers(now) => (&mut known.readers_at, now),
            Want::Rival(now) => (&mut known.rival_at, now),
        };
        if asked.is_none_or(|asked| asked < now) {
            *asked = Some(now);
            self.due.push((id, want));
        }
    }

    /// The person may not read it any more.
    pub fn end(&mut self, id: &str) {
        self.known.remove(id);
        self.due.retain(|(due, _)| due != id);
    }
}

impl People {
    /// Where the person is signed in.
    pub fn places(&self) -> Vec<Place> {
        let here = self.orgs.iter().filter(|org| org.client.is_some());
        here.map(|org| Place { org: org.key.clone(), me: org.me.clone() }).collect()
    }

    pub fn place(&self, org: &OrgKey) -> Option<Place> {
        self.places().into_iter().find(|place| place.org == *org)
    }

    /// Where it is decided who can read what only an organization has. None
    /// where nobody is signed in, where one cannot choose people yet, and for
    /// what this person may not read any more.
    pub fn sharing_source(&self, org: &OrgKey, id: &str) -> Option<Arc<dyn SharingSource>> {
        let at = self.at(org)?;
        let org = &self.orgs[at];
        let client = self.way_to(at).filter(|_| org.abilities.artifact_refs && !org.closed.contains(id))?;
        Some(Arc::new(OrganizationSharing::new(client, id)))
    }

    /// The cards of these artifacts say who can read them. Each has its name
    /// there, and the number of its last change of who can. That is asked once.
    pub fn look_at_sharing(&mut self, org: &OrgKey, artifacts: impl IntoIterator<Item = (String, u64)>) {
        let Some(at) = self.at(org) else { return };
        for (id, change) in artifacts {
            self.want(at, id, Want::Readers(change));
        }
        self.read_next_circle(at);
    }

    /// Who can read it, as far as anybody here was told last.
    pub fn sharing_of(&self, org: &OrgKey, id: &str) -> Option<Sharing> {
        let asked = self.orgs[self.at(org)?].circles.known.get(id).and_then(|known| known.sharing.clone());
        let shown = self.known_artifact(org, id).and_then(Sharing::of);
        shown.into_iter().chain(asked).max_by_key(|sharing| sharing.revision)
    }

    /// The person has just decided this. The organization tells only those
    /// whose access changed, so whoever shows the artifact reads it again.
    pub fn sharing_is(&mut self, org: &OrgKey, sharing: Sharing) {
        let Some(at) = self.at(org) else { return };
        let id = sharing.artifact_id.clone();
        let known = self.orgs[at].circles.known.entry(id.clone()).or_default();
        known.readers_at = known.readers_at.max(Some(sharing.revision));
        known.sharing = Some(sharing);
        self.artifact_told(at, &id);
        self.read_again(at, &id, None);
    }

    /// The card of an artifact says who made version `number` there.
    pub fn look_at_rival(&mut self, org: &OrgKey, id: &str, number: u64) {
        let Some(at) = self.at(org) else { return };
        self.want(at, id.to_owned(), Want::Rival(number));
        self.read_next_circle(at);
    }

    pub fn rival(&self, org: &OrgKey, id: &str, number: u64) -> Option<&Version> {
        let known = self.orgs[self.at(org)?].circles.known.get(id)?;
        known.rival.as_ref().filter(|version| version.number == number)
    }

    fn want(&mut self, at: usize, id: String, want: Want) {
        let org = &mut self.orgs[at];
        if !org.closed.contains(&id) {
            org.circles.want(id, want);
        }
    }

    /// What somebody in the organization is called, as far as it was heard.
    pub fn member_name(&self, org: &OrgKey, user: &UserId) -> Option<&str> {
        Some(self.orgs[self.at(org)?].name_of(user)).filter(|name| !name.is_empty())
    }

    /// The card of an artifact says whose it is. They are looked up once, and
    /// not while the organization is away.
    pub fn look_at_member(&mut self, org: &OrgKey, user: &UserId) {
        if self.member_name(org, user).is_none() {
            self.look_closer(org, user);
        }
    }

    /// The same where a name alone doesn't say who it is.
    pub fn look_closer(&mut self, org: &OrgKey, user: &UserId) {
        let Some(at) = self.at(org) else { return };
        let org = &mut self.orgs[at];
        let known = *user == org.me || org.members.contains_key(user);
        if !known && org.link == Link::Connected && org.circles.named.insert(user.clone()) {
            self.read_member(at, user);
        }
    }

    /// Everything that is known of somebody, if more is than their name.
    pub fn member(&self, org: &OrgKey, user: &UserId) -> Option<&OrgMember> {
        self.orgs[self.at(org)?].members.get(user)
    }

    /// The organization is there again.
    pub(super) fn circles_again(&mut self, at: usize) {
        self.orgs[at].circles.named.clear();
        self.read_next_circle(at);
    }

    /// One after the other, and none while the organization is away: the next
    /// connection goes on with them.
    pub(super) fn read_next_circle(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        if org.circles.asking || !org.listening || !org.told || !org.abilities.artifact_refs {
            return;
        }
        let Some((id, want)) = org.circles.due.pop() else { return };
        let asked = id.clone();
        let begun = match want {
            Want::Readers(_) => self.ask(at, |client| async move { client.artifact_sharing(&asked).await }, move |people, at, answer| {
                people.take_circle(at, id, want, answer, |known, sharing| {
                    // The person may have decided something else meanwhile.
                    if known.sharing.as_ref().is_none_or(|now| now.revision <= sharing.revision) {
                        known.sharing = Some(sharing);
                    }
                });
            }),
            Want::Rival(number) => {
                let me = org.me.clone();
                self.ask(at, |client| async move { client.who_made(&asked, number, &me).await }, move |people, at, answer| {
                    people.take_circle(at, id, want, answer, |known, version| known.rival = version);
                })
            }
        };
        self.orgs[at].circles.asking = begun;
    }

    fn take_circle<T>(&mut self, at: usize, id: String, want: Want, answer: Result<T, OrgFailure>, keep: fn(&mut Known, T)) {
        let circles = &mut self.orgs[at].circles;
        circles.asking = false;
        match answer {
            // It may have been closed to the person since.
            Ok(told) => {
                if let Some(known) = circles.known.get_mut(&id) {
                    keep(known, told);
                    self.artifact_told(at, &id);
                }
            }
            Err(failure) if failure.closes_artifact() => self.artifact_over(at, &id),
            Err(OrgFailure::Unreachable | OrgFailure::SignedOut) => return circles.due.push((id, want)),
            Err(_) => {}
        }
        self.read_next_circle(at);
    }

    /// Counts everybody whom an artifact can be opened to at once. What was
    /// counted before stands until then.
    pub fn count_members(&mut self, org: &OrgKey) {
        let Some(at) = self.at(org).filter(|at| !self.orgs[*at].circles.counting) else { return };
        let begun = self.ask(at, |client| async move {
            let (mut count, mut after) = (0, None::<String>);
            loop {
                let page = client.directory("", after.as_deref(), PAGE).await?;
                count += page.members.iter().filter(|member| member.person && member.active).count();
                if page.next.is_none() || page.next == after {
                    return Ok::<_, OrgFailure>(count);
                }
                after = page.next;
            }
        }, |people, at, answer| {
            let circles = &mut people.orgs[at].circles;
            circles.counting = false;
            if let Ok(count) = answer {
                circles.members = Some(count);
                people.tell(PeopleChange::Found);
            }
        });
        self.orgs[at].circles.counting = begun;
    }

    pub fn members_counted(&self, org: &OrgKey) -> Option<usize> {
        self.orgs[self.at(org)?].circles.members
    }
}
