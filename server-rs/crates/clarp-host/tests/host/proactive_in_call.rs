//! A finding while the user is in a call with the agent: its model says how it reaches them, by how
//! the call stands. Nothing is played over them, nothing counts as said before it was heard, and
//! what was not heard goes back to the model with that fact.

use super::*;

const PLAYING: &str = "held: playing in the call";
const PAUSE: &str = "held: for the next pause in the call";
const UNHEARD: &str = "held: not heard in the call";
const PASSED_ON: &str = "passed on: for the agent's next answer";

impl Called {
    /// What its model answers from now on where it is asked in the call.
    fn chooses(&self, delivery: &str) {
        let said = json!({ "delivery": delivery }).to_string();
        // Put in place whole: the stand-in may be reading it.
        let path = self.place.root.join("said.new");
        std::fs::write(&path, said).unwrap();
        std::fs::rename(path, self.place.root.join("said")).unwrap();
    }

    fn talks(&self, user_speaking: bool, for_ms: i64) {
        let said = json!({ "call_id": self.call_id, "user_speaking": user_speaking,
                           "for_ms": for_ms });
        let told = self
            .host
            .ask_as(&self.phone, "POST", "/calls/floor", Some(&said));
        assert_eq!(told, (200, json!({ "ok": true })));
    }

    fn hears(&self) -> Arc<Mutex<Vec<Value>>> {
        self.host
            .listen_at(&format!("/events?token={}", self.phone))
    }

    fn ack(&self, clip: &Value, status: &str, error: &str) {
        let said = json!({ "clip_id": clip["clip_id"], "status": status, "error": error });
        let told = self.host.ask("POST", "/clips/ack", Some(&said));
        assert_eq!(told.0, 200, "{}", told.1);
    }

    fn ends(&self) {
        let ended = json!({ "call_id": self.call_id });
        let over = self
            .host
            .ask_as(&self.phone, "POST", "/calls/end", Some(&ended));
        assert_eq!(over.0, 200, "{}", over.1);
    }

    fn taps(&self) -> usize {
        taps(&self.host, &self.session, "second_thought").len()
    }

    /// How each look at the finding ended, the oldest first.
    fn outcomes(&self) -> Vec<String> {
        let mut entries = trail(&self.host);
        entries.reverse();
        let outcomes = entries.iter().map(|entry| entry["outcome"].as_str());
        outcomes
            .map(|outcome| outcome.unwrap().to_owned())
            .collect()
    }

    fn came_to(&self, outcomes: &[&str]) {
        wait_for(&format!("{outcomes:?}"), || self.outcomes() == outcomes);
    }

    /// What the agent's tool was sent with its latest turn.
    fn told(&self) -> String {
        let sent = std::fs::read_to_string(self.place.root.join("prompts.jsonl")).unwrap();
        let last: Value = serde_json::from_str(sent.lines().last().unwrap()).unwrap();
        last.to_string()
    }
}

fn clips(heard: &Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    let heard = heard.lock().unwrap();
    let clips = heard.iter().filter(|event| event["type"] == "audio");
    clips.cloned().collect()
}

/// The clip of a finding waits at the phone, the user begins to talk and goes on for minutes, and
/// their phone drops it. That is not a finding that was said: its model is told that nobody heard
/// it, and so is the agent.
#[test]
fn a_clip_the_user_talked_through_is_never_taken_for_said() {
    let call = called("in-call-dropped");
    let heard = call.hears();
    call.host.send(&call.session, "What is here?", "call-1");
    wait_for("the clip", || clips(&heard).len() == 1);
    call.talks(true, 0);
    call.came_to(&[PLAYING]);
    // They talk on. Nothing is asked, and nothing is said over them.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(judged(&call.place).len(), 1);
    call.chooses("with_next_reply");
    call.ack(&clips(&heard)[0], "play-fail", "interrupted");
    call.came_to(&[PLAYING, UNHEARD]);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(judged(&call.place).len(), 1, "they still talk");
    call.talks(false, 0);
    call.came_to(&[PLAYING, UNHEARD, PASSED_ON]);
    let asked = judged(&call.place).pop().unwrap();
    assert!(asked.contains("none of it was played, so they have not heard it"));
    // Its own row is what was tried, and no news that came since.
    assert!(!asked.contains("You told the user"), "{asked}");
    assert_eq!((call.taps(), clips(&heard).len()), (1, 1));

    call.host.send(&call.session, "Go on.", "call-2");
    wait_for("the next turn", || turns_begun(&call.place) == 2);
    let told = call.told();
    assert!(
        told.contains("never played: they have not heard it"),
        "{told}"
    );
    assert!(!told.contains("They heard it"), "{told}");
    assert!(!call.outcomes().iter().any(|one| one == "spoke"));
}

