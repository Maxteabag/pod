//! Who an agent can be: the personas a Host offers.
//!
//! A persona is a name with its voices, a way of speaking, the kind of tool it runs on and a
//! face. A Host has many built in: the names of its roster, each with the voices the Host's
//! own lists or the owner's file give it. An app reads them when an agent is made
//! (`personas` in `GET /agents/snapshot`).
//!
//! The lists are the Python Host's, carried as data (`persona-lists.json`), and the rules by
//! which the owner's file adds to them are its own (`server/lib/config.py`, `personas.py`,
//! `roster.py`). Both are held to what that Host lists under several made-up owner's files
//! (`tests/fixtures/persona-vectors.json`, written by `server-rs/tools/persona-vectors.py`).
//!
//! One thing is not copied: the order. The Python Host lists its built-in personas by the
//! millisecond each was first written and, within one, by their ids, which is an accident
//! of its start. Here they are in the order of the roster, the owner's own names after it.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{portraits, python, said, voices};

mod worn;
pub use worn::Worn;

fn lists() -> &'static Value {
    static LISTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("persona-lists.json")).unwrap_or(Value::Null)
    });
    &LISTS
}

fn listed(name: &str, key: &str) -> Option<&'static str> {
    lists()[name][key].as_str()
}

/// What the owner's file names, each a table of texts in the file's order: voices of
/// ElevenLabs for names (`[roster]`, which also makes a name a persona), of Cartesia
/// (`[cartesia.voices]`) and of Gemini (`[gemini_tts.voices]`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Owner<'a> {
    pub roster: &'a [(String, String)],
    pub cartesia: &'a [(String, String)],
    pub gemini: &'a [(String, String)],
}

/// A name without the letters' case, as two spellings of one name are compared.
fn folded(name: &str) -> String {
    name.to_lowercase()
}

/// A name without the four hex signs an agent nobody named has at its end (`Claude-5628`):
/// such an agent is its archetype with a number.
pub fn archetype(name: &str) -> &str {
    let Some((before, end)) = name.rsplit_once('-') else {
        return name;
    };
    let hex = end.len() == 4
        && end
            .bytes()
            .all(|sign| matches!(sign, b'0'..=b'9' | b'a'..=b'f'));
    if hex { before } else { name }
}

/// The kind of tool a name belongs to (`claude`, `codex`, `grok`, `gemini`, `deepseek`,
/// `janitor`), or none: by the name itself, or, for a name with one sign or a number after
/// it (`Rex 2`), by the name before that when it is one that is given out in turn.
pub fn tier(name: &str) -> &'static str {
    let name = folded(clarp_speech::listen::strip(name));
    if name.is_empty() {
        return "";
    }
    if let Some(tier) = listed("tiers", &name).or_else(|| listed("minted", &name)) {
        return tier;
    }
    let parts: Vec<&str> = name
        .split(clarp_speech::listen::is_space)
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        [first, second] if second.chars().count() == 1 || second.chars().all(char::is_numeric) => {
            listed("minted", first).unwrap_or("")
        }
        _ => "",
    }
}

/// Every name of the roster's tiers, without the letters' case: names a contact is never
/// minted with (`roster.CONTACT_TIERS`).
pub fn tier_names() -> impl Iterator<Item = &'static str> {
    lists()["tiers"]
        .as_object()
        .into_iter()
        .flat_map(|tiers| tiers.keys().map(String::as_str))
}

/// How a persona speaks: the clause its agent is told, or nothing.
pub fn personality(name: &str) -> &'static str {
    let name = clarp_speech::listen::strip(name);
    if name.is_empty() {
        return "";
    }
    if let Some(text) = listed("personalities", name) {
        return text;
    }
    let lower = name.to_lowercase();
    lists()["personalities"]
        .as_object()
        .into_iter()
        .flatten()
        .find(|(known, _)| known.to_lowercase() == lower)
        .and_then(|(_, text)| text.as_str())
        .unwrap_or("")
}

