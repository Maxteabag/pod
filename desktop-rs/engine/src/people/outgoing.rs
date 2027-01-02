//! What is written to teammates: kept until it arrives, sent in order, and
//! each step of it done once.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::mention;
use clarp_core::org_client::{DirectPost, OrgFailure, Turn};
use clarp_core::people::{Outgoing, OutgoingFile};
use clarp_net::org_people::Sent;

use super::{Organization, People, PeopleChange, Remote, disk, now_ms};

/// The most bytes a file can have that this organization takes.
pub(super) fn most(org: &Organization) -> u64 {
    org.abilities.media_bytes.unwrap_or(50 << 20)
}

const FIRST_REST: Duration = Duration::from_secs(1);
const LONGEST_REST: Duration = Duration::from_secs(60);

/// A file on this computer that goes with a message.
pub struct NewFile {
    pub path: PathBuf,
    pub name: String,
    pub content_type: String,
}

/// How this computer's copy of a file comes to be: at this path, with no more
/// bytes than this.
type Make = Box<dyn Fn(&Path, u64) -> Result<(), OrgFailure> + Send>;

/// A file of a message.
struct Making {
    name: String,
    content_type: String,
    make: Make,
}

#[derive(Default)]
pub(super) struct Going {
    /// Messages whose files are still being copied.
    copying: HashSet<String>,
    /// Those something is on its way to. The next message waits for it.
    busy: HashSet<UserId>,
    /// Those the last try did not reach, until the next one.
    resting: HashSet<UserId>,
    rests: HashMap<UserId, Duration>,
    /// Bytes of a message's file that are there, and of how many.
    progress: HashMap<String, (u64, u64)>,
    /// Files of a message that could not be made, and how they are, for when
    /// the person wants it sent once more. What was said aloud is only here.
    unmade: HashMap<String, Vec<(Make, PathBuf)>>,
}

impl Going {
    /// Nothing becomes of this message any more.
    pub fn forget(&mut self, client_id: &str) {
        self.unmade.remove(client_id);
    }
}

impl People {
    /// Sends `text` with these files, now or when the organization can be
    /// reached. False when it cannot be sent, or would be lost with the app
    /// while it waits, so that it stays with the person.
    pub fn send(&mut self, chat: &ChatKey, text: &str, files: Vec<NewFile>) -> bool {
        let files = files.into_iter().map(|file| {
            let from = file.path;
            Making { name: file.name, content_type: file.content_type, make: Box::new(move |to, most| disk::copy(&from, to, most)) }
        });
        self.send_with(chat, text, files.collect(), false)
    }

    /// Sends what was recorded as a message of its own. What is written to
    /// the person and waits with it stays there. It is taken also where it
    /// cannot be written down: there is nowhere else for it to stay.
    pub fn send_recording(&mut self, chat: &ChatKey, name: &str, content_type: &str, bytes: Vec<u8>) -> bool {
        let make = Box::new(move |to: &Path, most| disk::keep(to, &bytes, most));
        self.send_with(chat, "", vec![Making { name: name.into(), content_type: content_type.into(), make }], true)
    }

    fn send_with(&mut self, chat: &ChatKey, text: &str, files: Vec<Making>, only_here: bool) -> bool {
        let Some((at, user)) = self.find(chat) else { return false };
        let org = &self.orgs[at];
        if text.trim().is_empty() && files.is_empty() || !org.takes_messages_to(&user) {
            return false;
        }
        let (making, files): (Vec<_>, Vec<_>) = files.into_iter().map(|file| {
            let path = org.place.file(&uuid::Uuid::new_v4().to_string());
            let sent = OutgoingFile {
                path: path.to_string_lossy().into_owned(), name: file.name, content_type: file.content_type, ..OutgoingFile::default()
            };
            ((file.make, path), sent)
        }).unzip();
        let message = self.written(text, files);
        if !only_here && !self.outlives(at, &user, &message) {
            return false;
        }
        self.put_out(at, &user, &message);
        self.make_files(at, user, message.client_id, making);
        self.send_due(at);
        true
    }

