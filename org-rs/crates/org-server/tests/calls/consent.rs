//! Whether a call is recorded: what each of the two said once and for all, for this conversation,
//! and in the call itself, and what of it the organization allows. What the rules
//! are is in `org-calls`; here is what the routes and the database make of them.
use super::*;

impl Scene {
    async fn sets(&self, who: &Person, transcribe: &str) {
        let path = format!("/v1/rooms/{}/settings", self.room);
        let patch = json!({ "transcribe": transcribe });
        self.org.ask("PATCH", &path, who).json(patch).await.is(200);
    }

    pub async fn policy(&self, more: Value) -> Reply {
        let mut policy = json!({"rules":[],"data_classification":"internal"});
        merge(&mut policy, more);
        let ask = self.org.ask("PUT", "/v1/policies/org", &self.carol);
        ask.json(policy).await
    }

    /// What became of the recording, and why.
    async fn text(&self, call: &str) -> (String, Value) {
        let now = self.now(call).await;
        (
            text(&now["transcript_state"]),
            now["transcript_detail"].clone(),
        )
    }

    async fn said(&self, call: &str) -> Vec<(String, Value)> {
        let now = self.now(call).await;
        let people = now["people"].as_array().unwrap().iter();
        people
            .map(|one| (text(&one["consent"]), one["consent_source"].clone()))
            .collect()
    }
}

#[tokio::test]
async fn everybody_answers_the_question_themselves_and_once() {
    let s = Scene::new().await;
    let asked = s.org.get(STANDING, &s.alice).await;
    let never = json!({"answer":null,"text_version":3,"current_text_version":3,"locality":"local",
        "answered_at":null,"available":true,"reason":null});
    assert_eq!(asked, never);
    s.answers(&s.alice, "always").await;
    let answered = s.org.get(STANDING, &s.alice).await;
    assert_eq!(answered["answer"], "always");
    assert!(answered["answered_at"].is_i64());
    assert_eq!(s.org.get(STANDING, &s.bob).await["answer"], Value::Null);
    // It is the same on all devices of one person.
    s.answers(&s.bob, "ask").await;
    assert_eq!(s.org.get(STANDING, &s.desktop).await["answer"], "ask");
    s.answers(&s.desktop, "off").await;
    assert_eq!(s.org.get(STANDING, &s.bob).await["answer"], "off");
    // What was said before is kept, for it is the evidence.
    let said = "SELECT json_group_array(answer) FROM transcription_consents WHERE user_id = ";
    let said = s.org.look(&format!("{said}'{}'", s.bob.id));
    assert_eq!(said, json!(["ask", "off"]));

    let put = |who: &Person| s.org.ask("PUT", STANDING, who);
    let yes = json!({"answer":"yes","text_version":3});
    put(&s.alice).json(yes).await.refused(400, "invalid_answer");
    for version in [2, 4] {
        let old = json!({"answer":"always","text_version":version});
        put(&s.alice)
            .json(old)
            .await
            .refused(409, "consent_text_outdated");
    }
    // A no needs no text, so an app that knows only an earlier one can say it too.
    let off = json!({"answer":"off","text_version":1});
    let taken = put(&s.alice).json(off).await.is(200);
    assert_eq!(
        (&taken["answer"], &taken["text_version"]),
        (&json!("off"), &json!(1))
    );
    assert_eq!(s.org.get(STANDING, &s.alice).await, taken);
    let host = s.org.host(&s.alice).await;
    let always = json!({"answer":"always","text_version":3});
    put(&host)
        .json(always.clone())
        .await
        .refused(403, "person_required");
    // It works for her, and knows what she said.
    assert_eq!(s.org.get(STANDING, &host).await, taken);
    // Nor does a device that an administrator let in answer for her.
    let new = s.org.again(&s.carol, "alice", "new", "app").await;
    put(&new)
        .json(always)
        .await
        .refused(403, "device_not_approved");
}

#[tokio::test]
async fn nobody_agrees_to_what_they_were_not_told() {
    let s = Scene::new().await;
    s.answers(&s.alice, "ask").await;
    let id = s.talks().await;
    s.consents(&s.alice, &id, "yes").await;
    let yes = json!({"answer":"yes"});
    let reply = s.act(&s.bob, &id, "consent", yes.clone()).await;
    reply.refused(409, "consent_unanswered");
    assert_eq!(s.text(&id).await, ("off".to_string(), Value::Null));
    assert_eq!(s.state(&id).await, "active");
    s.answers(&s.bob, "off").await;
    let reply = s.act(&s.bob, &id, "consent", yes).await;
    reply.refused(409, "transcription_off");
    let maybe = json!({"answer":"maybe"});
    s.act(&s.bob, &id, "consent", maybe)
        .await
        .refused(400, "invalid_answer");
}