/// The personas a Host has built in, as an app is told them: the names of the roster, the
/// owner's own after them, each with its voices.
pub fn builtins(owner: &Owner<'_>) -> Vec<Value> {
    // The roster: the Host's names, with the owner's voice where the file names one, and
    // the owner's own names after them.
    let mut roster: Vec<(String, String)> = lists()["roster"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|pair| Some((pair[0].as_str()?.to_string(), pair[1].as_str()?.to_string())))
        .collect();
    for (name, voice) in owner.roster {
        match roster.iter_mut().find(|(known, _)| known == name) {
            Some(held) => held.1.clone_from(voice),
            None => roster.push((name.clone(), voice.clone())),
        }
    }
    // Cartesia's voices are looked up by the name as it is written; Gemini's without the
    // case of its letters, and what is empty is no voice.
    let mut cartesia: HashMap<&str, &str> = lists()["cartesia"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, voice)| Some((name.as_str(), voice.as_str()?)))
        .collect();
    for (name, voice) in owner.cartesia {
        cartesia.insert(name, voice);
    }
    let mut gemini: HashMap<String, &str> = HashMap::new();
    for (name, voice) in owner.gemini {
        let voice = clarp_speech::listen::strip(voice);
        if !voice.is_empty() {
            gemini.insert(folded(name), voice);
        }
    }
    let voice_of = |voices: &HashMap<&str, &str>, name: &str| -> Option<String> {
        let direct = voices.get(name).copied().filter(|voice| !voice.is_empty());
        let named = archetype(name);
        let of_kind = (named != name)
            .then(|| voices.get(named).copied())
            .flatten();
        direct
            .or(of_kind.filter(|voice| !voice.is_empty()))
            .map(str::to_string)
    };
    roster
        .iter()
        .map(|(name, eleven)| {
            let mut voices = json!({"elevenlabs": eleven, "cartesia": voice_of(&cartesia, name)});
            let spoken = gemini
                .get(&folded(name))
                .or_else(|| gemini.get(&folded(archetype(name))));
            if let Some(voice) = spoken {
                voices["gemini"] = json!(voice);
            }
            json!({
                "id": format!("builtin-{}", folded(name)),
                "name": name,
                "voice_id": crate::said::canonical_voice(&python::compact_ascii(&voices)),
                "avatar_symbol": "",
                "avatar_url": "",
                "avatar_generation_status": null,
                "personality": personality(name),
                "tier": tier(name),
                "builtin": true,
            })
        })
        .collect()
}

/// A personality as it is kept: all of it, or why it is not taken.
pub fn whole_personality(given: &str) -> Result<&str, &'static str> {
    if given.chars().nth(PERSONALITY_MOST).is_some() {
        return Err(PERSONALITY_TOO_LONG);
    }
    Ok(given)
}

// ---- the personas the owner makes himself -------------------------------------------------

/// The longest name a persona can have.
pub const NAME_MOST: usize = 60;
/// The largest picture a persona can be given, in bytes.
pub const AVATAR_MOST: usize = 512_000;
/// The most of a symbol that is kept.
pub const SYMBOL_MOST: usize = 64;
/// The longest personality, in Unicode scalar values. It goes to a tool as part of one argument
/// of its command line, which Linux holds to 128 KiB: this many characters of four bytes each
/// leave room for the rest of what the tool is told. A longer one is refused, never cut.
pub const PERSONALITY_MOST: usize = 20_000;
/// What a new persona without a name, or with too long a one, is refused with.
pub const NAME_NEEDED: &str = "A personality name is required (maximum 60 characters).";
/// What a personality over [`PERSONALITY_MOST`] is refused with.
pub const PERSONALITY_TOO_LONG: &str =
    "Personality instructions are too long (maximum 20000 characters). Nothing was saved.";
