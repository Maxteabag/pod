//! What the transcriber is given to do, and what it may do: it has a credential of its own, one
//! way into one call at a time, and never one into a call that not both agreed to.
use super::*;
use org_core::now_ms;
use sfu::opened;
use std::sync::atomic::{AtomicI64, Ordering};

/// A higher number than any before it.
fn next_beat() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(0);
    LAST.fetch_add(1, Ordering::Relaxed) + 1
}

pub fn segment(who: &Person, start_ms: i64, end_ms: i64, text: &str) -> Value {
    json!({"speaker":who.id,"start_ms":start_ms,"end_ms":end_ms,"language":"en","text":text})
}

impl Scene {
    /// A call that both agreed to beforehand, and whose sign both apps show.
    pub async fn agreed(&self) -> String {
        self.answers(&self.alice, "always").await;
        self.answers(&self.bob, "always").await;
        let id = self.talks().await;
        self.shows(&self.alice, &id, true).await;
        self.shows(&self.bob, &id, true).await;
        id
    }

    pub async fn beat(&self, job: &Value, ready: bool) -> Reply {
        self.numbered(job, next_beat(), ready).await
    }

    async fn numbered(&self, job: &Value, beat: i64, ready: bool) -> Reply {
        let path = format!("/{}/heartbeat", text(&job["call_id"]));
        let body = json!({"run":job["run"],"beat":beat,"ready":ready,"revision":null,"wait_ms":0});
        self.scribe(&path, body).await
    }

    /// The transcriber takes the call and is in it.
    pub async fn records(&self, call: &str) -> Value {
        let job = self.job().await;
        assert_eq!(job["call_id"], call, "{job}");
        assert_eq!(job["phase"], "capture");
        self.sfu
            .enter(call, &format!("scribe:{call}:{}", text(&job["run"])));
        let told = self.beat(&job, true).await.is(200);
        assert_eq!(told["recording"], true, "{told}");
        job
    }

    /// The call is over, and the transcriber has what was said on its disk.
    pub async fn ends(&self, call: &str, run: &Value) -> Value {
        self.act(&self.alice, call, "end", json!({})).await.is(200);
        let path = format!("/{call}/captured");
        self.scribe(&path, json!({ "run": run["run"] }))
            .await
            .is(200);
        let job = self.job().await;
        assert_eq!(job["phase"], "transcribe", "{job}");
        job
    }

    pub async fn hands_in(&self, job: &Value, segments: Value, lost: Value) -> Reply {
        let path = format!("/{}/transcript", text(&job["call_id"]));
        let body = json!({"run":job["run"],"segments":segments,"lost":lost});
        self.scribe(&path, body).await
    }

    async fn fails(&self, job: &Value, reason: &str) -> Reply {
        let path = format!("/{}/failed", text(&job["call_id"]));
        let body = json!({"run":job["run"],"reason":reason});
        self.scribe(&path, body).await
    }

    fn keeps_audio_of(&self, call: &str) -> PathBuf {
        let dir = self.audio.join(call);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("part.flac"), "not really").unwrap();
        dir
    }

    async fn transcript(&self, call: &str) -> (String, Value) {
        let now = self.now(call).await;
        (
            text(&now["transcript_state"]),
            now["transcript_detail"].clone(),
        )
    }
}

