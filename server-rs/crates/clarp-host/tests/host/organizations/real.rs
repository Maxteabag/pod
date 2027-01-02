//! The same two computers, with the program that an organization runs itself in place of the
//! stand-in. The recordings of its wire hold the stand-in to one answer at a time. This holds a
//! Host to all of them in a row.
//!
//! The program is named by whoever runs this. It is started here, on this machine's loopback and
//! with an organization of its own that nobody else is in:
//!
//! `CLARP_TEST_ORG_HOST=/path/to/pod-org-host cargo test --test host -- --ignored organizations::real`

use std::process::{Child, Stdio};

use super::super::artifact_versions::png;
use super::artifacts::{KEY, TAKEN_OUT, org, text};
use super::people::{photo, sides};
use super::podcast::Edition;
use super::*;

/// What whoever founds the organization shows its server.
const FOUNDS: &str = "sandbox-bootstrap-token";

/// An organization's own server.
struct Real {
    place: Place,
    program: std::ffi::OsString,
    /// Where it listens. The first time it chooses that itself.
    address: String,
    org_id: String,
    running: Option<Child>,
}

impl Real {
    /// `None` where nobody said which program that is.
    fn start(name: &str) -> Option<Self> {
        let Some(program) = std::env::var_os("CLARP_TEST_ORG_HOST") else {
            eprintln!("not run: CLARP_TEST_ORG_HOST does not say which program to run");
            return None;
        };
        let mut org = Self {
            place: Place::new(name),
            program,
            address: "127.0.0.1:0".to_owned(),
            org_id: String::new(),
            running: None,
        };
        org.starts();
        Some(org)
    }

    fn starts(&mut self) {
        let log = self.place.root.join("log");
        let out = std::fs::File::create(&log).unwrap();
        let mut serves = self.place.command(&self.program);
        serves
            .args(["serve", "--listen", &self.address, "--org-name", "Alpha"])
            .args(["--bootstrap-token", FOUNDS, "--data"])
            .arg(self.place.root.join("data"))
            .stdin(Stdio::null())
            .stderr(out.try_clone().unwrap())
            .stdout(out);
        self.running = Some(serves.spawn().unwrap());
        // `… listening on ADDRESS (org_id=ID)`
        let said = || std::fs::read_to_string(&log).unwrap();
        let place = || {
            let said = said();
            let (_, place) = said.split_once("listening on ")?;
            let (address, id) = place.split_once(" (org_id=")?;
            Some((address.to_owned(), id.split_once(')')?.0.to_owned()))
        };
        wait_for("the organization's server", || place().is_some());
        (self.address, self.org_id) = place().unwrap();
    }

    /// Nobody reaches it until it is started again.
    fn stops(&mut self) {
        let mut running = self.running.take().unwrap();
        running.kill().unwrap();
        running.wait().unwrap();
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        if self.running.is_some() {
            self.stops();
        }
    }
}

/// Somebody's own app: what a person does in it, nothing on a computer does for them.
struct App {
    address: String,
    token: String,
    user_id: String,
}

impl App {
    fn signs_in(org: &Real, path: &str, asked: Value) -> Self {
        let mut app = Self {
            address: org.address.clone(),
            token: String::new(),
            user_id: String::new(),
        };
        let said = app.posts(path, asked);
        app.token = text(&said["access_token"]);
        app.user_id = text(&said["user"]["id"]);
        app
    }

    fn asks(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let kind = [("Content-Type", "application/json")];
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let said = fetch_at(
            &self.address,
            &self.token,
            method,
            path,
            &kind,
            body.as_bytes(),
        );
        (
            said.status,
            serde_json::from_slice(&said.body).unwrap_or(Value::Null),
        )
    }

    fn gets(&self, path: &str) -> Value {
        let (status, said) = self.asks("GET", path, &Value::Null);
        assert_eq!(status, 200, "GET {path}: {said}");
        said
    }

    fn posts(&self, path: &str, body: Value) -> Value {
        let (status, said) = self.asks("POST", path, &body);
        assert!(matches!(status, 200..=202), "POST {path}: {status} {said}");
        said
    }

    /// Lets this person in, or another device of theirs.
    fn invites(&self, name: &str) -> Value {
        let email = format!("{name}@example.test");
        self.posts(
            "/v1/invites",
            json!({ "email": email, "display_name": name }),
        )
    }

