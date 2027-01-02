//! A person's organizations on one computer: the fake server of each
//! (`tests/fake_org.py`), and [`People`] as the app drives it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use clarp_core::chat_key::{ChatKey, UserId};
use clarp_core::org_client::{OrgConnection, OrgKey};
use clarp_core::protocol::Message;
use clarp_engine::people::{Access, Membership, People, PeopleChange};
use clarp_net::org::{OrgEventSignal, OrgHttpClient};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::common::Host;

pub fn org(name: &str, extra: &[&str]) -> Host {
    Host::start_fixture(name, "fake_org.py", extra)
}

/// What the organization has of the chat with `user`.
pub fn on_server(org: &Host, user: &str) -> Vec<String> {
    let state = org.control_json("/__control/state", json!({}));
    let room = &state["rooms"][format!("room_alice_{user}")];
    room["messages"].as_array().into_iter().flatten().map(|row| row["body"].as_str().unwrap().to_owned()).collect()
}

pub fn say(org: &Host, from: &str, body: &str) {
    org.control("/__control/say", json!({"from": from, "body": body}));
}

pub fn connection(org: &Host, name: &str) -> OrgConnection {
    let word = name.trim_start_matches("org-");
    OrgConnection {
        base_url: org.base.clone(),
        access_token: format!("access-{word}-1"),
        refresh_token: format!("refresh-{word}-1"),
        org_name: name.into(),
        org_id: name.replace('-', "_"),
        user_id: "usr_alice".into(),
        role: "member".into(),
        device_id: "dev_desktop".into(),
        ..OrgConnection::default()
    }
}

/// Both ends of what the streams of the organizations tell.
type Signals = (Sender<(OrgKey, OrgEventSignal)>, Receiver<(OrgKey, OrgEventSignal)>);

pub struct Desk {
    pub people: People,
    pub changes: Vec<PeopleChange>,
    pub folder: PathBuf,
    memberships: Vec<OrgConnection>,
    /// Its sign-in is still being looked for.
    pub looking: bool,
    /// Those the window knows to have taken the person out.
    pub removed: Vec<OrgKey>,
    /// Those of which it knows that the sign-in is over for good.
    pub ended: Vec<OrgKey>,
    streams: HashMap<OrgKey, JoinHandle<()>>,
    signals: Signals,
    woken: Arc<(Mutex<bool>, Condvar)>,
    runtime: tokio::runtime::Runtime,
}

impl Desk {
    /// The app with what it saved in `folder`, and nobody signed in yet.
    pub fn new(folder: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let woken: Arc<(Mutex<bool>, Condvar)> = Arc::default();
        let signal = woken.clone();
        let people = People::new(runtime.handle().clone(), folder.to_owned(), move || {
            *signal.0.lock().unwrap() = true;
            signal.1.notify_all();
        });
        Self {
            people, changes: Vec::new(), folder: folder.to_owned(), memberships: Vec::new(), looking: false, removed: Vec::new(), ended: Vec::new(),
            streams: HashMap::new(), signals: channel(), woken, runtime,
        }
    }

    /// Signed in to one organization, whose folder is beside its log.
    pub fn at(org: &Host) -> Self {
        let mut desk = Self::new(&org.dir.join("people"));
        desk.join(connection(org, "org-alpha"));
        desk
    }

    pub fn join(&mut self, org: OrgConnection) -> OrgKey {
        let key = org.key();
        self.memberships.retain(|other| other.key() != key);
        self.memberships.push(org);
        self.tell();
        key
    }

    pub fn leave(&mut self, key: &OrgKey) {
        self.memberships.retain(|other| other.key() != *key);
        self.tell();
    }

