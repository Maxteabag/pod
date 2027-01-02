//! Compares what the server says with an example. An ID in an example is a name for one that the
//! server makes: the first time it is met it is noted, and from then on it has to be the same one.
use super::key::Key;
use super::org::{Disk, Events, Org, Person, Reply, EVENTS};
use super::phones::{with_phones, Phones};
use super::sfu::{self, Sfu};
use axum::body::{Body, Bytes};
use futures_util::stream;
use org_core::{now_ms, AppState};
use regex::{Captures, Regex};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;

/// What is made anew each time. Only that there is something is compared.
const MADE: [&str; 11] = [
    "access_token",
    "refresh_token",
    "token",
    "org_signature",
    "signature",
    "public_key",
    "next_after",
    "next",
    "cursor",
    "wait_token",
    "sealed",
];
/// Of these, the ones that a client sends back.
const PLACES: [&str; 4] = ["next_after", "next", "cursor", "wait_token"];
/// What two devices show, and somebody compares. It is noted the first time that it is met.
const SHOWN: &str = "number";
/// How many seconds are left of something. By the time of the test it may be a little less.
const LEFT: &str = "expires_in";
/// How much room there is on the disk of whoever runs this.
const ROOM: [&str; 2] = ["free_bytes", "stays_free_bytes"];
/// What is only an example of its kind, but for the directories that are exact.
const EXAMPLES: [&str; 3] = ["message", "ETag", "sha256"];
/// Where hashes are those of the bytes in the examples, and messages word for word.
const EXACT: [&str; 1] = ["artifact-refs-v1"];
/// The first moment of 2026 in the examples. Whatever is this large is a time.
const TIME: i64 = 1_600_000_000_000;
/// In what pieces a file of an example is made.
const PIECE: u64 = 64 * 1024;
/// A push says in seconds until when it is of use.
const TIME_S: &str = "expiration";

pub struct Wire {
    pub org: Org,
    pub phones: Arc<Phones>,
    /// The media server, once the organization has calls.
    pub sfu: Arc<Sfu>,
    /// Where its recordings are then.
    pub audio: Disk,
    dir: PathBuf,
    exact: bool,
    used: BTreeSet<String>,
    people: BTreeMap<String, Person>,
    names: BTreeMap<String, String>,
    streams: BTreeMap<(String, String), Events>,
    id: Regex,
    version: Regex,
}

/// Whether nothing on the server has this name: it stands for what is not there, or it is a word
/// that only looks like an ID.
fn is_made_up(id: &str) -> bool {
    let words = [
        "_id",
        "_seq",
        "org_call",
        "org_room",
        "call_transcript",
        "_unknown",
        "_example",
    ];
    words.iter().any(|end| id.ends_with(end))
}

fn organization() -> (Org, Arc<Phones>) {
    let phones = Arc::default();
    let mut state = AppState::new_in_memory("org-alpha").unwrap();
    state.public_url = Some("https://org-alpha.example.test".to_string());
    let org = with_phones(state, &phones);
    (org, phones)
}

/// Where all examples are.
pub fn fixtures() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../contract/org/fixtures"
    ))
}

impl Wire {
    /// The examples of a directory, in an organization of their own.
    pub fn new(dir: &str) -> Self {
        let (org, phones) = organization();
        let ids =
            "usr|dev|dvc|dva|act|org|room|msg|art|med|upl|call|seat|hst|inv|code|sub|after|before|\
                   cursor|pod_rt";
        // A code that somebody may type is none of these. It is known by its form.
        let typed = "[A-Z2-9]{4}-[A-Z2-9]{4}";
        let mut wire = Self {
            dir: fixtures().join(dir),
            exact: EXACT.contains(&dir),
            used: BTreeSet::new(),
            people: BTreeMap::new(),
            names: BTreeMap::new(),
            streams: BTreeMap::new(),
            id: Regex::new(&format!(r"\b(?:(?:{ids})_[a-z0-9_]+|{typed})\b")).unwrap(),
            version: Regex::new(r"\?v=[0-9a-f]{8}\b").unwrap(),
            org,
            phones,
            sfu: Arc::default(),
            audio: Disk::new(),
        };
        wire.begin();
        wire
    }

    fn begin(&mut self) {
        self.name("org_alpha", &self.org.state.org_id.clone());
        self.sign_in("nobody", &Person::nobody());
    }

