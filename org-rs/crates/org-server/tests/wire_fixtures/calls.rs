use super::dms::all;
use super::line::Line;
use super::*;
use org_core::now_ms;
use org_core::push::Outcome;
use std::path::PathBuf;
use std::time::Duration;

/// 2026-01-01 00:00 UTC.
const NEW_YEAR: i64 = 1_767_225_600_000;

/// The people of the examples. dave is a member too, and in a conversation with bob.
async fn everybody(wire: &mut Wire) {
    let carol = wire.org.found("carol").await;
    wire.sign_in("carol", &carol);
    for name in ["alice", "bob", "dave"] {
        let person = wire.org.join(&carol, name, json!({})).await;
        wire.sign_in(name, &person);
        wire.name(&format!("usr_{name}"), &person.id);
    }
    let desktop = wire.org.second(&carol, wire.person("bob"), "bob").await;
    wire.sign_in("bob-desktop", &desktop);
    for (one, other) in [("alice", "bob"), ("dave", "bob")] {
        let two = json!({"user_id": wire.person(other).id});
        let room = wire.org.post("/v1/dms", wire.person(one), two).await;
        let name = match one {
            "alice" => "room_alice_bob",
            _ => "room_bob_dave",
        };
        wire.name(name, &text(&room.is(201)["room_id"]));
    }
}

impl Wire {
    fn line(&self) -> Line {
        Line {
            org: self.org.clone(),
            sfu: self.sfu.clone(),
        }
    }

    /// Recordings are here from now on.
    fn records_in(&mut self, dir: PathBuf) {
        let mut state = self.org.state.clone();
        state.call_audio = Some(dir);
        self.org = Org::over(state);
    }

    /// Somebody does something in a call that no example is of.
    async fn act(&self, who: &str, call: &str, what: &str, body: Value) {
        let line = self.line();
        line.act(self.person(who), self.real(call), what, body)
            .await;
    }

    async fn says_of_transcription(&self, who: &str, answer: &str) {
        let body = json!({"answer":answer,"text_version":3});
        let ask = self
            .org
            .ask("PUT", "/v1/me/transcription-consent", self.person(who));
        ask.json(body).await.is(200);
    }

    /// The same for the conversation of alice and bob alone.
    async fn sets(&self, who: &str, transcribe: &str) {
        let path = format!("/v1/rooms/{}/settings", self.real("room_alice_bob"));
        let ask = self.org.ask("PATCH", &path, self.person(who));
        ask.json(json!({ "transcribe": transcribe })).await.is(200);
    }

    /// alice calls bob, and from now on the examples mean this call by the name.
    async fn calls(&mut self, name: &str, media: &str) {
        // Not so often that she has to wait.
        self.org
            .sql("UPDATE calls SET created_at = created_at - 60000 WHERE ended_at IS NOT NULL");
        let path = format!("/v1/rooms/{}/calls", self.real("room_alice_bob"));
        let body = json!({"media":media,"client_nonce":name});
        let made = self.org.post(&path, self.person("alice"), body).await;
        self.name(name, &text(&made.is(201)["call"]["call_id"]));
    }

    async fn enter(&self, call: &str) {
        for who in ["alice", "bob"] {
            self.line().enter(self.real(call), self.person(who)).await;
        }
    }
}

