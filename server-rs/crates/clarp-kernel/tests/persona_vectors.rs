//! The personas a Host has built in, against the Python Host's.
//!
//! `fixtures/persona-vectors.json` is written by `server-rs/tools/persona-vectors.py`: what the
//! Python Host lists as its personas under several made-up owner's files, and which kind of
//! tool and which way of speaking it gives a name. The same must be listed here; only the
//! order is this Host's own (the roster's), and is checked as that.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use clarp_kernel::personas::{
    Book, Owner, Wanted, archetype, builtins, named, other_voices, personality, tier,
};
use clarp_kernel::{
    said::{self, Voices},
    voice_names::Snapshot,
    voice_pool::{Pool, User},
    voice_profile::HostView,
};
use serde_json::{Value, json};

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/persona-vectors.json")).unwrap()
}

fn table(value: &Value) -> Vec<(String, String)> {
    let pairs = value.as_array().unwrap().iter();
    pairs
        .map(|pair| {
            (
                pair[0].as_str().unwrap().to_string(),
                pair[1].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn a_name_has_the_kind_of_tool_and_the_way_of_speaking_the_python_host_gives_it() {
    let vectors = vectors();
    let asked = vectors["asked"].as_array().unwrap();
    assert!(asked.len() >= 20);
    for case in asked {
        let name = case["name"].as_str().unwrap();
        assert_eq!(
            tier(name),
            case["tier"].as_str().unwrap_or(""),
            "the kind of {name:?}"
        );
        assert_eq!(
            personality(name),
            case["personality"].as_str().unwrap(),
            "how {name:?} speaks"
        );
    }
    assert_eq!(archetype("Claude-5628"), "Claude");
    assert_eq!(archetype("mike-zzzz"), "mike-zzzz");
    assert_eq!(archetype("Mike"), "Mike");
    assert_eq!(archetype("a-b-00ff"), "a-b");
}

#[test]
fn the_personas_built_in_are_the_python_hosts_under_every_owners_file() {
    let vectors = vectors();
    let cases = vectors["cases"].as_array().unwrap();
    assert!(cases.len() >= 3);
    for case in cases {
        let said = case["case"]["name"].as_str().unwrap();
        let owner = &case["case"]["owner"];
        let (roster, cartesia, gemini) = (
            table(&owner["roster"]),
            table(&owner["cartesia"]),
            table(&owner["gemini"]),
        );
        let listed = builtins(&Owner {
            roster: &roster,
            cartesia: &cartesia,
            gemini: &gemini,
        });
        let expected = case["personas"].as_array().unwrap();
        assert!(expected.len() >= 83, "{said}");
        assert_eq!(listed.len(), expected.len(), "{said}: how many");
        // Each persona, by its id: every field as the Python Host says it.
        for persona in expected {
            let id = persona["id"].as_str().unwrap();
            let here = listed.iter().find(|here| here["id"] == id);
            assert_eq!(here, Some(persona), "{said}: {id}");
        }
        // In the roster's order, the owner's own names after it.
        let names: Vec<&str> = listed
            .iter()
            .map(|persona| persona["name"].as_str().unwrap())
            .collect();
        assert_eq!(&names[..3], ["Mike", "Rachel", "Domi"], "{said}");
        let own: Vec<&str> = roster
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| *name != "Mike")
            .collect();
        assert_eq!(
            &names[names.len() - own.len()..],
            own.as_slice(),
            "{said}: the owner's own names last"
        );
    }
}

/// A persona without what this Host alone says of it: the name of the original it can go back to.
fn without_original(mut persona: Value) -> Value {
    persona.as_object_mut().unwrap().remove("original_name");
    persona.as_object_mut().unwrap().remove("revision");
    persona
}

#[test]
fn the_owner_makes_changes_and_removes_personas_as_on_the_python_host() {
    let vectors = vectors();
    let rooms = vectors["own"].as_array().unwrap();
    assert!(rooms.len() >= 2);
    let (mut made, mut refused_steps, mut pictures, mut corrected) = (0, 0, 0, 0);
    for room in rooms {
        let room_name = room["room"]["name"].as_str().unwrap();
        let file = &room["room"]["owner"];
        let (roster, cartesia, gemini) = (
            table(&file["roster"]),
            table(&file["cartesia"]),
            table(&file["gemini"]),
        );
        let owner = Owner {
            roster: &roster,
            cartesia: &cartesia,
            gemini: &gemini,
        };
        let host = HostView {
            voices: Voices {
                provider: said::CARTESIA.into(),
                gemini_voices: gemini.clone(),
                ..Default::default()
            }
            .with_cartesia(&cartesia),
            ..Default::default()
        };
        let pool = Pool {
            host: &host,
            configured_cartesia: &[],
            catalogue: &Snapshot::default(),
            roster: &roster,
        };
        let assigned = |book: &Book, name: &str, voice: &str| {
            let contacts = book.listed(&owner);
            let users: Vec<_> = contacts
                .iter()
                .map(|contact| User {
                    name: contact["name"].as_str().unwrap(),
                    stored: contact["voice_id"].as_str().unwrap(),
                    builtin: contact["builtin"] == true,
                    archived: false,
                    agent_id: None,
                    created_at_ms: book.created_at(contact["id"].as_str().unwrap()),
                })
                .collect();
            pool.assign(name, voice, &users, Default::default).stored
        };
        let mut book = Book::default();
        for (at, step) in room["steps"].as_array().unwrap().iter().enumerate() {
            let (what, given) = step["step"].as_object().unwrap().iter().next().unwrap();
            let said = |key: &str| given[key].as_str().unwrap_or("");
            let answered = &step["answered"];
            let refused = step["refused"].as_str();
            let plain = said("voice_id");
            let name = named(said("name")).unwrap_or_else(|| said("name").to_string());
            let original = said("original_name");
            let current = book.named(&owner, original);
            let stored = current
                .as_ref()
                .and_then(|contact| contact["voice_id"].as_str())
                .unwrap_or("");
            let voice = match what.as_str() {
                "create" => assigned(&book, &name, plain),
                // As the Host does: a built-in one's voices sent back as they were are no choice.
                "update"
                    if current
                        .as_ref()
                        .is_some_and(|contact| contact["builtin"] == true)
                        && !other_voices(stored, plain) =>
                {
                    String::new()
                }
                "update" => clarp_kernel::voice_pool::contact_voice_edit(
                    stored,
                    plain,
                    given["base_voice_id"].as_str(),
                    |voice| assigned(&book, &name, voice),
                ),
                _ => String::new(),
            };
            let wanted = Wanted {
                name: said("name"),
                voice_id: &voice,
                avatar_symbol: said("avatar_symbol"),
                personality: said("personality"),
                picture: said("avatar_base64"),
            };
            let about = format!("{room_name}, step {at}: {what} {given}");
            let before = book.clone();
            let changed = match what.as_str() {
                // The id is the Python Host's own draw: taken from what it answered.
                "create" => {
                    let id = answered["id"].as_str().unwrap_or("persona-never-made");
                    let now = i64::try_from(at).unwrap();
                    Some(book.create(&owner, &wanted, (id, ""), now))
                }
                "update" => Some(book.update(&owner, original, &wanted, "")),
                _ => None,
            };
            // The Python Host answered a built-in persona as changed and kept no more than its look.
            // This Host keeps the rest too, and refuses a name another persona has; from there on
            // the two are compared with the look alone.
            let look = Wanted {
                name: "",
                voice_id: "",
                personality: "",
                ..wanted
            };
            let changed = match changed {
                Some(Err(why)) if refused.is_none() && answered["builtin"] == true => {
                    assert_eq!(why, format!("{name} already exists."), "{about}");
                    assert!(book.named(&owner, &name).is_some(), "{about}");
                    corrected += 1;
                    Some(book.update(&owner, original, &look, ""))
                }
                Some(Ok(change)) if answered["builtin"] == true => {
                    let told = book.told(&owner, &change.kept);
                    let other = |key: &&str| told[*key] != answered[*key];
                    let kept: Vec<&str> = ["name", "voice_id", "personality"]
                        .into_iter()
                        .filter(other)
                        .collect();
                    for key in &kept {
                        if *key == "voice_id" {
                            assert!(
                                !other_voices(told[*key].as_str().unwrap(), &voice),
                                "{about}"
                            );
                        } else {
                            assert_eq!(told[*key], given[*key], "{about}");
                        }
                    }
                    if kept.is_empty() {
                        Some(Ok(change))
                    } else {
                        corrected += 1;
                        book = before;
                        Some(book.update(&owner, original, &look, ""))
                    }
                }
                changed => changed,
            };
            match changed {
                Some(Ok(change)) => {
                    assert_eq!(refused, None, "{about}");
                    assert_eq!(
                        without_original(book.told(&owner, &change.kept)),
                        *answered,
                        "{about}"
                    );
                    assert_eq!(
                        change.picture.is_some(),
                        !wanted.picture.is_empty(),
                        "{about}"
                    );
                    made += 1;
                    pictures += usize::from(change.picture.is_some());
                }
                Some(Err(why)) => {
                    assert_eq!(Some(why.as_str()), refused, "{about}");
                    refused_steps += 1;
                }
                None => {
                    let removed = book.delete(&owner, given.as_str().unwrap()).is_some();
                    assert_eq!(json!(removed), *answered, "{about}");
                }
            }
            // What the owner made or changed, as the Python Host then lists it. Each is
            // found by its id: the order of the list is each Host's own.
            let whole = book.listed(&owner);
            let listed: Vec<Value> = whole.into_iter().map(without_original).collect();
            let touched = |persona: &&Value| {
                persona["builtin"] == false
                    || persona["avatar_symbol"] != ""
                    || persona["avatar_url"] != ""
            };
            let by_id = |persona: &&Value| persona["id"].as_str().unwrap().to_string();
            let mut here: Vec<&Value> = listed.iter().filter(touched).collect();
            let mut there: Vec<&Value> = step["changed"].as_array().unwrap().iter().collect();
            here.sort_by_key(by_id);
            there.sort_by_key(by_id);
            assert_eq!(here, there, "{about}: what is made or changed afterwards");
            // And every one of them is found by its name, whatever the case of its letters.
            for persona in &here {
                let name = persona["name"].as_str().unwrap();
                let found = book.named(&owner, &name.to_ascii_uppercase());
                assert_eq!(found.map(without_original).as_ref(), Some(*persona));
            }
            // The voice the next persona would be given.
            assert_eq!(
                json!(assigned(&book, "", "{}")),
                step["next_voice"],
                "{about}: the next voice"
            );
        }
    }
    assert!(
        made >= 12 && refused_steps >= 7 && pictures >= 3,
        "{made}, {refused_steps}, {pictures}"
    );
    assert_eq!(corrected, 3);
}

#[test]
fn a_long_personality_is_kept_whole_and_one_over_the_bound_is_refused() {
    use clarp_kernel::personas::{PERSONALITY_MOST, PERSONALITY_TOO_LONG};
    let owner = Owner {
        roster: &[],
        cartesia: &[],
        gemini: &[],
    };
    let mut book = Book::default();
    let long = format!("{}Never skip this last rule.", "🧭é".repeat(4_000));
    let over = "é".repeat(PERSONALITY_MOST + 1);
    let wanted = |personality| Wanted {
        name: "Wanda Test",
        voice_id: "",
        avatar_symbol: "",
        personality,
        picture: "",
    };
    let made = book.create(&owner, &wanted(&long), ("p1", ""), 1).unwrap();
    assert_eq!(book.told(&owner, &made.kept)["personality"], long.as_str());
    let refused = book.update(&owner, "Wanda Test", &wanted(&over), "");
    assert_eq!(refused.unwrap_err(), PERSONALITY_TOO_LONG);
    let kept = book.named(&owner, "Wanda Test").unwrap();
    assert_eq!(
        kept["personality"],
        long.as_str(),
        "a refusal changes nothing"
    );
}

#[test]
fn a_built_in_persona_is_the_owners_own_version_until_it_is_the_original_again() {
    use clarp_kernel::personas::NO_ORIGINAL;
    let owner = Owner::default();
    let mut book = Book::default();
    let original = book.named(&owner, "Mike").unwrap();
    let wanted = |name, voice_id, personality| Wanted {
        name,
        voice_id,
        avatar_symbol: "",
        personality,
        picture: "",
    };
    let (voices, words) = (
        original["voice_id"].as_str(),
        original["personality"].as_str(),
    );
    let same = wanted("Mike", voices.unwrap(), words.unwrap());
    book.update(&owner, "Mike", &same, "").unwrap();
    let now = book.named(&owner, "Mike").unwrap();
    assert_eq!(now, original, "saved without a change, it is the original");

    let voice = r#"{"cartesia":"a-voice-of-the-test"}"#;
    let change = book
        .update(
            &owner,
            "Mike",
            &wanted("Mikkel", voice, "Speaks briefly."),
            "",
        )
        .unwrap();
    let told = book.told(&owner, &change.kept);
    assert_eq!(told["name"], "Mikkel");
    assert_eq!(told["voice_id"], voice);
    assert_eq!(told["personality"], "Speaks briefly.");
    assert_eq!(told["original_name"], "Mike");
    for same in ["id", "tier", "builtin"] {
        assert_eq!(told[same], original[same], "{same}");
    }
    assert_eq!(book.named(&owner, "mikkel"), Some(told.clone()));
    assert_eq!(book.named(&owner, "Mike"), None, "its own name is free");
    assert_eq!(book.worn(&owner, "Mikkel").unwrap().voice_id, voice);
    assert!(book.voices(&owner).contains("a-voice-of-the-test"));
    assert_eq!(
        book.listed(&owner).len(),
        Book::default().listed(&owner).len()
    );

    // What is left empty stays, and a name that is another persona's is refused.
    book.update(&owner, "Mikkel", &wanted("", "", ""), "")
        .unwrap();
    assert_eq!(book.named(&owner, "Mikkel"), Some(told));
    let refused = book.update(&owner, "Mikkel", &wanted("Rachel", "", ""), "");
    assert_eq!(refused.unwrap_err(), "Rachel already exists.");

    // The way back is closed only while another persona has the original's name.
    book.create(&owner, &wanted("Mike", voice, ""), ("p1", ""), 1)
        .unwrap();
    assert_eq!(
        book.restore(&owner, "Mikkel").unwrap_err(),
        "Mike already exists."
    );
    assert_eq!(book.restore(&owner, "Mike").unwrap_err(), NO_ORIGINAL);
    book.delete(&owner, "Mike").unwrap();
    book.restore(&owner, "Mikkel").unwrap();
    assert_eq!(book.named(&owner, "Mike"), Some(original));
    assert_eq!(book, Book::default());
}
