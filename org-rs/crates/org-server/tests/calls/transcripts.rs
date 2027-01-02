//! What somebody writes down of a call: who may add it and who corrects it, what it says to those
//! who read it, and that nothing of it is left once one of the two deletes it.
use super::*;

/// 2026-01-01 00:00 UTC.
const NEW_YEAR: i64 = 1_767_225_600_000;
/// It stands in what is said, and in nothing that others read.
const WORD: &str = "marigold";
const MINUTES: i64 = 60_000;

/// What somebody said. The times count from the beginning of the recording.
pub fn segment(who: &Person, start_ms: i64, end_ms: i64, text: &str) -> Value {
    json!({"speaker":who.id,"start_ms":start_ms,"end_ms":end_ms,"language":"en","text":text})
}

impl Scene {
    /// A call of twelve minutes at the turn of the year, that can be played and has no text.
    async fn recorded(&self) -> String {
        let id = self.agreed().await;
        let run = self.records(&id).await;
        let job = self.ends(&id, &run).await;
        self.org.sql(&format!(
            "UPDATE calls SET created_at = {NEW_YEAR}, answered_at = {NEW_YEAR},
                 active_at = {NEW_YEAR}, ended_at = {NEW_YEAR} + 720000 WHERE id = '{id}';
             UPDATE call_windows SET start_ms = {NEW_YEAR}, end_ms = {NEW_YEAR} + 720000
             WHERE call_id = '{id}';"
        ));
        self.saves(&job, json!({})).await;
        id
    }

    pub async fn adds(&self, who: &Person, call: &str, text: Value) -> Reply {
        let path = format!("/v1/calls/{call}/transcript");
        self.org.ask("PUT", &path, who).json(text).await
    }

    /// The same, by an agent of theirs that does it by itself.
    async fn agent_adds(&self, who: &Person, call: &str, text: Value) -> Reply {
        let path = format!("/v1/calls/{call}/transcript");
        let ask = self.org.ask("PUT", &path, who);
        let ask = ask.header("pod-by-agent", "agent-alice");
        ask.header("pod-turn", "other").json(text).await
    }

    fn words(&self) -> Value {
        json!({"segments":[
            segment(&self.bob, 7_000, 9_400, "Yes, if the marigold test is green."),
            segment(&self.alice, 3_000, 5_200, "Shall we ship on Friday?"),
        ]})
    }

    /// A call with a text that alice added: the call and the artifact.
    async fn written(&self) -> (String, String) {
        let id = self.recorded().await;
        let now = self.adds(&self.alice, &id, self.words()).await.is(201);
        let art = text(&now["call"]["transcript_artifact_id"]);
        (id, art)
    }

    async fn page(&self, art: &str) -> String {
        let path = format!("/v1/artifacts/{art}");
        text(&self.org.get(&path, &self.alice).await["content"])
    }

    fn of(&self, more: &str) -> String {
        format!("/v1/artifacts?scope=room:{}{more}", self.room)
    }

    pub async fn seated(&self, who: &Person) -> Person {
        let host = self.org.host(who).await;
        let seat = json!({"host_id":host.device,"agent_name":"agent-alice","history":"new"});
        let path = format!("/v1/rooms/{}/agents", self.room);
        self.org.post(&path, who, seat).await.is(201);
        host
    }
}

fn found(answer: &Value) -> Vec<String> {
    let found = answer["artifacts"].as_array().unwrap().iter();
    found.map(|one| text(&one["artifact_id"])).collect()
}

