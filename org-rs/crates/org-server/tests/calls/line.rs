//! The two ends of a call that are not people: the media server, which sees who is there, and the
//! transcriber. For tests that need a call and are about something else.
use super::org::{text, Org, Person};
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

    /// The transcriber takes the call, and hears it. The answer is the run that does.
    pub async fn records(&self, call: &str) -> String {
        let run = text(&self.job().await["run"]);
        self.sfu.enter(call, &format!("scribe:{call}:{run}"));
        let beat = json!({"run":run,"beat":1,"ready":true});
        let told = self.ask(&format!("/{call}/heartbeat"), beat).await;
        assert_eq!(told["recording"], true, "{told}");
        run
    }

    /// The call is over, and what this run recorded becomes text.
    pub async fn writes(&self, call: &str, run: &str, segments: Value) {
        let path = format!("/{call}/captured");
        self.ask(&path, json!({ "run": run })).await;
        let job = self.job().await;
        let whole = json!({"run":job["run"],"segments":segments,"lost":[]});
        let done = self.ask(&format!("/{call}/transcript"), whole).await;
        assert_eq!(done["state"], "ready", "{done}");
    }
}
