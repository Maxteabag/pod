//! What the two say to each other in calls. One is over and was made into text, and one goes on.
use super::line::Line;
use super::org::*;
use super::scene::Cast;
use serde_json::json;

pub struct Calls {
    pub over: String,
    pub transcript: String,
    pub running: String,
}

impl Cast {
    pub async fn call(&self, room: &str) -> Calls {
        let line = Line {
            org: self.org.clone(),
            sfu: self.sfu.clone(),
        };
        let two = [&self.alice, &self.bob];
        for who in two {
            let always = json!({"answer":"always","text_version":1});
            let ask = self.org.ask("PUT", "/v1/me/transcription-consent", who);
            ask.json(always).await.is(200);
        }
        let over = self.begin(&line, room).await;
        for who in two {
            line.act(who, &over, "sign", json!({"shown":true})).await;
        }
        let run = line.records(&over).await;
        let ended = line.act(&self.alice, &over, "end", json!({})).await;
        let at = ended["call"]["ended_at"].as_i64().unwrap();
        let said = |who: &Person, what: &str| json!({"speaker":who.id,"start_ms":at,"end_ms":at,"language":"en","text":what});
        let segments = json!([
            said(&self.alice, "Did you get the marigold seeds?"),
            said(&self.bob, "The marigold is in the ground."),
        ]);
        line.writes(&over, &run, segments).await;
        let path = format!("/v1/calls/{over}");
        let call = self.org.get(&path, &self.alice).await;
        Calls {
            transcript: text(&call["call"]["transcript_artifact_id"]),
            over,
            running: self.begin(&line, room).await,
        }
    }

    /// alice calls bob, and both are in it.
    async fn begin(&self, line: &Line, room: &str) -> String {
        let nonce = uuid::Uuid::new_v4().to_string();
        let wanted = json!({"media":"video","client_nonce":nonce});
        let path = format!("/v1/rooms/{room}/calls");
        let made = self.org.post(&path, &self.alice, wanted).await.is(201);
        let call = text(&made["call"]["call_id"]);
        line.act(&self.bob, &call, "answer", json!({})).await;
        line.enter(&call, &self.alice).await;
        line.enter(&call, &self.bob).await;
        let on = self.org.get(&format!("/v1/calls/{call}"), &self.bob).await;
        assert_eq!(on["call"]["state"], "active", "{on}");
        call
    }
}
