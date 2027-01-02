//! The recording of a call that is over: who plays it, who deletes it, when it goes by itself, and
//! what is missing from it. What is written down of it is in `transcripts.rs`.
use super::*;

/// As long as it is kept.
const KEPT: i64 = 7 * 24 * 3_600_000;

impl Scene {
    /// A call that can be played.
    async fn played(&self) -> String {
        let id = self.agreed().await;
        let run = self.records(&id).await;
        let job = self.ends(&id, &run).await;
        self.saves(&job, json!({})).await;
        id
    }
}

fn recording(call: &str) -> String {
    format!("/v1/calls/{call}/recording")
}

#[tokio::test]
async fn the_two_play_both_voices_or_one_of_them() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let path = recording(&id);
    s.org
        .read(&path, &s.alice)
        .await
        .refused(409, "call_not_over");
    let run = s.records(&id).await;
    let job = s.ends(&id, &run).await;
    s.org
        .read(&path, &s.alice)
        .await
        .refused(409, "recording_processing");
    s.saves(&job, json!({})).await;
    for who in [&s.alice, &s.bob, &s.desktop] {
        for (speaker, sound) in [
            (None, "both of them"),
            (Some(&s.alice), "alice alone"),
            (Some(&s.bob), "bob"),
        ] {
            let path = match speaker {
                Some(one) => format!("{path}?speaker={}", one.id),
                None => path.clone(),
            };
            let played = s.org.read(&path, who).await;
            assert_eq!(played.status, 200);
            assert_eq!(&played.body[..], sound.as_bytes());
            assert_eq!(played.header("content-type"), "audio/flac");
        }
    }
    let other = format!("{path}?speaker={}", s.carol.id);
    s.org
        .read(&other, &s.alice)
        .await
        .refused(400, "invalid_speaker");

    // Nobody answered this one, so there is nothing of it.
    s.pass(60_000);
    let missed = s.rings().await;
    s.later(RING).await;
    for reply in [
        s.org.read(&recording(&missed), &s.alice).await,
        s.org
            .ask("DELETE", &recording(&missed), &s.alice)
            .send("")
            .await,
    ] {
        reply.refused(404, "recording_not_found");
    }
}

#[tokio::test]
async fn either_of_the_two_deletes_it_for_both() {
    let s = Scene::new().await;
    let id = s.played().await;
    let path = recording(&id);
    let dir = s.audio.join(&id);
    s.adds(&s.alice, &id, json!({"text":"We ship."}))
        .await
        .is(201);
    let mut hers = s.org.listen(EVENTS, &s.alice, "").await.opened().await;
    let gone = s.org.ask("DELETE", &path, &s.desktop).send("").await;
    let gone = gone.is(200)["call"].take();
    let said = &gone["recording"];
    assert_eq!(
        (&said["state"], &said["deleted_by"], &said["size_bytes"]),
        (&json!("deleted"), &json!(s.bob.id), &Value::Null)
    );
    let told = hers.next("call_updated").await.data;
    assert_eq!(told["revision"], gone["revision"]);
    assert!(!dir.exists());
    for who in [&s.alice, &s.bob] {
        for path in [path.clone(), format!("{path}?speaker={}", s.alice.id)] {
            s.org
                .read(&path, who)
                .await
                .refused(410, "recording_deleted");
        }
        // Asking for it again changes nothing, and it stays his.
        let again = s.org.ask("DELETE", &path, who).send("").await.is(200);
        assert_eq!(again["call"], gone);
    }
    let transcript = format!("/v1/calls/{id}/transcript");
    let whole = s.org.get(&transcript, &s.bob).await;
    assert_eq!(whole["text"], "We ship.");
    let log = s.audited().await;
    let noted = log
        .iter()
        .filter(|entry| entry["action"] == "call.recording_delete");
    let noted: Vec<_> = noted.map(|entry| &entry["actor_user_id"]).collect();
    assert_eq!(noted, [&json!(s.bob.id)]);
}