#[tokio::test]
async fn only_the_transcriber_does_its_work_and_it_does_nothing_else() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let host = s.org.host(&s.alice).await;
    let runner = s.org.runner(&s.carol, "runner", &[]).await;
    for path in [
        "doctor",
        "jobs",
        "jobs/ID/heartbeat",
        "jobs/ID/captured",
        "jobs/ID/transcript",
        "jobs/ID/failed",
    ] {
        let path = format!("/v1/scribe/{}", path.replace("ID", &id));
        let body = json!({"run":"r","beat":1,"ready":true,"wait_ms":0,"segments":[],"reason":"x"});
        for who in [&s.alice, &s.carol, &host, &runner] {
            let reply = s.org.post(&path, who, body.clone()).await;
            reply.refused(401, "invalid_token");
        }
        let reply = s.org.post(&path, &Person::nobody(), body).await;
        reply.refused(401, "missing_authorization");
    }
    let scribe = Person {
        token: sfu::SCRIBE.to_string(),
        ..Person::nobody()
    };
    for path in [
        ME,
        EVENTS,
        "/v1/dms",
        &s.calls(),
        &format!("/v1/calls/{id}"),
        "/v1/artifacts",
    ] {
        assert_eq!(s.org.read(path, &scribe).await.status, 401, "{path}");
    }
    let without = Scene::with(None).await;
    let reply = without.scribe("", json!({"wait_ms":0})).await;
    reply.refused(401, "invalid_token");
}

#[tokio::test]
async fn there_is_nothing_to_do_before_both_agreed() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "ask").await;
    let id = s.rings().await;
    assert_eq!(s.job().await, Value::Null);
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    s.there(&id, &[&s.alice, &s.bob]).await;
    assert_eq!(s.job().await, Value::Null);
    s.consents(&s.bob, &id, "yes").await;
    let job = s.job().await;
    assert_eq!(job["call_id"], id.as_str());
    // One transcriber has it, and there is no second way in.
    assert_eq!(s.job().await, Value::Null);
    let said = opened(&text(&job["join"]["token"]));
    assert_eq!(said["sub"], format!("scribe:{id}:{}", text(&job["run"])));
    assert_eq!(said["name"], "Pod transcription");
    let video = &said["video"];
    assert_eq!(video["room"], id.as_str());
    for no in ["canPublish", "canPublishData", "hidden"] {
        assert_eq!(video[no], false, "{no}");
    }
    assert_eq!(video["canSubscribe"], true);
    let heard = [&s.alice, &s.bob].map(|who| json!({"user_id":who.id,"identity":seat(who)}));
    assert_eq!(job["speakers"], json!(heard));
    // Until both apps show the sign it is there and records nothing.
    s.sfu.enter(&id, &text(&said["sub"]));
    s.look(&id).await;
    assert_eq!(s.sfu.room(&id).unwrap().len(), 3);
    let told = s.beat(&job, true).await.is(200);
    assert_eq!(
        (&told["recording"], &told["go_on"]),
        (&json!(false), &json!(true))
    );
    assert_eq!(told["windows"], json!([]));
    s.shows(&s.alice, &id, true).await;
    s.shows(&s.bob, &id, true).await;
    let told = s.beat(&job, true).await.is(200);
    assert_eq!(told["recording"], true);
    assert_eq!(told["windows"][0]["end_ms"], Value::Null);
    assert_eq!(s.transcript(&id).await.0, "recording");
}

#[tokio::test]
async fn a_job_alone_opens_no_call() {
    let s = Scene::new().await;
    let id = s.talks().await;
    // Nothing here writes such a job. The two yeses are asked for all the same.
    s.org.sql(&format!(
        "INSERT INTO call_jobs (call_id, phase, run) VALUES ('{id}', 'capture', 'run_x')"
    ));
    assert_eq!(s.job().await, Value::Null);
    s.sfu.enter(&id, &format!("scribe:{id}:run_x"));
    s.look(&id).await;
    let there = s.sfu.room(&id).unwrap();
    assert_eq!(there, [seat(&s.alice), seat(&s.bob)]);
}

#[tokio::test]
async fn it_can_try_beforehand_whether_sound_gets_through() {
    let s = Scene::new().await;
    let scribe = Person {
        token: sfu::SCRIBE.to_string(),
        ..Person::nobody()
    };
    let probe = s.org.post("/v1/scribe/doctor", &scribe, json!({})).await;
    let probe = probe.is(200);
    assert_eq!(probe["engine"]["model"], "example");
    let [room] = &s.sfu.rooms()[..] else {
        panic!("{:?}", s.sfu.rooms());
    };
    // It is no call, and nobody ever is in it by these names.
    assert!(room.starts_with("doctor_"), "{room}");
    let ways = probe["join"].as_array().unwrap();
    let names = ways.iter().map(|way| {
        let said = opened(&text(&way["token"]));
        assert_eq!(said["video"]["room"], room.as_str());
        text(&said["sub"])
    });
    assert_eq!(
        names.collect::<Vec<_>>(),
        ["usr_one:dev_one", "usr_two:dev_two"]
    );
}