/// The same when a persona is changed.
pub const NAME_NEEDED_TO_CHANGE: &str = "A Contact name is required (maximum 60 characters).";
pub const AVATAR_TOO_LARGE: &str = "Avatar is too large.";
pub const NOT_CHANGEABLE: &str = "Only saved custom Contacts can be edited.";
/// What going back to the original is refused with for a persona that is not built in.
pub const NO_ORIGINAL: &str = "Only built-in Contacts have an original to go back to.";
/// What a change meant for the original alone is refused with where that is not what is there.
pub const NOT_THE_ORIGINAL: &str = "This Contact is not the original any more.";
pub const CHANGED_SINCE: &str = "This Contact was changed in the meantime.";
/// What removing a persona that is built in, or that is not there, is refused with.
pub const NOT_REMOVABLE: &str = "personality not removable";
/// Where a persona's own picture is fetched from.
pub const AVATARS: &str = "/persona-avatars";

/// A persona the owner made, as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Made {
    pub persona_id: String,
    pub name: String,
    /// Its voices: a text of JSON by engine, or the id of a voice of ElevenLabs alone.
    pub voice_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar_symbol: String,
    /// The digest of its own picture, when it has one: what the picture is kept under, and
    /// the beginning of it is what the picture's address carries ([`version`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub personality: String,
    pub created_at_ms: i64,
}

/// What a picture's address carries of the picture's digest: its first sixteen signs, as the
/// Python Host's addresses do.
pub fn version(digest: &str) -> &str {
    digest.get(..16).unwrap_or(digest)
}

/// What a name that is taken is refused with.
pub fn taken(name: &str) -> String {
    format!("{name} already exists.")
}

/// A persona's name as it is kept: without the space around it. `None`: nothing is left of
/// it, or too much.
pub fn named(said: &str) -> Option<String> {
    let name = clarp_speech::listen::strip(said);
    (!name.is_empty() && name.chars().count() <= NAME_MOST).then(|| name.to_string())
}

/// Whether two names are one persona: without the case of their letters.
pub fn same(a: &str, b: &str) -> bool {
    folded(a) == folded(b)
}

/// A persona the owner made, as an app is told it.
pub fn told(made: &Made) -> Value {
    let avatar_url = match &made.avatar {
        Some(digest) => portraits::address(AVATARS, &made.persona_id, version(digest)),
        None => String::new(),
    };
    json!({
        "id": made.persona_id,
        "name": made.name,
        "voice_id": made.voice_id,
        "avatar_symbol": made.avatar_symbol,
        "avatar_url": avatar_url,
        // Said by the Host where the picture is under way (`pictures::under_way`).
        "avatar_generation_status": null,
        "personality": made.personality,
        "tier": tier(&made.name),
        "builtin": false,
    })
}

/// The voice of Cartesia's a stored voice names, when it names one.
pub fn cartesia_of(voice_id: &str) -> Option<String> {
    said::resolve_voice(Some(voice_id), "cartesia")
}

/// The owner's own version of a persona that is built in: what he changed of it. Each of
/// `name`, `voice_id` and `personality` is `None` where it is the original's, which stays as it
/// is beside this, and is there again once this is removed ([`Book::restore`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Look {
    /// The built-in persona's id (`builtin-mike`).
    pub persona_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub avatar_symbol: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personality: Option<String>,
}

/// What a maker says of a persona. `picture` is the picture it is given now, in base64;
/// empty: none came with it, and the one it has stays.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wanted<'a> {
    pub name: &'a str,
    pub voice_id: &'a str,
    pub avatar_symbol: &'a str,
    pub personality: &'a str,
    pub picture: &'a str,
}

/// What a change left to keep: a persona of the owner's, or the look of a built-in one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    Made(Made),
    Look(Look),
}

/// A change that was made: what is to be kept for it, and the picture that came with it,
/// to be kept under the persona's id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub kept: Kept,
    pub picture: Option<Vec<u8>>,
}

/// What a picture that is no base64 is refused with. (The Python Host says what its decoder
/// said, in that decoder's own words, which differ from fault to fault.)
pub const NO_PICTURE: &str = "Avatar is not base64.";