    /// Sends what is written to somebody with the files that wait with it.
    /// False while it cannot go, so that all of it stays with the person.
    pub fn send_draft(&mut self, chat: &ChatKey, text: &str) -> bool {
        let Some((at, user)) = self.find(chat).filter(|_| self.can_send(chat, text)) else { return false };
        let files = self.orgs[at].attachments.to(&user).cloned().map(|file| OutgoingFile {
            path: file.path, name: file.name, content_type: file.content_type, ..OutgoingFile::default()
        });
        let message = self.written(text, files.collect());
        if !self.outlives(at, &user, &message) {
            return false;
        }
        let org = &mut self.orgs[at];
        if !org.attachments.take(&user).is_empty() {
            org.unsaved.attachments = true;
            self.tell(PeopleChange::Attached(chat.clone()));
        }
        self.put_out(at, &user, &message);
        self.send_due(at);
        true
    }

    /// The message with these words and files, from whoever acts now.
    fn written(&self, text: &str, files: Vec<OutgoingFile>) -> Outgoing {
        let text = text.trim();
        let names = || files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>().join(", ");
        Outgoing {
            // A message has words. A file that comes without any has its name.
            text: if text.is_empty() { names() } else { text.to_owned() },
            files,
            client_id: uuid::Uuid::new_v4().to_string(),
            at_ms: now_ms(),
            written_by: self.acting.as_ref().and_then(Remote::agent).map(str::to_owned),
            turn: self.acting.as_ref().map(Remote::turn).unwrap_or_default(),
            ..Outgoing::default()
        }
    }

    /// Puts a message where it waits for its turn, and shows it.
    fn put_out(&mut self, at: usize, user: &UserId, message: &Outgoing) {
        let org = &mut self.orgs[at];
        if let Some(open) = org.talks.get_mut(user).filter(|open| open.restored) {
            open.talk.write(message);
        }
        org.outbox.push(user.clone(), message.clone());
        org.unsaved.outbox = true;
        let chat = org.chat_with(user);
        self.talk_changed(at, user, false);
        self.tell(PeopleChange::Chats);
        // Whoever writes has read what stands above it. An agent is not them.
        if message.written_by.is_none() {
            self.seen(&chat);
        }
    }

    /// A file is sent as it was when it was attached, whatever happens to it.
    fn make_files(&mut self, at: usize, user: UserId, client_id: String, files: Vec<(Make, PathBuf)>) {
        if files.is_empty() {
            return;
        }
        let org = &mut self.orgs[at];
        org.out.copying.insert(client_id.clone());
        let (most, back) = (most(org), self.back(at));
        self.disk.run(move || {
            let made = files.iter().try_for_each(|(make, to)| make(to, most));
            back.send(move |people, at| {
                let org = &mut people.orgs[at];
                org.out.copying.remove(&client_id);
                let Err(failure) = made else { return people.send_due(at) };
                if org.outbox.find(&client_id).is_some() {
                    org.out.unmade.insert(client_id.clone(), files);
                }
                people.refuse(at, &user, &client_id, &failure);
            });
        });
    }

    /// The connection is there again: nothing rests any longer.
    pub(super) fn send_at_once(&mut self, at: usize) {
        self.orgs[at].out.resting.clear();
        self.send_due(at);
    }

    pub(super) fn send_due(&mut self, at: usize) {
        if !self.orgs[at].answers() {
            return;
        }
        for (user, message) in self.orgs[at].outbox.due() {
            let out = &mut self.orgs[at].out;
            if out.copying.contains(&message.client_id) || out.resting.contains(&user) || !out.busy.insert(user.clone()) {
                continue;
            }
            self.step(at, user, message);
        }
    }

    /// A message goes as from whoever wrote it. It may have waited, and
    /// somebody else does something by now.
    fn step(&mut self, at: usize, user: UserId, message: Outgoing) {
        let writer = message.written_by.clone().map(|agent| Remote::Agent(agent, message.turn));
        let before = self.acts_for(writer);
        self.next_step(at, user, message);
        self.acts_for(before);
    }