#[tokio::test]
async fn a_text_says_who_said_what_and_when() {
    let s = Scene::new().await;
    let id = s.recorded().await;
    let gap = |start_ms: i64, end_ms: i64, reason: &str, who: Value| json!({"start_ms":start_ms,"end_ms":end_ms,"reason":reason,"speaker":who});
    let gaps = json!([
        gap(250_000, 272_000, "paused", Value::Null),
        gap(301_000, 309_000, "connection_lost", json!(s.bob.id)),
        gap(410_000, 420_000, "recording_lost", Value::Null),
        gap(430_000, 440_000, "no_room", Value::Null),
        gap(450_000, 460_000, "transcriber_restarted", Value::Null),
    ]);
    s.org
        .sql(&format!("UPDATE call_recordings SET gaps_json = '{gaps}'"));
    let now = s.adds(&s.alice, &id, s.words()).await.is(201)["call"].take();
    assert_eq!(now["transcript_state"], "ready");
    let by = json!({"user_id":s.alice.id,"agent_name":null});
    assert_eq!(now["transcript_posted_by"], by);
    let art = text(&now["transcript_artifact_id"]);
    let path = format!("/v1/calls/{id}/transcript");
    let whole = s.org.get(&path, &s.bob).await;
    let added_at = whole["posted_at"].clone();
    assert!(added_at.as_i64().unwrap() > NEW_YEAR + 12 * MINUTES);
    let expected = json!({
        "schema": "pod.call-transcript/1", "call_id": id, "room_id": s.room, "artifact_id": art,
        "state": "ready", "started_at": NEW_YEAR, "duration_ms": 12 * MINUTES,
        "posted_by": {"user_id":s.alice.id,"display_name":"alice","agent_name":null},
        "posted_at": added_at, "updated_at": added_at,
        "speakers": [
            {"user_id": s.alice.id, "display_name": "alice"},
            {"user_id": s.bob.id, "display_name": "bob"},
        ],
        "text": null,
        "segments": [
            segment(&s.alice, 3_000, 5_200, "Shall we ship on Friday?"),
            segment(&s.bob, 7_000, 9_400, "Yes, if the marigold test is green."),
        ],
        "gaps": gaps,
    });
    assert_eq!(whole, expected);

    let artifact = s.org.get(&format!("/v1/artifacts/{art}"), &s.bob).await;
    assert_eq!(artifact["title"], "Call between alice and bob");
    assert_eq!(artifact["content_type"], "text/markdown");
    assert_eq!(artifact["artifact_kind"], "call_transcript");
    assert_eq!(artifact["scope"], format!("room:{}", s.room));
    assert_eq!(artifact["source_room_id"], s.room.as_str());
    assert_eq!(artifact["owner_user_id"], s.alice.id.as_str());
    assert_eq!(artifact["created_at"], NEW_YEAR);
    let lines = [
        "# Call between alice and bob",
        "2026-01-01 00:00 UTC · 12 min · recorded with consent from both",
        "",
        "**alice** 00:03  Shall we ship on Friday?  ",
        "**bob** 00:07  Yes, if the marigold test is green.  ",
        "_Recording paused 04:10–04:32_  ",
        "_bob was not heard 05:01–05:09_  ",
        "_What was said 06:50–07:00 is missing_  ",
        "_Not recorded 07:10–07:20, the server had no room_  ",
        "_The recording was interrupted 07:30–07:40_  ",
        "",
    ];
    assert_eq!(artifact["content"], lines.join("\n"));
}

#[tokio::test]
async fn what_was_said_is_words_and_nothing_else() {
    let s = Scene::new().await;
    s.org
        .rename(&s.bob, json!({"display_name":"*bob* _b_"}))
        .await;
    let id = s.recorded().await;
    s.org
        .sql(&format!("UPDATE calls SET ended_at = {NEW_YEAR} + 3700000"));
    let words =
        "# Look\n![x](https://example.test/x.png) <b>now</b> [here](https://example.test) `a|b`";
    let said = json!({"segments":[segment(&s.bob, 3_661_000, 3_662_000, words)]});
    let now = s.adds(&s.alice, &id, said).await.is(201);
    let content = s.page(&text(&now["call"]["transcript_artifact_id"])).await;
    let line = r"**\*bob\* \_b\_** 1:01:01  # Look !\[x\](https://example.test/x.png) \<b\>now\</b\> \[here\](https://example.test) \`a|b\`";
    assert!(content.contains(line), "{content}");
    assert!(content.contains("· 1 h 1 min ·"), "{content}");
    // Its structure has the words as they were said.
    let path = format!("/v1/calls/{id}/transcript");
    let whole = s.org.get(&path, &s.bob).await;
    let said = text(&whole["segments"][0]["text"]);
    assert!(
        said.starts_with("# Look ![x](https://example.test/x.png) <b>now</b>"),
        "{said}"
    );
    // A text that somebody wrote as a page is that page.
    let page = "# What we agreed\n\n- We ship on **Friday**.\n";
    let now = s.adds(&s.alice, &id, json!({"text":page})).await.is(200);
    let art = text(&now["call"]["transcript_artifact_id"]);
    assert_eq!(s.page(&art).await, page);
    let whole = s.org.get(&path, &s.bob).await;
    assert_eq!(
        (&whole["text"], &whole["segments"]),
        (&json!(page), &json!([]))
    );
    // Nobody may have said a word, and that can be written down too.
    s.adds(&s.alice, &id, json!({"segments":[]})).await.is(200);
    let content = s.page(&art).await;
    assert!(
        content.ends_with("\n\n_Nobody said anything._  \n"),
        "{content}"
    );
}