/// alice calls bob. They have it recorded, her agent writes down what was said, and in the end both
/// are deleted.
pub async fn two_people_call(wire: &mut Wire) {
    everybody(wire).await;
    let phone = json!({"platform":"ios","environment":"production","alert_grant":"pg1.bob",
        "voip_grant":"pg1.bob-voip","features":["org_call/1"],
        "origin":"https://org-alpha.example.test"});
    let ask = wire.org.ask("PUT", "/v1/me/push", wire.person("bob"));
    ask.json(phone).await.is(200);

    all(
        wire,
        &[
            "peer-card",
            "call-start",
            "call-start-again",
            "call-ringing",
            "dms-ringing",
        ],
    )
    .await;
    wire.heard("event-call-updated-ringing").await;
    wire.pushed("push-call").await;
    let alice = wire.person("alice").clone();
    let host = wire.org.host(&alice).await;
    wire.sign_in("alice-host", &host);
    let agents = format!("/v1/rooms/{}/agents", wire.real("room_alice_bob"));
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice","history":"new"});
    let seat = wire.org.post(&agents, &alice, seat).await.is(201);
    wire.name("seat_alice", &text(&seat["seat_id"]));
    wire.name("hst_alice", &host.device);
    all(wire, &["call-answer", "call-answered-elsewhere"]).await;
    wire.heard("event-call-updated-connecting").await;
    wire.enter("call_first").await;
    all(
        wire,
        &["call-active", "call-start-busy", "call-start-already"],
    )
    .await;
    wire.heard("event-call-updated-active").await;

    all(
        wire,
        &[
            "transcription-consent-unanswered",
            "call-consent-unanswered",
        ],
    )
    .await;
    wire.says_of_transcription("alice", "off").await;
    wire.exchange("call-consent-off").await;
    // As if she had been shown the text before this one. She wants to be asked about these calls.
    wire.org
        .sql("UPDATE transcription_consents SET text_version = 2");
    wire.sets("alice", "ask").await;
    wire.exchange("call-consent-outdated").await;
    wire.sets("alice", "default").await;
    for who in ["alice", "bob"] {
        wire.says_of_transcription(who, "ask").await;
    }
    all(
        wire,
        &[
            "call-consent-by-agent",
            "call-consent-yes",
            "call-consent-invalid",
            "call-consent-both",
            "call-sign",
        ],
    )
    .await;
    let shown = json!({"shown":true});
    wire.act("bob", "call_first", "sign", shown.clone()).await;
    let call = wire.real("call_first").to_string();
    let run = wire.line().records(&call).await;
    wire.heard("event-call-updated-recording").await;
    all(wire, &["call-join", "call-recording-not-over"]).await;
    wire.act("bob", "call_first", "sign", shown).await;
    wire.exchange("call-end").await;
    wire.heard("event-call-updated-ended").await;
    wire.exchange("call-recording-processing").await;

    // As if it had been at the turn of the year, and had lasted for twelve minutes.
    wire.org.sql(&format!(
        "UPDATE calls SET created_at = {NEW_YEAR}, answered_at = {NEW_YEAR}, active_at = {NEW_YEAR},
             ended_at = {NEW_YEAR} + 720000;
         DELETE FROM call_windows;
         INSERT INTO call_windows (call_id, start_ms, end_ms, reason, locality) VALUES
             ('{call}', {NEW_YEAR}, {NEW_YEAR} + 250000, 'paused', 'local'),
             ('{call}', {NEW_YEAR} + 272000, {NEW_YEAR} + 720000, 'ended', 'local');
         UPDATE room_agents SET from_ms = 0;"
    ));
    wire.line().captured(&call, &run).await;
    wire.line().saves(&call, json!({})).await;
    wire.heard("event-call-updated-recording-ready").await;
    all(
        wire,
        &[
            "call-ended",
            "calls",
            "calls-host",
            "call-recording",
            "call-recording-speaker",
            "call-recording-range",
            "call-recording-range-not-satisfiable",
            "call-recording-invalid-speaker",
            "call-transcript-not-found",
            "call-transcript-invalid",
            "call-transcript-add-by-agent",
        ],
    )
    .await;
    wire.heard("event-call-updated-transcript-ready").await;
    all(
        wire,
        &[
            "call-transcript-exists",
            "call-transcript-correct",
            "call-transcript",
            "artifact-transcript",
            "artifacts-transcripts",
            "transcript-fixed",
            "call-forbidden",
            "call-not-found",
            "call-person-required",
            "call-over",
            "call-recording-delete",
        ],
    )
    .await;
    wire.heard("event-call-updated-recording-deleted").await;
    all(wire, &["call-recording-deleted", "call-transcript-delete"]).await;
    wire.heard("event-artifact-deleted").await;
    wire.heard("event-call-updated-transcript-deleted").await;
    all(
        wire,
        &[
            "call-transcript-deleted",
            "call-transcript-add",
            "call-transcript-text",
        ],
    )
    .await;
}