    /// The organization has calls from now on, and a recorder for them.
    pub fn has_calls(&mut self) {
        let mut state = self.org.state.clone();
        state.calls = Some(Arc::new(sfu::calls(&self.sfu, true)));
        state.call_audio = Some(self.audio.0.clone());
        self.org = Org::over(state);
    }

    /// Another organization, in which nothing has happened yet.
    pub fn anew(&mut self) {
        (self.org, self.phones) = organization();
        self.people.clear();
        self.names.clear();
        self.streams.clear();
        self.begin();
    }

    /// From now on this is what the examples mean by the name.
    pub fn name(&mut self, name: &str, real: &str) {
        self.names.insert(name.to_string(), real.to_string());
    }

    pub fn real(&self, name: &str) -> &str {
        &self.names[name]
    }

    pub fn sign_in(&mut self, name: &str, person: &Person) {
        // What the session before was listening to ended with it.
        self.streams.retain(|(who, _), _| who != name);
        self.people.insert(name.to_string(), person.clone());
    }

    pub fn person(&self, name: &str) -> &Person {
        &self.people[name]
    }

    fn example(&mut self, file: &str) -> Value {
        self.used.insert(format!("{file}.json"));
        let path = self.dir.join(format!("{file}.json"));
        let text = std::fs::read(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        serde_json::from_slice(&text).unwrap()
    }

    /// A text of an example, as this server would say it.
    fn filled(&self, text: &str) -> String {
        let text = self.id.replace_all(text, |found: &Captures| {
            let name = &found[0];
            match self.names.get(name) {
                Some(real) => real.clone(),
                None if is_made_up(name) => name.to_string(),
                None => panic!("the examples have not said yet what {name} is"),
            }
        });
        let version = |_: &Captures| format!("?v={}", &self.names["med_avatar"][4..12]);
        self.version.replace_all(&text, version).into_owned()
    }

    fn filled_body(&self, body: &Value) -> Value {
        match body {
            Value::String(text) => Value::String(self.filled(text)),
            Value::Array(items) => items.iter().map(|item| self.filled_body(item)).collect(),
            Value::Object(fields) => {
                if let Some(what) = fields.get("$repeat") {
                    let times = what[1].as_u64().unwrap();
                    return json!(what[0].as_str().unwrap().repeat(times as usize));
                }
                let filled = fields.iter().map(|(k, v)| (k.clone(), self.filled_body(v)));
                Value::Object(filled.collect())
            }
            other => other.clone(),
        }
    }

    /// Sends the request of an example and compares the answer, which it returns.
    pub async fn exchange(&mut self, file: &str) -> Value {
        let example = self.example(file);
        let request = &example["request"];
        let field = |name: &str| request[name].as_str().unwrap();
        let who = self.people[example["as"].as_str().unwrap()].clone();
        let mut ask = self
            .org
            .ask(field("method"), &self.filled(field("path")), &who);
        for (name, value) in request["headers"].as_object().into_iter().flatten() {
            ask = ask.header(name, &self.filled(value.as_str().unwrap()));
        }
        let reply = if let Some(name) = request["file"].as_str() {
            self.used.insert(name.to_string());
            ask.send(std::fs::read(self.dir.join(name)).unwrap()).await
        } else if let Some(length) = request["bytes"].as_u64() {
            // Made as they are read. Of a file that is too large nobody reads any.
            let zeros = (0..length.div_ceil(PIECE)).map(move |n| {
                let piece = PIECE.min(length - n * PIECE);
                Ok::<_, Infallible>(Bytes::from(vec![0; piece as usize]))
            });
            let zeros = Body::from_stream(stream::iter(zeros));
            ask.header("content-length", &length.to_string())
                .send(zeros)
                .await
        } else if request["body"].is_null() {
            ask.send("").await
        } else {
            ask.json(self.filled_body(&request["body"])).await
        };
        if let Err(why) = self.compare(&example["response"], &reply) {
            panic!(
                "{file}: {why}\nthe server said {}: {}",
                reply.status,
                reply.json()
            );
        }
        reply.json()
    }

    fn compare(&mut self, expected: &Value, reply: &Reply) -> Result<(), String> {
        if expected["status"] != reply.status {
            return Err(format!("expected status {}", expected["status"]));
        }
        for (name, value) in expected["headers"].as_object().into_iter().flatten() {
            let value = self.filled(value.as_str().unwrap());
            let got = reply.header(name);
            let made = value.contains("etag_") && got.starts_with('"') && got.len() > 2;
            let is_time = |text: &str| text.parse().is_ok_and(|ms: i64| ms >= TIME);
            if !made && got != value && !(is_time(&value) && is_time(got)) {
                return Err(format!("expected {name}: {value}, got {got:?}"));
            }
        }
        if let Some(size) = expected["image"].as_object() {
            let image = image::load_from_memory(&reply.body).map_err(|err| err.to_string())?;
            let same = size["width"] == image.width() && size["height"] == image.height();
            return same.then_some(()).ok_or("another size".to_string());
        }
        if let Some(length) = expected["bytes"].as_u64() {
            let got = reply.body.len() as u64;
            return (got == length).then_some(()).ok_or(format!("{got} bytes"));
        }
        if expected["body"].is_null() {
            let empty = reply.body.is_empty();
            return empty.then_some(()).ok_or("expected no body".to_string());
        }
        let mut names = self.names.clone();
        self.same("", &expected["body"], &reply.json(), &mut names)?;
        self.names = names;
        Ok(())
    }

    fn same(
        &self,
        at: &str,
        expected: &Value,
        got: &Value,
        names: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        let differs = || Err(format!("{at}: expected {expected}, got {got}"));
        let key = at.rsplit('.').next().unwrap_or_default();
        match (expected, got) {
            (Value::Object(fields), Value::Object(others)) => {
                let names_of = |fields: &serde_json::Map<String, Value>| {
                    fields.keys().cloned().collect::<BTreeSet<_>>()
                };
                if names_of(fields) != names_of(others) {
                    return differs();
                }
                for (name, value) in fields {
                    self.same(&format!("{at}.{name}"), value, &others[name], names)?;
                }
                Ok(())
            }
            (Value::Array(items), Value::Array(others)) if items.len() == others.len() => {
                for (n, (item, other)) in items.iter().zip(others).enumerate() {
                    self.same(&format!("{at}[{n}]"), item, other, names)?;
                }
                Ok(())
            }
            (Value::String(text), Value::String(other)) => {
                if MADE.contains(&key) || (!self.exact && EXAMPLES.contains(&key)) {
                    if self.id.is_match(text) && PLACES.contains(&key) {
                        names.insert(text.clone(), other.clone());
                    }
                    return if other.is_empty() { differs() } else { Ok(()) };
                }
                if key == SHOWN {
                    let noted = names.entry(text.clone()).or_insert_with(|| other.clone());
                    return if noted == other { Ok(()) } else { differs() };
                }
                self.same_text(text, other, names).or_else(|_| differs())
            }
            (Value::Number(number), Value::Number(other)) => {
                let least = if key == TIME_S { TIME / 1000 } else { TIME };
                let is_time = |n: &serde_json::Number| n.as_i64().is_some_and(|n| n >= least);
                let is_left = key == LEFT
                    && number
                        .as_i64()
                        .zip(other.as_i64())
                        .is_some_and(|(all, left)| left <= all && left > all - 60);
                let is_room = ROOM.contains(&key);
                if (is_time(number) && is_time(other)) || is_left || is_room || number == other {
                    return Ok(());
                }
                differs()
            }
            _ if expected == got => Ok(()),
            _ => differs(),
        }
    }

    fn same_text(
        &self,
        text: &str,
        got: &str,
        names: &mut BTreeMap<String, String>,
    ) -> Result<(), ()> {
        // A word such as `org_owner` looks like an ID, and is not one.
        if text == got {
            return Ok(());
        }
        let whole = self.id.find(text).is_some_and(|id| id.as_str() == text);
        if whole && !names.contains_key(text) {
            let made = if let Some((prefix, _)) = text.split_once('_') {
                let rest = got.strip_prefix(prefix).and_then(|r| r.strip_prefix('_'));
                rest.is_some_and(|r| r.len() == 32 && r.bytes().all(|b| b.is_ascii_hexdigit()))
            } else {
                self.id.find(got).is_some_and(|code| code.as_str() == got)
            };
            if !made || names.values().any(|known| known == got) {
                return Err(());
            }
            names.insert(text.to_string(), got.to_string());
            return Ok(());
        }
        let text = self.id.replace_all(text, |found: &Captures| {
            names
                .get(&found[0])
                .unwrap_or(&found[0].to_string())
                .clone()
        });
        let version = |_: &Captures| {
            let media = names.get("med_avatar").map_or("", |id| &id[4..12]);
            format!("?v={media}")
        };
        let text = self.version.replace_all(&text, version);
        (text == got).then_some(()).ok_or(())
    }

    /// Waits until everybody whom an example names has heard its event.
    pub async fn heard(&mut self, file: &str) {
        let example = self.example(file);
        let stream = self.filled(example["stream"].as_str().unwrap_or(EVENTS));
        let event = example["event"].as_str().unwrap();
        for who in example["to"].as_array().unwrap() {
            let who = who.as_str().unwrap().to_string();
            let place = (who.clone(), stream.clone());
            let mut events = match self.streams.remove(&place) {
                Some(events) => events,
                None => self.org.listen(&stream, &self.people[&who], "0").await,
            };
            let mut passed = Vec::new();
            loop {
                let Ok(Some(frame)) = events.event_if_any().await else {
                    panic!("{file}: {who} did not hear it, but {passed:#?}");
                };
                let mut names = self.names.clone();
                let same = self.same("", &example["data"], &frame.data, &mut names);
                if frame.event == event && same.is_ok() {
                    self.names = names;
                    break;
                }
                passed.push((frame.event, frame.data, same));
            }
            self.streams.insert(place, events);
        }
    }

    /// Has the phones told what there is to tell by now, and looks for the push of an example. One
    /// that is sealed is opened as well, with the key that the example names. What Google makes of one
    /// for Android is the same in texts.
    pub async fn pushed(&mut self, file: &str) {
        let example = self.example(file);
        let key = example["opens_with"].as_str().map(Key::read);
        let opens = |push: &Value| json!(key.as_ref().map(|key| key.opens(&push["payload"])));
        assert_eq!(opens(&example["push"]), example["opened"], "{file}");
        if let Some(arrives) = example["arrives"].as_object() {
            let sent = example["push"]["payload"].as_object().unwrap();
            let texts = sent.iter().map(|(name, value)| match value {
                Value::String(text) => (name.clone(), json!(text)),
                other => (name.clone(), json!(other.to_string())),
            });
            assert_eq!(*arrives, texts.collect::<serde_json::Map<_, _>>(), "{file}");
        }
        let expected = json!([example["push"], example["opened"]]);
        // Longer than a message waits for being read.
        let now = now_ms() + 10_000;
        for push in org_server::push::due(&self.org.state, now).unwrap() {
            push.send(&self.org.state).await.unwrap();
        }
        let given = self.phones.given.lock().unwrap();
        for who in example["to"].as_array().unwrap() {
            let device = &self.people[who.as_str().unwrap()].device;
            let reached = self.org.look(&format!(
                "SELECT json_array(alert, voip) FROM push_devices WHERE device_id = '{device}'"
            ));
            let reached = reached.as_array().into_iter().flatten();
            let reached: Vec<_> = reached.filter_map(Value::as_str).collect();
            let own = given
                .iter()
                .filter(|(to, _)| reached.contains(&to.as_str()));
            let mut missed = Vec::new();
            let mut found = false;
            for (_, push) in own {
                let push = serde_json::to_value(push).unwrap();
                let got = json!([push, opens(&push)]);
                match self.same("", &expected, &got, &mut self.names.clone()) {
                    Ok(()) => found = true,
                    Err(why) => missed.push(why),
                }
            }
            assert!(found, "{file}: {who} was not told, but {missed:#?}");
        }
    }

    /// Every file of the directory was used.
    pub fn is_complete(&self) {
        let files = std::fs::read_dir(&self.dir).unwrap().map(Result::unwrap);
        // What the simulated callers say is in a directory beside them.
        let files = files.filter(|file| file.file_type().unwrap().is_file());
        let names = files.map(|file| file.file_name().into_string().unwrap());
        let left: Vec<_> = names.filter(|name| !self.used.contains(name)).collect();
        assert_eq!(left, Vec::<String>::new(), "nothing checks these");
    }
}
