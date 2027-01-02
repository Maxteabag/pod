//! Nobody gets into a direct message but the two people and the agents that they let in. Every door
//! is tried by all who must find it closed, and by those for whom it opens: a door that is closed
//! to everybody would prove nothing.
use doors::{doors, Door};
use org::*;
use scene::{Caller, Scene, WORD};
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[path = "dm_privacy/calls.rs"]
mod calls;
#[path = "dm_privacy/doors.rs"]
mod doors;
#[path = "calls/line.rs"]
mod line;
#[path = "people/org.rs"]
mod org;
#[path = "dm_privacy/routes.rs"]
mod routes;
#[path = "dm_privacy/scene.rs"]
mod scene;
#[path = "calls/sfu.rs"]
mod sfu;

/// What is asked for without naming the room.
const LISTS: [(&str, &str); 12] = [
    ("/v1/rooms", "rooms"),
    ("/v1/dms", "dms"),
    ("/v1/dms/search?q=marigold", "messages"),
    ("/v1/artifacts", "artifacts"),
    ("/v1/artifacts?q=marigold", "artifacts"),
    ("/v1/artifacts?scope=org&q=marigold", "artifacts"),
    ("/v1/artifacts?scope=group:team&q=marigold", "artifacts"),
    ("/v1/artifacts?kind=call_transcript", "artifacts"),
    ("/v1/artifacts?kind=call_transcript&q=marigold", "artifacts"),
    ("/v1/artifacts?payload=none&limit=1", "artifacts"),
    ("/v1/artifacts?q=marigold&limit=200", "artifacts"),
    ("/v1/subscriptions", "subscriptions"),
];

/// Everything there is, and everything that happened since the first of all events.
const PULLS: [&str; 2] = [
    "/v1/pull?include_rooms=1",
    "/v1/pull?include_rooms=1&since=1",
];
const TOPICS: [&str; 5] = [
    "artifact.created",
    "artifact.updated",
    "call.recording_ready",
    "call.transcript_ready",
    "dm.message",
];

/// What an administrator reads about the organization.
const RECORDS: [&str; 7] = [
    "/v1/audit?limit=1000",
    "/v1/audit/verify",
    "/v1/org/compliance/audit",
    "/v1/org/compliance/posture",
    "/v1/compliance/snapshot",
    "/v1/usage/summary",
    "/v1/users",
];