/// A picture as it is handed over, in base64, with its digest. `Ok(None)`: none was handed
/// over.
pub fn picture(base64: &str) -> Result<Option<(Vec<u8>, String)>, &'static str> {
    if base64.is_empty() {
        return Ok(None);
    }
    let bytes = python::b64decode(base64).ok_or(NO_PICTURE)?;
    if bytes.len() > AVATAR_MOST {
        return Err(AVATAR_TOO_LARGE);
    }
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Some((bytes, digest)))
}

/// Two names that are one name in a table that folds the letters of ASCII alone, as the
/// Python Host's does (SQLite's `NOCASE`): `zoë` is `Zoë`, and `ZOË` is another.
fn one_name(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// Whether these voices are another choice than the ones a built-in persona has. An app sends
/// the whole persona back, so what it leaves out asks for nothing, and a voice an app made up
/// because it had none (`auto-...`) is no choice.
pub fn other_voices(held: &str, wanted: &str) -> bool {
    let voices = |stored: &str| said::voice_map(Some(voices::assignment_map(stored).as_ref()));
    let has = voices(held);
    let mut chosen = voices(wanted).into_iter();
    chosen.any(|voice| !voice.1.starts_with("auto-") && !has.contains(&voice))
}

/// The personas of one Host: the ones that are built in, as its owner made them look, and
/// the ones its owner made.
///
/// A name is one persona's. A built-in one that was given another name leaves its own free. A
/// persona the owner made under a name his file later gives to a
/// built-in one sleeps behind that one: it is not listed, changed or removed until the file
/// lets the name go again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Book {
    made: Vec<Made>,
    looks: Vec<Look>,
}

impl Book {
    pub fn new(mut made: Vec<Made>, looks: Vec<Look>) -> Self {
        made.sort_by(|a, b| {
            (a.created_at_ms, &a.persona_id).cmp(&(b.created_at_ms, &b.persona_id))
        });
        Self { made, looks }
    }

    /// A custom contact's creation time. Built-in contacts have no stored creation time.
    pub fn created_at(&self, id: &str) -> i64 {
        self.made
            .iter()
            .find(|contact| contact.persona_id == id)
            .map_or(0, |contact| contact.created_at_ms)
    }

    /// Apply a reviewed migration to a saved contact.
    pub fn set_stored_voice(&mut self, id: &str, voice: &str) -> Option<&Made> {
        let contact = self
            .made
            .iter_mut()
            .find(|contact| contact.persona_id == id)?;
        contact.voice_id = voice.to_owned();
        Some(contact)
    }

    fn look_of(&self, persona: &Value) -> Option<&Look> {
        let id = persona["id"].as_str()?;
        self.looks.iter().find(|look| look.persona_id == id)
    }

    /// A built-in persona as an app is told it, with what its owner changed of it. Its tier stays
    /// its own under another name; `original_name` is there where anything of it is changed.
    fn dressed(&self, mut persona: Value) -> Value {
        if let Some(look) = self.look_of(&persona) {
            let id = look.persona_id.as_str();
            let own = look.name.is_some() || look.voice_id.is_some() || look.personality.is_some();
            if own || look.avatar.is_some() || persona["avatar_symbol"] != *look.avatar_symbol {
                persona["original_name"] = persona["name"].clone();
            }
            for (key, own) in [
                ("name", &look.name),
                ("voice_id", &look.voice_id),
                ("personality", &look.personality),
            ] {
                if let Some(own) = own {
                    persona[key] = json!(own);
                }
            }
            persona["avatar_symbol"] = json!(look.avatar_symbol);
            if let Some(digest) = &look.avatar {
                let address = portraits::address(AVATARS, id, version(digest));
                persona["avatar_url"] = json!(address);
            }
            // What an app has seen of it, in a word: the same for the same content.
            if persona["original_name"].is_string() {
                persona["revision"] = json!(version(&crate::live_call::digest(&persona)));
            }
        }
        persona
    }