/// Nobody is recorded after a yes of theirs to something else.
#[tokio::test]
async fn nobody_agrees_in_a_call_to_a_text_that_they_were_not_shown() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "off").await;
    // He said it to the text before this one, and wants to be asked in this conversation.
    let earlier = "UPDATE transcription_consents SET text_version = 2 WHERE user_id = ";
    s.org.sql(&format!("{earlier}'{}'", s.bob.id));
    s.sets(&s.bob, "ask").await;
    let id = s.talks().await;
    let reply = s.act(&s.bob, &id, "consent", json!({"answer":"yes"})).await;
    reply.refused(409, "consent_text_outdated");
    assert_eq!(s.said(&id).await[1], ("unasked".to_string(), Value::Null));
    assert_eq!(s.text(&id).await.0, "off");
    // Now he has seen it. He still wants none in general, and this call he may all the same.
    s.answers(&s.bob, "off").await;
    s.consents(&s.bob, &id, "yes").await;
    assert_eq!(s.text(&id).await.0, "waiting");
}

/// Nobody is recorded because of what somebody else wrote to their agent.
#[tokio::test]
async fn an_agent_says_yes_in_a_call_only_if_its_owner_does() {
    let s = Scene::new().await;
    s.answers(&s.alice, "ask").await;
    s.answers(&s.bob, "ask").await;
    let id = s.talks().await;
    let agent = async |turn: &str, answer: &str| {
        let path = format!("/v1/calls/{id}/consent");
        let ask = s.org.ask("POST", &path, &s.alice);
        let ask = ask.header("pod-by-agent", "agent-alice");
        let ask = ask.header("pod-turn", turn);
        ask.json(json!({"answer":answer})).await
    };
    // He wants it while they talk, and her app is told at once.
    let mut hers = s.org.listen(EVENTS, &s.alice, "").await.opened().await;
    s.consents(&s.bob, &id, "yes").await;
    hers.next("call_updated").await;
    for turn in ["person", "other"] {
        let refused = agent(turn, "yes").await;
        refused.refused(403, "agents_may_not");
        assert_eq!(refused.json()["ask_owner"], true, "{turn}");
    }
    // It is still for her to say.
    let yes = ("yes".to_string(), json!("call"));
    assert_eq!(
        s.said(&id).await,
        [("unasked".to_string(), Value::Null), yes]
    );
    assert_eq!(s.text(&id).await.0, "off");
    agent("owner", "yes").await.is(200);
    assert_eq!(s.text(&id).await.0, "waiting");
    // To take it back is no yes, and there is nothing that she would have to leave to it for that.
    let never = json!({"agents_may":{"decide":"never"}});
    let sets = s.org.ask("PATCH", "/v1/me/settings", &s.alice);
    sets.json(never).await.is(200);
    agent("owner", "yes").await.refused(403, "agents_may_not");
    agent("other", "withdrawn").await.is(200);
    assert_eq!(s.text(&id).await, ("off".to_string(), json!("withdrawn")));
}

#[tokio::test]
async fn a_call_is_recorded_once_both_say_yes_and_both_see_the_sign() {
    let s = Scene::new().await;
    s.answers(&s.alice, "ask").await;
    s.answers(&s.bob, "ask").await;
    let id = s.talks().await;
    let now = s.consents(&s.alice, &id, "yes").await;
    assert_eq!(now["transcript_state"], "off");
    let now = s.consents(&s.bob, &id, "yes").await;
    let state = (&now["transcript_state"], &now["transcript_detail"]);
    assert_eq!(state, (&json!("waiting"), &json!("waiting_for_sign")));
    let yes = ("yes".to_string(), json!("call"));
    assert_eq!(s.said(&id).await, [yes.clone(), yes]);
    s.shows(&s.alice, &id, true).await;
    let now = s.shows(&s.bob, &id, true).await;
    assert_eq!(now["transcript_detail"], "waiting_for_scribe");
    // Another device of his cannot say what this one shows.
    let reply = s.act(&s.desktop, &id, "sign", json!({"shown":true})).await;
    reply.refused(409, "answered_elsewhere");
}

#[tokio::test]
async fn what_both_said_beforehand_starts_it_by_itself() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "ask").await;
    s.sets(&s.bob, "always").await;
    let id = s.rings().await;
    // Not before it is answered: until then nobody has been in a call.
    assert_eq!(s.text(&id).await.0, "off");
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    let yes = |source: &str| ("yes".to_string(), json!(source));
    assert_eq!(s.said(&id).await, [yes("standing"), yes("chat_setting")]);
    assert_eq!(
        s.text(&id).await,
        ("waiting".to_string(), json!("waiting_for_sign"))
    );
}