/// The user talks for minutes when a finding is there. Left for the pause, it makes no clip and no
/// row. When they are done its model is asked again, with what the call is like then, and it is said.
#[test]
fn a_finding_left_for_the_pause_is_judged_again_and_played_after_it() {
    let call = called("in-call-pause");
    let heard = call.hears();
    call.talks(true, 8 * 60 * 1000 + 37_000);
    call.chooses("next_pause");
    call.host.send(&call.session, "What is here?", "call-1");
    call.came_to(&[PAUSE]);
    let asked = judged(&call.place).remove(0);
    assert!(asked.contains("The user is talking right now, and has been for 8 min"));
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((call.taps(), clips(&heard).len()), (0, 0));
    assert_eq!(judged(&call.place).len(), 1);

    call.chooses("now");
    call.talks(false, 0);
    wait_for("the clip, after the pause", || clips(&heard).len() == 1);
    call.came_to(&[PAUSE, PLAYING]);
    let asked = judged(&call.place);
    assert_eq!(asked.len(), 2);
    assert!(asked[1].contains("The user is not talking"), "{}", asked[1]);
    assert!(asked[1].contains("put it off to the next pause once"));
    call.ack(&clips(&heard)[0], "play-start", "");
    call.ack(&clips(&heard)[0], "play-ok", "");
    call.came_to(&[PAUSE, PLAYING, "spoke"]);
    assert_eq!((call.taps(), clips(&heard).len()), (1, 1));
}

/// What cannot wait is not played over the user either: it comes the moment they are done, in the
/// words that were chosen, and nobody is asked again.
#[test]
fn what_is_to_be_said_now_comes_as_soon_as_the_user_is_done() {
    let call = called("in-call-now");
    let heard = call.hears();
    call.talks(true, 0);
    call.host.send(&call.session, "What is here?", "call-1");
    let waits = "held: until the user stops talking";
    call.came_to(&[waits]);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((call.taps(), clips(&heard).len()), (0, 0));
    call.talks(false, 0);
    wait_for("the clip", || clips(&heard).len() == 1);
    call.came_to(&[waits, PLAYING]);
    assert_eq!((judged(&call.place).len(), call.taps()), (1, 1));
}

/// A finding is there while the answer is still being played. Its model is told so; left for the
/// pause, it is no clip behind the others, which the user's next word would throw away.
#[test]
fn a_finding_does_not_queue_behind_an_answer_that_still_plays() {
    let aloud = CLAUDE.replace("\"One file.\"", "\"<speak>One file.</speak>\"");
    assert_ne!(aloud, CLAUDE);
    let call = called_with("in-call-queue", &aloud);
    let heard = call.hears();
    call.chooses("next_pause");
    call.host
        .send_aloud(&call.session, "What is here?", "call-1");
    wait_for("the clip of the answer", || clips(&heard).len() == 1);
    call.came_to(&[PAUSE]);
    let asked = judged(&call.place).remove(0);
    assert!(asked.contains("1 clip is still to be played or playing"));
    assert!(asked.contains("their app does not say"), "{asked}");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((call.taps(), clips(&heard).len()), (0, 1));
    call.chooses("now");
    call.ack(&clips(&heard)[0], "play-ok", "");
    wait_for("the clip of the finding", || clips(&heard).len() == 2);
    call.came_to(&[PAUSE, PLAYING]);
}