#[tokio::test]
async fn it_stops_the_moment_somebody_does_not_want_it_any_more() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let job = s.records(&id).await;
    let told = s.beat(&job, true).await.is(200);
    // It waits for something to change, and does not wait for long once it has.
    let path = format!("/{id}/heartbeat");
    let body = json!({"run":job["run"],"beat":next_beat(),"ready":true,"revision":told["revision"],
        "wait_ms":10_000});
    let at = std::time::Instant::now();
    let (told, _) = tokio::join!(s.scribe(&path, body), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.consents(&s.bob, &id, "withdrawn").await
    });
    assert!(at.elapsed() < Duration::from_secs(5));
    let told = told.is(200);
    assert_eq!(
        (&told["recording"], &told["go_on"]),
        (&json!(false), &json!(false))
    );
    let end = told["windows"][0]["end_ms"].as_i64().expect("an end");
    assert!(end <= now_ms());
    // It is put out, whether it goes by itself or not.
    let name = format!("scribe:{id}:{}", text(&job["run"]));
    s.until("it is out", |s| !s.sfu.room(&id).unwrap().contains(&name))
        .await;
    assert_eq!(s.job().await, Value::Null);
    s.sfu.enter(&id, &name);
    s.look(&id).await;
    assert!(!s.sfu.room(&id).unwrap().contains(&name));
    // What was said before that is still made into text.
    let job = s.ends(&id, &job).await;
    assert_eq!(job["windows"], told["windows"]);
}

/// It gives up a question to say something new, and each of the two takes its own way here.
#[tokio::test]
async fn what_it_said_before_does_not_undo_what_it_says_now() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let job = s.job().await;
    s.sfu
        .enter(&id, &format!("scribe:{id}:{}", text(&job["run"])));
    let told = s.numbered(&job, 2, true).await.is(200);
    assert_eq!(told["recording"], true, "{told}");
    // Only now it arrives that it was not ready before.
    let late = s.numbered(&job, 1, false).await.is(200);
    for what in ["recording", "revision", "windows"] {
        assert_eq!(late[what], told[what], "{what}");
    }
    let told = s.numbered(&job, 3, false).await.is(200);
    assert_eq!(told["recording"], false, "{told}");
    // Another run counts from the beginning.
    s.later(10_000).await;
    let next = s.job().await;
    s.sfu
        .enter(&id, &format!("scribe:{id}:{}", text(&next["run"])));
    let told = s.numbered(&next, 1, true).await.is(200);
    assert_eq!(told["recording"], true, "{told}");
}

#[tokio::test]
async fn it_waits_for_work_and_gets_it_at_once() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "ask").await;
    let id = s.talks().await;
    let at = std::time::Instant::now();
    let (job, _) = tokio::join!(s.scribe("", json!({"wait_ms":10_000})), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        s.consents(&s.bob, &id, "yes").await
    });
    assert!(at.elapsed() < Duration::from_secs(5));
    assert_eq!(job.is(200)["job"]["call_id"], id.as_str());
}

