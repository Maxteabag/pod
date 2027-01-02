//! The two ends of a call that are not people: the media server, which sees who is there, and the
//! recorder. For tests that need a call and are about something else.
#![allow(dead_code)] // Not every test program that calls needs all of it.
use super::org::{merge, text, Org, Person};
use super::sfu::{Sfu, SCRIBE};
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone)]
pub struct Line {
    pub org: Org,
    pub sfu: Arc<Sfu>,
}

impl Line {
    /// This person's device is in the call now, and the server has seen it.
    pub async fn enter(&self, call: &str, who: &Person) {
        self.sfu.enter(call, &format!("{}:{}", who.id, who.device));
        let look = format!("UPDATE calls SET checked_at = 0 WHERE id = '{call}'");
        self.org.sql(&look);
        org_calls::watch(&self.org.state).await;
    }

    pub async fn act(&self, who: &Person, call: &str, what: &str, body: Value) -> Value {
        let path = format!("/v1/calls/{call}/{what}");
        self.org.post(&path, who, body).await.is(200)
    }

    async fn ask(&self, path: &str, body: Value) -> Value {
        let scribe = Person {
            token: SCRIBE.to_string(),
            ..Person::nobody()
        };
        let path = format!("/v1/scribe/jobs{path}");
        self.org.post(&path, &scribe, body).await.is(200)
    }

    async fn job(&self) -> Value {
        self.ask("", json!({"wait_ms":0})).await["job"].take()
    }

    /// The recorder takes the call, and hears it. The answer is the run that does.
    pub async fn records(&self, call: &str) -> String {
        let run = text(&self.job().await["run"]);
        self.sfu.enter(call, &format!("scribe:{call}:{run}"));
        let beat = json!({"run":run,"beat":1,"ready":true});
        let told = self.ask(&format!("/{call}/heartbeat"), beat).await;
        assert_eq!(told["recording"], true, "{told}");
        run
    }

    /// The call is over, and this run has all that it heard on its disk.
    pub async fn captured(&self, call: &str, run: &str) {
        let path = format!("/{call}/captured");
        self.ask(&path, json!({ "run": run })).await;
    }

    /// The recorder has put the call together, with this missing. What is in the files is no sound
    /// but a word to look for: more in the one with both than in those with one of them.
    pub async fn saves(&self, call: &str, missing: Value) {
        let job = self.job().await;
        assert_eq!(job["call_id"], call, "{job}");
        let audio = self.org.state.call_audio.as_ref();
        let dir = audio.expect("a place for what is recorded").join(call);
        std::fs::create_dir_all(&dir).unwrap();
        let each = job["speakers"].as_array().unwrap().iter();
        let each = each.map(|one| (text(&one["user_id"]), 3_000));
        for (name, bytes) in each.chain([("call".to_string(), 4_000)]) {
            let sound: Vec<u8> = b"marigold ".iter().copied().cycle().take(bytes).collect();
            std::fs::write(dir.join(format!("{name}.flac")), sound).unwrap();
        }
        let mut done = json!({"run":job["run"],"saved":true});
        merge(&mut done, missing);
        self.ask(&format!("/{call}/recorded"), done).await;
    }

    /// The recorder can read nothing of what it has of the call.
    pub async fn loses(&self, call: &str) {
        let job = self.job().await;
        assert_eq!(job["call_id"], call, "{job}");
        let nothing = json!({"run":job["run"],"saved":false});
        self.ask(&format!("/{call}/recorded"), nothing).await;
    }
}
