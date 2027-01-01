//! The Decision Catcher on a real Host: what it is asked about a chat, and which cards come of it.

use super::form_attention::{PICK, buckets, publish_form, submit_form};
use super::*;

/// What an agent of the stand-in Claude tells its user, from a turn that answers another agent.
const TOLD: &str = "The audit is done. Want me to delete the old backups now?";

fn catcher_host(place: &Place) -> (Host, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let claude = place.root.join("claude-decision-catcher");
    program(
        &claude,
        &format!(
            r#"#!/usr/bin/env python3
import sys, json
if sys.argv[1:] == ["auth", "status"]:
    print(json.dumps(dict(loggedIn=True)))
    raise SystemExit(0)
import json, os, sys, urllib.request
if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)
incoming = json.loads(sys.stdin.readline())
text = "\n".join(b["text"] for b in incoming["message"]["content"] if b.get("type") == "text")
session = os.environ.get("CLARP_SESSION", "default")
def asked(url, body, **headers):
    req = urllib.request.Request(
        url, data=json.dumps(body).encode(), headers={{"Content-Type": "application/json", **headers}}, method="POST",
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.read().decode()
if session == "clarp-decision-catcher-janitor":
    verdict = asked({url:?}, {{"session": session, "prompt": text}}, **{{"X-Pod-Janitor-Id": "decision_catcher"}})
else:
    ran = json.loads(asked(os.environ["CLARP_SERVER_URL"].rstrip("/") + "/tools/run", {{
        "tool": "clarp-admin", "argv": ["tell-user", "--from", session, "--text", {TOLD:?}],
        "env": {{"CLARP_PROVIDER_TURN": os.environ["CLARP_PROVIDER_TURN"]}},
    }}, Authorization="Bearer " + os.environ["CLARP_TOOL_TOKEN"]))
    assert ran["exit"] == 0, ran
    verdict = "Told the user."
def send(kind, **fields):
    print(json.dumps({{"type": kind, "session_id": "dc-" + session, **fields}}), flush=True)
send("system", subtype="init")
send("assistant", message={{"id": "msg_1", "role": "assistant", "content": [{{"type": "text", "text": verdict}}]}})
send("result", subtype="success", is_error=False, result=verdict, usage={{"input_tokens": 20, "output_tokens": 13}})
"#
        ),
    );
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    let defaults = catcher(&host)["current_config"].clone();
    assert_eq!(defaults["enabled"], true);
    assert_eq!(defaults["debounce_seconds"], 6);
    assert_eq!(defaults["hook"], "on_message_or_turn_settled");
    patch_janitor(&host, "capture", json!({"enabled":false}));
    patch_janitor(&host, "decision_catcher", json!({"debounce_seconds":0}));
    (host, listener)
}