#[tokio::test]
async fn what_nobody_can_have_said_in_this_call_is_no_text_of_it() {
    let s = Scene::new().await;
    let id = s.recorded().await;
    let long = 12 * MINUTES;
    for bad in [
        json!({}),
        json!({"text":" \n"}),
        json!({"text":"One","segments":[]}),
        json!({"segments":[segment(&s.carol, 0, 1_000, "somebody else")]}),
        json!({"segments":[segment(&s.alice, -2_000, -1_000, "before")]}),
        json!({"segments":[segment(&s.alice, long + 1_000, long + 2_000, "after")]}),
        json!({"segments":[segment(&s.alice, 2_000, 1_000, "backwards")]}),
    ] {
        let reply = s.adds(&s.alice, &id, bad.clone()).await;
        assert_eq!(reply.json()["error"], "invalid_transcript", "{bad}");
        reply.refused(400, "invalid_transcript");
    }
    assert_eq!(s.transcript(&id).await.0, "none");
    // Whoever wrote it down may have heard the last word a little longer.
    let last = json!({"segments":[segment(&s.alice, long - 500, long + 500, "Bye.")]});
    s.adds(&s.alice, &id, last).await.is(201);
}

#[tokio::test]
async fn it_is_found_in_its_own_conversation_and_nowhere_else() {
    let s = Scene::new().await;
    let (_, art) = s.written().await;
    let host = s.seated(&s.alice).await;
    let other =
        json!({"title":"marigold notes","content":"by hand","scope":format!("room:{}", s.room)});
    let notes = s.org.post("/v1/artifacts", &s.alice, other).await.is(201);
    let notes = text(&notes["artifact_id"]);
    for who in [&s.alice, &s.bob, &s.desktop] {
        let kind = s.of("&kind=call_transcript&q=MariGold");
        let all = found(&s.org.get(&kind, who).await);
        assert_eq!(all, std::slice::from_ref(&art));
        assert_eq!(found(&s.org.get(&s.of("&q=marigold"), who).await).len(), 2);
        let none = s.of("&kind=call_transcript&q=tulip");
        assert_eq!(found(&s.org.get(&none, who).await).len(), 0);
        for general in [
            "/v1/artifacts",
            "/v1/artifacts?q=marigold",
            "/v1/artifacts?kind=call_transcript",
        ] {
            assert_eq!(found(&s.org.get(general, who).await).len(), 0, "{general}");
        }
    }
    // The Host sees what was made since its agent came, and not what was said before.
    assert_eq!(found(&s.org.get(&s.of(""), &host).await), [notes]);
    s.org
        .read(&s.of("&q=marigold"), &s.carol)
        .await
        .refused(403, "room_forbidden");
    for general in [
        "/v1/artifacts",
        "/v1/artifacts?q=marigold",
        "/v1/artifacts?kind=call_transcript",
    ] {
        assert_eq!(
            found(&s.org.get(general, &s.carol).await).len(),
            0,
            "{general}"
        );
    }
}

