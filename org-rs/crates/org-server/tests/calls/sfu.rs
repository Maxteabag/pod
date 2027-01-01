//! A media server that keeps who is in which room, and can be made to fail.
#![allow(dead_code)] // Not every test program that calls needs all of it.
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use org_core::calls::{
    Asked, Calls, Key, Locality, MediaServer, Speech, Transcription, Unreachable,
};
use org_core::now_ms;
use ring::{digest, hmac};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const KEY: &str = "key-example";
pub const SECRET: &str = "secret-of-the-media-server-example";
/// What the transcriber signs in with.
pub const SCRIBE: &str = "scribe-credential-example-0123456789";

#[derive(Default)]
pub struct Sfu {
    rooms: Mutex<BTreeMap<String, Vec<String>>>,
    pub down: AtomicBool,
    /// What it was told to do, in order.
    pub log: Mutex<Vec<String>>,
    /// What happens while somebody waits for its next answer.
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Sfu {
    pub fn enter(&self, room: &str, identity: &str) {
        let mut rooms = self.rooms.lock().unwrap();
        let there = rooms.get_mut(room).expect("a room");
        there.retain(|one| one != identity);
        there.push(identity.to_string());
    }

    pub fn leave(&self, room: &str, identity: &str) {
        if let Some(there) = self.rooms.lock().unwrap().get_mut(room) {
            there.retain(|one| one != identity);
        }
    }

    /// It is started again, and knows nothing of what was.
    pub fn restart(&self) {
        self.rooms.lock().unwrap().clear();
    }

    pub fn fail(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }

    pub fn room(&self, room: &str) -> Option<Vec<String>> {
        self.rooms.lock().unwrap().get(room).cloned()
    }

    pub fn rooms(&self) -> Vec<String> {
        self.rooms.lock().unwrap().keys().cloned().collect()
    }

    pub fn meanwhile(&self, happens: impl FnOnce() + Send + 'static) {
        *self.meanwhile.lock().unwrap() = Some(Box::new(happens));
    }

    fn takes_a_while(&self) {
        let happens = self.meanwhile.lock().unwrap().take();
        if let Some(happens) = happens {
            happens();
        }
    }

    fn asked<T>(&self, what: String, done: T) -> Result<T, Unreachable> {
        if self.down.load(Ordering::SeqCst) {
            return Err(Unreachable("down".to_string()));
        }
        self.log.lock().unwrap().push(what);
        Ok(done)
    }
}

impl MediaServer for Sfu {
    fn open<'a>(&'a self, room: &'a str) -> Asked<'a, ()> {
        Box::pin(async move {
            // The one who asked goes on only later, as they do with a real one.
            tokio::task::yield_now().await;
            self.takes_a_while();
            self.asked(format!("open {room}"), ())?;
            let mut rooms = self.rooms.lock().unwrap();
            rooms.entry(room.to_string()).or_default();
            Ok(())
        })
    }

    fn close<'a>(&'a self, room: &'a str) -> Asked<'a, ()> {
        Box::pin(async move {
            self.asked(format!("close {room}"), ())?;
            self.rooms.lock().unwrap().remove(room);
            Ok(())
        })
    }

    fn present<'a>(&'a self, room: &'a str) -> Asked<'a, Option<Vec<String>>> {
        Box::pin(async move {
            let there = self.room(room);
            self.takes_a_while();
            self.asked(format!("present {room}"), there)
        })
    }

    fn remove<'a>(&'a self, room: &'a str, identity: &'a str) -> Asked<'a, ()> {
        Box::pin(async move {
            self.asked(format!("remove {room} {identity}"), ())?;
            self.leave(room, identity);
            Ok(())
        })
    }
}

/// Calls with this media server. With an engine at this place they can be transcribed.
pub fn calls(sfu: &Arc<Sfu>, engine: Option<Locality>) -> Calls {
    let scribe = engine.map(|locality| {
        let speech = Speech {
            url: "http://127.0.0.1:9000/".parse().unwrap(),
            model: "example".to_string(),
            locality,
        };
        Transcription::new(speech, SCRIBE).unwrap()
    });
    Calls {
        url: "wss://calls.example.test".to_string(),
        key: Key {
            id: KEY.to_string(),
            secret: SECRET.to_string(),
        },
        server: sfu.clone(),
        scribe,
    }
}

fn hs256(secret: &str, claims: &Value) -> String {
    let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let said = format!(
        "{}.{}",
        part(&json!({"alg":"HS256","typ":"JWT"})),
        part(claims)
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(hmac::sign(&key, said.as_bytes()));
    format!("{said}.{signature}")
}

/// What the media server sends along with a message of its own to show that it is from it.
pub fn signed(secret: &str, body: &str, at_ms: i64) -> String {
    let hash = digest::digest(&digest::SHA256, body.as_bytes());
    let at = at_ms / 1000;
    let claims = json!({"iss":KEY,"nbf":at,"exp":at + 300,"sha256":STANDARD.encode(hash)});
    hs256(secret, &claims)
}

pub fn signed_now(body: &str) -> String {
    signed(SECRET, body, now_ms())
}

/// What a token says, if it was signed with the key of the media server.
pub fn checked(token: &str) -> Option<Value> {
    let (said, signature) = token.rsplit_once('.')?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, SECRET.as_bytes());
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    hmac::verify(&key, said.as_bytes(), &signature).ok()?;
    let claims = URL_SAFE_NO_PAD.decode(said.split_once('.')?.1).ok()?;
    serde_json::from_slice(&claims).ok()
}

pub fn opened(token: &str) -> Value {
    checked(token).expect("a token of the media server")
}