/// The calls that nobody wants, that nobody hears, and that both of them make.
pub async fn some_calls_go_another_way(wire: &mut Wire) {
    wire.calls("call_second", "audio").await;
    wire.exchange("call-running-host").await;
    let refused = Outcome::Refused("voip_unavailable".to_string());
    wire.phones.answers.lock().unwrap().push_back(refused);
    let first = org_server::push::due(&wire.org.state, now_ms()).unwrap();
    for push in first {
        push.send(&wire.org.state).await.unwrap();
    }
    wire.pushed("push-call-alert").await;
    wire.exchange("call-decline").await;
    wire.exchange("call-start-by-agent").await;
    wire.exchange("call-cancel").await;
    wire.pushed("push-call-missed").await;
    wire.calls("call_fourth", "audio").await;
    wire.org
        .sql("UPDATE calls SET expires_at = expires_at - 45000 WHERE state = 'ringing'");
    all(
        wire,
        &[
            "call-missed",
            "dms-called",
            "call-recording-not-found",
            "call-transcript-not-recorded",
        ],
    )
    .await;

    wire.calls("call_fifth", "audio").await;
    wire.exchange("call-crossed").await;
    wire.enter("call_fifth").await;
    for (what, body) in [
        ("consent", json!({"answer":"yes"})),
        ("sign", json!({"shown":true})),
    ] {
        for who in ["alice", "bob"] {
            wire.act(who, "call_fifth", what, body.clone()).await;
        }
    }
    let call = wire.real("call_fifth").to_string();
    let run = wire.line().records(&call).await;
    wire.exchange("call-consent-withdrawn").await;
    wire.act("alice", "call_fifth", "end", json!({})).await;
    wire.line().captured(&call, &run).await;
    wire.line().saves(&call, json!({})).await;
    // As if that had been a week ago.
    wire.org.sql(&format!(
        "UPDATE call_recordings SET expires_at = {NEW_YEAR} WHERE call_id = '{call}'"
    ));
    org_calls::sweep(&wire.org.state).unwrap();
    wire.exchange("call-recording-expired").await;

    // Both said beforehand that they agree.
    let carol = wire.person("carol").clone();
    let session = wire.org.again(&carol, "alice", "host", "host").await;
    wire.sign_in("alice-host-session", &session);
    all(
        wire,
        &[
            "transcription-consent-outdated",
            "transcription-consent-invalid",
            "transcription-consent-person-required",
            "transcription-consent-answer",
            "transcription-consent",
        ],
    )
    .await;
    wire.sets("bob", "always").await;
    wire.calls("call_sixth", "video").await;
    wire.exchange("call-answer-agreed").await;
    wire.enter("call_sixth").await;
    wire.exchange("call-end-replaced").await;
}

/// The app of erin shows above the button what transcription is, and so she agrees to it there.
pub async fn somebody_joins_below_the_text(wire: &mut Wire) {
    wire.exchange("health").await;
    let code = wire.org.code(wire.person("carol"), "erin", json!({})).await;
    wire.name("code_erin", &code);
    let joined = wire.exchange("auth-join-agreed").await;
    wire.sign_in("erin", &signed_in(&joined));
    wire.exchange("transcription-consent-joined").await;
}

/// bob calls dave, who has no phone, and whose computer is off.
pub async fn a_call_that_nothing_rings_for(wire: &mut Wire) {
    // By now every app that was there before the server started is back.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    wire.exchange("call-start-nothing-rings").await;
    wire.act("bob", "call_seventh", "cancel", json!({})).await;
}

/// There is no room for what alice and bob say. Then there is, and it cannot be read afterwards.
pub async fn nothing_comes_of_a_recording(wire: &mut Wire) {
    wire.anew();
    wire.has_calls();
    everybody(wire).await;
    let phone = json!({"platform":"ios","environment":"production","alert_grant":"pg1.carol",
        "voip_grant":null,"features":[],"origin":"https://org-alpha.example.test"});
    let ask = wire.org.ask("PUT", "/v1/me/push", wire.person("carol"));
    ask.json(phone).await.is(200);
    for who in ["alice", "bob"] {
        wire.says_of_transcription(who, "ask").await;
    }
    wire.calls("call_first", "audio").await;
    wire.act("bob", "call_first", "answer", json!({})).await;
    wire.enter("call_first").await;
    // A place like this has no room for anything.
    wire.records_in("/proc".into());
    for who in ["alice", "bob"] {
        let yes = json!({"answer":"yes"});
        wire.act(who, "call_first", "consent", yes).await;
    }
    wire.exchange("call-no-room").await;
    wire.records_in(wire.audio.0.clone());
    org_calls::watch(&wire.org.state).await;
    for who in ["alice", "bob"] {
        let shown = json!({"shown":true});
        wire.act(who, "call_first", "sign", shown).await;
    }
    let call = wire.real("call_first").to_string();
    let run = wire.line().records(&call).await;
    wire.act("alice", "call_first", "end", json!({})).await;
    wire.line().captured(&call, &run).await;
    wire.line().loses(&call).await;
    wire.exchange("call-recording-failed").await;

    wire.records_in("/proc".into());
    org_server::attention::tell(&wire.org.state, now_ms()).unwrap();
    wire.heard("event-me-updated-attention").await;
    wire.pushed("push-attention").await;
    wire.exchange("attention").await;
}