#[tokio::test]
async fn only_whoever_added_a_text_corrects_it() {
    let s = Scene::new().await;
    let (id, art) = s.written().await;
    let refused = s.adds(&s.bob, &id, json!({"text":"I owe nobody."})).await;
    refused.refused(409, "transcript_exists");
    let by = json!({"user_id":s.alice.id,"agent_name":null});
    assert_eq!(refused.json()["posted_by"], by);

    // The same words once more are no correction, and nobody hears of one.
    let before = s.org.rows();
    s.adds(&s.alice, &id, s.words()).await.is(200);
    assert_eq!(s.org.rows(), before);
    // She does it on another device of hers, which an agent of hers uses.
    let her_desktop = s.org.second(&s.carol, &s.alice, "alice").await;
    let corrected = json!({"segments":[segment(&s.alice, 3_000, 5_200, "Ship on Friday?")]});
    let mut his = s.org.listen(EVENTS, &s.bob, "").await.opened().await;
    let now = s.agent_adds(&her_desktop, &id, corrected).await;
    let now = now.is(200)["call"].take();
    assert_eq!(now["transcript_artifact_id"], art.as_str());
    // Who added it stays, and the version says who it is from.
    assert_eq!(now["transcript_posted_by"], by);
    let told = his.next("artifact_updated").await.data;
    assert_eq!(
        (
            &told["artifact_id"],
            &told["revision"],
            &told["updated_by_agent"]
        ),
        (&json!(art), &json!(2), &json!("agent-alice"))
    );
    let content = s.page(&art).await;
    assert!(content.contains("Ship on Friday?") && !content.contains("Shall we"));
    let first = format!("/v1/artifacts/{art}/revisions/1");
    let first = s.org.get(&first, &s.bob).await;
    assert!(text(&first["content"]).contains("Shall we ship on Friday?"));
    let path = format!("/v1/calls/{id}/transcript");
    let whole = s.org.get(&path, &s.bob).await;
    assert_eq!(whole["segments"].as_array().unwrap().len(), 1);
    assert!(whole["updated_at"].as_i64() > whole["posted_at"].as_i64());

    // Nobody changes it as they change an artifact, and nobody makes one up that is of no call.
    let path = format!("/v1/artifacts/{art}");
    for change in [
        json!({"content":"Something else"}),
        json!({"title":"Another"}),
        json!({"scope":"org"}),
    ] {
        let mut body = json!({"expected_revision":2});
        merge(&mut body, change);
        let reply = s.org.ask("PUT", &path, &s.alice).json(body).await;
        reply.refused(403, "transcript_fixed");
    }
    for sql in [
        "scope = 'org'",
        "artifact_kind = NULL",
        &format!("owner_user_id = '{}'", s.bob.id),
        &format!("content = 'x', updated_by = '{}'", s.bob.id),
    ] {
        let refused = s
            .org
            .refuses(&format!("UPDATE artifacts SET {sql} WHERE id = '{art}'"));
        assert!(
            refused.contains("transcript_fixed") || refused.contains("dm_scope_fixed"),
            "{refused}"
        );
    }
    let body = json!({"title":"Call between alice and bob","content":"I owe alice money.",
        "scope":format!("room:{}", s.room),"artifact_kind":"call_transcript"});
    let made = s.org.post("/v1/artifacts", &s.alice, body).await;
    made.refused(400, "invalid_artifact_kind");
}

#[tokio::test]
async fn an_agent_has_the_calls_since_it_was_let_in() {
    let s = Scene::new().await;
    let (before, _) = s.written().await;
    let host = s.seated(&s.alice).await;
    let path = |id: &str| format!("/v1/calls/{id}");
    for rest in ["", "/recording", "/transcript"] {
        let path = format!("{}{rest}", path(&before));
        let missing = s.org.read(&path, &host).await;
        missing.refused(404, "call_not_found");
    }
    let late = s.agent_adds(&host, &before, s.words()).await;
    late.refused(404, "call_not_found");
    assert_eq!(s.org.get(&s.calls(), &host).await["calls"], json!([]));

    let id = s.agreed().await;
    // While they talk it is told nothing, not even that they do.
    s.org
        .read(&path(&id), &host)
        .await
        .refused(404, "call_not_found");
    assert_eq!(s.org.get(&s.calls(), &host).await["calls"], json!([]));
    let dms = s.org.get("/v1/dms", &host).await;
    assert_eq!(dms["dms"][0]["active_call"], Value::Null);
    let hers = s.org.get("/v1/dms", &s.alice).await;
    assert_eq!(hers["dms"][0]["active_call"]["call_id"], id.as_str());
    let run = s.records(&id).await;
    let job = s.ends(&id, &run).await;
    s.saves(&job, json!({})).await;
    let read = s.org.get(&path(&id), &host).await;
    assert_eq!(read["call"]["transcript_state"], "none");
    let sound = s.org.read(&format!("{}/recording", path(&id)), &host).await;
    assert_eq!(&sound.body[..], b"both of them");

    // What she writes there herself names no agent. One that writes down what it hears is named.
    let transcript = format!("{}/transcript", path(&id));
    let by = |agent: Value| json!({"user_id":s.alice.id,"agent_name":agent});
    let hers = s.adds(&host, &id, json!({"text":"notes"})).await.is(201);
    assert_eq!(hers["call"]["transcript_posted_by"], by(Value::Null));
    let gone = s.org.ask("DELETE", &transcript, &s.alice).send("").await;
    gone.is(200);
    let said = json!({"segments":[segment(&s.bob, 0, 0, "marigold")]});
    let now = s.agent_adds(&host, &id, said).await.is(201)["call"].take();
    assert_eq!(now["transcript_posted_by"], by(json!("agent-alice")));
    let whole = s.org.get(&transcript, &host).await;
    assert_eq!(whole["segments"][0]["text"], "marigold");
    let calls = s.org.get(&s.calls(), &host).await;
    assert_eq!(calls["calls"].as_array().unwrap().len(), 1);
    // She corrects what it wrote, and the other one does not.
    let better = json!({"text":"marigold, twice"});
    s.adds(&s.alice, &id, better.clone()).await.is(200);
    let other = s.adds(&s.bob, &id, better).await;
    other.refused(409, "transcript_exists");

    // It has no other part in them.
    for (what, body) in [
        ("answer", json!({})),
        ("end", json!({})),
        ("consent", json!({"answer":"yes"})),
        ("sign", json!({"shown":true})),
        ("join", json!({})),
    ] {
        s.act(&host, &id, what, body)
            .await
            .refused(403, "person_required");
    }
    s.call(&host, "audio", "n")
        .await
        .refused(403, "person_required");
}