/// A finding left for the agent's answer is in no row and no clip, and the agent is told that the
/// user has not got it. Where the call ends first it is not lost: it is judged as any other.
#[test]
fn a_finding_left_for_the_next_answer_reaches_the_agent_or_comes_back() {
    let call = called("in-call-passed-on");
    let heard = call.hears();
    call.chooses("with_next_reply");
    call.host.send(&call.session, "What is here?", "call-1");
    call.came_to(&[PASSED_ON]);
    assert_eq!((call.taps(), clips(&heard).len()), (0, 0));
    std::fs::write(call.place.root.join("silent"), "").unwrap();
    call.host.send(&call.session, "Go on.", "call-2");
    wait_for("the next turn", || turns_begun(&call.place) == 2);
    let told = call.told();
    assert!(told.contains("Not said to the user yet"), "{told}");
    assert!(told.contains(ANEW), "{told}");
    wait_for("its end", || call.host.state(&call.session) == "done");
    call.ends();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((call.taps(), judged(&call.place).len()), (0, 1));

    let call = called("in-call-came-back");
    call.chooses("with_next_reply");
    call.host.send(&call.session, "What is here?", "call-1");
    call.came_to(&[PASSED_ON]);
    call.ends();
    call.came_to(&[PASSED_ON, "spoke"]);
    assert_eq!(call.taps(), 1);
    call.host.send(&call.session, "Go on.", "call-2");
    wait_for("the next turn", || turns_begun(&call.place) == 2);
    let told = call.told();
    assert!(told.contains("They have it as text in the chat"), "{told}");
    assert!(!told.contains("Not said to the user yet"), "{told}");
}

/// Better read than heard: a row, and no clip.
#[test]
fn a_finding_for_the_chat_alone_is_not_said_aloud() {
    let call = called("in-call-chat");
    let heard = call.hears();
    call.chooses("chat_only");
    call.host.send(&call.session, "What is here?", "call-1");
    call.came_to(&["spoke: in the chat only"]);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!((call.taps(), clips(&heard).len()), (1, 0));
}

/// Where its model gives no answer in a call, nothing is said that it did not choose.
#[test]
fn a_finding_nobody_judged_is_not_said_in_the_call() {
    let call = called("in-call-mute");
    let heard = call.hears();
    mark(&call.place, "mute");
    call.host.send(&call.session, "What is here?", "call-1");
    call.came_to(&["held: not judged"]);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!((call.taps(), clips(&heard).len()), (0, 0));
    let held = std::fs::read(call.place.root.join("data/proactive-held.json")).unwrap();
    let held: Vec<Value> = serde_json::from_slice(&held).unwrap();
    assert_eq!(held[0]["message"], FOUND, "{held:?}");
}

/// The floor of a call is its own phone's to tell.
#[test]
fn the_floor_is_taken_from_the_phone_of_the_call_alone() {
    let call = called("in-call-floor");
    let says = |token: &str, said: Value| {
        call.host
            .ask_as(token, "POST", "/calls/floor", Some(&said))
            .0
    };
    let said = json!({ "call_id": call.call_id, "user_speaking": true });
    assert_eq!(says(&call.phone, said.clone()), 200);
    let (other, _) = pair(&call.host, "Other", "full");
    assert_eq!(says(&other, said.clone()), 404);
    let (reader, _) = pair(&call.host, "Reader", "limited");
    assert!(matches!(says(&reader, said.clone()), 401 | 403));
    assert_eq!(says(&call.phone, json!({ "call_id": call.call_id })), 400);
    let unknown = json!({ "call_id": "gcl_none", "user_speaking": true });
    assert_eq!(says(&call.phone, unknown), 404);
    call.ends();
    assert_eq!(says(&call.phone, said), 404);
}
