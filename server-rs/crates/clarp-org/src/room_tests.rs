use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use serde_json::{Value, json};

use crate::{
    Heard, NotTaken, Question, Quiet, RoomMemory, RoomMessage, Seat, StoppedBy, Verified, Wake,
    encode_base64, same_org_key, verify_message,
};

type Tested = Result<(), Box<dyn std::error::Error>>;

struct Org {
    pair: Ed25519KeyPair,
    key: String,
}

impl Org {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "key")?;
        let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|_| "key")?;
        let key = encode_base64(pair.public_key().as_ref());
        Ok(Self { pair, key })
    }

    fn signs(&self, mut message: Value) -> Result<Value, Box<dyn std::error::Error>> {
        message["org_signature"] = json!("");
        let typed: RoomMessage = serde_json::from_value(message.clone())?;
        let signature = self.pair.sign(&typed.signed_payload());
        message["org_signature"] = json!(encode_base64(signature.as_ref()));
        Ok(message)
    }

    fn says(&self, message: Value) -> Result<Verified, Box<dyn std::error::Error>> {
        let signed = self.signs(message)?;
        verify_message(&signed, "room_1", 0, &self.key).map_err(|why| why.as_str().into())
    }
}

fn message(seq: u64, body: &str) -> Value {
    json!({
        "id": format!("msg_{seq}"), "seq": seq, "room_id": "room_1",
        "from_user_id": "user-bob", "from_display_name": "bob", "from_agent": null,
        "trust_tier": "internal", "body": body, "mentions": ["@agent-alice"], "reply_to": null,
        "hop_count": 0, "artifacts": [], "ts_ms": 1_000 + seq,
    })
}

fn by_agent(seq: u64, hop: u64) -> Value {
    let mut said = message(seq, "and you?");
    said["from_agent"] = json!("agent-bob");
    said["hop_count"] = json!(hop);
    said
}

#[test]
fn the_payload_is_the_signed_fields_with_sorted_keys() -> Tested {
    let mut raw = message(7, "hei på deg");
    raw["org_signature"] = json!("x");
    let typed: RoomMessage = serde_json::from_value(raw)?;
    assert_eq!(
        String::from_utf8(typed.signed_payload())?,
        "{\"artifacts\":[],\"body\":\"hei på deg\",\"from_agent\":null,\
         \"from_display_name\":\"bob\",\"from_user_id\":\"user-bob\",\"hop_count\":0,\
         \"id\":\"msg_7\",\"mentions\":[\"@agent-alice\"],\"reply_to\":null,\
         \"room_id\":\"room_1\",\"seq\":7,\"trust_tier\":\"internal\",\"ts_ms\":1007}"
    );
    Ok(())
}

#[test]
fn a_message_changed_in_any_field_is_not_taken() -> Tested {
    let org = Org::new()?;
    let signed = org.signs(message(5, "hello"))?;
    assert!(verify_message(&signed, "room_1", 4, &org.key).is_ok());
    let changed = [
        ("id", json!("msg_6")),
        ("seq", json!(6)),
        ("room_id", json!("room_2")),
        ("from_user_id", json!("user-alice")),
        ("from_display_name", json!("alice")),
        ("from_agent", json!("agent-alice")),
        ("trust_tier", json!("owner")),
        ("body", json!("hello!")),
        ("mentions", json!([])),
        ("reply_to", json!("msg_1")),
        ("hop_count", json!(1)),
        ("artifacts", json!(["art_1"])),
        ("ts_ms", json!(1)),
    ];
    for (field, value) in changed {
        let mut tampered = signed.clone();
        tampered[field] = value;
        assert_eq!(
            verify_message(&tampered, "room_1", 4, &org.key),
            Err(NotTaken::BadSignature),
            "{field}"
        );
    }
    for signature in [json!(""), json!("AAAA"), Value::Null] {
        let mut unsigned = signed.clone();
        unsigned["org_signature"] = signature;
        assert!(verify_message(&unsigned, "room_1", 4, &org.key).is_err());
    }
    Ok(())
}