#[tokio::test]
async fn another_run_takes_over_from_one_that_is_gone() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let first = s.records(&id).await;
    s.later(9_000).await;
    assert_eq!(s.transcript(&id).await.0, "recording");
    s.beat(&first, true).await.is(200);
    s.later(9_000).await;
    assert_eq!(s.job().await, Value::Null);
    // It is not heard of for longer than it has the job.
    s.later(1_000).await;
    let waits = ("waiting".to_string(), json!("waiting_for_scribe"));
    assert_eq!(s.transcript(&id).await, waits);
    let second = s.records(&id).await;
    assert_ne!(second["run"], first["run"]);
    s.beat(&first, true).await.refused(409, "job_lost");
    let name = format!("scribe:{id}:{}", text(&first["run"]));
    s.until("the first is out", |s| {
        !s.sfu.room(&id).unwrap().contains(&name)
    })
    .await;

    s.pass(60_000);
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    // Only the one that recorded the end of it knows when all of it is there.
    let captured = format!("/{id}/captured");
    let early = s.scribe(&captured, json!({"run":first["run"]})).await;
    early.refused(409, "job_lost");
    assert_eq!(s.job().await, Value::Null);
    let job = s.ends(&id, &second).await;
    let windows = job["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2, "{job}");
    // The first may have recorded for as long as it had the job. What it has of that is used.
    let time = |window: usize, end: &str| windows[window][end].as_i64().unwrap();
    let long = time(0, "end_ms") - time(0, "start_ms");
    assert!((19_000..20_000).contains(&long), "{long}");
    // It was gone earlier than that, and the next one sees it from what is on the disk.
    let gone = time(0, "start_ms") + 13_000;
    let lost = json!([{"start_ms":gone,"end_ms":time(0, "end_ms")}]);
    s.hands_in(&job, json!([]), lost).await.is(200);
    // What was said in between is missing, and that is not kept quiet.
    assert_eq!(s.transcript(&id).await.0, "partial");
    let whole = s
        .org
        .get(&format!("/v1/calls/{id}/transcript"), &s.bob)
        .await;
    let start = whole["started_at"].as_i64().unwrap();
    let gap = json!([{"start_ms":gone - start,"end_ms":time(1, "start_ms") - start,
        "reason":"transcriber_restarted","speaker":null}]);
    assert_eq!(whole["gaps"], gap);
}

#[tokio::test]
async fn it_is_answered_long_before_it_would_have_to_stop() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let job = s.records(&id).await;
    let told = s.beat(&job, true).await.is(200);
    let at = std::time::Instant::now();
    let path = format!("/{id}/heartbeat");
    let body = json!({"run":job["run"],"beat":next_beat(),"ready":true,"revision":told["revision"],
        "wait_ms":60_000});
    let told = s.scribe(&path, body).await.is(200);
    assert_eq!(told["recording"], true);
    // It counts from when it asked. So two answers in a row have to come within this time.
    let waited = at.elapsed().as_millis() as u64;
    let lease = job["lease_ms"].as_u64().unwrap();
    assert!(waited * 3 < lease, "{waited} of {lease}");
}

#[tokio::test]
async fn what_was_heard_is_deleted_once_it_is_text() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    let dir = s.keeps_audio_of(&id);
    s.pass(60_000);
    // Until the one that recorded it says that all of it is there, others leave it alone.
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    assert_eq!(
        s.transcript(&id).await,
        ("processing".to_string(), Value::Null)
    );
    assert_eq!(s.job().await, Value::Null);
    let told = s.beat(&run, true).await.is(200);
    assert_eq!(told["go_on"], false);
    s.scribe(&format!("/{id}/captured"), json!({"run":run["run"]}))
        .await
        .is(200);
    let job = s.job().await;
    assert_eq!(job["phase"], "transcribe");
    assert_eq!(job["join"], Value::Null);
    let engine = json!({"url":"http://127.0.0.1:9000/","model":"example","locality":"local"});
    assert_eq!(job["engine"], engine);
    assert!(dir.exists());
    let start = job["windows"][0]["start_ms"].as_i64().unwrap();
    let said = json!([segment(
        &s.alice,
        start + 1_000,
        start + 2_000,
        "Hello bob."
    )]);
    let done = s.hands_in(&job, said, json!([])).await.is(200);
    assert_eq!(done["state"], "ready");
    assert!(!dir.exists());
    assert_eq!(s.org.look("SELECT count(*) FROM call_jobs"), 0);
    assert_eq!(s.job().await, Value::Null);
    let again = s.hands_in(&job, json!([]), json!([])).await;
    again.refused(409, "job_lost");
}