    /// As the app does it: a client for each session, and one stream.
    pub fn tell(&mut self) {
        let memberships = self.memberships.iter().map(|org| Membership {
            access: match org.has_session() {
                _ if self.looking => Access::Soon,
                _ if self.removed.contains(&org.key()) => Access::Removed,
                _ if self.ended.contains(&org.key()) => Access::Ended,
                true => Access::Open(OrgHttpClient::from_connection(org)),
                false => Access::Missing,
            },
            connection: org.clone(),
        });
        self.people.set_memberships(memberships.collect());
        if self.looking {
            return;
        }
        let signed_in = |org: &OrgConnection| org.has_session() && !self.ended.contains(&org.key());
        self.streams.retain(|key, stream| {
            let stays = self.memberships.iter().any(|org| org.key() == *key && signed_in(org));
            if !stays {
                stream.abort();
            }
            stays
        });
        for org in self.memberships.iter().filter(|org| signed_in(org)) {
            let key = org.key();
            if self.streams.contains_key(&key) {
                continue;
            }
            let (tell, name, woken) = (self.signals.0.clone(), key.clone(), self.woken.clone());
            let stream = OrgHttpClient::from_connection(org).spawn_events_stream(
                self.runtime.handle(), org.org_id.clone(), Arc::default(), move |signal| {
                    let _ = tell.send((name.clone(), signal));
                    *woken.0.lock().unwrap() = true;
                    woken.1.notify_all();
                },
            );
            self.streams.insert(key, stream);
        }
    }

    pub fn chat(&self, user: &str) -> ChatKey {
        self.chat_in("org-alpha", user)
    }

    pub fn chat_in(&self, org: &str, user: &str) -> ChatKey {
        let found = self.memberships.iter().find(|found| found.org_name == org).expect("a member there");
        ChatKey::Teammate { org: found.key(), user: UserId::new(&format!("usr_{user}")).unwrap() }
    }

    pub fn pump(&mut self) {
        while let Ok((key, signal)) = self.signals.1.try_recv() {
            self.people.heard(&key, signal);
        }
        self.changes.extend(self.people.pump());
    }

    pub fn until(&mut self, what: &str, mut done: impl FnMut(&People) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            self.pump();
            if done(&self.people) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for: {what}");
            let (flag, condvar) = &*self.woken;
            let guard = flag.lock().unwrap();
            let (mut guard, _) = condvar.wait_timeout_while(guard, Duration::from_millis(100), |woken| !*woken).unwrap();
            *guard = false;
        }
    }

    pub fn settle(&mut self, duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.pump();
            std::thread::sleep(Duration::from_millis(20));
        }
        self.pump();
    }

    /// The app closes, and what it was writing is written.
    pub fn close(mut self) {
        for (_, stream) in self.streams.drain() {
            stream.abort();
        }
        self.people.flush();
    }

    /// The chat with `user`, opened and read.
    pub fn open(&mut self, user: &str) -> ChatKey {
        let chat = self.chat(user);
        self.people.open(&chat);
        let read = chat.clone();
        self.until("the chat is read", |people| people.conversation(&read).is_some_and(|chat| !chat.loading()));
        chat
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        for (_, stream) in self.streams.drain() {
            stream.abort();
        }
    }
}

pub fn rows<'a>(people: &'a People, chat: &ChatKey) -> &'a [Message] {
    people.conversation(chat).map_or(&[], |chat| chat.rows())
}

pub fn words(people: &People, chat: &ChatKey) -> Vec<String> {
    rows(people, chat).iter().map(|row| row.text.clone()).collect()
}

/// Everything the app wrote down below `folder`, names and contents.
pub fn everything_in(folder: &Path) -> String {
    let mut found = String::new();
    let Ok(entries) = std::fs::read_dir(folder) else { return found };
    for entry in entries.flatten() {
        let path = entry.path();
        found.push_str(&path.to_string_lossy());
        found.push('\n');
        if path.is_dir() {
            found.push_str(&everything_in(&path));
        } else {
            found.push_str(&String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()));
        }
        found.push('\n');
    }
    found
}

pub fn answered(org: &Host, method: &str, path: &str) -> Vec<Value> {
    org.requests(method, path).into_iter().filter(|row| row["away"] == false).collect()
}