    /// The built-in persona of this name, as an app is told it.
    fn built_in(&self, built_in: &[Value], name: &str) -> Option<Value> {
        let named = |persona: &&Value| {
            let own = self.look_of(persona).and_then(|look| look.name.as_deref());
            own.or(persona["name"].as_str())
                .is_some_and(|known| one_name(known, name))
        };
        built_in
            .iter()
            .find(named)
            .map(|persona| self.dressed(persona.clone()))
    }

    /// A picture made for a persona of the owner's, by its id: the digest it is kept under set
    /// and nothing else changed (`personas.update_avatar`: only how it looks). What is to be
    /// kept for it; `None` where no persona of the owner's that is awake has that id.
    pub fn set_picture(
        &mut self,
        owner: &Owner<'_>,
        persona_id: &str,
        digest: &str,
    ) -> Option<Made> {
        let built_in = builtins(owner);
        let at = self.made.iter().position(|made| {
            made.persona_id == persona_id && self.built_in(&built_in, &made.name).is_none()
        })?;
        self.made[at].avatar = Some(digest.to_string());
        Some(self.made[at].clone())
    }

    /// The personas the owner made that are awake: no built-in persona has their name.
    fn awake<'a>(&'a self, built_in: &'a [Value]) -> impl Iterator<Item = &'a Made> {
        self.made
            .iter()
            .filter(|made| self.built_in(built_in, &made.name).is_none())
    }

    fn made_at(&self, built_in: &[Value], name: &str) -> Option<usize> {
        let at = self
            .made
            .iter()
            .position(|made| one_name(&made.name, name))?;
        self.built_in(built_in, name).is_none().then_some(at)
    }

    /// Every persona, as an app is told them: the built-in ones in the roster's order, then
    /// the owner's in the order he made them.
    pub fn listed(&self, owner: &Owner<'_>) -> Vec<Value> {
        let built_in = builtins(owner);
        let own: Vec<Value> = self.awake(&built_in).map(told).collect();
        let dressed = built_in.into_iter().map(|persona| self.dressed(persona));
        dressed.chain(own).collect()
    }

    /// The persona of this name as it is kept, whoever made it: its voices, how it speaks,
    /// its symbol and what is in its picture. What an agent made under the name takes on.
    pub fn named(&self, owner: &Owner<'_>, name: &str) -> Option<Value> {
        let name = clarp_speech::listen::strip(name);
        let built_in = builtins(owner);
        if let Some(persona) = self.built_in(&built_in, name) {
            return Some(persona);
        }
        self.made_at(&built_in, name).map(|at| told(&self.made[at]))
    }

    /// The digest of the picture a persona has of its own, by the persona's id.
    pub fn picture_of(&self, owner: &Owner<'_>, persona_id: &str) -> Option<String> {
        let built_in = builtins(owner);
        if built_in.iter().any(|persona| persona["id"] == persona_id) {
            let look = self
                .looks
                .iter()
                .find(|look| look.persona_id == persona_id)?;
            return look.avatar.clone();
        }
        let mut awake = self.awake(&built_in);
        awake
            .find(|made| made.persona_id == persona_id)?
            .avatar
            .clone()
    }

    /// What an agent that goes by this name has a copy of; `None` where no persona has it.
    pub fn worn(&self, owner: &Owner<'_>, name: &str) -> Option<Worn> {
        let persona = self.named(owner, name)?;
        let of_persona = |key: &str| persona[key].as_str().unwrap_or("").to_string();
        Some(Worn {
            personality: of_persona("personality"),
            voice_id: of_persona("voice_id"),
            avatar_symbol: of_persona("avatar_symbol"),
            avatar: self.picture_of(owner, &of_persona("id")),
        })
    }