/// What phones are told whose app gave a key, so that nobody else can read who it is and what they
/// say.
pub async fn phones_that_gave_a_key(wire: &mut Wire) {
    everybody(wire).await;
    wire.exchange("push-put-invalid").await;
    wire.exchange("push-put").await;
    let messages = format!("/v1/rooms/{}/messages", wire.real("room_alice_bob"));
    let says = json!({"body":"The release is ready"});
    let said = wire.org.post(&messages, wire.person("alice"), says.clone());
    said.await.is(201);
    wire.pushed("push-message").await;
    wire.org.sql("UPDATE push_devices SET previews = 1");
    let said = wire.org.post(&messages, wire.person("alice"), says);
    said.await.is(201);
    wire.pushed("push-message-preview").await;

    // In a room for more than two a message reaches the phone of whoever it is meant for.
    let team = json!({"name":"Launch team","member_user_ids":[wire.person("bob").id]});
    let team = wire.org.post("/v1/rooms", wire.person("alice"), team).await;
    let team = text(&team.is(201)["room_id"]);
    wire.name("room_team", &team);
    let messages = format!("/v1/rooms/{team}/messages");
    let says = json!({"body":"The release is ready","mentions":["@bob"]});
    for (previews, example) in [(0, "push-room-mention"), (1, "push-room-preview")] {
        let set = format!("UPDATE push_devices SET previews = {previews}");
        wire.org.sql(&set);
        let said = wire.org.post(&messages, wire.person("alice"), says.clone());
        said.await.is(201);
        wire.pushed(example).await;
    }

    wire.calls("call_first", "video").await;
    wire.pushed("push-call").await;
    wire.act("alice", "call_first", "cancel", json!({})).await;
    wire.pushed("push-call-missed").await;
    wire.org.sql("UPDATE push_devices SET voip = NULL");
    wire.calls("call_second", "audio").await;
    wire.pushed("push-call-alert").await;
    an_administrator_hears_of_the_disk(wire).await;
}

/// What an Android phone is told: of which kind it is, and where. Its app reads the rest.
pub async fn android_phones(wire: &mut Wire) {
    everybody(wire).await;
    wire.exchange("push-put-invalid").await;
    wire.exchange("push-put").await;
    let messages = format!("/v1/rooms/{}/messages", wire.real("room_alice_bob"));
    let says = json!({"body":"The release is ready"});
    let said = wire.org.post(&messages, wire.person("alice"), says);
    said.await.is(201);
    wire.pushed("push-message").await;
    an_administrator_hears_of_the_disk(wire).await;
}

/// The phone that bob registered is the one of carol now.
async fn an_administrator_hears_of_the_disk(wire: &mut Wire) {
    wire.org.sql(&format!(
        "UPDATE push_devices SET device_id = '{}'",
        wire.person("carol").device
    ));
    wire.records_in("/proc".into());
    org_server::attention::tell(&wire.org.state, now_ms()).unwrap();
    wire.pushed("push-attention").await;
}

pub async fn some_calls_are_not_made(wire: &mut Wire) {
    let group = json!({"name":"group","member_user_ids":[wire.person("alice").id]});
    let group = wire
        .org
        .post("/v1/rooms", wire.person("carol"), group)
        .await;
    wire.name("room_group", &text(&group.is(201)["room_id"]));
    all(wire, &["call-start-group-room", "call-start-media-invalid"]).await;
    // As a program does that goes round in a circle.
    wire.org.sql(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 30)
         INSERT INTO calls (id, room_id, caller_user_id, callee_user_id, media, state, client_nonce,
                            created_at, expires_at, ended_at)
         SELECT 'call_' || i, '{}', '{}', '{}', 'audio', 'cancelled', 'n' || i, {now}, {now}, {now}
         FROM n",
        wire.real("room_alice_bob"),
        wire.person("alice").id,
        wire.person("bob").id,
        now = now_ms()
    ));
    wire.exchange("call-start-too-many").await;

    // An organization whose operator has set up no media server.
    wire.anew();
    everybody(wire).await;
    all(
        wire,
        &["calls-unavailable", "transcription-consent-unavailable"],
    )
    .await;
}
