//! What is still to be sent is written down, so that it outlives the app. A
//! disk can be full. Then nothing is taken from the person that would wait
//! here, and what is on its way already is written as soon as there is room.

use std::time::Duration;

use clarp_core::chat_key::UserId;
use clarp_core::org_client::OrgFailure;
use clarp_core::people::Outgoing;
use clarp_core::tr;

use super::{People, PeopleChange, disk};

const FIRST_REST: Duration = Duration::from_secs(2);
const LONGEST_REST: Duration = Duration::from_secs(60);

/// What is to be sent from one organization's chats, and could not be written.
#[derive(Default)]
pub(super) struct Unwritten {
    /// How long it waited before the last try. None while all of it is there.
    rest: Option<Duration>,
    /// That time is not over.
    waits: bool,
    /// The person knows.
    told: bool,
}

impl People {
    /// Writes down what changed.
    pub(super) fn save(&mut self) {
        for at in 0..self.orgs.len() {
            let back = self.back(at);
            let org = &mut self.orgs[at];
            if org.over {
                continue;
            }
            if org.ready && std::mem::take(&mut org.unsaved.list) {
                let text = org.to_save().to_json().to_string();
                if text != org.unsaved.written {
                    self.disk.write(org.place.list(), text.clone());
                    org.unsaved.written = text;
                }
            }
            if org.ready && !org.unwritten.waits && (org.unsaved.outbox || org.unsaved.attachments) {
                // What goes with a message is in both for a moment, and never
                // in neither.
                let outbox = std::mem::take(&mut org.unsaved.outbox).then(|| (org.place.outbox(), org.outbox.saved()));
                let attached = std::mem::take(&mut org.unsaved.attachments).then(|| (org.place.attached(), org.attachments.saved()));
                let failed = org.unwritten.rest.is_some();
                self.disk.run(move || {
                    let mut files = outbox.into_iter().chain(attached);
                    match files.try_for_each(|(path, saved)| disk::write(&path, saved.to_string().as_bytes(), true)) {
                        Ok(()) if failed => back.send(|people, at| people.orgs[at].unwritten = Unwritten::default()),
                        Ok(()) => {}
                        Err(error) => {
                            eprintln!("Teammates: what is to be sent was not saved: {error}");
                            back.send(Self::not_written);
                        }
                    }
                });
            }
            for user in std::mem::take(&mut org.unsaved.talks) {
                if let Some(open) = org.talks.get(&user) {
                    self.disk.write(org.place.talk(&user), open.saved().to_string());
                }
            }
        }
    }

    fn not_written(&mut self, at: usize) {
        let org = &mut self.orgs[at];
        (org.unsaved.outbox, org.unsaved.attachments) = (true, true);
        let rest = org.unwritten.rest.map_or(FIRST_REST, |last| (last * 2).min(LONGEST_REST));
        (org.unwritten.rest, org.unwritten.waits) = (Some(rest), true);
        let loses = !org.outbox.is_empty() || org.attachments.all().next().is_some();
        if loses && !std::mem::replace(&mut org.unwritten.told, true) {
            self.tell(PeopleChange::NotDone({
                // i18n: error banner: messages to teammates are on their way, and the disk of this computer is full
                tr!("This computer can’t save what is still to be sent. Free up some space, and keep Pod open until it’s sent.")
            }));
        }
        self.after(at, rest, |people, at| people.orgs[at].unwritten.waits = false);
    }

    /// Before the app closes: everything is taken in and written.
    pub fn flush(&mut self) {
        self.disk.flush();
        let changes = self.pump();
        self.changes = changes;
        // Once more now, however long it was to wait.
        for org in &mut self.orgs {
            org.unwritten.waits = false;
        }
        self.save();
        self.disk.flush();
    }

    /// Whether `message` outlives the app from now on. One that goes at once
    /// needs no disk for that. One that would wait here is written first: the
    /// person has it nowhere else once it is taken.
    pub(super) fn outlives(&mut self, at: usize, user: &UserId, message: &Outgoing) -> bool {
        let org = &self.orgs[at];
        // What was saved before is not read yet, and must not be written over.
        if org.answers() || !org.ready {
            return true;
        }
        let mut outbox = org.outbox.clone();
        outbox.push(user.clone(), message.clone());
        let written = disk::write_now(&org.place.outbox(), outbox.saved().to_string().as_bytes());
        if let Err(error) = &written {
            eprintln!("Teammates: a message was not saved, so it was not taken: {error}");
            self.tell(PeopleChange::NotDone(OrgFailure::not_kept().sentence()));
        }
        written.is_ok()
    }
}