    /// The voices of Cartesia's that personas have: what a new persona is not given first.
    pub fn voices(&self, owner: &Owner<'_>) -> HashSet<String> {
        let built_in = builtins(owner);
        let stored = built_in.iter().filter_map(|persona| {
            let own = self
                .look_of(persona)
                .and_then(|look| look.voice_id.as_deref());
            own.or(persona["voice_id"].as_str())
        });
        let of_made = self.awake(&built_in).map(|made| made.voice_id.as_str());
        stored.chain(of_made).filter_map(cartesia_of).collect()
    }

    /// The owner makes a persona. `new` is the id it gets and the voice it is given when
    /// its maker names none. Refused in the Python Host's words.
    pub fn create(
        &mut self,
        owner: &Owner<'_>,
        wanted: &Wanted<'_>,
        new: (&str, &str),
        now_ms: i64,
    ) -> Result<Change, String> {
        let (id, voice) = new;
        let built_in = builtins(owner);
        let name = named(wanted.name).ok_or(NAME_NEEDED)?;
        let taken_by_made = self.made.iter().any(|made| one_name(&made.name, &name));
        if self.built_in(&built_in, &name).is_some() || taken_by_made {
            return Err(taken(&name));
        }
        let personality = whole_personality(wanted.personality)?.to_string();
        let picture = picture(wanted.picture)?;
        let made = Made {
            persona_id: id.to_string(),
            name,
            voice_id: match wanted.voice_id {
                "" => voice.to_string(),
                named => named.to_string(),
            },
            avatar_symbol: python::first(wanted.avatar_symbol, SYMBOL_MOST).to_string(),
            avatar: picture.as_ref().map(|(_, digest)| digest.clone()),
            personality,
            created_at_ms: now_ms,
        };
        self.made.push(made.clone());
        Ok(Change {
            kept: Kept::Made(made),
            picture: picture.map(|(bytes, _)| bytes),
        })
    }

    /// The owner changes a persona, named as it was. Of a built-in one his version is kept and
    /// the original stays beside it; what he leaves empty of its name, voice and personality
    /// stays. `voice` is the one a persona without any is given.
    pub fn update(
        &mut self,
        owner: &Owner<'_>,
        original: &str,
        wanted: &Wanted<'_>,
        voice: &str,
    ) -> Result<Change, String> {
        let original = clarp_speech::listen::strip(original);
        let built_in = builtins(owner);
        if let Some(persona) = self.built_in(&built_in, original) {
            return self.update_built_in(&built_in, &persona, original, wanted);
        }
        let at = self.made_at(&built_in, original).ok_or(NOT_CHANGEABLE)?;
        let name = named(wanted.name).ok_or(NAME_NEEDED_TO_CHANGE)?;
        let other = self
            .made
            .iter()
            .position(|made| one_name(&made.name, &name));
        if other.is_some_and(|other| other != at) || self.built_in(&built_in, &name).is_some() {
            return Err(taken(&name));
        }
        let personality = whole_personality(wanted.personality)?.to_string();
        let picture = picture(wanted.picture)?;
        let held = &mut self.made[at];
        held.name = name;
        held.voice_id = match (wanted.voice_id, held.voice_id.as_str()) {
            ("", "") => voice.to_string(),
            ("", kept) => kept.to_string(),
            (named, _) => named.to_string(),
        };
        held.avatar_symbol = python::first(wanted.avatar_symbol, SYMBOL_MOST).to_string();
        if let Some((_, digest)) = &picture {
            held.avatar = Some(digest.clone());
        }
        held.personality = personality;
        Ok(Change {
            kept: Kept::Made(held.clone()),
            picture: picture.map(|(bytes, _)| bytes),
        })
    }