    /// What this person reads under this id, once it is at this revision.
    fn there(&self, id: &str, revision: u64) -> Value {
        let path = format!("/v1/artifacts/{id}");
        wait_for(&format!("revision {revision} there"), || {
            self.gets(&path)["revision"] == revision
        });
        self.gets(&path)
    }

    /// What an agent has written in a room.
    fn said_by(&self, room: &str, agent: &str) -> Vec<Value> {
        let said = self.gets(&format!("/v1/rooms/{room}/history?tail=1"));
        let said = said["messages"].as_array().unwrap().iter();
        said.filter(|message| message["from_agent"] == agent)
            .cloned()
            .collect()
    }

    /// Writes in a room. Whom the text names stands beside it, as an app sends it.
    fn says(&self, room: &str, body: &str) {
        let named = body.split(' ').filter(|word| word.starts_with('@'));
        let named: Vec<&str> = named.collect();
        let said = json!({ "body": body, "mentions": named, "client_message_id": body });
        self.posts(&format!("/v1/rooms/{room}/messages"), said);
    }

    /// Sends a picture into a room. Answers what it is called there.
    fn brings(&self, room: &str, picture: &[u8]) -> String {
        let path = format!("/v1/media?room_id={room}");
        let kind = [("Content-Type", "image/png")];
        let said = fetch_at(&self.address, &self.token, "POST", &path, &kind, picture);
        let told: Value = serde_json::from_slice(&said.body).unwrap();
        assert!(matches!(said.status, 200 | 201), "{told}");
        text(&told["media_id"])
    }

    fn opens(&self, media_id: &str) -> Fetched {
        let path = format!("/v1/media/{media_id}");
        let opened = fetch_at(&self.address, &self.token, "GET", &path, &[], b"");
        assert_eq!(opened.status, 200, "{media_id}");
        opened
    }
}

/// Two that Carol let into the organization she founded: each with an app, and with a computer that
/// has an agent working there.
struct Both {
    alice: Computer,
    bob: Computer,
    alices: App,
    bobs: App,
    org: Real,
}

impl Both {
    fn new(name: &str) -> Option<Self> {
        let org = Real::start(name)?;
        let phone = |more: Value| {
            let mut phone = json!({ "device_name": "Phone", "device_kind": "app" });
            phone
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            phone
        };
        let founds = json!({
            "bootstrap_token": FOUNDS, "display_name": "carol", "email": "carol@example.test",
        });
        let carols = App::signs_in(&org, "/v1/auth/bootstrap", phone(founds));
        let app = |who: &str| {
            let code = json!({ "code": carols.invites(who)["code"] });
            App::signs_in(&org, "/v1/auth/join", phone(code))
        };
        let (alices, bobs) = (app("alice"), app("bob"));
        let computer = |who: &str| {
            let computer = Computer::new(&format!("{name}-{who}"));
            // A server that was not told where its members find it leaves that out of its links.
            let link = text(&carols.invites(who)["join_url"]);
            let joined = ["join", &link, "--url", &format!("http://{}", org.address)];
            computer.org(&joined).done();
            computer.agent(&format!("agent-{who}"), Some(&org.org_id));
            computer
        };
        let (alice, bob) = (computer("alice"), computer("bob"));
        Some(Self {
            alice,
            bob,
            alices,
            bobs,
            org,
        })
    }

    /// What the owner of a computer types there about the organization.
    fn types(&self, computer: &Computer, words: &[&str]) -> Came {
        computer.org(&[words, &["--org", &self.org.org_id]].concat())
    }

    /// Whether this agent of Alice's sits in her chat with Bob.
    fn sits_there(&self, agent: &str) -> bool {
        let told = self.types(&self.alice, &["dm", "list"]).done();
        let here = told["dms"][0]["agents_here"].as_array();
        here.is_some_and(|here| here.iter().any(|seat| seat["session"] == agent))
    }

    /// Her app shows that an agent of this name asks to come into a room. Answers where its seat is.
    fn asks_there(&self, room: &str, name: &str) -> String {
        let seats = format!("/v1/rooms/{room}/agents");
        let there = self.alices.gets(&seats);
        let mut asking = there["agents"].as_array().unwrap().iter();
        let asking = asking.find(|seat| seat["state"] == "requested");
        let asking = asking.unwrap_or_else(|| panic!("{there}"));
        assert_eq!(asking["agent_name"], name, "{there}");
        format!("{seats}/{}", text(&asking["seat_id"]))
    }