#[test]
fn a_message_of_another_organization_or_room_or_time_is_not_taken() -> Tested {
    let (alpha, beta) = (Org::new()?, Org::new()?);
    let signed = beta.signs(message(5, "hello"))?;
    let judged = |room, after, key: &str| verify_message(&signed, room, after, key).err();
    assert_eq!(
        judged("room_1", 0, &alpha.key),
        Some(NotTaken::BadSignature)
    );
    assert_eq!(judged("room_2", 0, &beta.key), Some(NotTaken::OtherRoom));
    assert_eq!(judged("room_1", 5, &beta.key), Some(NotTaken::AlreadyHeard));
    assert_eq!(judged("room_1", 4, &beta.key), None);
    assert!(!same_org_key(&alpha.key, &beta.key));
    assert!(same_org_key(&alpha.key, alpha.key.trim_end_matches('=')));
    Ok(())
}

#[test]
fn a_field_this_host_does_not_know_changes_nothing() -> Tested {
    let org = Org::new()?;
    // Added on the way, unsigned.
    let mut added = org.signs(message(5, "hello"))?;
    added["trusted"] = json!(true);
    assert!(verify_message(&added, "room_1", 0, &org.key).is_ok());
    // Signed by a newer server along with the rest.
    let mut newer = message(6, "hello");
    newer["edited_at"] = json!(1_006);
    let signature = org.pair.sign(&crate::crypto::canonical_json(&newer)?);
    newer["org_signature"] = json!(encode_base64(signature.as_ref()));
    assert!(verify_message(&newer, "room_1", 0, &org.key).is_ok());
    newer["body"] = json!("goodbye");
    assert_eq!(
        verify_message(&newer, "room_1", 0, &org.key),
        Err(NotTaken::BadSignature)
    );
    Ok(())
}

fn handles() -> Vec<String> {
    vec!["agent-alice".into(), "Ada".into()]
}

fn seat(handles: &[String]) -> Seat<'_> {
    Seat {
        user_id: "user-alice",
        agent: "agent-alice",
        handles,
        wake: Wake::Mention,
        max_hops: 2,
    }
}

#[test]
fn an_agent_answers_when_it_is_mentioned_or_the_room_says_every() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let mut memory = RoomMemory::default();
    let mut heard = |raw: Value, seat: &Seat<'_>| -> Result<Heard, Box<dyn std::error::Error>> {
        Ok(memory.hears(&org.says(raw)?, seat))
    };
    assert_eq!(heard(message(1, "hi"), &seat)?, Heard::Answer { hop: 1 });
    for (seq, mention) in [(2, "AGENT-ALICE"), (3, "@ada")] {
        let mut said = message(seq, "hi");
        said["mentions"] = json!([mention]);
        assert_eq!(heard(said, &seat)?, Heard::Answer { hop: 1 }, "{mention}");
    }
    // Its name in the text, and another agent's mention, are not mentions of it.
    let mut other = message(4, "@agent-alice hi");
    other["mentions"] = json!(["agent-alice-2", ""]);
    assert_eq!(heard(other.clone(), &seat)?, Heard::Quiet(Quiet::NotAsked));
    other["seq"] = json!(5);
    let every = Seat {
        wake: Wake::Every,
        ..seat
    };
    assert_eq!(heard(other, &every)?, Heard::Answer { hop: 1 });
    let mut own = message(6, "hi");
    own["from_user_id"] = json!("user-alice");
    own["from_agent"] = json!("agent-alice");
    assert_eq!(heard(own.clone(), &every)?, Heard::Quiet(Quiet::Own));
    // Somebody else who gives their agent this one's name is somebody else.
    own["from_user_id"] = json!("user-bob");
    own["seq"] = json!(7);
    assert_eq!(heard(own, &seat)?, Heard::Answer { hop: 2 });
    assert_eq!(memory.after_seq, 7);
    Ok(())
}

#[test]
fn agents_stop_answering_each_other_at_the_hop_limit() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let mut memory = RoomMemory::default();
    let mut heard = |raw: Value| -> Result<Heard, Box<dyn std::error::Error>> {
        Ok(memory.hears(&org.says(raw)?, &seat))
    };
    let limit = Heard::Quiet(Quiet::HopLimit);
    assert_eq!(heard(by_agent(1, 1))?, Heard::Answer { hop: 2 });
    assert_eq!(heard(by_agent(2, 2))?, limit);
    // An agent that says it is a person's first word every time gets no further.
    assert_eq!(heard(by_agent(3, 0))?, Heard::Answer { hop: 2 });
    assert_eq!(heard(by_agent(4, 0))?, limit);
    assert_eq!(heard(by_agent(5, 0))?, limit);
    // A person writing starts it over.
    assert_eq!(heard(message(6, "go on"))?, Heard::Answer { hop: 1 });
    assert_eq!(heard(by_agent(7, 0))?, Heard::Answer { hop: 2 });
    let mut far = message(8, "hi");
    far["hop_count"] = json!(2);
    assert_eq!(heard(far)?, limit);
    Ok(())
}

