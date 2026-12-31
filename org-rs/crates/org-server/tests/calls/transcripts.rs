//! What was said in a call, once it is text: who said what and when, who may read it, that nobody
//! changes it, and that nothing of it is left once one of the two deletes it.
use super::scribed::segment;
use super::*;

/// 2026-01-01 00:00 UTC.
const NEW_YEAR: i64 = 1_767_225_600_000;
/// It stands in what is said, and in nothing that others read.
const WORD: &str = "marigold";

impl Scene {
    /// A call of twelve minutes at the turn of the year, ready to become text.
    async fn recorded(&self) -> (String, Value) {
        let id = self.agreed().await;
        let run = self.records(&id).await;
        let mut job = self.ends(&id, &run).await;
        self.org.sql(&format!(
            "UPDATE calls SET created_at = {NEW_YEAR}, answered_at = {NEW_YEAR},
                 active_at = {NEW_YEAR}, ended_at = {NEW_YEAR} + 720000 WHERE id = '{id}';
             UPDATE call_windows SET start_ms = {NEW_YEAR}, end_ms = {NEW_YEAR} + 720000
             WHERE call_id = '{id}';"
        ));
        job["windows"] = Value::Null;
        (id, job)
    }

    fn words(&self) -> Value {
        json!([
            segment(
                &self.bob,
                NEW_YEAR + 7_000,
                NEW_YEAR + 9_400,
                "Yes, if the marigold test is green."
            ),
            segment(
                &self.alice,
                NEW_YEAR + 3_000,
                NEW_YEAR + 5_200,
                "Shall we ship on Friday?"
            ),
        ])
    }

    /// A finished transcript: the call and the artifact.
    async fn written(&self) -> (String, String) {
        let (id, job) = self.recorded().await;
        self.hands_in(&job, self.words(), json!([])).await.is(200);
        let art = text(&self.now(&id).await["transcript_artifact_id"]);
        (id, art)
    }

    fn of(&self, more: &str) -> String {
        format!("/v1/artifacts?scope=room:{}{more}", self.room)
    }