impl Scene {
    /// Everybody who has no part in it finds this door closed, and is not told more than that.
    async fn finds_closed(&self, caller: &Caller, door: &Door) {
        let at = format!("{}: {} {}", caller.name, door.method, door.path);
        let reply = door.knock(&self.org, &caller.who).await;
        let body = String::from_utf8_lossy(&reply.body).to_string();
        let code = reply.json()["error"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        // What only its sender asks for is not there for anybody else.
        let hidden = ["upload_not_found", "seat_not_found"].contains(&&*code);
        let status = if hidden { 404 } else { 403 };
        assert_eq!(reply.status, status, "{at}: {body}");
        // Their own device is told what is the matter with it.
        let own = caller.code != "room_forbidden" && code == caller.code;
        assert!(
            own || door.refusals.contains(&code.as_str()),
            "{at}: {body}"
        );
        self.holds_nothing(&at, &body);
    }

    async fn finds_nothing(&self, caller: &Caller) {
        for (path, field) in LISTS {
            let at = format!("{}: GET {path}", caller.name);
            let reply = self.org.read(path, &caller.who).await;
            let body = reply.json();
            if reply.status == 200 {
                assert_eq!(body[field], json!([]), "{at}");
                // That there is more would be more than they may know.
                let says = |value: &&Value| !value.is_null() && **value != false;
                let said = body.as_object().unwrap().values().filter(says);
                assert_eq!(said.count(), 1, "{at}: {body}");
                continue;
            }
            // Only a person's own app has a list of direct messages at all.
            let codes = [
                "person_required",
                "app_update_required",
                "device_not_approved",
            ];
            let code = body["error"].as_str().unwrap_or_default();
            if field == "subscriptions" {
                assert_eq!((reply.status, code), (403, "host_required"), "{at}");
                continue;
            }
            assert!(reply.status == 403 && codes.contains(&code), "{at}: {body}");
            assert!(!caller.is_person || code == caller.code, "{at}: {body}");
        }
        for path in PULLS {
            let at = format!("{}: GET {path}", caller.name);
            let pulled = self.org.get(path, &caller.who).await;
            self.holds_nothing(&at, &pulled.to_string());
            let told = json!([pulled["artifacts"], pulled["gone"], pulled["rooms"]]);
            assert_eq!(told, json!([[], [], []]), "{at}");
        }
    }

    /// An agent of this Host asks to be told of everything that it may hear.
    async fn subscribe(&self, host: &Person, agent: &str) -> Reply {
        let asked = json!({"agent_name":agent,"topics":TOPICS});
        self.org.post("/v1/subscriptions", host, asked).await
    }

    /// Neither a word of what was said nor the ID of anything in it.
    #[track_caller]
    fn holds_nothing(&self, at: &str, text: &str) {
        self.says_nothing(at, text);
        let Self {
            room,
            plan,
            notes,
            file,
            upload,
            seat,
            ..
        } = self;
        let calls = [&self.running, &self.call, &self.transcript];
        for id in [room, plan, notes, file, upload, seat]
            .into_iter()
            .chain(calls)
        {
            assert!(!text.contains(id.as_str()), "{at}: {text}");
        }
    }

    /// Not a word of what was said, and no hash to know it by.
    #[track_caller]
    fn says_nothing(&self, at: &str, text: &str) {
        assert!(!text.to_lowercase().contains(WORD), "{at}: {text}");
        for hash in &self.hashes {
            assert!(!text.contains(hash.as_str()), "{at}: {text}");
        }
    }
}

async fn nobody_of_these_gets_in(scene: &Scene, others: Vec<Caller>) {
    for caller in others {
        let before = scene.org.rows();
        for door in doors(scene, &caller.host) {
            // Its owner is one of the two, so it may ask to be let in. That opens nothing.
            if !(caller.may_ask && door.route.ends_with("/agents/request")) {
                scene.finds_closed(&caller, &door).await;
            }
        }
        scene.finds_nothing(&caller).await;
        assert!(scene.org.rows() == before, "{} left a trace", caller.name);
    }
}

#[tokio::test]
async fn nobody_else_gets_in_by_any_door() {
    let scene = Scene::new().await;
    nobody_of_these_gets_in(&scene, scene.others().await).await;
}

/// What the two open to all of their own agents, they open to nobody else.
#[tokio::test]
async fn nobody_else_gets_in_where_all_agents_of_the_two_may() {
    let scene = Scene::new().await;
    for who in [&scene.alice, &scene.bob] {
        let all = json!({"agents_read_chats":"all"});
        let decided = scene.org.ask("PATCH", "/v1/me/settings", who).json(all);
        decided.await.is(200);
    }
    let mut others = scene.others().await;
    // Of their own Hosts each may read now, also one whose agent was sent away before.
    others.retain(|caller| !caller.may_ask);
    // Whoever signed in with her name approves Hosts in her name too.
    let code = "device_not_approved";
    let new = others.iter().find(|caller| caller.code == code).unwrap();
    let strange = scene.org.host(&new.who).await;
    let strange = Caller::machine("a Host that alice did not allow", &strange, true);
    others.push(strange);
    nobody_of_these_gets_in(&scene, others).await;
}

#[tokio::test]
async fn the_two_people_and_their_agent_get_in() {
    for (n, name) in ["alice", "bob", "agent-alice"].into_iter().enumerate() {
        let scene = Scene::new().await;
        let who = [&scene.alice, &scene.bob, &scene.host][n].clone();
        let host = match name {
            "bob" => scene.org.host(&who).await,
            _ => scene.host.clone(),
        };
        for (path, field) in LISTS {
            let found = scene.org.read(path, &who).await;
            let count = found.json()[field].as_array().map(Vec::len);
            let expected = match (field, name) {
                // A person looks for what was said, and an agent reads the room it is in.
                ("messages", "agent-alice") => None,
                ("messages", _) => Some(3),
                // Only the agent has asked to be told of something, and only a Host can.
                ("subscriptions", "agent-alice") => Some(1),
                ("subscriptions", _) => None,
                // What belongs to a room is not among the artifacts of everybody.
                ("artifacts", _) => Some(0),
                _ => Some(1),
            };
            assert_eq!(count, expected, "{name}: GET {path}: {}", found.json());
        }
        for path in PULLS {
            let pulled = scene.org.get(path, &who).await;
            let room = &pulled["rooms"][0];
            assert!(
                room["messages"].to_string().contains(WORD),
                "{name}: {room}"
            );
            let shown = room["artifacts"].as_array().map(Vec::len);
            assert_eq!(shown, Some(3), "{name}: GET {path}: {room}");
            // It is told there, and not among what is for everybody.
            assert_eq!(pulled["artifacts"], json!([]), "{name}: GET {path}");
        }
        for door in doors(&scene, &host.device) {
            let at = format!("{name}: {} {}", door.method, door.path);
            let reply = door.knock(&scene.org, &who).await;
            let body = String::from_utf8_lossy(&reply.body).to_string();
            assert_eq!(reply.status, door.opens[n], "{at}: {body}");
            let shows = door.shows && reply.status == 200;
            assert!(!shows || body.contains(WORD), "{at}: {body}");
        }
    }
}

#[tokio::test]
async fn a_room_that_is_not_there_is_not_found() {
    let scene = Scene::new().await;
    let others = scene.others().await;
    let host = &scene.host;
    for (name, who) in [
        ("alice", &scene.alice),
        ("carol", &others[0].who),
        ("host", host),
    ] {
        for mut door in doors(&scene, &host.device) {
            if door.route.starts_with("/v1/rooms/{id}") {
                door.path = door.path.replace(&scene.room, "room_unknown");
                let reply = door.knock(&scene.org, who).await;
                let got = (reply.status, reply.json()["error"].clone());
                let expected = (404, json!("room_not_found"));
                assert_eq!(got, expected, "{name}: {} {}", door.method, door.path);
            }
            if door.route.starts_with("/v1/calls/{id}") {
                let more = door.route.trim_start_matches("/v1/calls/{id}");
                door.path = format!("/v1/calls/call_unknown{more}");
                let reply = door.knock(&scene.org, who).await;
                let got = (reply.status, reply.json()["error"].clone());
                let expected = (404, json!("call_not_found"));
                assert_eq!(got, expected, "{name}: {} {}", door.method, door.path);
            }
        }
        for (path, code) in [
            ("/v1/artifacts?scope=room:room_unknown", "room_not_found"),
            ("/v1/artifacts/art_unknown", "artifact_not_found"),
            ("/v1/media/med_unknown", "media_not_found"),
        ] {
            scene.org.read(path, who).await.refused(404, code);
        }
    }
}

/// An older server or a fault may have marked something of the conversation for others. The room
/// it was made in is asked first, whatever the mark says.
#[tokio::test]
async fn a_wrong_mark_on_an_artifact_opens_nothing() {
    let scene = Scene::new().await;
    let others = scene.others().await;
    scene.org.sql(
        "DROP TRIGGER dm_artifact_moved; DROP TRIGGER dm_artifact_granted;
         DROP TRIGGER transcript_corrected;
         INSERT INTO artifact_grants (artifact_id, user_id)
         SELECT a.id, u.id FROM artifacts a, users u;",
    );
    for scope in ["org", "group:team", "private"] {
        // The strictest mark is right only for its owner, and here nobody is.
        let owner = match scope {
            "private" => &others[0].who.id,
            _ => &scene.alice.id,
        };
        scene.org.sql(&format!(
            "UPDATE artifacts SET scope = '{scope}', owner_user_id = '{owner}'"
        ));
        for caller in &others {
            for door in doors(&scene, &caller.host) {
                if door.route.starts_with("/v1/artifacts") || door.route.starts_with("/v1/media") {
                    scene.finds_closed(caller, &door).await;
                }
            }
            scene.finds_nothing(caller).await;
        }
        let status = if scope == "private" { 403 } else { 200 };
        for who in [&scene.alice, &scene.bob, &scene.host] {
            for id in [&scene.plan, &scene.notes, &scene.transcript] {
                let found = scene.org.read(&format!("/v1/artifacts/{id}"), who).await;
                assert_eq!(found.status, status, "{scope}: {}", found.json());
            }
            assert_eq!(
                scene.listed(who).await.len(),
                if status == 200 { 3 } else { 0 }
            );
        }
    }
}

#[tokio::test]
async fn nothing_of_it_is_told_to_others() {
    let cast = Scene::people().await;
    let mut listening = Vec::new();
    for caller in cast.bystanders().await {
        let events = cast.org.listen(EVENTS, &caller.who, "").await;
        listening.push((caller, events.opened().await));
    }
    let scene = cast.talk().await;
    let file = format!("/v1/media/{}", scene.file);
    assert_eq!(scene.org.read(&file, &scene.bob).await.status, 200);
    scene
        .org
        .post(
            &format!("/v1/rooms/{}/stop", scene.room),
            &scene.bob,
            json!({}),
        )
        .await
        .is(200);
    // Something that all of them hear, for the stream itself has no end.
    let member = |caller: &&(Caller, Events)| !caller.0.who.id.starts_with("runner:");
    let (guests, members): (Vec<_>, Vec<_>) = listening
        .iter()
        .filter(member)
        .partition(|(caller, _)| caller.name == "guest");
    let ids = |of: &[&(Caller, Events)]| -> Vec<String> {
        of.iter().map(|(caller, _)| caller.who.id.clone()).collect()
    };
    let room = json!({"name":"for all","group_slug":"team","member_user_ids":ids(&members),
        "guest_user_ids":ids(&guests)});
    let made = scene.org.post("/v1/rooms", &scene.owner, room).await;
    let last = made.is(201)["room_id"].clone();

    for (caller, live) in listening {
        // What was missed is as closed as what is told at once.
        let replayed = scene.org.listen(EVENTS, &caller.who, "0").await;
        for (way, mut events) in [("live", live), ("replayed", replayed)] {
            let mut heard = 0;
            loop {
                let event = events.event().await.expect("the stream ended");
                let at = format!("{} hears {way}: {}", caller.name, event.event);
                scene.holds_nothing(&at, &event.data.to_string());
                if event.data["room_id"] == last {
                    break;
                }
                heard += 1;
                assert!(heard < 200, "{at}");
            }
        }
    }
    let both = ["room_notice", "artifact_updated", "call_updated"];
    for (who, told) in [
        (&scene.alice, &both[..]),
        (&scene.bob, &both),
        (&scene.host, &both[..2]),
    ] {
        let mut events = scene.org.listen(EVENTS, who, "0").await;
        let mut kinds = BTreeSet::new();
        while !told.iter().all(|kind| kinds.contains(*kind)) {
            let event = events.event().await.expect("the stream ended");
            let at = format!("one of the two hears {}", event.event);
            scene.says_nothing(&at, &event.data.to_string());
            if event.data["room_id"] == scene.room || event.data["source_room_id"] == scene.room {
                kinds.insert(event.event);
            }
        }
    }
}

/// To ask for something opens nothing: also an agent of the same Host, which only asked to be let
/// in, hears nothing of what the other one is told.
#[tokio::test]
async fn nobody_subscribes_their_way_in() {
    let scene = Scene::new().await;
    let mut hosts = vec![("agent-alice-2", scene.host.clone())];
    for caller in scene.others().await {
        let asked = scene.subscribe(&caller.who, "agent-other").await;
        if asked.status == 201 {
            hosts.push((caller.name, caller.who));
        } else {
            asked.refused(403, "host_required");
        }
    }
    assert_eq!(hosts.len(), 6);
    let two = scene.subscribe(&scene.host, "agent-alice-2").await.is(201);
    let one = scene.subscribe(&scene.host, "agent-alice").await.is(201);
    let one = text(&one["subscription"]["id"]);
    let last = json!({"title":"For all","content":"-","scope":"org"});
    let last = scene.org.post("/v1/artifacts", &scene.owner, last).await;
    let last = last.is(201)["id"].clone();

    for (name, host) in hosts {
        let path = match name {
            "agent-alice-2" => &text(&two["subscription"]["id"]),
            _ => "all",
        };
        let path = format!("{EVENTS}?subscription={path}");
        let mut events = scene.org.listen(&path, &host, "0").await;
        let event = events.event().await.expect("the last one");
        assert_eq!(event.data["artifact_id"], last, "{name}: {event:?}");
    }
    let path = format!("{EVENTS}?subscription={one}");
    let mut events = scene.org.listen(&path, &scene.host, "0").await;
    let mut kinds = BTreeSet::new();
    loop {
        let event = events.event().await.expect("the stream ended");
        if event.data["artifact_id"] == last {
            break;
        }
        scene.says_nothing(&event.event, &event.data.to_string());
        let room = [&event.data["room_id"], &event.data["source_room_id"]];
        assert!(room.contains(&&json!(scene.room)), "{event:?}");
        if event.event == "call_updated" {
            assert_eq!(event.data["call_id"], scene.call, "{event:?}");
        }
        kinds.insert(event.event);
    }
    let all = [
        "artifact_created",
        "artifact_updated",
        "call_updated",
        "room_notice",
    ];
    assert_eq!(kinds, all.map(String::from).into());
}

#[tokio::test]
async fn what_administrators_read_does_not_say_what_was_said() {
    let scene = Scene::new().await;
    let others = scene.others().await;
    let mut door_count = 0;
    // Both what the two did and what others tried is behind us.
    for who in [&scene.bob, &others[0].who, &scene.owner] {
        for door in doors(&scene, &scene.host.device) {
            door.knock(&scene.org, who).await;
            door_count += 1;
        }
    }
    assert!(door_count > 60);
    for who in [&others[0].who, &scene.owner] {
        for path in RECORDS {
            let reply = scene.org.read(path, who).await;
            assert_eq!(reply.status, 200, "GET {path}: {}", reply.json());
            scene.says_nothing(path, &String::from_utf8_lossy(&reply.body));
        }
    }
    let actions = scene.org.look(&format!(
        "SELECT json_group_array(DISTINCT action) FROM audit_log
         WHERE resource IN ('room:{}', '{}', '{}', '{}', 'call:{}', 'call:{}')",
        scene.room, scene.plan, scene.notes, scene.file, scene.call, scene.running
    ));
    // That it took place is on record.
    let actions = actions.to_string();
    for action in [
        "room.create",
        "artifact.create",
        "artifact.update",
        "media.upload",
        "call.start",
        "call.end",
        "call.recording",
        "call.recording_delete",
        "call.transcript",
        "call.transcript_delete",
    ] {
        assert!(actions.contains(action), "{action} is not in {actions}");
    }
    // A copy that one of them took along is like anything else of theirs.
    let refused = scene.org.look(
        "SELECT group_concat(data_json) FROM org_events
         WHERE coalesce(json_extract(data_json, '$.artifact_id'), '') NOT IN
             (SELECT id FROM artifacts WHERE copied_from_json IS NOT NULL)",
    );
    scene.says_nothing("the log of events", &text(&refused));
}

#[tokio::test]
async fn a_direct_message_takes_nobody_in() {
    let scene = Scene::new().await;
    let org = &scene.org;
    let others = scene.others().await;
    let (carol, guest) = (&others[0].who, others.iter().find(|c| c.name == "guest"));
    let guest = &guest.unwrap().who;
    let bob = &scene.bob.id;
    for (more, code) in [
        (
            json!({"member_user_ids":[bob, carol.id]}),
            "dm_needs_two_people",
        ),
        (json!({"member_user_ids":[]}), "dm_needs_two_people"),
        (
            json!({"member_user_ids":[scene.alice.id]}),
            "dm_needs_two_people",
        ),
        (
            json!({"member_user_ids":[bob],"guest_user_ids":[guest.id]}),
            "dm_guest_forbidden",
        ),
        (
            json!({"member_user_ids":[bob],"group_slug":"team"}),
            "dm_group_forbidden",
        ),
    ] {
        let mut room = json!({"name":"three of us","kind":"dm"});
        merge(&mut room, more);
        org.post("/v1/rooms", &scene.alice, room)
            .await
            .refused(400, code);
    }
    let rooms = json!({"email":"new@example.test","display_name":"new","room_ids":[scene.room]});
    for admin in [carol, &scene.owner] {
        let invited = org.post("/v1/invites", admin, rooms.clone()).await;
        invited.refused(400, "dm_invite_forbidden");
    }

    // An invitation from before this was refused lets them in everywhere but here.
    let open = json!({"name":"open"});
    let open = org.post("/v1/rooms", &scene.owner, open).await.is(201);
    let open = text(&open["room_id"]);
    for (name, role) in [("new", "member"), ("new-guest", "external_guest")] {
        let code = org.code(carol, name, json!({"role":role})).await;
        org.sql(&format!(
            "UPDATE invites SET room_ids_json = '[\"{}\",\"{open}\"]' WHERE used = 0",
            scene.room
        ));
        let new = signed_in(&org.redeem(&code, "phone", "app").await.is(200));
        let rooms = org.look(&format!(
            "SELECT group_concat(room_id) FROM room_members WHERE user_id = '{}'",
            new.id
        ));
        assert_eq!(rooms, open.as_str(), "{name}");
        let history = format!("/v1/rooms/{}/history", scene.room);
        org.read(&history, &new)
            .await
            .refused(403, "room_forbidden");
    }
}

#[tokio::test]
async fn the_database_itself_keeps_it_between_two() {
    let scene = Scene::new().await;
    let carol = scene.others().await[0].who.id.clone();
    let Scene {
        org,
        room,
        plan,
        call,
        transcript,
        ..
    } = &scene;
    let (alice, bob) = (&scene.alice.id, &scene.bob.id);
    let before = org.rows();
    for (sql, why) in [
        (
            format!("INSERT OR IGNORE INTO room_members VALUES ('{room}', '{carol}', 0)"),
            "dm_members_fixed",
        ),
        (
            format!("INSERT OR REPLACE INTO room_members VALUES ('{room}', '{carol}', 1)"),
            "dm_members_fixed",
        ),
        (
            format!("UPDATE room_members SET user_id = '{carol}' WHERE room_id = '{room}'"),
            "dm_members_fixed",
        ),
        (
            format!("UPDATE room_members SET is_guest = 1 WHERE room_id = '{room}'"),
            "dm_members_fixed",
        ),
        (
            format!("UPDATE dm_pairs SET user_b = '{carol}' WHERE room_id = '{room}'"),
            "dm_members_fixed",
        ),
        (
            format!("UPDATE rooms SET group_slug = 'team' WHERE id = '{room}'"),
            "dm_kind_fixed",
        ),
        (
            format!("UPDATE rooms SET kind = 'group' WHERE id = '{room}'"),
            "dm_kind_fixed",
        ),
        (
            "INSERT INTO rooms (id, name, kind, group_slug, created_by, created_at)
             VALUES ('room_x', 'x', 'dm', 'team', 'x', 0)"
                .to_string(),
            "dm_group_forbidden",
        ),
        (
            format!("UPDATE artifacts SET scope = 'org' WHERE id = '{plan}'"),
            "dm_scope_fixed",
        ),
        (
            format!("UPDATE artifacts SET source_room_id = NULL WHERE id = '{plan}'"),
            "dm_scope_fixed",
        ),
        (
            format!("INSERT INTO artifact_grants VALUES ('{plan}', '{carol}', 'view')"),
            "dm_scope_fixed",
        ),
        (
            format!(
                "INSERT INTO artifacts (id, title, content, sha256, scope, owner_user_id,
                                        source_room_id, created_at)
                 VALUES ('art_x', 'x', 'x', 'x', 'org', '{alice}', '{room}', 0)"
            ),
            "dm_scope_required",
        ),
        // A call is of the same two, and nobody but its author corrects what was said in it.
        (
            format!(
                "INSERT INTO calls (id, room_id, media, caller_user_id, callee_user_id, client_nonce,
                                    state, created_at, expires_at, transcript_state,
                                    transcript_since)
                 VALUES ('call_x', '{room}', 'audio', '{alice}', '{carol}', 'x', 'ringing', 0, 0,
                         'off', 0)"
            ),
            "call_of_two",
        ),
        (
            format!("INSERT INTO call_people (call_id, user_id) VALUES ('{call}', '{carol}')"),
            "call_of_two",
        ),
        (
            format!(
                "UPDATE artifacts SET content = 'no', updated_by = '{bob}' WHERE id = '{transcript}'"
            ),
            "transcript_fixed",
        ),
        // A second room of the same two would split their conversation.
        (
            format!(
                "INSERT INTO rooms (id, name, kind, created_by, created_at)
                 VALUES ('room_y', 'y', 'dm', 'y', 0);
                 INSERT INTO dm_pairs VALUES (min('{alice}', '{bob}'), max('{alice}', '{bob}'), 'room_y')"
            ),
            "UNIQUE constraint failed",
        ),
    ] {
        let said = org.refuses(&sql);
        assert!(said.contains(why), "{sql}: {said}");
    }
    org.sql("DELETE FROM rooms WHERE id = 'room_y'");
    assert!(org.rows() == before);
}

