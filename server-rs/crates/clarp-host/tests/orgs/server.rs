//! A stand-in for an organization's server, on a port of this computer's loopback. It answers what
//! the real one answers, with nobody real in it. It keeps everything it is sent, so that a test
//! can see what left a computer.
#![allow(dead_code)]

#[path = "server_routes.rs"]
mod routes;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::http::StatusCode;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::{Map, Value, json};
use tokio::sync::watch;

pub struct OrgServer {
    pub org_id: String,
    pub url: String,
    world: Arc<World>,
    runtime: Option<tokio::runtime::Runtime>,
}

struct World {
    state: Mutex<State>,
    /// Counts what the streams have to look at again for.
    news: watch::Sender<u64>,
}

/// Somebody who belongs to the organization.
#[derive(Clone)]
struct Person {
    id: String,
    name: String,
    email: String,
    role: String,
    groups: Vec<String>,
}

#[derive(Clone)]
struct Invitation {
    person: Person,
    rooms: Vec<String>,
}

/// A computer or an app that somebody signed in on.
#[derive(Clone)]
struct SignIn {
    person: String,
    device: String,
}

#[derive(Default)]
struct Room {
    name: String,
    kind: String,
    group: Option<String>,
    max_hops: u64,
    stopped: bool,
    members: BTreeSet<String>,
    guests: BTreeSet<String>,
}

/// What a room's streams are told.
#[derive(Clone)]
struct Told {
    room: String,
    name: &'static str,
    id: u64,
    data: Value,
}

struct State {
    org_id: String,
    name: String,
    key: Ed25519KeyPair,
    people: BTreeMap<String, Person>,
    invitations: HashMap<String, Invitation>,
    access: HashMap<String, SignIn>,
    refresh: HashMap<String, SignIn>,
    /// Computers that ask to be a Host: their user code, and who approved them.
    asking: HashMap<String, (String, Option<SignIn>)>,
    hosts: HashMap<String, SignIn>,
    policy: Map<String, Value>,
    rooms: BTreeMap<String, Room>,
    log: Vec<Told>,
    seq: u64,
    /// Every revision of each artifact, the oldest first.
    artifacts: BTreeMap<String, Vec<Value>>,
    media: BTreeMap<String, (String, Vec<u8>)>,
    received: Vec<Received>,
    away: bool,
    /// The address whose requests wait until they are let through.
    held: Option<String>,
    /// It is from before a room could be read from its end.
    older: bool,
    /// Grows when every open stream is to end.
    cut: u64,
}

/// One request, as it came.
#[derive(Clone, Debug)]
pub struct Received {
    pub method: String,
    pub path: String,
    /// Who was signed in, where anybody was.
    pub by: String,
    pub body: String,
}

/// Why something was not done, as the real server words it.
struct Refused(StatusCode, Value);

fn refused(status: u16, code: &str) -> Refused {
    let status = StatusCode::from_u16(status).unwrap();
    let message = format!("refused: {code}");
    Refused(status, json!({ "error": code, "message": message }))
}

fn random(prefix: &str) -> String {
    let mut bytes = [0; 16];
    SystemRandom::new().fill(&mut bytes).unwrap();
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}{hex}")
}

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    i64::try_from(since.unwrap().as_millis()).unwrap()
}