    async fn seated(&self, who: &Person) -> Person {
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
async fn a_transcript_says_who_said_what_and_when() {
    let s = Scene::new().await;
    let (id, job) = s.recorded().await;
    s.org.sql(&format!(
        "UPDATE call_windows SET end_ms = {NEW_YEAR} + 250000, reason = 'paused';
         INSERT INTO call_windows (call_id, start_ms, end_ms, reason, locality)
         VALUES ('{id}', {NEW_YEAR} + 272000, {NEW_YEAR} + 400000, 'paused', 'local'),
                ('{id}', {NEW_YEAR} + 400150, {NEW_YEAR} + 720000, 'ended', 'local');
         INSERT INTO call_absences (call_id, user_id, start_ms, end_ms)
         VALUES ('{id}', '{}', {NEW_YEAR} + 301000, {NEW_YEAR} + 309000);",
        s.bob.id
    ));
    s.hands_in(&job, s.words(), json!([])).await.is(200);
    let now = s.now(&id).await;
    assert_eq!(now["transcript_state"], "ready");
    let art = text(&now["transcript_artifact_id"]);
    let path = format!("/v1/calls/{id}/transcript");
    let whole = s.org.get(&path, &s.bob).await;
    let expected = json!({
        "schema": "pod.call-transcript/1", "call_id": id, "room_id": s.room, "artifact_id": art,
        "state": "ready", "started_at": NEW_YEAR, "duration_ms": 720_000,
        "speakers": [
            {"user_id": s.alice.id, "display_name": "alice"},
            {"user_id": s.bob.id, "display_name": "bob"},
        ],
        "segments": [
            {"speaker": s.alice.id, "start_ms": 3_000, "end_ms": 5_200, "language": "en",
             "text": "Shall we ship on Friday?"},
            {"speaker": s.bob.id, "start_ms": 7_000, "end_ms": 9_400, "language": "en",
             "text": "Yes, if the marigold test is green."},
        ],
        "gaps": [
            {"start_ms": 250_000, "end_ms": 272_000, "reason": "paused", "speaker": null},
            {"start_ms": 301_000, "end_ms": 309_000, "reason": "connection_lost",
             "speaker": s.bob.id},
            {"start_ms": 400_000, "end_ms": 400_150, "reason": "paused", "speaker": null},
        ],
        "engine": {"model": "example", "locality": "local"},
    });
    assert_eq!(whole, expected);

    let artifact = s.org.get(&format!("/v1/artifacts/{art}"), &s.alice).await;
    assert_eq!(artifact["title"], "Call between alice and bob");
    assert_eq!(artifact["content_type"], "text/markdown");
    assert_eq!(artifact["artifact_kind"], "call_transcript");
    assert_eq!(artifact["scope"], format!("room:{}", s.room));
    assert_eq!(artifact["source_room_id"], s.room.as_str());
    assert_eq!(artifact["owner_user_id"], s.alice.id.as_str());
    assert_eq!(artifact["created_at"], NEW_YEAR);
    // A pause that is shorter than what the clock tells apart says nothing to those who read it.
    let lines = [
        "# Call between alice and bob",
        "2026-01-01 00:00 UTC · 12 min · transcribed with consent from both",
        "",
        "**alice** 00:03  Shall we ship on Friday?  ",
        "**bob** 00:07  Yes, if the marigold test is green.  ",
        "_Transcription paused 04:10–04:32_  ",
        "_bob was cut off 05:01–05:09_  ",
        "",
    ];
    assert_eq!(artifact["content"], lines.join("\n"));
}

#[tokio::test]
async fn somebody_who_was_cut_off_for_a_moment_is_missing_from_the_text() {
    let s = Scene::new().await;
    let (id, job) = s.recorded().await;
    // The media server notices it late, and not at all if it was short. The transcriber does.
    s.org.sql(&format!(
        "UPDATE call_windows SET end_ms = {NEW_YEAR} + 250000, reason = 'paused';
         INSERT INTO call_windows (call_id, start_ms, end_ms, reason, locality)
         VALUES ('{id}', {NEW_YEAR} + 272000, {NEW_YEAR} + 720000, 'ended', 'local');
         INSERT INTO call_absences (call_id, user_id, start_ms, end_ms)
         VALUES ('{id}', '{}', {NEW_YEAR} + 301000, {NEW_YEAR} + 309000);",
        s.bob.id
    ));
    let away = |who: &Person, start_ms: i64, end_ms: i64| json!({"speaker":who.id,"start_ms":NEW_YEAR + start_ms,"end_ms":NEW_YEAR + end_ms});
    let heard = json!({
        "run": job["run"],
        "segments": s.words(),
        "away": [
            away(&s.bob, 299_000, 303_000),
            away(&s.alice, 299_500, 302_000),
            away(&s.bob, 100_000, 108_000),
            // Nothing was recorded then anyway.
            away(&s.bob, 255_000, 265_000),
        ],
    });
    let done = s.scribe(&format!("/{id}/transcript"), heard).await.is(200);
    assert_eq!(done["state"], "ready");
    let path = format!("/v1/calls/{id}/transcript");
    let whole = s.org.get(&path, &s.bob).await;
    let gap = |start_ms: i64, end_ms: i64, reason: &str, who: Value| json!({"start_ms":start_ms,"end_ms":end_ms,"reason":reason,"speaker":who});
    let expected = json!([
        gap(100_000, 108_000, "connection_lost", json!(s.bob.id)),
        gap(250_000, 272_000, "paused", Value::Null),
        gap(299_000, 309_000, "connection_lost", json!(s.bob.id)),
        gap(299_500, 302_000, "connection_lost", json!(s.alice.id)),
    ]);
    assert_eq!(whole["gaps"], expected);
}

#[tokio::test]
async fn what_was_said_is_words_and_nothing_else() {
    let s = Scene::new().await;
    s.org
        .rename(&s.bob, json!({"display_name":"*bob* _b_"}))
        .await;
    let (id, job) = s.recorded().await;
    let words =
        "# Look\n![x](https://example.test/x.png) <b>now</b> [here](https://example.test) `a|b`";
    let said = json!([segment(
        &s.bob,
        NEW_YEAR + 3_661_000,
        NEW_YEAR + 3_662_000,
        words
    )]);
    s.org.sql(&format!(
        "UPDATE call_windows SET end_ms = {NEW_YEAR} + 3700000"
    ));
    s.org
        .sql(&format!("UPDATE calls SET ended_at = {NEW_YEAR} + 3700000"));
    s.hands_in(&job, said, json!([])).await.is(200);
    let art = text(&s.now(&id).await["transcript_artifact_id"]);
    let artifact = s.org.get(&format!("/v1/artifacts/{art}"), &s.alice).await;
    let content = text(&artifact["content"]);
    let line = r"**\*bob\* \_b\_** 1:01:01  # Look !\[x\](https://example.test/x.png) \<b\>now\</b\> \[here\](https://example.test) \`a|b\`";
    assert!(content.contains(line), "{content}");
    assert!(content.contains("· 1 h 1 min ·"), "{content}");
    // Its structure has the words as they were said.
    let whole = s
        .org
        .get(&format!("/v1/calls/{id}/transcript"), &s.bob)
        .await;
    let said = text(&whole["segments"][0]["text"]);
    assert!(
        said.starts_with("# Look ![x](https://example.test/x.png) <b>now</b>"),
        "{said}"
    );
}

#[tokio::test]
async fn a_call_in_which_nobody_spoke_has_a_transcript_that_says_so() {
    let s = Scene::new().await;
    let (id, job) = s.recorded().await;
    s.hands_in(&job, json!([]), json!([])).await.is(200);
    let art = text(&s.now(&id).await["transcript_artifact_id"]);
    let artifact = s.org.get(&format!("/v1/artifacts/{art}"), &s.alice).await;
    assert!(text(&artifact["content"]).ends_with("\n\n_Nobody said anything._  \n"));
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
async fn nobody_puts_other_words_into_a_transcript() {
    let s = Scene::new().await;
    let (_, art) = s.written().await;
    let path = format!("/v1/artifacts/{art}");
    for change in [
        json!({"content":"Something else"}),
        json!({"title":"Another"}),
        json!({"scope":"org"}),
    ] {
        let mut body = json!({"expected_revision":1});
        merge(&mut body, change);
        let reply = s.org.ask("PUT", &path, &s.alice).json(body).await;
        reply.refused(403, "transcript_fixed");
    }
    for sql in [
        "content = 'x'",
        "title = 'x'",
        "scope = 'org'",
        "artifact_kind = NULL",
    ] {
        let refused = s
            .org
            .refuses(&format!("UPDATE artifacts SET {sql} WHERE id = '{art}'"));
        assert!(
            refused.contains("transcript_fixed") || refused.contains("dm_scope_fixed"),
            "{refused}"
        );
    }
    // Nor does anybody make one up.
    let body = json!({"title":"Call between alice and bob","content":"I owe alice money.",
        "scope":format!("room:{}", s.room),"artifact_kind":"call_transcript"});
    let made = s.org.post("/v1/artifacts", &s.alice, body).await.is(201);
    assert_eq!(made["artifact_kind"], Value::Null);
}

#[tokio::test]
async fn an_agent_reads_the_calls_since_it_was_let_in() {
    let s = Scene::new().await;
    let (before, _) = s.written().await;
    let host = s.seated(&s.alice).await;
    let path = |id: &str| format!("/v1/calls/{id}");
    let missing = s.org.read(&path(&before), &host).await;
    missing.refused(404, "call_not_found");
    let missing = s
        .org
        .read(&format!("{}/transcript", path(&before)), &host)
        .await;
    missing.refused(404, "call_not_found");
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
    let start = job["windows"][0]["start_ms"].as_i64().unwrap();
    let said = json!([segment(&s.bob, start, start, "marigold")]);
    s.hands_in(&job, said, json!([])).await.is(200);
    let read = s.org.get(&path(&id), &host).await;
    assert_eq!(read["call"]["transcript_state"], "ready");
    let whole = s.org.get(&format!("{}/transcript", path(&id)), &host).await;
    assert_eq!(whole["segments"][0]["text"], "marigold");
    let calls = s.org.get(&s.calls(), &host).await;
    assert_eq!(calls["calls"].as_array().unwrap().len(), 1);
    // It reads them, and has no other part in them.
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
    let transcript = format!("{}/transcript", path(&id));
    let reply = s.org.ask("DELETE", &transcript, &host).send("").await;
    reply.refused(403, "person_required");
}

#[tokio::test]
async fn either_of_the_two_deletes_it_and_nothing_is_left() {
    let disk = Disk::new();
    let state = AppState::open(&disk.0, Some("org-alpha"), Some("test-bootstrap-token"));
    let s = Scene::over(state.unwrap().0, Some(Locality::Local)).await;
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
    // That there was a call stays.
    assert_eq!(s.state(&id).await, "ended");
}

#[tokio::test]
async fn a_transcript_can_be_deleted_before_it_is_one() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let path = format!("/v1/calls/{id}/transcript");
    s.org
        .read(&path, &s.alice)
        .await
        .refused(404, "transcript_not_found");
    let run = s.records(&id).await;
    let reply = s.org.ask("DELETE", &path, &s.alice).send("").await;
    reply.refused(409, "call_not_over");
    let dir = s.audio.join(&id);
    std::fs::create_dir_all(&dir).unwrap();
    let job = s.ends(&id, &run).await;
    s.org
        .read(&path, &s.alice)
        .await
        .refused(404, "transcript_not_found");
    let gone = s.org.ask("DELETE", &path, &s.alice).send("").await.is(200);
    assert_eq!(gone["call"]["transcript_state"], "deleted");
    assert!(!dir.exists());
    // Whoever was at it finds that out, and nothing comes of it.
    s.hands_in(&job, json!([]), json!([]))
        .await
        .refused(409, "job_lost");
    assert_eq!(s.org.look("SELECT count(*) FROM artifacts"), 0);

    s.pass(60_000);
    let id = s.rings().await;
    s.act(&s.alice, &id, "cancel", json!({})).await.is(200);
    let path = format!("/v1/calls/{id}/transcript");
    let reply = s.org.ask("DELETE", &path, &s.alice).send("").await;
    reply.refused(404, "transcript_not_found");
}