    fn update_built_in(
        &mut self,
        built_in: &[Value],
        persona: &Value,
        original: &str,
        wanted: &Wanted<'_>,
    ) -> Result<Change, String> {
        let strip = clarp_speech::listen::strip;
        let held = |key: &str| persona[key].as_str().unwrap_or("");
        let as_built = built_in
            .iter()
            .find(|shipped| shipped["id"] == persona["id"]);
        let as_built =
            |key: &str| as_built.map_or("", |shipped| shipped[key].as_str().unwrap_or(""));
        // The name as the request itself calls the persona is no other name.
        let name = match strip(wanted.name) {
            said if said.is_empty() || said == original => held("name").to_string(),
            said => named(said).ok_or(NAME_NEEDED_TO_CHANGE)?,
        };
        if !one_name(&name, held("name"))
            && (self.built_in(built_in, &name).is_some()
                || self.made.iter().any(|made| one_name(&made.name, &name)))
        {
            return Err(taken(&name));
        }
        let personality = whole_personality(strip(wanted.personality))?;
        let personality = match personality {
            "" => held("personality"),
            said => said,
        };
        let voice_id = match other_voices(held("voice_id"), wanted.voice_id) {
            true => wanted.voice_id,
            false => held("voice_id"),
        };
        let own = |key: &str, now: &str| (now != as_built(key)).then(|| now.to_string());
        let picture = picture(wanted.picture)?;
        let before = self.look_of(persona).and_then(|look| look.avatar.clone());
        let look = Look {
            persona_id: held("id").to_string(),
            avatar_symbol: python::first(wanted.avatar_symbol, SYMBOL_MOST).to_string(),
            avatar: picture
                .as_ref()
                .map(|(_, digest)| digest.clone())
                .or(before),
            name: own("name", &name),
            voice_id: own("voice_id", voice_id),
            personality: own("personality", personality),
        };
        self.looks.retain(|held| held.persona_id != look.persona_id);
        self.looks.push(look.clone());
        Ok(Change {
            kept: Kept::Look(look),
            picture: picture.map(|(bytes, _)| bytes),
        })
    }

    /// A built-in persona that has another name keeps the face that was shipped for its own: a
    /// picture is found by the name. Nothing where it has one of its own already.
    pub fn keep_face(&mut self, persona_id: &str, digest: &str) -> Option<Look> {
        let look = self
            .looks
            .iter_mut()
            .find(|look| look.persona_id == persona_id && look.avatar.is_none())?;
        look.avatar = Some(digest.to_string());
        Some(look.clone())
    }

    /// A built-in persona is the original again: what the owner changed of it is gone. Its id;
    /// refused for one that is not built in, and where its name is another persona's by now.
    pub fn restore(&mut self, owner: &Owner<'_>, name: &str) -> Result<String, String> {
        let built_in = builtins(owner);
        let name = clarp_speech::listen::strip(name);
        let persona = self.built_in(&built_in, name).ok_or(NO_ORIGINAL)?;
        let id = persona["id"].as_str().unwrap_or("").to_string();
        let original = persona["original_name"].as_str().unwrap_or("");
        if !original.is_empty() && !one_name(original, persona["name"].as_str().unwrap_or("")) {
            let others = self.built_in(&built_in, original).is_some()
                || self.made.iter().any(|made| one_name(&made.name, original));
            if others {
                return Err(taken(original));
            }
        }
        self.looks.retain(|look| look.persona_id != id);
        Ok(id)
    }

    /// The owner removes a persona of his own. `None`: there is none of that name, or it
    /// is built in.
    pub fn delete(&mut self, owner: &Owner<'_>, name: &str) -> Option<Made> {
        let at = self.made_at(&builtins(owner), clarp_speech::listen::strip(name))?;
        Some(self.made.remove(at))
    }

    /// A persona as an app is told it, by what a change left to keep.
    pub fn told(&self, owner: &Owner<'_>, kept: &Kept) -> Value {
        match kept {
            Kept::Made(made) => told(made),
            Kept::Look(look) => {
                let all = builtins(owner).into_iter();
                let mut found = all.filter(|persona| persona["id"] == look.persona_id.as_str());
                found
                    .next()
                    .map_or(Value::Null, |persona| self.dressed(persona))
            }
        }
    }
}