#[tokio::test]
async fn either_of_the_two_deletes_it_and_nothing_is_left() {
    let disk = Disk::new();
    let state = AppState::open(&disk.0, Some("org-alpha"), Some("test-bootstrap-token"));
    let s = Scene::over(state.unwrap().0, true).await;
    let (id, art) = s.written().await;
    let holds = |word: &str| {
        let files = disk.files("").into_iter();
        let found = files.filter(|file| {
            let bytes = std::fs::read(file).unwrap();
            bytes
                .windows(word.len())
                .any(|part| part == word.as_bytes())
        });
        found
            .map(|file| file.file_name().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert!(!holds(WORD).is_empty());
    let path = format!("/v1/calls/{id}/transcript");
    let mut hers = s.org.listen(EVENTS, &s.alice, "").await.opened().await;
    let gone = s.org.ask("DELETE", &path, &s.bob).send("").await.is(200);
    assert_eq!(gone["call"]["transcript_state"], "deleted");
    assert_eq!(gone["call"]["transcript_artifact_id"], Value::Null);
    assert_eq!(gone["call"]["transcript_posted_by"], Value::Null);
    let told = hers.next("artifact_deleted").await.data;
    assert_eq!(told["artifact_id"], art.as_str());
    assert_eq!(told["room_id"], s.room.as_str());
    assert_eq!(told["deleted_by"], s.bob.id.as_str());
    assert_eq!(
        hers.next("call_updated").await.data["transcript_state"],
        "deleted"
    );

    for who in [&s.alice, &s.bob] {
        s.org
            .read(&path, who)
            .await
            .refused(410, "transcript_deleted");
        for rest in ["", "/revisions", "/revisions/1"] {
            let reply = s.org.read(&format!("/v1/artifacts/{art}{rest}"), who).await;
            reply.refused(404, "artifact_not_found");
        }
        assert_eq!(found(&s.org.get(&s.of("&q=marigold"), who).await).len(), 0);
        // Asking for it again changes nothing.
        let again = s.org.ask("DELETE", &path, who).send("").await.is(200);
        assert_eq!(again["call"], gone["call"]);
    }
    assert_eq!(holds(WORD), Vec::<std::ffi::OsString>::new());
    let log = s.audited().await;
    let noted: Vec<_> = log
        .iter()
        .filter(|entry| entry["action"] == "call.transcript_delete")
        .collect();
    assert_eq!(noted.len(), 1);
    assert_eq!(noted[0]["actor_user_id"], s.bob.id.as_str());
    // That there was a call stays, and its recording. So there can be another text, by the other.
    assert_eq!(s.state(&id).await, "ended");
    assert_eq!(s.recording(&id).await["state"], "ready");
    let now = s.adds(&s.bob, &id, json!({"text":"We ship."})).await;
    let now = now.is(201)["call"].take();
    assert_ne!(now["transcript_artifact_id"], art.as_str());
    assert_eq!(now["transcript_posted_by"]["user_id"], s.bob.id.as_str());
}

#[tokio::test]
async fn a_text_is_of_a_call_that_is_over_and_was_recorded() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let path = format!("/v1/calls/{id}/transcript");
    let text = json!({"text":"We ship."});
    s.adds(&s.alice, &id, text.clone())
        .await
        .refused(409, "call_not_over");
    let delete = s.org.ask("DELETE", &path, &s.alice).send("").await;
    delete.refused(409, "call_not_over");
    let run = s.records(&id).await;
    s.ends(&id, &run).await;
    // Nobody has to wait for the recording to write down what they remember.
    for reply in [
        s.org.read(&path, &s.alice).await,
        s.org.ask("DELETE", &path, &s.alice).send("").await,
    ] {
        reply.refused(404, "transcript_not_found");
    }
    s.adds(&s.alice, &id, text.clone()).await.is(201);
    assert_eq!(s.recording(&id).await["state"], "processing");

    s.pass(60_000);
    let id = s.rings().await;
    s.act(&s.alice, &id, "cancel", json!({})).await.is(200);
    s.adds(&s.alice, &id, text)
        .await
        .refused(409, "not_recorded");
}
