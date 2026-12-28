//! What is given to the Host in earnest is kept and found whole, however much came before it.

use super::*;

fn said(host: &Host, place: &Place, args: &[&str]) -> Value {
    let (code, out, err) = tool(host, &place.root, None, args);
    assert_eq!(code, 0, "{args:?} said: {err}");
    serde_json::from_str(&out).unwrap()
}

#[test]
fn a_long_reply_reaches_the_goal_that_waits_behind_many_newer_ones() {
    let place = Place::new("limits-goal-reply");
    let host = place.start_with("", &["--schedules-checked-every-ms", "120000"]);
    let asker = host.new_agent("Asker");
    let worker = host.new_agent("Worker");
    let bind = json!({ "session": asker }).to_string();
    host.send(&asker, &bind, "bind");
    wait_for("the asker to bind its session", || {
        host.state(&asker) == "done"
    });
    let commitment = json!({
        "outcome": "Get their result", "criteria": ["It arrives"], "limits": "None", "enroll": true,
    })
    .to_string();
    let create = ["create", &asker, "work", "Peer work", "[]", &commitment];
    let waiting = goal(&host, &place.root, &create);
    let plan = waiting["plan_id"].as_str().unwrap();
    let request = |text: &str| {
        said(
            &host,
            &place,
            &[
                "pod-admin",
                "request",
                "--to",
                &worker,
                "--from",
                &asker,
                "--goal",
                plan,
                "--text",
                text,
            ],
        )
    };
    let id = request("Send the findings")["request_id"].clone();
    let id = id.as_str().unwrap();
    for n in 0..110 {
        let title = format!("Newer {n}");
        goal(
            &host,
            &place.root,
            &["create", &asker, "work", &title, "[]"],
        );
    }
    let reply = |text: &str| {
        let args = [
            "pod-admin",
            "reply",
            "--request",
            id,
            "--from",
            &worker,
            "--kind",
            "result",
            "--text",
            text,
        ];
        tool(&host, &place.root, None, &args)
    };
    let findings = format!("{}The last line counts.", "Finding é. ".repeat(3_000));
    let (code, _, err) = reply(&findings);
    assert_eq!(code, 0, "{err}");
    let settled = goal(&host, &place.root, &["get", plan]);
    let result = &settled["goal"]["continuation"]["dependency_result"];
    assert_eq!(result["outcome"], "succeeded", "{settled}");
    let evidence = result["evidence"].as_str().unwrap();
    assert!(evidence.ends_with(&findings), "{}", evidence.len());
}

#[test]
fn a_long_personality_is_kept_whole_or_refused_and_never_cut() {
    let place = Place::new("limits-personality");
    let host = place.start();
    let words = format!("{}Never skip this last rule.", "Be brief é. ".repeat(900));
    assert!(words.chars().count() > 10_000);
    said(
        &host,
        &place,
        &["pod-admin", "persona", "create", "Nora", "--no-picture"],
    );
    let edit = |text: &str| {
        let args = [
            "pod-admin",
            "persona",
            "edit",
            "nora",
            "--personality",
            text,
        ];
        tool(&host, &place.root, None, &args)
    };
    let kept = || {
        let listed = said(&host, &place, &["pod-admin", "persona", "list"]);
        let mut rows = listed.as_array().unwrap().iter();
        rows.find(|persona| persona["name"] == "Nora").unwrap()["personality"].clone()
    };
    let (code, _, err) = edit(&words);
    assert_eq!(code, 0, "{err}");
    assert_eq!(kept(), words.as_str());
    let (code, _, err) = edit(&"é".repeat(20_001));
    assert_ne!(code, 0);
    assert!(err.contains("20000"), "{err}");
    assert_eq!(kept(), words.as_str());
}

#[test]
fn a_question_offers_as_many_choices_as_there_are_and_takes_a_long_answer() {
    let place = Place::new("limits-question");
    let host = place.start();
    let session = host.new_agent("Asker");
    let options: Vec<Value> = (0..6)
        .map(|n| json!({ "id": format!("o{n}"), "label": format!("Choice {n}") }))
        .collect();
    let ask = || {
        let options = json!(options).to_string();
        let made = said(
            &host,
            &place,
            &[
                "pod-agent-artifacts",
                "question",
                &session,
                "Choose",
                "Which?",
                &options,
            ],
        );
        assert_eq!(made["decision"]["options"].as_array().unwrap().len(), 6);
        format!(
            "/decisions/{}/resolve",
            made["decision"]["decision_id"].as_str().unwrap()
        )
    };
    let answered = |answer: Value| {
        let route = ask();
        let body = json!({ "answer": answer, "expected_revision": 1 });
        host.post(&route, body)["artifact"]["decision"]["answer"].clone()
    };
    assert_eq!(answered(json!({ "option_id": "o5" }))["label"], "Choice 5");
    let long = "Because é. ".repeat(900);
    let long = long.trim();
    assert_eq!(answered(json!({ "text": long }))["text"], long);
}