/// The JSON that is signed: compact, with the keys of every object in order.
fn canonical(value: &Value) -> String {
    match value {
        Value::Object(fields) => {
            let sorted: BTreeMap<&String, &Value> = fields.iter().collect();
            let fields = sorted
                .into_iter()
                .map(|(key, value)| format!("{}:{}", Value::String(key.clone()), canonical(value)));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

fn base64(bytes: &[u8]) -> String {
    clarp_org::encode_base64(bytes)
}

/// What somebody says in a room.
#[derive(Default)]
pub struct Says<'a> {
    pub person: &'a str,
    /// The name of their agent, where that writes and not they themselves.
    pub agent: Option<&'a str>,
    pub body: &'a str,
    pub mentions: &'a [&'a str],
    pub hop_count: u64,
}

impl OrgServer {
    /// An organization with its owner, `usr-owner`, and nobody else in it.
    pub fn start(org_id: &str) -> Self {
        let random = SystemRandom::new();
        let key = Ed25519KeyPair::generate_pkcs8(&random).unwrap();
        let state = State {
            org_id: org_id.to_owned(),
            name: org_id.replace("org-", "Organization "),
            key: Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap(),
            people: BTreeMap::new(),
            invitations: HashMap::new(),
            access: HashMap::new(),
            refresh: HashMap::new(),
            asking: HashMap::new(),
            hosts: HashMap::new(),
            policy: first_policy(org_id),
            rooms: BTreeMap::new(),
            log: Vec::new(),
            seq: 0,
            artifacts: BTreeMap::new(),
            media: BTreeMap::new(),
            received: Vec::new(),
            away: false,
            held: None,
            older: false,
            cut: 0,
        };
        let world = Arc::new(World {
            state: Mutex::new(state),
            news: watch::channel(0).0,
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let served = routes::served(world.clone());
        runtime.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, served).await.unwrap();
        });
        let server = Self {
            org_id: org_id.to_owned(),
            url,
            world,
            runtime: Some(runtime),
        };
        server.person("owner", "owner");
        server
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.world.state()
    }

    fn told(&self) {
        self.world.told();
    }

    // ---- who belongs to it -----------------------------------------------------------------------

    /// Has somebody belong to it: `alice` is `usr-alice`, and is called Alice.
    pub fn person(&self, who: &str, role: &str) -> String {
        let person = named(who, role, &[]);
        let id = person.id.clone();
        self.state().people.insert(id.clone(), person);
        id
    }

    /// Has this person go by another name, as anybody may.
    pub fn called(&self, person: &str, name: &str) {
        let mut state = self.state();
        name.clone_into(&mut state.people.get_mut(person).unwrap().name);
    }

    pub fn in_group(&self, person: &str, group: &str) {
        let mut state = self.state();
        let person = state.people.get_mut(person).unwrap();
        person.groups.push(group.to_owned());
    }

    /// A sign-in of this person's that can be renewed: what joins a computer of theirs.
    pub fn sign_in(&self, person: &str) -> String {
        let session = self.state().session(person);
        session["refresh_token"].as_str().unwrap().to_owned()
    }

    /// Takes back every sign-in of this person's.
    pub fn sign_out(&self, person: &str) {
        let mut state = self.state();
        state.access.retain(|_, who| who.person != person);
        state.refresh.retain(|_, who| who.person != person);
        state.hosts.retain(|_, who| who.person != person);
    }

    /// An invitation's link, for somebody who does not belong to it yet.
    pub fn invitation(&self, who: &str, rooms: &[&str]) -> String {
        let mut state = self.state();
        let rooms = rooms.iter().map(ToString::to_string).collect();
        let person = named(who, "member", &[]);
        let made = state.invited(Invitation { person, rooms });
        format!("{}&url={}", made["join_url"].as_str().unwrap(), self.url)
    }

    // ---- its policy --------------------------------------------------------------------------------

    /// Changes the policy, which is a new revision then.
    pub fn policy(&self, change: impl FnOnce(&mut Map<String, Value>)) {
        let mut state = self.state();
        change(&mut state.policy);
        let revision = state.policy["revision"].as_u64().unwrap() + 1;
        state.policy.insert("revision".to_owned(), json!(revision));
    }

    pub fn revision(&self) -> u64 {
        self.state().policy["revision"].as_u64().unwrap()
    }

    // ---- its rooms ---------------------------------------------------------------------------------

    /// Opens a room for these people.
    pub fn room(&self, room_id: &str, members: &[&str], guests: &[&str]) {
        let many = |people: &[&str]| people.iter().map(ToString::to_string).collect();
        let room = Room {
            name: room_id.replace("room-", ""),
            kind: "group".to_owned(),
            max_hops: 2,
            members: many(members),
            guests: many(guests),
            ..Room::default()
        };
        self.state().rooms.insert(room_id.to_owned(), room);
    }

    /// Has somebody say something in a room, and answers the message.
    pub fn say(&self, room_id: &str, says: Says<'_>) -> Value {
        let said = json!({
            "body": says.body,
            "from_agent": says.agent,
            "mentions": says.mentions,
            "hop_count": says.hop_count,
        });
        let message = self.state().take(says.person, room_id, &said);
        self.told();
        message.unwrap_or_else(|why| panic!("{}", why.1))
    }

    /// The same, with something in it changed after it was signed.
    pub fn forge(&self, room_id: &str, says: Says<'_>, change: impl FnOnce(&mut Value)) -> Value {
        let mut message = self.message_of(room_id, says);
        change(&mut message);
        self.hand_on(room_id, message.clone());
        message
    }

    /// The same, signed with a key that is not the organization's.
    pub fn impersonate(&self, room_id: &str, says: Says<'_>) -> Value {
        let mut message = self.message_of(room_id, says);
        let fields = message.as_object_mut().unwrap();
        fields.remove("org_signature");
        let key = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(key.as_ref()).unwrap();
        let signature = base64(key.sign(canonical(&message).as_bytes()).as_ref());
        message["org_signature"] = json!(signature);
        self.hand_on(room_id, message.clone());
        message
    }

    fn message_of(&self, room_id: &str, says: Says<'_>) -> Value {
        let mut state = self.state();
        let said = json!({
            "body": says.body, "from_agent": says.agent, "mentions": says.mentions,
            "hop_count": says.hop_count,
        });
        let message = state.take(says.person, room_id, &said);
        // It is handed on once it is changed, and not as it was.
        state.log.pop();
        message.unwrap_or_else(|why| panic!("{}", why.1))
    }

    fn hand_on(&self, room_id: &str, message: Value) {
        let told = Told {
            room: room_id.to_owned(),
            name: "message",
            id: message["seq"].as_u64().unwrap(),
            data: message,
        };
        self.state().log.push(told);
        self.told();
    }

    /// What was said in a room, the oldest first.
    pub fn messages(&self, room_id: &str) -> Vec<Value> {
        self.state().messages(room_id, 0)
    }

    /// What this agent said there.
    pub fn said_by(&self, room_id: &str, agent: &str) -> Vec<Value> {
        let mut messages = self.messages(room_id);
        messages.retain(|message| message["from_agent"] == agent);
        messages
    }

    pub fn halt(&self, room_id: &str) {
        self.state().halted(room_id, "usr-owner");
        self.told();
    }

    pub fn go_on(&self, room_id: &str) {
        self.state().rooms.get_mut(room_id).unwrap().stopped = false;
    }

    // ---- what is published there ---------------------------------------------------------------------

    pub fn artifact(&self, id: &str) -> Option<Value> {
        self.state().artifacts.get(id)?.last().cloned()
    }

    pub fn artifacts(&self) -> Vec<Value> {
        let state = self.state();
        let all = state.artifacts.values();
        all.filter_map(|revisions| revisions.last().cloned())
            .collect()
    }

    /// Has somebody publish something.
    pub fn publish(&self, person: &str, scope: &str, title: &str, content: &str) -> String {
        let made = json!({ "title": title, "content": content, "scope": scope });
        let made = self.state().publish(person, &made);
        let made = made.unwrap_or_else(|why| panic!("{}", why.1));
        made["id"].as_str().unwrap().to_owned()
    }

    /// Has somebody there change an artifact, on top of the revision it has.
    pub fn revise(&self, person: &str, id: &str, content: &str) {
        let mut state = self.state();
        let now = state.artifacts[id].last().unwrap()["revision"].as_u64();
        let change = json!({ "content": content, "expected_revision": now });
        let done = state.revise(person, id, &change, None);
        done.unwrap_or_else(|why| panic!("{}", why.1));
    }

    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        self.state().media.values().cloned().collect()
    }

    // ---- how it behaves ------------------------------------------------------------------------------

    /// Has it answer nothing but that it cannot, or go on.
    pub fn away(&self, away: bool) {
        self.state().away = away;
        if away {
            self.cut();
        }
    }

    /// Has every request to this address wait for its answer.
    pub fn holds(&self, path: &str) {
        self.state().held = Some(path.to_owned());
    }

    /// Answers what waits, and holds nothing back any more.
    pub fn lets_through(&self) {
        self.state().held = None;
        self.told();
    }

    /// Has it be a server from before a room could be read from its end.
    pub fn older(&self) {
        self.state().older = true;
    }

    /// Ends every stream that is open.
    pub fn cut(&self) {
        self.state().cut += 1;
        self.told();
    }

    /// Every request it was sent.
    pub fn received(&self) -> Vec<Received> {
        self.state().received.clone()
    }

    /// How many requests of this method there were to an address that begins so.
    pub fn asked(&self, method: &str, path: &str) -> usize {
        let received = self.received();
        let these = received.iter();
        these
            .filter(|one| one.method == method && one.path.starts_with(path))
            .count()
    }

    /// Whether these words reached it, in whatever way.
    pub fn knows(&self, words: &str) -> bool {
        let received = self.received();
        received
            .iter()
            .any(|one| one.body.contains(words) || one.path.contains(words))
    }
}