/// Who makes a code for a member's address signs in as them, and is not them.
#[tokio::test]
async fn an_administrators_code_opens_nothing_that_was_said_before() {
    let scene = Scene::new().await;
    let org = &scene.org;
    let carol = org
        .again(&scene.owner, "alice", "carol's phone", "app")
        .await;
    assert_eq!(carol.id, scene.alice.id);
    let caller = Caller::own("carol as alice", &carol, "device_not_approved");
    for door in doors(&scene, &caller.host) {
        scene.finds_closed(&caller, &door).await;
    }
    scene.finds_nothing(&caller).await;
    // alice still has a device of her own, so nobody has to begin anew.
    let fresh = org.post(FRESH, &carol, json!({})).await;
    fresh.refused(409, "approved_device_exists");

    let mut told = org.listen(EVENTS, &scene.bob, "").await;
    let revoke = format!("/v1/devices/{}", scene.alice.device);
    let gone = org.ask("DELETE", &revoke, &scene.owner).send("").await;
    assert!(gone.status < 300, "{}", gone.json());
    org.post(FRESH, &carol, json!({})).await.is(200);
    let history = format!("/v1/rooms/{}/history", scene.room);
    assert_eq!(org.get(&history, &carol).await["messages"], json!([]));
    assert_eq!(scene.listed(&carol).await, Vec::<Value>::new());
    for id in [&scene.plan, &scene.notes, &scene.transcript] {
        let read = org.read(&format!("/v1/artifacts/{id}"), &carol).await;
        read.refused(403, "room_forbidden");
    }
    let calls = format!("/v1/rooms/{}/calls", scene.room);
    assert_eq!(org.get(&calls, &carol).await["calls"], json!([]));
    for call in [&scene.call, &scene.running] {
        for more in ["", "/transcript"] {
            let read = org.read(&format!("/v1/calls/{call}{more}"), &carol).await;
            read.refused(404, "call_not_found");
        }
    }
    let file = org.read(&format!("/v1/media/{}", scene.file), &carol).await;
    file.refused(403, "media_forbidden");
    scene.finds_nothing(&caller).await;

    // bob is told that somebody new reads along as alice, before he writes the next word.
    let event = told.next("dm_updated").await;
    assert_eq!(event.data["change"], "device");
    let dms = org.get("/v1/dms", &scene.bob).await;
    let notice = &dms["dms"][0]["notices"][0];
    assert_eq!(
        (&notice["type"], &notice["user_id"]),
        (&json!("new_device"), &json!(carol.id))
    );

    scene.say(&scene.bob, "and what is new").await;
    let history = org.get(&history, &carol).await;
    let messages = history["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{history}");
    let mut events = org.listen(EVENTS, &carol, "0").await;
    let event = events.next("room_notice").await;
    assert_eq!(event.data["seq"], messages[0]["seq"]);
}

#[tokio::test]
async fn a_stream_ends_with_the_right_to_it() {
    let scene = Scene::new().await;
    let org = &scene.org;
    let room = format!("/v1/rooms/{}/events", scene.room);
    let desktop = org.second(&scene.owner, &scene.bob, "bob").await;
    let mut agent = org.listen(&room, &scene.host, "").await;
    let mut second = org.listen(&room, &desktop, "").await;
    let mut alice = org.listen(&room, &scene.alice, "").await;
    let mut bob = org.listen(EVENTS, &scene.bob, "").await;

    let seat = format!("/v1/rooms/{}/agents/{}", scene.room, scene.seat);
    org.ask("DELETE", &seat, &scene.bob).send("").await.is(200);
    agent.ended().await;
    assert_eq!(bob.next("dm_updated").await.data["change"], "agents");
    let device = format!("/v1/devices/{}", desktop.device);
    org.ask("DELETE", &device, &scene.bob).send("").await;
    second.ended().await;
    org.offboard(&scene.owner, &scene.alice).await;
    alice.ended().await;
    assert_eq!(bob.next("dm_updated").await.data["change"], "closed");
}