    /// The next thing to be done for a message: the chat, each file's bytes,
    /// each file's artifact, and then the message itself.
    fn next_step(&mut self, at: usize, user: UserId, message: Outgoing) {
        let org = &mut self.orgs[at];
        let id = message.client_id;
        let Some(chat) = org.chats.get(&user).map(|known| &known.chat) else {
            let peer = user.clone();
            self.ask(at, |client| async move { client.open_direct(&peer).await }, move |people, at, answer| {
                let answer = answer.map(|chat| people.chat_began(at, chat));
                people.stepped(at, &user, &id, answer);
            });
            return;
        };
        let room = chat.room.clone();
        if let Some((number, file)) = message.files.iter().cloned().enumerate().find(|(_, file)| file.artifact_id.is_none()) {
            let Some(media) = file.media_id else {
                let Ok(size) = std::fs::metadata(&file.path).map(|known| known.len()) else {
                    self.orgs[at].out.busy.remove(&user);
                    return self.refuse(at, &user, &id, &OrgFailure::no_file());
                };
                let sent = self.progress_of(at, &user, &id, size);
                self.ask(at, |client| async move {
                    client.upload_direct_file(&room, &file.content_type, file.path.as_ref(), sent).await
                }, move |people, at, answer| {
                    let answer = answer.map(|media| people.with_file(at, &id, number, |file| file.media_id = Some(media)));
                    people.stepped(at, &user, &id, answer);
                });
                return;
            };
            self.ask(at, |client| async move { client.publish_direct_file(&room, &file.name, &media).await }, move |people, at, answer| {
                let answer = answer.map(|artifact| people.with_file(at, &id, number, |file| file.artifact_id = Some(artifact)));
                people.stepped(at, &user, &id, answer);
            });
            return;
        }
        // Whoever sits there now is asked, not who did when it was written.
        let here: Vec<&str> = chat.agents().map(|seat| seat.agent.as_str()).collect();
        let agents: Vec<String> = mention::named(&message.text, &here).into_iter().map(str::to_owned).collect();
        // It may arrive although its answer does not.
        if let Some(waiting) = org.outbox.find(&id) {
            waiting.tried = true;
            org.unsaved.outbox = true;
        }
        if let Some(open) = org.talks.get_mut(&user).filter(|open| open.restored) {
            open.talk.sending(&id);
        }
        let artifacts: Vec<String> = message.files.into_iter().filter_map(|file| file.artifact_id).collect();
        let (text, name, writer) = (message.text, id.clone(), message.written_by);
        self.ask(at, |client| async move {
            let post = DirectPost { body: &text, agents: &agents, artifacts: &artifacts, client_id: &name, written_by: writer.as_deref() };
            client.post_direct(&room, &post).await
        }, move |people, at, answer| {
            let answer = answer.map(|message| {
                people.take_away(at, &id);
                people.arrived(at, &user, &id, message);
            });
            people.stepped(at, &user, &id, answer);
        });
    }

    fn stepped(&mut self, at: usize, user: &UserId, client_id: &str, answer: Result<(), OrgFailure>) {
        let out = &mut self.orgs[at].out;
        out.busy.remove(user);
        out.progress.remove(client_id);
        match answer {
            Ok(()) => {
                out.rests.remove(user);
                self.send_due(at);
            }
            Err(failure) if failure.passes() => {
                let rest = out.rests.get(user).map_or(FIRST_REST, |last| (*last * 2).min(LONGEST_REST));
                out.rests.insert(user.clone(), rest);
                out.resting.insert(user.clone());
                let user = user.clone();
                self.after(at, rest, move |people, at| {
                    people.orgs[at].out.resting.remove(&user);
                    people.send_due(at);
                });
            }
            // It waits for the person to sign in, or to allow this computer.
            Err(failure) if failure == OrgFailure::SignedOut || failure.is("device_not_approved") => {}
            Err(failure) => self.refuse(at, user, client_id, &failure),
        }
    }