impl Drop for OrgServer {
    fn drop(&mut self) {
        self.cut();
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

fn named(who: &str, role: &str, groups: &[String]) -> Person {
    let mut name = who.to_owned();
    name[..1].make_ascii_uppercase();
    Person {
        id: format!("usr-{who}"),
        name,
        email: format!("{who}@example.com"),
        role: role.to_owned(),
        groups: groups.to_vec(),
    }
}

fn first_policy(org_id: &str) -> Map<String, Value> {
    let policy = json!({
        "org_id": org_id,
        "revision": 1,
        "issued_at": now_ms(),
        "effective_classification": "internal",
        "require_local_stt": false,
        "managed_mode": false,
        "routing": null,
        "org_rules": [],
        "group_rules": [],
        "denied_tools": [],
        "denied_domains": [],
        "skills": [],
        "mcp_servers": [],
    });
    policy.as_object().unwrap().clone()
}

impl World {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn told(&self) {
        self.news.send_modify(|news| *news += 1);
    }
}

impl State {
    fn public_key(&self) -> String {
        base64(self.key.public_key().as_ref())
    }

    /// With the organization's signature on it.
    fn signed(&self, mut value: Value, under: &str) -> Value {
        let signature = self.key.sign(canonical(&value).as_bytes());
        value[under] = json!(base64(signature.as_ref()));
        value
    }

    /// Signs this person in on a device of theirs.
    fn session(&mut self, person: &str) -> Value {
        let sign_in = SignIn {
            person: person.to_owned(),
            device: random("dev_"),
        };
        self.session_on(sign_in)
    }

    fn session_on(&mut self, sign_in: SignIn) -> Value {
        let (access, refresh) = (random("pod_at_"), random("pod_rt_"));
        let device = sign_in.device.clone();
        let user = self.shown(&self.people[&sign_in.person]);
        self.access.insert(access.clone(), sign_in.clone());
        self.refresh.insert(refresh.clone(), sign_in);
        json!({
            "user": user, "device_id": device, "access_token": access, "refresh_token": refresh,
        })
    }

    fn shown(&self, person: &Person) -> Value {
        json!({
            "id": person.id, "user_id": person.id, "email": person.email,
            "display_name": person.name, "role": person.role, "groups": person.groups,
        })
    }

    fn invited(&mut self, invitation: Invitation) -> Value {
        let code = random("code_");
        self.invitations.insert(code.clone(), invitation);
        json!({
            "invite_id": random("inv_"),
            "code": code,
            "join_url": format!("pod://org-join?org_id={}&code={code}", self.org_id),
        })
    }

    /// The policy of one person, signed.
    fn bundle(&self, person: &str) -> Value {
        let mut bundle = self.policy.clone();
        bundle.insert("user_id".to_owned(), json!(person));
        bundle.insert("groups".to_owned(), json!(self.people[person].groups));
        self.signed(Value::Object(bundle), "signature")
    }

    // ---- rooms -----------------------------------------------------------------------------------------

    fn enters(&self, person: &str, room_id: &str) -> Result<&Room, Refused> {
        let room = self.rooms.get(room_id);
        let room = room.ok_or_else(|| refused(404, "room_not_found"))?;
        let who = &self.people[person];
        let member = room.members.contains(person) || room.guests.contains(person);
        let by_role = who.role != "guest"
            && (matches!(who.role.as_str(), "owner" | "admin")
                || room.group.as_ref().is_some_and(|g| who.groups.contains(g)));
        if member || by_role {
            Ok(room)
        } else {
            Err(refused(403, "room_forbidden"))
        }
    }

    fn room_row(&self, room_id: &str) -> Value {
        let room = &self.rooms[room_id];
        json!({
            "room_id": room_id, "name": room.name, "kind": room.kind, "group_slug": room.group,
            "max_hops": room.max_hops, "stopped": room.stopped, "created_at": 1,
        })
    }

    fn opened(&mut self, person: &str, asked: &Value) -> Result<Value, Refused> {
        let many = |key: &str| -> BTreeSet<String> {
            let ids = asked[key].as_array().cloned().unwrap_or_default();
            ids.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        };
        let (mut members, guests) = (many("member_user_ids"), many("guest_user_ids"));
        if members
            .union(&guests)
            .any(|id| !self.people.contains_key(id))
        {
            return Err(refused(400, "invalid_room_member"));
        }
        members.insert(person.to_owned());
        let room_id = random("room_");
        let room = Room {
            name: asked["name"].as_str().unwrap_or_default().to_owned(),
            kind: asked["kind"].as_str().unwrap_or("group").to_owned(),
            group: asked["group_slug"].as_str().map(str::to_owned),
            max_hops: asked["max_hops"].as_u64().unwrap_or(2),
            stopped: false,
            members,
            guests,
        };
        self.rooms.insert(room_id.clone(), room);
        Ok(self.room_row(&room_id))
    }

    /// Takes a message, and hands it on signed.
    fn take(&mut self, person: &str, room_id: &str, said: &Value) -> Result<Value, Refused> {
        if said["body"].as_str().unwrap_or_default().is_empty() {
            return Err(refused(400, "empty_body"));
        }
        let room = self.enters(person, room_id)?;
        if room.stopped {
            return Err(refused(409, "room_stopped"));
        }
        let hop_count = said["hop_count"].as_u64().unwrap_or(0);
        if hop_count > room.max_hops {
            return Err(refused(409, "hop_limit_exceeded"));
        }
        let who = &self.people[person];
        let guest = room.guests.contains(person) || who.role == "guest";
        let list = |key: &str| said.get(key).cloned().unwrap_or_else(|| json!([]));
        let seq = self.seq + 1;
        let message = json!({
            "id": random("msg_"),
            "seq": seq,
            "room_id": room_id,
            "from_user_id": who.id,
            "from_display_name": who.name,
            "from_agent": said["from_agent"],
            "trust_tier": if guest { "external_peer" } else { "internal" },
            "body": said["body"],
            "mentions": list("mentions"),
            "reply_to": said["reply_to"],
            "hop_count": hop_count,
            "artifacts": list("artifacts"),
            "ts_ms": now_ms(),
        });
        let message = self.signed(message, "org_signature");
        self.seq = seq;
        self.log.push(Told {
            room: room_id.to_owned(),
            name: "message",
            id: seq,
            data: message.clone(),
        });
        Ok(message)
    }

    fn messages(&self, room_id: &str, after: u64) -> Vec<Value> {
        let these = self
            .log
            .iter()
            .filter(|told| told.name == "message" && told.room == room_id && told.id > after);
        these.map(|told| told.data.clone()).collect()
    }

    fn halted(&mut self, room_id: &str, by: &str) {
        self.rooms.get_mut(room_id).unwrap().stopped = true;
        let last = self.messages(room_id, 0);
        let last = last.last().and_then(|message| message["seq"].as_u64());
        self.log.push(Told {
            room: room_id.to_owned(),
            name: "room-stopped",
            id: last.unwrap_or(0),
            data: json!({
                "room_id": room_id, "stopped": true, "stopped_by": by, "ts_ms": now_ms(),
            }),
        });
    }

    // ---- artifacts -------------------------------------------------------------------------------------

    fn may_read(&self, person: &str, artifact: &Value) -> bool {
        let who = &self.people[person];
        let owner = artifact["owner_user_id"] == person;
        let scope = artifact["scope"].as_str().unwrap_or_default();
        let admin = matches!(who.role.as_str(), "owner" | "admin");
        owner
            || scope == "org" && who.role != "guest"
            || scope
                .strip_prefix("group:")
                .is_some_and(|group| admin || who.groups.iter().any(|known| known == group))
    }

    fn readable(&self, person: &str, id: &str) -> Result<&Vec<Value>, Refused> {
        let found = self.artifacts.get(id);
        let found = found.ok_or_else(|| refused(404, "artifact_not_found"))?;
        if self.may_read(person, &found[0]) {
            Ok(found)
        } else {
            Err(refused(403, "forbidden"))
        }
    }

    fn publish(&mut self, person: &str, asked: &Value) -> Result<Value, Refused> {
        let media = asked["media_id"].as_str();
        if media.is_none() && !asked["content"].is_string() {
            return Err(refused(400, "missing_content"));
        }
        let file = media.map(|id| self.media.get(id));
        let file = file.map(|file| file.ok_or_else(|| refused(404, "media_not_found")));
        let file = file.transpose()?.map(|(kind, _)| kind.clone());
        let id = random("art_");
        let content = asked["content"].as_str().unwrap_or_default();
        let kind = asked["content_type"].as_str().map(str::to_owned);
        let kind = kind.or(file.filter(|_| content.is_empty()));
        let artifact = json!({
            "id": id, "artifact_id": id, "org_id": self.org_id,
            "scope": asked["scope"], "title": asked["title"],
            "summary": asked["summary"].as_str().unwrap_or_default(),
            "content_type": kind.unwrap_or_else(|| "text/markdown".to_owned()),
            "content": content, "media_id": media, "revision": 1,
            "owner_user_id": person, "source_room_id": asked["source_room_id"],
            "source_agent": asked["source_agent"], "created_at": now_ms(), "created_by": person,
            "updated_at": now_ms(), "updated_by": person,
        });
        self.artifacts.insert(id, vec![artifact.clone()]);
        Ok(artifact)
    }

    /// Changes an artifact on top of the revision that was seen: `If-Match`, or
    /// `expected_revision`.
    fn revise(
        &mut self,
        person: &str,
        id: &str,
        change: &Value,
        seen: Option<u64>,
    ) -> Result<Value, Refused> {
        let mut next = self.readable(person, id)?.last().unwrap().clone();
        let seen = seen.or(change["expected_revision"].as_u64());
        let seen = seen.ok_or_else(|| refused(428, "revision_required"))?;
        let now = next["revision"].as_u64().unwrap();
        if seen != now {
            let Refused(status, mut why) = refused(409, "revision_conflict");
            why["current_revision"] = json!(now);
            return Err(Refused(status, why));
        }
        for key in ["title", "summary", "content_type", "content", "media_id"] {
            if let Some(value) = change.get(key) {
                next[key] = value.clone();
            }
        }
        next["revision"] = json!(now + 1);
        next["updated_at"] = json!(now_ms());
        next["updated_by"] = json!(person);
        self.artifacts.get_mut(id).unwrap().push(next.clone());
        Ok(next)
    }
}