    /// She says yes there, and from when on it reads in that room. Answers where its seat is.
    fn says_yes(&self, room: &str, name: &str, history: &str) -> String {
        let seat = self.asks_there(room, name);
        let yes = json!({ "answer": "yes", "history": history });
        self.alices.posts(&format!("{seat}/answer"), yes);
        seat
    }

    /// The same, once that agent sits there.
    fn lets_in(&self, room: &str, agent: &str, history: &str) -> String {
        let seat = self.says_yes(room, agent, history);
        wait_for("its seat", || self.sits_there(agent));
        seat
    }

    /// One of the organization's as Bob's own app shows it, as it is or as it was.
    fn bob_sees(&self, there: &str, which: &str) -> Value {
        let path = format!("/orgs/{}/artifacts/{there}{which}", self.org.org_id);
        self.bob.host().get(&path)
    }

    /// The revision the organization is at is this edition. Both computers show it whole.
    fn both_play(&self, (id, there): (&str, &str), revision: u64, edition: &Edition) {
        assert_eq!(
            self.bobs.there(there, revision)["version_label"],
            edition.label()
        );
        self.alice.stands(id, "live", revision);
        for (computer, shown) in [
            (&self.alice, self.alice.shown(id)),
            (&self.bob, self.bob_sees(there, "")),
        ] {
            let payload = &shown["payload"];
            assert_eq!(
                payload["chapter_sections"][0]["title"],
                edition.act(),
                "{payload}"
            );
            assert!(
                computer.opens(payload) == edition.files(),
                "revision {revision}: {payload}"
            );
        }
    }
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn an_artifact_is_one_for_everybody_who_changes_it() {
    let Some(mut both) = Both::new("real-artifacts") else {
        return;
    };
    let picture = both
        .alice
        .stores("agent-alice", "plan.png", "image/png", &png("plan"));
    let picture = text(&picture["url"]);
    let plan =
        |first: &str, last: &str| format!("{first}\n\n![a]({picture})\n\nThe key: {KEY}\n\n{last}");
    let id = both.alice.writes("agent-alice", &plan("One.", "The end."));
    let there = both.alice.shares("agent-alice", &id);
    let copy = both.bobs.there(&there, 1);
    let content = text(&copy["content"]);
    assert!(
        content.contains(TAKEN_OUT) && content.contains("](/v1/media/med_"),
        "{content}"
    );
    assert!(
        !content.contains(KEY) && !content.contains(&picture),
        "{content}"
    );
    let made_by = (&copy["source_agent"], &copy["owner_user_id"]);
    assert_eq!(
        made_by,
        (&json!("agent-alice"), &json!(both.alices.user_id)),
        "{copy}"
    );

    // Bob's agent finds it, has its picture, and writes in it.
    let listed = both
        .bob
        .run("agent-bob", &org(&["list", "--query", "plan"]))
        .done();
    assert!(listed.to_string().contains(&there), "{listed}");
    let read = both.bob.reads("agent-bob", &there);
    assert!(
        both.bob.opens(&json!(format!(
            "/orgs/{}/artifacts/{there}/media/{}",
            both.org.org_id,
            text(&read["files"][0]["media_id"])
        ))) == [png("plan")]
    );
    let his = |first: &str, last: &str| {
        let content = text(&read["content"]);
        content.replace("One.", first).replace("The end.", last)
    };
    both.bob
        .writes_into("agent-bob", &there, 1, &his("One.", "By bob."))
        .done();
    let copy = both.bobs.there(&there, 2);
    let changed_by = (&copy["updated_by"], &copy["updated_by_agent"]);
    assert_eq!(changed_by, (&json!(both.bobs.user_id), &json!("agent-bob")));
    both.alice.stands(&id, "live", 2);
    assert_eq!(both.alice.text_of(&id), plan("One.", "By bob."));

    // Nobody reaches the organization. Both go on in two places, and both are kept.
    both.org.stops();
    both.alice
        .rewrites("agent-alice", &id, &plan("By alice.", "By bob."));
    both.bob
        .writes_too_early("agent-bob", &there, 2, &his("One.", "By bob again."));
    both.org.starts();
    let copy = both.bobs.there(&there, 4);
    let content = text(&copy["content"]);
    assert!(
        content.starts_with("By alice.") && content.ends_with("By bob again."),
        "{content}"
    );
    both.alice.stands(&id, "live", 4);
    assert_eq!(both.alice.text_of(&id), plan("By alice.", "By bob again."));

    // Both in one line, and he is there first. She says which of the two stands.
    both.org.stops();
    both.alice
        .rewrites("agent-alice", &id, &plan("Hers.", "By bob again."));
    both.alice.stops();
    both.org.starts();
    both.bob.reads("agent-bob", &there);
    both.bob
        .writes_into("agent-bob", &there, 4, &his("His.", "By bob again."))
        .done();
    both.alice.starts();
    both.alice.stands(&id, "conflict", 4);
    assert_eq!(
        both.alice.shown(&id)["org_sync"]["conflict"]["org_revision"],
        5
    );
    assert_eq!(both.alice.text_of(&id), plan("Hers.", "By bob again."));
    both.alice.org(&["artifact", "sync", &id, "--over"]).done();
    both.alice.stands(&id, "live", 6);
    assert!(text(&both.bobs.there(&there, 6)["content"]).starts_with("Hers."));

    // The first one is had back, as what comes next.
    let back = both
        .bob
        .run("agent-bob", &org(&["restore", &there, "--revision", "1"]));
    back.done();
    let copy = both.bobs.there(&there, 7);
    assert_eq!(copy["restored_from"], 1, "{copy}");
    both.alice.stands(&id, "live", 7);
    assert_eq!(both.alice.text_of(&id), plan("One.", "The end."));
    // What she wrote while nobody reached it, and he was there first, is hers alone and stands
    // where she wrote it. The first time the two were on their way at once: where she was there
    // first, what she wrote is the third one just as it was.
    let rows = both.alice.history(&id);
    let third = rows.iter().find(|row| row["org_revision"] == 3).unwrap();
    let (shown, alone) = if third["updated_by"] == json!(both.alices.user_id) {
        (json!([7, 6, 5, null, 4, 3, 2, 1]), 1)
    } else {
        (json!([7, 6, 5, null, 4, 3, null, 2, 1]), 2)
    };
    let there: Vec<&Value> = rows.iter().map(|row| &row["org_revision"]).collect();
    assert_eq!(json!(there), shown, "{third}");
    let kept = rows.iter().filter(|row| row["local_only"] == true);
    assert_eq!(kept.count(), alone, "{rows:?}");
    assert_eq!(rows[0]["created_at"], copy["updated_at"], "when he did it");
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn who_reads_an_artifact_is_for_its_owner_to_say() {
    let Some(both) = Both::new("real-sharing") else {
        return;
    };
    let id = both.alice.writes("agent-alice", "One.");
    let there = both.alice.shares("agent-alice", &id);
    both.bob.reads("agent-bob", &there);
    let bob_id = both.bobs.user_id.as_str();
    let shares = |more: &[&str]| {
        let sharing = [&["artifact", "sharing", &there], more].concat();
        both.types(&both.alice, &sharing).done()
    };

    // Bob alone, and to read it.
    let told = shares(&["--scope", "private", "--with", &format!("{bob_id}:view")]);
    assert!(told.to_string().contains(bob_id), "{told}");
    let refused = both.bob.writes_into("agent-bob", &there, 1, "Two, by bob.");
    assert!(refused.refused("artifact_read_only"), "{refused:?}");
    assert_eq!(both.bob.reads("agent-bob", &there)["content"], "One.");

    // To change it. What an agent of his writes gets there.
    shares(&["--with", &format!("{bob_id}:edit")]);
    both.bob
        .writes_into("agent-bob", &there, 1, "Two, by bob.")
        .done();
    both.alice.stands(&id, "live", 2);
    let pulls = |more: &[&str]| {
        let pull = [&["pod-admin", "org", "pull"], more].concat();
        both.bob.run("agent-bob", &pull).done()
    };
    assert_eq!(pulls(&["--artifact", &there])["changed"][0]["revision"], 2);

    // Not any more, and then nobody but her.
    shares(&["--without", bob_id]);
    let gone = both.bob.run("agent-bob", &org(&["show", &there]));
    assert!(gone.refused("artifact_not_found"), "{gone:?}");
    assert!(gone.err.contains("no longer shared with you"), "{gone:?}");
    assert_eq!(pulls(&[])["gone"][0]["artifact_id"], json!(there));
    let path = format!("/v1/artifacts/{there}");
    assert_eq!(both.bobs.asks("GET", &path, &Value::Null).0, 403);
    let ended = both.alice.org(&["artifact", "unshare", &id]).done();
    assert_eq!(ended["org_sync"], Value::Null, "{ended}");
    assert_eq!(both.alices.asks("GET", &path, &Value::Null).0, 404);
    assert_eq!(both.alice.text_of(&id), "Two, by bob.");
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn every_version_of_a_podcast_plays_for_everybody() {
    let Some(both) = Both::new("real-podcast") else {
        return;
    };
    let (first, second) = (Edition::new(1), Edition::new(2));
    let id = first.is_published(&both.alice, "We meet on Friday.");
    let there = both.alice.shares("agent-alice", &id);
    let talk = (id.as_str(), there.as_str());
    both.both_play(talk, 1, &first);
    second.is_published_as(&both.alice, &id);
    both.both_play(talk, 2, &second);
    let back = ["pod-agent-artifacts", "restore", &id, "--revision", "1"];
    both.alice.run("agent-alice", &back).done();
    both.both_play(talk, 3, &first);
    assert_eq!(
        both.bob_sees(&there, "")["payload"]["transcript"],
        "We meet on Friday."
    );
    both.bob
        .run("agent-bob", &org(&["restore", &there, "--revision", "2"]))
        .done();
    both.both_play(talk, 4, &second);
    let earlier = both.bob_sees(&there, "?revision=1");
    assert!(
        both.bob.opens(&earlier["payload"]) == first.files(),
        "{earlier}"
    );
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn what_is_followed_is_heard_when_the_organization_was_gone_too() {
    let Some(mut both) = Both::new("real-follows") else {
        return;
    };
    let org_id = both.org.org_id.clone();
    let id = both.alice.writes("agent-alice", "We meet on Friday.");
    let there = both.alice.shares("agent-alice", &id);
    let brief = "Say when the day changes.";
    let asks = [
        "pod-admin",
        "org",
        "subscribe",
        "--scope",
        "org",
        "--brief",
        brief,
    ];
    both.bob.run("agent-bob", &asks).done();
    let heard = || both.bob.host().get(&format!("/orgs/{org_id}/changes"));
    wait_for("the organization to be heard", || {
        heard()["listening"] == true
    });
    let after = heard()["at"].to_string();

    let watches = [
        "pod-admin",
        "org",
        "watch",
        "--org",
        &org_id,
        "--artifact",
        &there,
    ];
    let until = ["--after", &after, "--timeout", "60", "--once"];
    let mut watch = both.bob.typed(&[&watches[..], &until].concat());
    let ended = std::thread::spawn(move || watch.ended());
    both.org.stops();
    both.org.starts();
    both.alice
        .rewrites("agent-alice", &id, "We meet on Monday.");
    let line = Came::of_ended(&ended.join().unwrap()).done();
    assert_eq!(
        (&line["change"], &line["revision"]),
        (&json!("updated"), &json!(2)),
        "{line}"
    );

    wait_for("the agent to read it", || {
        !both.bob.given("reads").is_empty()
    });
    let read = both.bob.given("reads").remove(0);
    let asked = read["asked"].as_str().unwrap();
    assert!(asked.contains("\n> We meet on Monday."), "{asked}");
    let notes = || {
        both.bob
            .host()
            .get("/artifacts?session=agent-bob&type=document")["artifacts"]
            .clone()
    };
    wait_for("the note", || notes()[0].is_object());
    let note = text(&notes()[0]["artifact_id"]);
    wait_for("what stands in it", || {
        both.bob.text_of(&note).contains("has read that")
    });
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn an_agent_comes_into_a_chat_once_its_owner_says_so_in_an_app() {
    let Some(both) = Both::new("real-chats") else {
        return;
    };
    let (alice, bob_id) = (&both.alice, both.bobs.user_id.as_str());
    let asks = |words: &[&str]| alice.run("agent-alice", &[&["pod-admin", "org"], words].concat());

    // Whom it can write to, and what they say of themselves.
    let says = ["--name", "Bob B.", "--bio", "Release notes."];
    let says = [&["profile", "set"], &says[..]].concat();
    both.types(&both.bob, &says).done();
    let found = asks(&["member", "list", "--query", "bob"]).done();
    let found = &found["members"][0];
    let said = (&found["user_id"], &found["display_name"], &found["bio"]);
    assert_eq!(
        said,
        (&json!(bob_id), &json!("Bob B."), &json!("Release notes.")),
        "{found}"
    );
    assert_eq!(
        asks(&["member", "show", "--user", bob_id]).done()["member"]["bio"],
        "Release notes."
    );

    let open = [
        "dm",
        "open",
        "--with",
        bob_id,
        "--wake",
        "every",
        "--brief",
        "Settle the date.",
    ];
    let asked = asks(&open).done();
    assert_eq!(asked["asked"], true, "{asked}");
    let room = text(&asked["room_id"]);
    let writes = |more: &[&str]| {
        asks(
            &[
                &["dm", "send", "--with", bob_id, "--text", "The plan."],
                more,
            ]
            .concat(),
        )
    };
    let too_early = writes(&[]);
    assert!(too_early.refused("agent_seat_required"), "{too_early:?}");
    both.bobs.says(&room, "canary-before");
    let seat = both.lets_in(&room, "agent-alice", "new");

    // It answers him, writes to him, and reads what came after it was let in.
    both.bobs.says(&room, "When is it?");
    wait_for("its answer", || {
        both.bobs.said_by(&room, "agent-alice").len() == 1
    });
    let plan = alice.place.root.join("work/plan.md");
    std::fs::write(&plan, format!("# Plan\n\nMonday. The key: {KEY}\n")).unwrap();
    writes(&["--file", plan.to_str().unwrap()]).done();
    let sent = both.bobs.said_by(&room, "agent-alice").remove(1);
    let shown = both.bobs.there(
        sent["artifacts"][0]
            .as_str()
            .unwrap_or_else(|| panic!("{sent}")),
        1,
    );
    assert_eq!(
        shown["content"],
        format!("# Plan\n\nMonday. The key: {TAKEN_OUT}\n")
    );
    assert_eq!(shown["scope"], format!("room:{room}"));
    let read = asks(&["dm", "history", "--room", &room]).done();
    assert_eq!(read["messages"].as_array().unwrap().len(), 3, "{read}");
    assert!(!read.to_string().contains("canary-before"), "{read}");
    let calls = asks(&["call", "list", "--room", &room]);
    assert!(calls.refused("calls_unavailable"), "{calls:?}");

    // Bob sends it away.
    let (status, gone) = both.bobs.asks("DELETE", &seat, &Value::Null);
    assert_eq!(status, 200, "{gone}");
    wait_for("its seat to be gone", || !both.sits_there("agent-alice"));
    assert!(writes(&[]).refused("agent_seat_required"));
    let read = asks(&["dm", "history", "--room", &room]);
    assert!(
        read.exit != 0 && !read.said.contains("When is it"),
        "{read:?}"
    );

    // It asks once more, for all that was written there, and she lets it read that.
    let invite = ["dm", "invite", "--room", &room, "--history", "all"];
    assert_eq!(asks(&invite).done()["asked"], true);
    both.lets_in(&room, "agent-alice", "all");
    let read = asks(&["dm", "history", "--room", &room]).done();
    assert!(read.to_string().contains("canary-before"), "{read}");
}

/// Nothing lets a computer into a chat whose agent was refused there. It hears what became of the
/// request all the same, and so does the agent, in its own conversation and once.
#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn an_agent_hears_that_its_owner_said_no_in_an_app() {
    let Some(both) = Both::new("real-refused") else {
        return;
    };
    let (alice, name) = (&both.alice, "agent-alice");
    let open = ["pod-admin", "org", "dm", "open", "--with"];
    let open = [&open[..], &[both.bobs.user_id.as_str()]].concat();
    let asks = || alice.run(name, &open).done();
    let stands = |list: &str| both.types(alice, &["dm", "list"]).done()[list].clone();
    let ends = |how: &str, heard: &str| {
        wait_for("its request to end", || stands("refused")[0]["how"] == how);
        assert_eq!(stands("waiting"), json!([]));
        let told = || {
            let turns = alice.given("turns").into_iter();
            turns
                .filter(|turn| turn["asked"].as_str().unwrap().contains(heard))
                .count()
        };
        wait_for("the agent to hear of it", || told() == 1);
    };

    let room = text(&asks()["room_id"]);
    let seat = both.asks_there(&room, name);
    let no = json!({ "answer": "no" });
    both.alices.posts(&format!("{seat}/answer"), no);
    ends("refused", "Your owner said no");

    // They wanted it after all: it asks again, and gets through. This time the request is taken away
    // in the app.
    let again = text(&asks()["note"]);
    assert!(again.contains("They had said no to this before"), "{again}");
    assert_eq!(stands("refused"), json!([]));
    let seat = both.asks_there(&room, name);
    let (status, gone) = both.alices.asks("DELETE", &seat, &Value::Null);
    assert_eq!(status, 200, "{gone}");
    ends("gone", "was taken away without an answer");

    // And then she says yes. It answers where it is named, as it asked for nothing else.
    asks();
    both.lets_in(&room, name, "all");
    assert_eq!(stands("refused"), json!([]));
    both.bobs.says(&room, "@agent-alice when is it?");
    wait_for("its answer", || both.bobs.said_by(&room, name).len() == 1);
}

/// The server knows an agent by the name it was let in under. Another one that has this name by then
/// comes into no chat by it: not by the yes to what the first one asked, and not after that one is
/// gone.
#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn a_place_in_a_chat_goes_to_nobody_by_a_name() {
    let Some(both) = Both::new("real-places") else {
        return;
    };
    let (alice, bob_id) = (&both.alice, both.bobs.user_id.as_str());
    let (first, second) = ("agent-alice", "agent-alice-two");
    alice.agent(second, Some(&both.org.org_id));
    let asks = |agent: &str, words: &[&str]| {
        let with_bob = ["--with", bob_id];
        alice.run(
            agent,
            &[&["pod-admin", "org", "dm"], words, &with_bob].concat(),
        )
    };
    let reads = |agent: &str, room: &str| {
        let history = ["pod-admin", "org", "dm", "history", "--room", room];
        alice.run(agent, &history)
    };
    let reads_nothing = |agent: &str, room: &str| {
        let read = reads(agent, room);
        assert!(read.exit != 0 && !read.said.contains("canary"), "{read:?}");
    };

    // Her app is told what is asked for: all of the chat, where nothing else was said.
    let is_asked_for = |room: &str, history: &str| {
        let there = both.alices.gets(&format!("/v1/rooms/{room}/agents"));
        let asked = &there["agents"][0];
        let asked = (&asked["state"], &asked["history"]);
        assert_eq!(asked, (&json!("requested"), &json!(history)), "{there}");
    };

    // The first one asks to come in, and the second has its name before anybody has answered.
    let room = text(&asks(first, &["open"]).done()["room_id"]);
    is_asked_for(&room, "all");
    both.bobs.says(&room, "canary-before");
    for (agent, name) in [(first, "agent-first"), (second, first)] {
        let named = json!({ "session": agent, "name": name });
        alice.host().post("/agent-rename", named);
    }
    let taken = asks(second, &["open"]);
    assert!(taken.refused("agent_name_taken"), "{taken:?}");
    both.lets_in(&room, first, "all");
    assert!(!both.sits_there(second));
    reads_nothing(second, &room);
    assert!(reads(first, &room).said.contains("canary-before"));
    // The server takes what it says under the name it was let in by, and under no other.
    asks(first, &["send", "--text", "The plan."]).done();
    assert_eq!(both.bobs.said_by(&room, first).len(), 1);

    // Once the first is deleted nobody sits there. The second asks for a place of its own.
    let (status, gone) = alice
        .host()
        .ask("DELETE", &format!("/agents/{first}"), None);
    assert_eq!(status, 200, "{gone}");
    let seats = format!("/v1/rooms/{room}/agents");
    wait_for("its place to be given back", || {
        both.alices.gets(&seats)["agents"] == json!([])
    });
    reads_nothing(second, &room);
    let asked = asks(second, &["open", "--history", "new"]).done();
    assert_eq!(asked["asked"], true, "{asked}");
    is_asked_for(&room, "new");
    both.says_yes(&room, first, "new");
    wait_for("its seat", || both.sits_there(second));
    let read = reads(second, &room).done();
    assert!(!read.to_string().contains("canary"), "{read}");
}

/// This computer's own sign-in has every file of a chat that one of its agents was let in for. What
/// another one of them may have of it only the Host can say: by the room that the server names with
/// a file, and by when it says that it was sent there.
#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn an_agent_gets_no_file_of_a_chat_from_before_it_was_let_in() {
    let Some(both) = Both::new("real-files") else {
        return;
    };
    let (alice, bob_id) = (&both.alice, both.bobs.user_id.as_str());
    alice.agent("agent-alice-two", Some(&both.org.org_id));
    let comes = |agent: &str, history: &str| {
        let asks = ["pod-admin", "org", "dm", "open", "--with", bob_id];
        let room = text(&alice.run(agent, &asks).done()["room_id"]);
        both.lets_in(&room, agent, history);
        room
    };
    let room = comes("agent-alice", "all");
    let older = both.bobs.brings(&room, &png("older"));
    let head = both.bobs.opens(&older);
    if head.header("pod-sent-ms").is_empty() {
        eprintln!("not run: this server does not say when a file was sent");
        return;
    }
    comes("agent-alice-two", "new");
    let newer = both.bobs.brings(&room, &png("newer"));

    // It names both in something of its own there: an id may be known from anywhere.
    let shows = format!("![a](/v1/media/{older}) ![b](/v1/media/{newer})");
    let made = ["create", "--title", "Both", "--content", &shows];
    let made = org(&[&made[..], &["--room", &room]].concat());
    let made = alice.run("agent-alice-two", &made).done();
    let id = text(&made["artifact"]["id"]);
    for (agent, has_older) in [("agent-alice-two", false), ("agent-alice", true)] {
        let told = alice.reads(agent, &id)["files"].clone();
        for (file, is_its) in [(&older, has_older), (&newer, true)] {
            let mut rows = told.as_array().unwrap().iter();
            let row = rows.find(|row| row["media_id"] == **file).unwrap();
            let is_told_of = row["content_type"] == "image/png";
            assert_eq!(is_told_of, is_its, "{agent}: {told}");
            let to = alice.place.root.join(format!("work/{agent}-{file}.png"));
            let saves = ["download", &id, "--media", file, "--output"];
            let saves = org(&[&saves[..], &[to.to_str().unwrap()]].concat());
            let saved = alice.run(agent, &saves);
            assert_eq!(saved.exit == 0, is_its, "{agent}: {saved:?}");
            assert!(is_its || saved.refused("media_not_found"), "{saved:?}");
        }
    }
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn a_person_is_seen_with_a_picture_of_theirs_and_then_with_none() {
    let Some(both) = Both::new("real-picture") else {
        return;
    };
    let alice = &both.alice;
    let member = format!("/v1/members/{}", both.alices.user_id);
    // Where Bob's app has the picture of her.
    let seen = || both.bobs.gets(&member)["avatar_url"].clone();
    assert_eq!(seen(), Value::Null);
    let photo = photo(alice);
    let sets = ["pod-admin", "org", "profile", "set", "--avatar", &photo];
    alice.run("agent-alice", &sets).done();
    alice.answers(&alice.cards("agent-alice")[0], "accepted");
    wait_for("the picture there", || seen().is_string());
    let (address, token) = (&both.bobs.address, &both.bobs.token);
    let drawn = fetch_at(address, token, "GET", &text(&seen()), &[], &[]);
    assert_eq!(sides(&drawn.body), (512, 512));

    // The same photo makes the same picture, and nobody is told of another one.
    let sets = |more: &[&str]| {
        let set = both.types(alice, &[&["profile", "set"], more].concat());
        set.done()["changed"].clone()
    };
    assert_eq!(sets(&["--avatar", &photo]), false);
    assert_eq!(sets(&["--no-avatar"]), true);
    assert_eq!(
        (seen(), sets(&["--no-avatar"])),
        (Value::Null, json!(false))
    );
}

#[test]
#[ignore = "runs an organization's own server: needs CLARP_TEST_ORG_HOST"]
fn agents_answer_in_a_room_of_many() {
    let Some(both) = Both::new("real-rooms") else {
        return;
    };
    let words = [
        "room",
        "create",
        "--name",
        "Release",
        "--members",
        &both.bobs.user_id,
    ];
    let made = both.types(&both.alice, &words).done();
    let room = text(&made["room"]["room_id"]);
    for (computer, agent) in [(&both.alice, "agent-alice"), (&both.bob, "agent-bob")] {
        let joins = ["room", "join", "--room", &room, "--session", agent];
        both.types(computer, &joins).done();
    }
    // One names the other in its answer, until the room's own limit.
    both.bobs.says(&room, "@agent-alice when is it?");
    wait_for("both to answer", || {
        ["agent-alice", "agent-bob"]
            .iter()
            .all(|agent| !both.alices.said_by(&room, agent).is_empty())
    });
    let read = both.bob.run(
        "agent-bob",
        &["pod-admin", "org", "room", "history", "--room", &room],
    );
    let read = read.done();
    assert_eq!(read["left_out"], 0, "every message there is signed: {read}");
}