    /// The person has to say what happens to it. It holds back no other.
    fn refuse(&mut self, at: usize, user: &UserId, client_id: &str, failure: &OrgFailure) {
        let (org, reason) = (&mut self.orgs[at], failure.sentence());
        if let Some(message) = org.outbox.find(client_id) {
            message.failure = Some(reason.clone());
            message.tried = false;
            org.unsaved.outbox = true;
        }
        if let Some(open) = org.talks.get_mut(user) {
            open.talk.failed(client_id, &reason);
        }
        self.talk_changed(at, user, false);
        self.tell(PeopleChange::Chats);
        if failure.closes_chat() || failure.is("peer_inactive") {
            self.read_list(at);
        }
        self.send_due(at);
    }

    /// Sends a refused message once more.
    pub fn retry(&mut self, chat: &ChatKey, row: &str) {
        let Some((at, user)) = self.find(chat) else { return };
        let org = &mut self.orgs[at];
        let Some(client_id) = org.talks.get_mut(&user).and_then(|open| open.talk.again(row)) else { return };
        if let Some(message) = org.outbox.find(&client_id) {
            message.failure = None;
            // Whoever wrote it, it is sent for the one who wants it now.
            message.turn = self.acting.as_ref().map_or(Turn::Owner, Remote::turn);
            org.unsaved.outbox = true;
        }
        let unmade = org.out.unmade.remove(&client_id).unwrap_or_default();
        self.talk_changed(at, &user, false);
        self.tell(PeopleChange::Chats);
        self.make_files(at, user, client_id, unmade);
        self.send_due(at);
    }

    /// Gives a refused message up.
    pub fn discard(&mut self, chat: &ChatKey, row: &str) {
        let Some((at, user)) = self.find(chat) else { return };
        let Some(client_id) = self.orgs[at].talks.get_mut(&user).and_then(|open| open.talk.drop_failed(row)) else { return };
        self.take_away(at, &client_id);
        self.talk_changed(at, &user, false);
        self.tell(PeopleChange::Chats);
    }

    /// How many bytes of the file that is on its way with this message are
    /// there, and of how many.
    pub fn progress(&self, chat: &ChatKey, row: &str) -> Option<(u64, u64)> {
        let (at, _) = self.find(chat)?;
        self.orgs[at].out.progress.get(row.strip_prefix("u-")?).copied()
    }

    fn take_away(&mut self, at: usize, client_id: &str) {
        let org = &mut self.orgs[at];
        org.unsaved.outbox = true;
        org.out.forget(client_id);
        if let Some(message) = org.outbox.remove(client_id) {
            self.remove_files(message.files.into_iter().map(|file| file.path));
        }
    }

    fn with_file(&mut self, at: usize, client_id: &str, number: usize, done: impl FnOnce(&mut OutgoingFile)) {
        let org = &mut self.orgs[at];
        if let Some(file) = org.outbox.find(client_id).and_then(|message| message.files.get_mut(number)) {
            done(file);
            org.unsaved.outbox = true;
        }
    }

    fn progress_of(&self, at: usize, user: &UserId, client_id: &str, size: u64) -> Sent {
        let (user, client_id) = (user.clone(), client_id.to_owned());
        self.told_in_steps(at, size, move |people, at, sent| {
            people.orgs[at].out.progress.insert(client_id.clone(), (sent, size));
            people.tell(PeopleChange::Conversation(people.orgs[at].chat_with(&user)));
        })
    }

    /// Hears of every piece of a file, and tells of every fiftieth part of it.
    pub(super) fn told_in_steps(&self, at: usize, size: u64, tell: impl Fn(&mut Self, usize, u64) + Send + Sync + 'static) -> Sent {
        let (back, told, tell) = (self.back(at), AtomicU64::new(0), Arc::new(tell));
        Arc::new(move |sent| {
            if sent == size || sent >= told.load(Ordering::Relaxed) + size / 50 {
                told.store(sent, Ordering::Relaxed);
                let tell = tell.clone();
                back.send(move |people, at| tell(people, at, sent));
            }
        })
    }
}