#[tokio::test]
async fn the_rest_is_there_even_if_the_one_that_recorded_it_is_not() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    s.records(&id).await;
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    assert_eq!(s.job().await, Value::Null);
    s.later(10_000).await;
    assert_eq!(s.job().await["phase"], "transcribe");
}

#[tokio::test]
async fn it_cannot_hand_in_what_it_could_not_have_heard() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    s.pass(60_000);
    let job = s.ends(&id, &run).await;
    let window = &job["windows"][0];
    let [start, end] = ["start_ms", "end_ms"].map(|at| window[at].as_i64().unwrap());
    for bad in [
        segment(&s.carol, start, start + 1_000, "somebody else"),
        segment(&s.alice, start - 60_000, start - 59_000, "before"),
        segment(&s.alice, end + 1_000, end + 2_000, "after"),
        segment(&s.alice, start + 2_000, start + 1_000, "backwards"),
        segment(&s.alice, start, start + 1_000, " "),
    ] {
        let reply = s.hands_in(&job, json!([bad]), json!([])).await;
        reply.refused(400, "invalid_transcript");
    }
    for (who, start, end) in [(&s.carol, start, end), (&s.bob, end, start)] {
        let away = json!([{"speaker":who.id,"start_ms":start,"end_ms":end}]);
        let heard = json!({"run":job["run"],"segments":[],"away":away});
        let reply = s.scribe(&format!("/{id}/transcript"), heard).await;
        reply.refused(400, "invalid_transcript");
    }
    assert_eq!(s.transcript(&id).await.0, "processing");
    s.hands_in(&job, json!([]), json!([])).await.is(200);
    assert_eq!(s.transcript(&id).await.0, "ready");
}

#[tokio::test]
async fn an_engine_that_does_not_answer_is_asked_again_for_a_day() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    let dir = s.keeps_audio_of(&id);
    s.pass(60_000);
    let mut job = s.ends(&id, &run).await;
    let waits = ("processing".to_string(), json!("waiting_for_transcriber"));
    for wait in [5_000, 10_000, 20_000, 40_000] {
        let told = s.fails(&job, "engine_unreachable").await.is(200);
        let again = told["retry_at"].as_i64().unwrap() - now_ms();
        assert!((wait - 1_000..=wait).contains(&again), "{again}");
        assert_eq!(s.transcript(&id).await, waits);
        s.later(wait - 1_000).await;
        assert_eq!(s.job().await, Value::Null);
        s.later(1_000).await;
        job = s.job().await;
        assert_eq!(job["phase"], "transcribe", "after {wait}");
    }
    s.fails(&job, "engine_refused").await.is(200);
    assert!(dir.exists());
    s.later(23 * 3_600_000).await;
    assert_eq!(s.transcript(&id).await, waits);
    // The transcriber is not even there any more.
    s.later(3_600_000).await;
    let failed = ("failed".to_string(), json!("transcriber_unavailable"));
    assert_eq!(s.transcript(&id).await, failed);
    assert!(!dir.exists());
    assert_eq!(s.job().await, Value::Null);
}

#[tokio::test]
async fn a_transcript_that_a_run_dies_of_waits_longer_each_time() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    s.pass(60_000);
    let mut job = s.ends(&id, &run).await;
    for _ in 0..2 {
        assert_eq!(s.job().await, Value::Null);
        s.later(10_000).await;
        let next = s.job().await;
        assert_ne!(next["run"], job["run"]);
        job = next;
    }
    // Nobody has it any more by now, and it is still too early for the next.
    s.later(10_000).await;
    assert_eq!(s.job().await, Value::Null);
    s.later(10_000).await;
    assert_eq!(s.job().await["call_id"], id.as_str());
}