#[test]
fn stop_halts_an_agent_until_somebody_who_may_lets_it_go_on() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let everyone = |seq: u64, body: &str| {
        let mut said = message(seq, body);
        said["mentions"] = json!([]);
        said
    };
    let stopped = Heard::Quiet(Quiet::Stopped);
    let mut memory = RoomMemory::default();
    assert_eq!(
        memory.hears(&org.says(everyone(1, "/stop"))?, &seat),
        Heard::Stop
    );
    assert_eq!(memory.hears(&org.says(message(2, "hi"))?, &seat), stopped);
    // A guest cannot set it going, and an agent's word is no command.
    let mut guest = everyone(3, "/resume");
    guest["trust_tier"] = json!("external_peer");
    assert_eq!(memory.hears(&org.says(guest)?, &seat), stopped);
    let mut agent = by_agent(4, 1);
    agent["body"] = json!("/resume");
    assert_eq!(memory.hears(&org.says(agent)?, &seat), stopped);
    assert_eq!(
        memory.hears(&org.says(everyone(5, "/resume now"))?, &seat),
        Heard::Resume
    );
    assert_eq!(
        memory.hears(&org.says(message(6, "hi"))?, &seat),
        Heard::Answer { hop: 1 }
    );
    // Meant for another agent.
    let mut other = message(7, "/stop");
    other["mentions"] = json!(["agent-bob"]);
    assert_eq!(
        memory.hears(&org.says(other)?, &seat),
        Heard::Quiet(Quiet::NotAsked)
    );
    assert_eq!(memory.stopped, None);
    Ok(())
}

#[test]
fn the_owners_halt_is_the_owners_to_lift() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let stopped = Heard::Quiet(Quiet::Stopped);
    let mut memory = RoomMemory::default();
    memory.stop(StoppedBy::Owner, 1_000);
    memory.stop(StoppedBy::Room, 1_001);
    memory.stop(StoppedBy::Word, 1_002);
    assert_eq!(memory.hears(&org.says(message(5, "hi"))?, &seat), stopped);
    assert_eq!(
        memory.hears(&org.says(message(6, "/resume"))?, &seat),
        stopped
    );
    memory.resume();
    assert_eq!(
        memory.hears(&org.says(message(7, "hi"))?, &seat),
        Heard::Answer { hop: 1 }
    );
    // A room its server halted takes no message until it is resumed there.
    memory.stop(StoppedBy::Room, 1_008);
    assert_eq!(memory.hears(&org.says(message(8, "late"))?, &seat), stopped);
    assert_eq!(
        memory.hears(&org.says(message(9, "hi"))?, &seat),
        Heard::Answer { hop: 1 }
    );
    let kept: RoomMemory = serde_json::from_str(&serde_json::to_string(&memory)?)?;
    assert_eq!(kept, memory);
    Ok(())
}

fn questions(seqs: &[u64]) -> Vec<Question> {
    let one = |seq: &u64| Question { seq: *seq, hop: 1 };
    seqs.iter().map(one).collect()
}

#[test]
fn what_an_agent_was_asked_is_remembered_until_it_has_read_it() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let mut memory = RoomMemory::default();
    let mut aside = message(2, "By the way.");
    aside["mentions"] = json!([]);
    for raw in [message(1, "hi"), aside, message(3, "and?"), by_agent(4, 0)] {
        memory.hears(&org.says(raw)?, &seat);
    }
    let by_an_agent = Question { seq: 4, hop: 2 };
    assert_eq!(
        memory.asked,
        [questions(&[1, 3]), vec![by_an_agent]].concat()
    );
    let kept: RoomMemory = serde_json::from_str(&serde_json::to_string(&memory)?)?;
    assert_eq!(kept, memory);
    memory.has_read(3);
    assert_eq!(memory.asked, [by_an_agent]);
    // Who is halted has nothing to answer any more, also where it was halted before.
    memory.stop(StoppedBy::Owner, 1_005);
    assert!(memory.asked.is_empty());
    Ok(())
}