#[tokio::test]
async fn the_choice_for_a_conversation_takes_the_place_of_the_general_one() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    s.sets(&s.bob, "never").await;
    let id = s.talks().await;
    assert_eq!(s.text(&id).await.0, "off");
    let reply = s.act(&s.bob, &id, "consent", json!({"answer":"yes"})).await;
    reply.refused(409, "transcription_off");
    // He changes it during the call, and it holds at once.
    s.sets(&s.bob, "default").await;
    assert_eq!(s.text(&id).await.0, "waiting");
    s.sets(&s.bob, "ask").await;
    assert_eq!(s.text(&id).await.0, "off");
    assert_eq!(s.said(&id).await[1], ("unasked".to_string(), Value::Null));
}

#[tokio::test]
async fn a_choice_that_this_server_does_not_know_is_no_yes() {
    let s = Scene::new().await;
    for who in [&s.alice, &s.bob] {
        s.answers(who, "always").await;
        s.sets(who, "always").await;
    }
    // A newer server may have written it.
    s.org.sql("UPDATE room_prefs SET transcribe = 'on_fridays'");
    let id = s.talks().await;
    assert_eq!(s.now(&id).await["people"][0]["consent"], "unasked");
    let yes = s.act(&s.alice, &id, "consent", json!({"answer":"yes"}));
    yes.await.refused(409, "transcription_off");
}

#[tokio::test]
async fn a_yes_that_only_a_later_version_can_explain_is_none() {
    let s = Scene::new().await;
    s.answers(&s.alice, "ask").await;
    s.answers(&s.bob, "always").await;
    let id = s.talks().await;
    s.consents(&s.alice, &id, "yes").await;
    s.org
        .sql("UPDATE call_people SET consent_source = 'a_later_word'");
    s.look(&id).await;
    // His holds by what he said beforehand. She is asked again.
    let unasked = ("unasked".to_string(), Value::Null);
    let standing = ("yes".to_string(), json!("standing"));
    assert_eq!(s.said(&id).await, [unasked, standing]);
}

#[tokio::test]
async fn an_always_for_a_conversation_holds_for_what_was_known_then() {
    let mut s = Scene::with(false).await;
    // There was nothing to agree to when she chose it, and so she is asked.
    s.sets(&s.alice, "always").await;
    s.restarted(true);
    s.answers(&s.alice, "ask").await;
    s.answers(&s.bob, "always").await;
    let id = s.talks().await;
    assert_eq!(s.said(&id).await[0].0, "unasked");
    s.sets(&s.alice, "always").await;
    assert_eq!(
        s.said(&id).await[0],
        ("yes".to_string(), json!("chat_setting"))
    );
}

#[tokio::test]
async fn either_of_them_stops_it_at_any_time() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    for (who, place, word) in [(&s.alice, 0, "withdrawn"), (&s.desktop, 1, "no")] {
        let id = s.talks().await;
        assert_eq!(s.text(&id).await.0, "waiting");
        // Any device of theirs can say so, and after a yes both words mean the same.
        s.consents(who, &id, word).await;
        assert_eq!(s.text(&id).await, ("off".to_string(), json!("withdrawn")));
        let taken_back = ("withdrawn".to_string(), Value::Null);
        assert_eq!(s.said(&id).await[place], taken_back);
        assert_eq!(s.state(&id).await, "active");
        // Their answer to the question itself stays as it is.
        assert_eq!(s.org.get(STANDING, who).await["answer"], "always");
        s.act(&s.alice, &id, "end", json!({})).await.is(200);
        s.pass(60_000);
    }
}

#[tokio::test]
async fn a_no_leaves_the_call_as_it_is() {
    let s = Scene::new().await;
    s.answers(&s.alice, "ask").await;
    s.answers(&s.bob, "ask").await;
    let id = s.talks().await;
    s.consents(&s.alice, &id, "yes").await;
    s.consents(&s.bob, &id, "no").await;
    assert_eq!(s.text(&id).await, ("off".to_string(), json!("declined")));
    assert_eq!(s.said(&id).await[1].0, "no");
    assert_eq!(s.state(&id).await, "active");
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    assert_eq!(s.text(&id).await, ("off".to_string(), json!("declined")));
}

#[tokio::test]
async fn to_turn_it_off_in_general_stops_it_in_a_call() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    let id = s.talks().await;
    assert_eq!(s.text(&id).await.0, "waiting");
    s.answers(&s.desktop, "off").await;
    assert_eq!(s.text(&id).await, ("off".to_string(), json!("withdrawn")));
}