#[tokio::test]
async fn it_can_be_deleted_before_it_is_put_together() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    let delete = || s.org.ask("DELETE", &recording(&id), &s.alice).send("");
    delete().await.refused(409, "call_not_over");
    let dir = s.keeps_audio_of(&id);
    let job = s.ends(&id, &run).await;
    let gone = delete().await.is(200);
    assert_eq!(gone["call"]["recording"]["state"], "deleted");
    assert!(!dir.exists());
    // Whoever was at it finds that out, and nothing comes of it.
    s.puts_together(&id);
    s.says(&job, true, json!({})).await.refused(409, "job_lost");
    assert_eq!(s.job().await, Value::Null);
    assert_eq!(s.recording(&id).await["state"], "deleted");
    org_calls::sweep(&s.org.state).unwrap();
    assert!(!dir.exists());
}

/// Both lose it, so it is no more the agent's to decide than to call somebody.
#[tokio::test]
async fn an_agent_deletes_what_is_left_of_a_call_as_far_as_its_owner_lets_it() {
    let s = Scene::new().await;
    let host = s.seated(&s.alice).await;
    let id = s.played().await;
    s.adds(&s.bob, &id, json!({"text":"We ship."}))
        .await
        .is(201);
    let delete = async |what: &str, turn: Option<&str>| {
        let path = format!("/v1/calls/{id}/{what}");
        let ask = s.org.ask("DELETE", &path, &host);
        let ask = match turn {
            Some(turn) => ask
                .header("pod-by-agent", "agent-alice")
                .header("pod-turn", turn),
            None => ask,
        };
        ask.send("").await
    };
    for what in ["recording", "transcript"] {
        delete(what, None).await.refused(403, "person_required");
        let refused = delete(what, Some("person")).await;
        refused.refused(403, "agents_may_not");
        assert_eq!(refused.json()["act"], "call");
        delete(what, Some("other")).await.is(200);
    }
    let now = s.now(&id).await;
    assert_eq!(now["recording"]["deleted_by"], s.alice.id.as_str());
    assert_eq!(now["transcript_state"], "deleted");
    let log = s.audited().await;
    for action in ["call.recording_delete", "call.transcript_delete"] {
        let noted = log.iter().find(|entry| entry["action"] == action).unwrap();
        assert_eq!(noted["actor_user_id"], s.alice.id.as_str(), "{action}");
        assert_eq!(noted["metadata"]["by_agent"], "agent-alice", "{action}");
    }
}

#[tokio::test]
async fn after_seven_days_it_is_gone_and_the_text_stays() {
    let s = Scene::new().await;
    let played = s.played().await;
    s.adds(&s.alice, &played, json!({"text":"We ship."}))
        .await
        .is(201);
    // Nobody ever put this one together.
    s.pass(60_000);
    let waits = s.agreed().await;
    let run = s.records(&waits).await;
    s.ends(&waits, &run).await;
    let each = [&played, &waits].map(|id| (id, s.keeps_audio_of(id)));
    let sweeps = || org_calls::sweep(&s.org.state).unwrap();
    s.pass(KEPT - 120_000);
    sweeps();
    for ((id, dir), state) in each.iter().zip(["ready", "processing"]) {
        assert_eq!(s.recording(id).await["state"], state);
        assert!(dir.exists());
    }
    let mut his = s.org.listen(EVENTS, &s.bob, "").await.opened().await;
    s.pass(120_000);
    // It is over from this moment, whenever somebody gets to delete it.
    s.org
        .read(&recording(&played), &s.bob)
        .await
        .refused(410, "recording_deleted");
    sweeps();
    for (id, dir) in &each {
        let gone = s.recording(id).await;
        assert_eq!(
            (&gone["state"], &gone["deleted_by"]),
            (&json!("deleted"), &Value::Null)
        );
        assert!(!dir.exists());
        his.next("call_updated").await;
    }
    assert_eq!(s.job().await, Value::Null);
    assert_eq!(s.transcript(&played).await.0, "ready");
}