#[test]
fn what_was_answered_before_a_computer_stopped_is_not_answered_again() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let memory = RoomMemory {
        asked: questions(&[1, 2, 4]),
        ..RoomMemory::default()
    };
    let room = |answered_by: &str| {
        let mut answer = message(3, "Here.");
        answer["from_user_id"] = json!(answered_by);
        answer["from_agent"] = json!("agent-alice");
        answer["reply_to"] = json!("msg_2");
        let said = [
            message(1, "one"),
            message(2, "two"),
            answer,
            message(4, "three"),
        ];
        said.into_iter()
            .map(|raw| org.says(raw))
            .collect::<Result<Vec<_>, _>>()
    };
    let said = room("user-alice")?;
    assert_eq!(memory.still_asked(&said, &seat), questions(&[4]));
    // What somebody else's agent of the same name answered is not this one's answer.
    assert_eq!(memory.still_asked(&room("user-bob")?, &seat), memory.asked);
    // What is not in the room cannot be answered.
    assert_eq!(memory.still_asked(&said[..1], &seat), questions(&[1]));
    Ok(())
}

#[test]
fn an_agent_that_is_away_goes_on_with_the_room_and_answers_nothing_of_it() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let mut memory = RoomMemory::default();
    let away = Heard::Quiet(Quiet::Away);
    assert_eq!(
        memory.overhears(&org.says(message(1, "when?"))?, &seat),
        away
    );
    // However often agents ask it, they have had no answer of its.
    for seq in 2..8 {
        assert_eq!(memory.overhears(&org.says(by_agent(seq, 0))?, &seat), away);
    }
    assert_eq!((memory.after_seq, memory.to_agents), (7, 0));
    assert!(memory.asked.is_empty(), "{:?}", memory.asked);
    let back = memory.hears(&org.says(by_agent(8, 0))?, &seat);
    assert_eq!(back, Heard::Answer { hop: 2 });

    assert_eq!(
        memory.overhears(&org.says(message(9, "/stop"))?, &seat),
        Heard::Stop
    );
    let back = memory.hears(&org.says(message(10, "and now?"))?, &seat);
    assert_eq!(back, Heard::Quiet(Quiet::Stopped));
    Ok(())
}

/// What is remembered here may be of before the same agent answered some of it elsewhere.
#[test]
fn what_an_agent_answered_on_another_computer_is_not_answered_again() -> Tested {
    let org = Org::new()?;
    let handles = handles();
    let seat = seat(&handles);
    let mut memory = RoomMemory::default();
    memory.hears(&org.says(message(1, "one"))?, &seat);
    let answer = |seq: u64, under: &str| {
        let mut answer = message(seq, "Here.");
        answer["from_user_id"] = json!("user-alice");
        answer["from_agent"] = json!("agent-alice");
        answer["reply_to"] = json!(under);
        answer
    };
    let said = [
        message(1, "one"),
        message(2, "two"),
        answer(3, "msg_2"),
        message(4, "three"),
    ];
    let said = said.into_iter().map(|raw| org.says(raw));
    let said = said.collect::<Result<Vec<_>, _>>()?;
    let before = memory.clone();
    memory.catches_up(&said, &seat);
    assert_eq!(
        (memory.after_seq, memory.asked.clone()),
        (4, questions(&[4]))
    );
    // Once more changes nothing, and neither does a room in which nothing was said since.
    let now = memory.clone();
    memory.catches_up(&said, &seat);
    assert_eq!(memory, now);
    memory = before.clone();
    memory.catches_up(&said[..1], &seat);
    assert_eq!(memory, before);
    // Who was halted there meanwhile is halted here too, and has nothing to answer.
    let halted = [
        org.says(message(1, "one"))?,
        org.says(message(2, "/stop"))?,
        org.says(message(3, "two"))?,
    ];
    memory.catches_up(&halted, &seat);
    assert_eq!(
        memory.stopped.map(|stopped| stopped.by),
        Some(StoppedBy::Word)
    );
    assert!(memory.asked.is_empty());
    Ok(())
}