#[tokio::test]
async fn an_organization_can_turn_it_off_and_not_on() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "ask").await;
    s.policy(json!({"call_transcription":"on"}))
        .await
        .refused(400, "invalid_call_transcription");
    s.policy(json!({"call_transcription":"allowed"}))
        .await
        .is(200);
    let id = s.talks().await;
    assert_eq!(s.said(&id).await[1].0, "unasked");
    s.consents(&s.bob, &id, "yes").await;
    assert_eq!(s.text(&id).await.0, "waiting");
    s.policy(json!({"call_transcription":"off"})).await.is(200);
    org_calls::watch(&s.org.state).await;
    assert_eq!(s.text(&id).await, ("off".to_string(), json!("unavailable")));
    let told = s.now(&id).await["transcription"].clone();
    assert_eq!(
        told,
        json!({"available":false,"reason":"turned_off","locality":"local"})
    );
    let asked = s.org.get(STANDING, &s.bob).await;
    assert_eq!(
        (&asked["available"], &asked["reason"]),
        (&json!(false), &json!("turned_off"))
    );
    let reply = s.act(&s.bob, &id, "consent", json!({"answer":"yes"})).await;
    reply.refused(409, "transcription_unavailable");
    // A console that does not know this rule does not turn it on again by leaving it out.
    s.policy(json!({})).await.is(200);
    assert_eq!(s.now(&id).await["transcription"]["reason"], "turned_off");
}

#[tokio::test]
async fn another_text_is_another_question() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    // The text before this one spoke of no recording that the two can have.
    s.org
        .sql("UPDATE transcription_consents SET text_version = 2");
    let id = s.talks().await;
    assert_eq!(s.text(&id).await.0, "off");
    let asked = s.org.get(STANDING, &s.alice).await;
    assert_eq!(
        (&asked["answer"], &asked["text_version"]),
        (&Value::Null, &json!(2))
    );
    assert_eq!(asked["current_text_version"], 3);
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    assert_eq!(s.text(&id).await.0, "waiting");
}

#[tokio::test]
async fn without_a_recorder_there_is_nothing_to_agree_to() {
    let s = Scene::with(false).await;
    let asked = s.org.get(STANDING, &s.alice).await;
    let said = (&asked["available"], &asked["reason"], &asked["locality"]);
    assert_eq!(
        said,
        (&json!(false), &json!("not_configured"), &Value::Null)
    );
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    let id = s.talks().await;
    assert_eq!(s.text(&id).await, ("off".to_string(), Value::Null));
    let reply = s.act(&s.bob, &id, "consent", json!({"answer":"yes"})).await;
    reply.refused(409, "transcription_unavailable");
}

#[tokio::test]
async fn whoever_comes_back_to_the_organization_is_asked_again() {
    let s = Scene::new().await;
    s.answers(&s.bob, "always").await;
    s.org.offboard(&s.carol, &s.bob).await;
    s.org.sql(&format!(
        "UPDATE users SET active = 1 WHERE id = '{}'",
        s.bob.id
    ));
    let back = s.org.again(&s.carol, "bob", "back", "app").await;
    let fresh = s.org.post(FRESH, &back, json!({})).await;
    fresh.is(200);
    assert_eq!(s.org.get(STANDING, &back).await["answer"], Value::Null);
}

#[tokio::test]
async fn a_sign_that_is_not_shown_stops_it_and_not_the_call() {
    let s = Scene::new().await;
    s.answers(&s.alice, "always").await;
    s.answers(&s.bob, "always").await;
    let id = s.talks().await;
    s.shows(&s.alice, &id, true).await;
    s.later(9_000).await;
    assert_eq!(s.text(&id).await.0, "waiting");
    s.later(1_000).await;
    assert_eq!(
        s.text(&id).await,
        ("off".to_string(), json!("sign_not_shown"))
    );
    assert_eq!(s.state(&id).await, "active");
    // It comes up late, and that is as good.
    s.shows(&s.bob, &id, true).await;
    assert_eq!(
        s.text(&id).await,
        ("waiting".to_string(), json!("waiting_for_scribe"))
    );
    let now = s.shows(&s.bob, &id, false).await;
    assert_eq!(now["transcript_detail"], "sign_not_shown");
    s.shows(&s.bob, &id, true).await;
    // An app that starts anew has to say so again.
    let joined = s.act(&s.bob, &id, "join", json!({})).await.is(200);
    assert_eq!(joined["call"]["transcript_detail"], "waiting_for_sign");
    assert_eq!(joined["call"]["people"][1]["sign_shown"], false);
}