/// A later version may write down a word that this one does not know, and then somebody goes back.
#[tokio::test]
async fn whoever_goes_back_to_this_version_loses_no_recording() {
    let s = Scene::new().await;
    let id = s.heard().await;
    s.org.sql(
        "UPDATE call_people SET consent_source = 'a_later_word';
         UPDATE calls SET end_reason = 'a_later_word',
             active_at = (SELECT start_ms - 20000 FROM call_windows);
         INSERT INTO call_windows (call_id, start_ms, end_ms, reason, locality)
             SELECT call_id, start_ms - 20000, start_ms - 5000, 'a_later_word', locality
             FROM call_windows;",
    );
    let job = s.job().await;
    assert_eq!(job["call_id"], id.as_str());
    let kept = s.saves(&job, json!({})).await;
    let gap = json!({"start_ms":15_000,"end_ms":20_000,"reason":"paused","speaker":null});
    assert_eq!(kept["gaps"], json!([gap]));
    let listed = s.org.get(&s.calls(), &s.bob).await;
    let call = &listed["calls"][0];
    assert_eq!(
        (&call["state"], &call["end_reason"]),
        (&json!("ended"), &Value::Null)
    );
    let played = s.org.read(&recording(&id), &s.bob).await;
    assert_eq!(&played.body[..], b"both of them");
    // Whoever goes forward again finds their words.
    let words = "SELECT end_reason || ' ' || reason FROM calls, call_windows ORDER BY start_ms";
    assert_eq!(s.org.look(words), "a_later_word a_later_word");
}

#[tokio::test]
async fn a_call_that_cannot_be_read_goes_after_seven_days_and_so_do_the_others() {
    let s = Scene::new().await;
    let strange = s.played().await;
    s.pass(60_000);
    let other = s.played().await;
    let each = [&strange, &other].map(|id| s.keeps_audio_of(id));
    s.cannot_be_read(&strange);
    let mut his = s.org.listen(EVENTS, &s.bob, "").await.opened().await;
    s.pass(KEPT);
    org_calls::sweep(&s.org.state).unwrap();
    assert!(each.iter().all(|dir| !dir.exists()));
    assert_eq!(his.next("call_updated").await.data["call_id"], other);
}

#[tokio::test]
async fn whoever_was_cut_off_is_missing_from_it() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    s.pass(720_000);
    let job = s.ends(&id, &run).await;
    let start = job["span"]["start_ms"].as_i64().unwrap();
    // The media server notices it late, and not at all if it was short. The recorder does.
    s.org.sql(&format!(
        "UPDATE call_windows SET start_ms = {start}, end_ms = {start} + 250000, reason = 'paused';
         INSERT INTO call_windows (call_id, start_ms, end_ms, reason, locality)
         VALUES ('{id}', {start} + 272000, {start} + 400000, 'paused', 'local'),
                -- An app that came back showed the sign again at once. Nobody is told of that.
                ('{id}', {start} + 400150, {start} + 700000, 'ended', 'local');
         INSERT INTO call_absences (call_id, user_id, start_ms, end_ms)
         VALUES ('{id}', '{}', {start} + 301000, {start} + 309000);",
        s.bob.id
    ));
    let away = |who: &Person, from: i64, until: i64| json!({"speaker":who.id,"start_ms":start + from,"end_ms":start + until});
    let missing = json!({"away":[
        away(&s.bob, 299_000, 303_000),
        away(&s.alice, 299_500, 302_000),
        away(&s.bob, 100_000, 108_000),
        // Nothing was recorded then anyway.
        away(&s.bob, 255_000, 265_000),
        // Nobody of this call.
        away(&s.carol, 10_000, 20_000),
    ]});
    let recording = s.saves(&job, missing).await;
    let gap = |from: i64, until: i64, reason: &str, who: Value| json!({"start_ms":from,"end_ms":until,"reason":reason,"speaker":who});
    let expected = json!([
        gap(100_000, 108_000, "connection_lost", json!(s.bob.id)),
        gap(250_000, 272_000, "paused", Value::Null),
        gap(299_000, 309_000, "connection_lost", json!(s.bob.id)),
        gap(299_500, 302_000, "connection_lost", json!(s.alice.id)),
    ]);
    assert_eq!(recording["gaps"], expected);
}
