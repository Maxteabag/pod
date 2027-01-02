//! What is held of an organization goes when the person's right to it does:
//! their sign-in is over for good, or they were taken out. Its chats go too
//! where this computer is not let in to them.

use std::collections::HashSet;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::OrgMember;
use clarp_core::people::Place;
use clarp_core::tr;

use super::calls::CallOver;
use super::chats::Open;
use super::{ALLOWED_YET, Link, Organization, People, PeopleChange, disk};

impl Organization {
    /// Nothing of it is here any more, and nothing comes before the person
    /// signs in again.
    pub fn is_over(&self) -> bool {
        self.over
    }

    /// Everybody of whom something is held, also when it is only what was
    /// written to them and never left.
    fn everybody(&self) -> HashSet<UserId> {
        let chats = self.chats.keys().chain(self.talks.keys());
        chats.chain(self.outbox.people()).chain(self.attachments.people()).cloned().collect()
    }

    /// Whether the person would miss something of it. A chat that is only open
    /// has nothing to miss.
    fn holds_any(&self) -> bool {
        let said = self.talks.values().any(|open| !open.talk.conversation().rows().is_empty());
        said || !self.chats.is_empty() || self.outbox.people().next().is_some() || self.attachments.people().next().is_some()
    }
}

impl People {
    /// The person's right to it is gone, for the reason `link` gives. A chat
    /// that is open stays open, with nothing in it.
    pub(super) fn end(&mut self, at: usize, link: Link) {
        self.calls_end_in(at, if link == Link::Removed { CallOver::Removed } else { CallOver::SignedOut });
        if !self.orgs[at].over {
            self.empty(at, link);
        }
        // Only signing in again ends "Removed".
        if link == Link::Removed || self.orgs[at].link != Link::Removed {
            self.orgs[at].set_link(link);
        }
        self.tell(PeopleChange::Account);
        self.tell(PeopleChange::Chats);
    }

    /// Begins anew with it under another number, so that whatever is still on
    /// its way here finds nobody.
    fn empty(&mut self, at: usize, link: Link) {
        self.runs += 1;
        let old = &self.orgs[at];
        let mut new = Organization::new(old.key.clone(), old.me.clone(), self.runs, &self.root);
        (new.name, new.color, new.link, new.since) = (old.name.clone(), old.color, old.link, old.since);
        (new.over, new.ready) = (true, true);
        for user in old.talks.keys() {
            new.talks.insert(user.clone(), Open::empty(old.me.clone()));
            // Whose chat it was stands over it for as long as it is open.
            let name = old.name_of(user).to_owned();
            new.members.insert(user.clone(), OrgMember { name, active: true, ..OrgMember::nobody(user.clone()) });
        }
        let mut old = std::mem::replace(&mut self.orgs[at], new);
        old.close_files();
        let folder = old.place.folder().to_owned();
        let held = old.holds_any() || !old.ready && folder.exists();
        self.disk.remove(folder);
        self.calls_renumber(old.run, self.runs);
        self.calls_follow();
        self.forget_answers();
        for user in old.talks.keys() {
            let chat = old.chat_with(user);
            self.tell(PeopleChange::Conversation(chat.clone()));
            self.tell(PeopleChange::Attached(chat.clone()));
            self.tell(PeopleChange::Person(chat));
        }
        for id in old.opened.keys() {
            self.artifact_told(at, id);
        }
        if held {
            self.say_gone(&old.name, link);
        }
        self.tell(PeopleChange::Closed(old.key, None));
    }

    fn say_gone(&mut self, name: &str, link: Link) {
        self.tell(PeopleChange::NotDone(if link == Link::Removed {
            // i18n: error banner: an organization has taken the person out, and what this computer kept of it is gone; {} is its name
            tr!("You don’t belong to {} any more. Your chats and drafts there were removed from this computer.", name)
        } else {
            // i18n: error banner: the person's sign-in in an organization was ended on another device, or has run out; {} is its name
            tr!("You were signed out of {}. Your chats and drafts there were removed from this computer.", name)
        }));
    }

    /// This computer may not read chats of people until it is allowed to, and
    /// keeps none.
    pub(super) fn must_wait(&mut self, at: usize) {
        if !std::mem::replace(&mut self.orgs[at].waits, true) {
            self.forget_chats(at);
            self.tell(PeopleChange::Account);
        }
        if !std::mem::replace(&mut self.orgs[at].asks_later, true) {
            self.after(at, ALLOWED_YET, |people, at| {
                people.orgs[at].asks_later = false;
                if people.orgs[at].waits {
                    people.read_my_devices(at);
                    people.read_list(at);
                }
            });
        }
    }

    /// What is here of them is from a sign-in before this one.
    pub(super) fn forget_chats(&mut self, at: usize) {
        let org = &self.orgs[at];
        let (key, name, folder) = (org.key.clone(), org.name.clone(), org.place.folder().to_owned());
        if org.holds_any() {
            self.say_gone(&name, Link::SignedOut);
        }
        for user in self.orgs[at].everybody() {
            self.forget_chat(at, &user);
        }
        // There may be some that the list did not have any more.
        self.disk.run(move || disk::remove_all(&folder, Place::TALKS, &[]));
        self.forget_answers();
        self.tell(PeopleChange::Closed(key, None));
    }
}