#[tokio::test]
async fn a_transcriber_that_is_not_there_is_waited_for_too() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    let path = format!("/{id}/captured");
    s.scribe(&path, json!({"run":run["run"]})).await.is(200);
    s.later(29_000).await;
    assert_eq!(
        s.transcript(&id).await,
        ("processing".to_string(), Value::Null)
    );
    s.later(2_000).await;
    let waits = ("processing".to_string(), json!("waiting_for_transcriber"));
    assert_eq!(s.transcript(&id).await, waits);
}

#[tokio::test]
async fn what_cannot_be_read_is_said_to_be_lost() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    let dir = s.keeps_audio_of(&id);
    let job = s.ends(&id, &run).await;
    let told = s.fails(&job, "recording_lost").await.is(200);
    assert_eq!(told["retry_at"], Value::Null);
    let lost = ("failed".to_string(), json!("recording_lost"));
    assert_eq!(s.transcript(&id).await, lost);
    assert!(!dir.exists());

    s.pass(120_000);
    let id = s.agreed().await;
    let run = s.records(&id).await;
    s.pass(60_000);
    let job = s.ends(&id, &run).await;
    let start = job["windows"][0]["start_ms"].as_i64().unwrap();
    // Nobody can read the file of the one, nor that of the other, and it is one time.
    let lost = json!([{"start_ms":start + 5_000,"end_ms":start + 9_000},
        {"start_ms":start + 7_000,"end_ms":start + 12_000}]);
    let done = s.hands_in(&job, json!([]), lost).await.is(200);
    assert_eq!(done["state"], "partial");
    let whole = s
        .org
        .get(&format!("/v1/calls/{id}/transcript"), &s.bob)
        .await;
    let [gap] = &whole["gaps"].as_array().unwrap()[..] else {
        panic!("{whole}");
    };
    assert_eq!(gap["reason"], "recording_lost");
    let long = gap["end_ms"].as_i64().unwrap() - gap["start_ms"].as_i64().unwrap();
    assert_eq!(long, 7_000);
}

#[tokio::test]
async fn what_was_heard_goes_to_the_engine_there_is_now_if_the_rules_let_it() {
    let mut s = Scene::new().await;
    let id = s.agreed().await;
    let run = s.records(&id).await;
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    let path = format!("/{id}/captured");
    s.scribe(&path, json!({"run":run["run"]})).await.is(200);
    s.restarted(Some(Locality::Hosted));
    // What is said stays in the organization by now, and that holds for what was said before too.
    s.policy(json!({"require_local_stt":true})).await.is(200);
    assert_eq!(s.job().await, Value::Null);
    s.policy(json!({"require_local_stt":false})).await.is(200);
    assert_eq!(s.job().await["phase"], "transcribe");
}

#[tokio::test]
async fn nobody_is_there_to_record_and_that_is_said() {
    let s = Scene::new().await;
    let id = s.agreed().await;
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    let failed = ("failed".to_string(), json!("transcriber_unavailable"));
    assert_eq!(s.transcript(&id).await, failed);
    assert_eq!(s.org.look("SELECT count(*) FROM call_jobs"), 0);
}

#[tokio::test]
async fn nothing_that_was_heard_is_left_lying_around() {
    let s = Scene::new().await;
    // A server that stopped in the middle of something left these.
    let unknown = s.keeps_audio_of(&format!("call_{}", "0".repeat(32)));
    let others = s.keeps_audio_of("something-else");
    let id = s.agreed().await;
    let run = s.records(&id).await;
    let kept = s.keeps_audio_of(&id);
    s.consents(&s.bob, &id, "withdrawn").await;
    org_calls::sweep(&s.org.state).unwrap();
    // It is needed until the call is over, and is still to become text.
    assert!(kept.exists() && !unknown.exists() && others.exists());
    let job = s.ends(&id, &run).await;
    org_calls::sweep(&s.org.state).unwrap();
    assert!(kept.exists());
    s.hands_in(&job, json!([]), json!([])).await.is(200);
    let left = s.keeps_audio_of(&id);
    org_calls::sweep(&s.org.state).unwrap();
    assert!(!left.exists() && others.exists());
}