fn catcher(host: &Host) -> Value {
    host.get("/modules/intentions")["janitors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["id"] == "decision_catcher")
        .unwrap()
        .clone()
}

fn janitor_content(listener: &TcpListener, janitor: &str) -> (TcpStream, Value) {
    let mut connection = None;
    wait_for("classifier request", || {
        connection = listener.accept().ok();
        connection.is_some()
    });
    asked_of(connection.unwrap().0, janitor)
}

fn asked_of(mut socket: TcpStream, janitor: &str) -> (TcpStream, Value) {
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let request = whole_request(&mut socket);
    assert!(
        request
            .to_lowercase()
            .contains(&format!("x-pod-janitor-id: {janitor}")),
        "{request}"
    );
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    let body: Value = serde_json::from_str(body).unwrap();
    (socket, body["prompt"].clone())
}

fn classifier_request(listener: &TcpListener, text: &str) -> TcpStream {
    let (socket, prompt) = janitor_content(listener, "decision_catcher");
    assert!(prompt.as_str().unwrap_or("").contains(text), "{prompt}");
    socket
}

/// What the janitor was given of the chat, from its prompt.
fn payload(prompt: &Value) -> Value {
    let (_, rest) = prompt.as_str().unwrap().split_once("```json\n").unwrap();
    serde_json::from_str(rest.split_once("\n```").unwrap().0).unwrap()
}

fn cards(host: &Host, session: &str, kind: &str) -> Vec<Value> {
    host.get(&format!("/artifacts?session={session}&type={kind}"))["artifacts"]
        .as_array()
        .unwrap()
        .clone()
}

fn deploy_card() -> Value {
    json!({"action":"create_decision","response_type":"approval",
        "title":"Deploy the service","question":"Should I deploy now?",
        "context":"The release is ready.","yes_label":"Deploy","no_label":"Wait",
        "blocks_progress":true,"urgency":"normal"})
}

fn classify(mut socket: TcpStream, verdict: Value) {
    let body = verdict.to_string();
    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

#[test]
fn a_real_choice_becomes_a_card_and_an_ignored_reply_none() {
    let place = Place::new("decision-calibration");
    let (host, listener) = catcher_host(&place);
    let session = host.new_agent("Writer");
    let stories = "Which specific childhood stories do you picture Lucas telling Erika, and which do you picture him telling Vilde?";
    host.send(&session, stories, "stories");
    classify(
        classifier_request(&listener, stories),
        json!({"action":"ignore"}),
    );
    wait_for("ignored conversation", || {
        catcher(&host)["run_log"][0]["outcome"] == "ignored"
    });
    assert!(cards(&host, &session, "question").is_empty());

    let database = "Which database should I provision, Postgres or SQLite?";
    host.send(&session, database, "database");
    classify(
        classifier_request(&listener, database),
        json!({
            "action":"create_decision","response_type":"single_choice","blocks_progress":false,
            "title":"Provision database","question":database,
            "options":[{"id":"pg","label":"Postgres"},{"id":"sqlite","label":"SQLite"}]
        }),
    );
    wait_for("published database choice", || {
        catcher(&host)["run_log"][0]["outcome"] == "created"
    });
    assert_eq!(host.get("/attention?decision_format=2")["count"], 1);
    let made = cards(&host, &session, "question");
    assert_eq!(made.len(), 1);
    let decision = &made[0]["decision"];
    assert_eq!(decision["blocks_progress"], false);
    assert_eq!(decision["options"][0]["label"], "Postgres");
    assert_eq!(decision["options"][1]["label"], "SQLite");
}

/// A question, then two seconds later another line, in a turn the answer to a card began: the
/// question is still the user's to answer, and the card made of it names it.
#[test]
fn a_question_is_caught_behind_a_later_line_of_a_turn_no_message_began() {
    let place = Place::new("decision-burst");
    let (host, listener) = catcher_host(&place);
    patch_janitor(&host, "decision_catcher", json!({"debounce_seconds":5}));
    let session = host.new_agent("Pulse");
    let earlier = json!({"session":session,"title":"Standing rule","question":"Add the rule?"});
    let (status, earlier) = host.ask("POST", "/decisions", Some(&earlier));
    assert_eq!(status, 201, "{earlier}");
    let id = &cards(&host, &session, "decision")[0]["decision"]["decision_id"];
    let resolve = format!("/decisions/{}/resolve", id.as_str().unwrap());

    let question = "Want me to update the dashboard right now?";
    host.send(&session, question, "ask");
    wait_for("the question to be said", || host.state(&session) == "done");
    let yes = json!({"choice":"accepted","expected_revision":1});
    let (status, resolved) = host.ask("POST", &resolve, Some(&yes));
    assert_eq!(status, 200, "{resolved}");

    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    let given = payload(&prompt);
    let new: Vec<&Value> = given["conversation"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["new"] == true)
        .collect();
    assert_eq!(new.len(), 2, "{given}");
    assert_eq!(new[0]["text"], question);
    // The scripted tool says only the first line of what it was told, which names no question.
    assert_eq!(new[1]["role"], "assistant");
    assert_ne!(new[1]["text"], question);
    assert_eq!(given["cards"][0]["title"], "Standing rule");
    assert_ne!(given["cards"][0]["status"], "open");

    let mut verdict = deploy_card();
    verdict["title"] = json!("Update the dashboard");
    verdict["message_id"] = new[0]["id"].clone();
    classify(socket, verdict);
    // It is asked once more, for the other line, now with the card it made.
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    let again = payload(&prompt);
    let open = |c: &Value| c["title"] == "Update the dashboard" && c["status"] == "open";
    assert!(
        again["cards"].as_array().unwrap().iter().any(open),
        "{again}"
    );
    classify(socket, json!({"action":"ignore"}));
    wait_for("the run", || {
        catcher(&host)["run_log"][0]["outcome"] == "created"
    });
    assert_eq!(catcher(&host)["run_log"][0]["tokens_used"], 66);
    let made = cards(&host, &session, "decision");
    let made: Vec<_> = made
        .iter()
        .filter(|c| c["payload"]["source"] == "decision_catcher")
        .collect();
    assert_eq!(made.len(), 1);
    assert_eq!(made[0]["payload"]["source_message_id"], new[0]["id"]);
}

/// A question the agent told its user from a turn that answers another agent. The turn's own
/// reply is the agents', so the note is all the user is shown and all there is to judge.
#[test]
fn a_question_told_from_a_turn_for_another_agent_becomes_a_card() {
    let place = Place::new("decision-note");
    let (host, listener) = catcher_host(&place);
    let helper = host.new_agent("Helper");
    let oak = json!({"name":"Oak","session":"oak","backend":"claude"});
    host.post("/agents", oak);
    host.post(
        "/send",
        json!({"session":"oak","text":"The audit is finished.","client_msg_id":"report",
               "origin":"agent","sender":helper}),
    );
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    let given = payload(&prompt);
    let said = given["conversation"].as_array().unwrap();
    assert_eq!(said.len(), 1, "{given}");
    assert_eq!(
        (&said[0]["text"], &said[0]["new"]),
        (&json!(TOLD), &json!(true))
    );
    let mut verdict = deploy_card();
    verdict["message_id"] = said[0]["id"].clone();
    classify(socket, verdict);
    wait_for("the card", || host.get("/attention")["count"] == 1);
    let made = cards(&host, "oak", "decision");
    assert_eq!(made.len(), 1);
    assert_eq!(made[0]["payload"]["source_message_id"], said[0]["id"]);
}

#[test]
fn a_card_is_made_once_and_only_of_the_chat_as_it_still_is() {
    let place = Place::new("decision-catcher");
    let (host, listener) = catcher_host(&place);
    // One run for each turn, also where the user speaks with a card open.
    let hook = json!({"hook":"on_turn_finished"});
    patch_janitor(&host, "decision_catcher", hook);
    let asks = "Should I deploy now?";
    // The scripted backend echoes the text. Hold inference until a competing
    // write is visible, without depending on scheduling or a fixed sleep.
    let pending = |session: &str, id: &str| {
        host.send(session, asks, id);
        classifier_request(&listener, asks)
    };
    let logged = |outcome: &str, tokens: u64| {
        wait_for(outcome, || {
            let last = &catcher(&host)["run_log"][0];
            last["outcome"] == outcome && last["tokens_used"] == tokens
        });
    };
    let first = host.new_agent("Catcher");
    classify(pending(&first, "first"), deploy_card());
    wait_for("native decision", || host.get("/attention")["count"] == 1);
    logged("created", 33);
    let made = cards(&host, &first, "decision");
    assert_eq!(made.len(), 1);
    let card = &made[0];
    assert_eq!(card["decision"]["status"], "pending");
    assert_eq!(card["payload"]["source"], "decision_catcher");
    assert_eq!(
        card["reference_id"],
        format!(
            "decision-catcher:{}:{}",
            card["agent_id"].as_str().unwrap(),
            card["payload"]["source_message_id"].as_str().unwrap()
        )
    );
    // Asked the same again, the janitor is shown the open card, and whether they are the same
    // is its to say. An open card about something else holds no question back.
    host.send(&first, asks, "second");
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    assert_eq!(payload(&prompt)["cards"][0]["title"], "Deploy the service");
    assert_eq!(payload(&prompt)["cards"][0]["status"], "open");
    classify(socket, json!({"action":"ignore"}));
    logged("ignored", 33);
    assert_eq!(cards(&host, &first, "decision").len(), 1);

    // The agent's own card came while the janitor was thinking: it judges again, with that card.
    let manual = host.new_agent("Manual");
    let held = pending(&manual, "manual");
    let own = json!({"session":manual,"title":"Native request","question":"Deploy now?"});
    let (status, response) = host.ask("POST", "/decisions", Some(&own));
    assert_eq!(status, 201, "{response}");
    classify(held, deploy_card());
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    assert_eq!(payload(&prompt)["cards"][0]["title"], "Native request");
    classify(socket, json!({"action":"ignore"}));
    logged("ignored", 66);
    assert_eq!(cards(&host, &manual, "decision").len(), 1);

    // The turn that ended while the verdict was held may wake it once more, for nothing: that
    // run can be the newest in the log.
    let ignored = || {
        let log = catcher(&host)["run_log"].clone();
        let runs = log.as_array().unwrap().iter();
        runs.filter(|run| run["outcome"] == "ignored").count()
    };
    let before = ignored();
    let replied = host.new_agent("Replied");
    let held = pending(&replied, "ask");
    host.send(&replied, "No, wait.", "answer");
    classify(held, deploy_card());
    let after = classifier_request(&listener, "No, wait.");
    classify(after, json!({"action":"ignore"}));
    wait_for("the reply to be judged", || ignored() == before + 1);
    assert!(cards(&host, &replied, "decision").is_empty());

    let disabled = host.new_agent("Disabled");
    let held = pending(&disabled, "ask-before");
    patch_janitor(&host, "decision_catcher", json!({"enabled":false}));
    classify(held, deploy_card());
    logged("skipped", 33);
    assert_eq!(catcher(&host)["run_log"][0]["reason"], "disabled");
    host.send(&disabled, asks, "ask-after");
    logged("skipped", 0);
    assert!(cards(&host, &disabled, "decision").is_empty());
    assert_eq!(host.get("/attention")["count"], 2);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn form_card(form: &str) -> Value {
    json!({"action":"create_decision","response_type":"form","form_id":form,
        "title":"Agent audit","question":"Which abilities may agents keep?",
        "context":"The form is in this chat and in Updates.","blocks_progress":false,
        "urgency":"normal"})
}

/// The janitor is asked about a form that no turn and no reply speaks of. Its word decides, and
/// nothing else: the one it says waits is in Decisions and blocks in Updates until it is
/// answered, and the one it leaves alone stays for review.
#[test]
fn the_janitor_says_whether_a_form_waits_and_the_answers_clear_it() {
    let place = Place::new("decision-form");
    let (host, listener) = catcher_host(&place);
    let session = host.new_agent("Auditor");
    let attention = || host.get("/attention?decision_format=2");
    let pick: Value = serde_json::from_str(PICK).unwrap();

    publish_form(&host, &session, "cockpit", pick.clone());
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    let shown = &payload(&prompt)["artifacts"][0];
    assert_eq!(shown["id"], "cockpit");
    assert_eq!(shown["type"], "html_form");
    assert_eq!(
        (&shown["new"], &shown["answered"]),
        (&json!(true), &json!(false))
    );
    assert!(shown["answer_schema"].as_str().unwrap().contains("choice"));
    classify(socket, json!({"action":"ignore"}));
    wait_for("the form to be left alone", || {
        catcher(&host)["run_log"][0]["outcome"] == "ignored"
    });
    assert_eq!(attention()["count"], 0);
    assert_eq!(buckets(&host)["cockpit"], "review");

    publish_form(&host, &session, "audit", pick);
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    let given = payload(&prompt);
    let new: Vec<_> = given["artifacts"].as_array().unwrap().iter().collect();
    let new: Vec<_> = new.iter().filter(|row| row["new"] == true).collect();
    assert_eq!((new.len(), &new[0]["id"]), (1, &json!("audit")), "{given}");
    classify(socket, form_card("audit"));
    wait_for("the card of the form", || attention()["count"] == 1);
    let card = attention()["items"][0].clone();
    assert_eq!(card["form_artifact_id"], "audit");
    assert_eq!(card["response_type"], "text_input");
    let places = buckets(&host);
    assert_eq!(
        (&*places["audit"], &*places["cockpit"]),
        ("blocking", "review")
    );

    submit_form(&host, "audit", "submission-of-the-audit", 0);
    assert_eq!(attention()["count"], 0);
    assert_eq!(buckets(&host)["audit"], "review");
}

/// A helper's words are its maker's to read, and are not judged. Its form is the user's.
#[test]
fn the_form_of_a_helper_is_judged_and_its_words_are_not() {
    let place = Place::new("decision-helper-form");
    let (host, listener) = catcher_host(&place);
    let maker = host.new_agent("Maker");
    let helper = json!({"name":"Slice","backend":"scripted","role":"helper","parent":maker});
    let helper = host.post("/agents", helper);
    let helper = helper["session"].as_str().unwrap();
    host.send(helper, "Should I deploy now?", "work");
    wait_for("the helper's words to be left alone", || {
        catcher(&host)["run_log"][0]["reason"] == "not_user_facing"
    });
    publish_form(&host, helper, "plan", serde_json::from_str(PICK).unwrap());
    let (socket, prompt) = janitor_content(&listener, "decision_catcher");
    assert_eq!(payload(&prompt)["artifacts"][0]["id"], "plan");
    classify(socket, form_card("plan"));
    wait_for("the card of the form", || {
        host.get("/attention?decision_format=2")["count"] == 1
    });
    assert_eq!(buckets(&host)["plan"], "blocking");
}

/// Answers the janitor's runs until `done`, and gives back what each was shown.
fn judged_until(
    listener: &TcpListener,
    verdict: impl Fn(&Value) -> Value,
    done: impl Fn() -> bool,
) -> Vec<Value> {
    let mut shown = Vec::new();
    wait_for("the janitor's verdict to be carried out", || {
        if let Ok((socket, _)) = listener.accept() {
            let (socket, prompt) = asked_of(socket, "decision_catcher");
            let given = payload(&prompt);
            classify(socket, verdict(&given));
            shown.push(given);
        }
        done()
    });
    shown
}

fn open_cards(given: &Value) -> Vec<Value> {
    let cards = given["cards"].as_array().unwrap().iter();
    cards.filter(|c| c["status"] == "open").cloned().collect()
}

/// A verdict that asks nothing new and says this of every open card.
fn of_each(word: &str, given: &Value) -> Value {
    let cards = open_cards(given);
    let cards: Vec<Value> = cards
        .iter()
        .map(|c| json!({"decision_id":c["decision_id"],"verdict":word,"reason":"They want another way"}))
        .collect();
    json!({"action":"ignore","open_cards":cards})
}

fn ask_approval(host: &Host, session: &str) {
    let own = json!({"session":session,"title":"Move the archive","question":"Move the archive tonight?"});
    let (status, response) = host.ask("POST", "/decisions", Some(&own));
    assert_eq!(status, 201, "{response}");
}

fn logged(host: &Host, outcome: &str) -> Option<Value> {
    let log = catcher(host)["run_log"].clone();
    let mut runs = log.as_array().unwrap().iter();
    runs.find(|run| run["outcome"] == outcome).cloned()
}

/// Whoever asked the card, what the user says of it in the chat reaches the janitor, and its word
/// takes the card out of Updates without answering it.
#[test]
fn a_card_the_user_has_left_behind_is_withdrawn_whoever_asked_it() {
    let place = Place::new("decision-stale");
    let (host, listener) = catcher_host(&place);
    let attention = || host.get("/attention?decision_format=2")["count"].clone();
    let owned = host.new_agent("Owner");
    ask_approval(&host, &owned);
    let caught = host.new_agent("Caught");
    host.send(&caught, "Should I deploy now?", "ask");
    let socket = classifier_request(&listener, "Should I deploy now?");
    classify(socket, deploy_card());
    wait_for("both cards", || attention() == 2);

    for (session, left) in [(&owned, 1), (&caught, 0)] {
        let words = "Why would that be needed at all?";
        host.send(session, words, &format!("comment-{left}"));
        let shown = judged_until(
            &listener,
            |given| of_each("withdraw", given),
            || attention() == left,
        );
        let card = &open_cards(&shown[0])[0];
        let since = card["user_said_since"].as_array().unwrap();
        assert_eq!(since.len(), 1, "{card}");
        let said = shown[0]["conversation"].as_array().unwrap().iter();
        let said: Vec<_> = said.filter(|row| row["id"] == since[0]).collect();
        assert_eq!(
            (&said[0]["role"], &said[0]["text"]),
            (&json!("user"), &json!(words))
        );
        let ended = &cards(&host, session, "decision")[0]["decision"];
        assert_eq!(ended["status"], "cancelled");
        assert_eq!(ended["resolved_choice"], "withdrawn");
        assert_eq!(ended["decision_id"], card["decision_id"]);
        wait_for("the run", || logged(&host, "withdrew").is_some());
        let why = logged(&host, "withdrew").unwrap()["reason"].clone();
        assert!(
            why.as_str().unwrap().contains("They want another way"),
            "{why}"
        );
    }
}

/// The janitor's "keep" leaves the card as it is, and a word that would answer an approval in the
/// user's place is refused.
#[test]
fn a_card_that_still_asks_is_kept_and_never_answered() {
    let place = Place::new("decision-kept");
    let (host, listener) = catcher_host(&place);
    let session = host.new_agent("Keeper");
    ask_approval(&host, &session);
    let pending = || {
        assert_eq!(host.get("/attention")["count"], 1);
        let card = &cards(&host, &session, "decision")[0]["decision"];
        assert_eq!(
            (&card["status"], &card["revision"]),
            (&json!("pending"), &json!(1))
        );
    };
    host.send(&session, "What is the weather like?", "unrelated");
    judged_until(
        &listener,
        |given| of_each("keep", given),
        || logged(&host, "ignored").is_some() && host.state(&session) == "done",
    );
    pending();
    host.send(&session, "Yes, move it.", "yes");
    judged_until(
        &listener,
        |given| of_each("accepted", given),
        || logged(&host, "error").is_some(),
    );
    let refused = logged(&host, "error").unwrap();
    assert_eq!(refused["reason"], "invalid_card_verdict");
    pending();
}

/// With no card open the janitor is asked once, when the turn is over. With one, it hears what the
/// user says to an agent that is still busy.
#[test]
fn the_user_is_heard_during_a_turn_only_while_a_card_is_open() {
    let place = Place::new("decision-busy");
    let (host, listener) = catcher_host(&place);
    let session = host.new_agent("Busy");
    let ignore = |given: &Value| of_each("keep", given);
    host.send(&session, "sleep 2", "quiet");
    let shown = judged_until(&listener, ignore, || logged(&host, "ignored").is_some());
    assert_eq!(shown.len(), 1);
    assert_eq!(host.state(&session), "done");
    assert_eq!(shown[0]["cards"], json!([]));
    assert_eq!(catcher(&host)["run_log"].as_array().unwrap().len(), 1);

    host.send(&session, "sleep 25", "long");
    wait_for("the long turn", || host.state(&session) != "done");
    ask_approval(&host, &session);
    host.send(&session, "Leave the archive where it is.", "waits");
    // The agent has said nothing a card could be of, so of this answer only the withdrawal stands.
    let shown = judged_until(
        &listener,
        |given| {
            let mut verdict = deploy_card();
            verdict["open_cards"] = of_each("withdraw", given)["open_cards"].clone();
            verdict
        },
        || logged(&host, "error").is_some(),
    );
    assert_ne!(host.state(&session), "done");
    let why = logged(&host, "error").unwrap()["reason"].clone();
    let why = why.as_str().unwrap();
    assert!(why.starts_with("card_of_nothing_new; withdrew "), "{why}");
    assert_eq!(host.get("/attention")["count"], 0);
    assert_eq!(cards(&host, &session, "decision").len(), 1);
    let said = shown[0]["conversation"].as_array().unwrap();
    assert_eq!(
        said.last().unwrap()["text"],
        "Leave the archive where it is."
    );
}
