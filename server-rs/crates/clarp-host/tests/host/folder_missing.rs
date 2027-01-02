//! An agent whose folder is gone (issue 758): a helper's worktree removed after its branch
//! landed. A send to it fails once and at once, as `folder_missing`, with a sentence that names
//! the folder and says what to do; nothing is tried again. Once the folder is back, the next
//! send runs.

use super::*;

#[test]
fn a_send_to_an_agent_whose_folder_is_gone_fails_at_once_and_runs_once_it_is_back() {
    let place = Place::new("folder-missing");
    let host = place.start();
    let folder = place.root.join("helper-worktree");
    std::fs::create_dir_all(&folder).unwrap();
    let made = host.post(
        "/agents",
        json!({ "name": "Helper", "backend": "scripted", "cwd": folder }),
    );
    let session = made["session"].as_str().unwrap().to_string();
    let heard = host.listen();
    std::fs::remove_dir_all(&folder).unwrap();

    let began = Instant::now();
    host.send(&session, "hello", "f1");
    let marker = || {
        host.turns(&session)
            .into_iter()
            .find(|row| row["id"] == "marker-u-f1")
    };
    wait_for("the send to fail", || {
        marker().is_some() && host.state(&session) == "interrupted"
    });
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "it failed at once, not after tries: {:?}",
        began.elapsed()
    );
    let dir = folder.display();
    let sentence = format!(
        "This agent's folder {dir} no longer exists. Recreate it, or make a new agent in \
         another folder"
    );
    assert_eq!(
        marker().unwrap()["text"],
        format!("A message you sent was never run.\n\n{sentence}, then send the message again."),
    );

    let ours = |event: &&Value| event["session"] == session.as_str();
    let events = heard.lock().unwrap().clone();
    let failed: Vec<&Value> = events
        .iter()
        .filter(ours)
        .filter(|event| event["type"] == "agent-state" && event["detail"]["reason"].is_string())
        .collect();
    let last = failed.last().expect("the failure is told to the apps");
    assert_eq!(last["detail"]["reason"], "folder_missing", "{last}");
    assert_eq!(last["detail"]["message"], sentence, "{last}");
    assert_eq!(
        last["detail"]["summary"],
        format!("{sentence}. Your message is saved."),
        "{last}"
    );
    assert!(
        !events
            .iter()
            .filter(ours)
            .any(|event| event["detail"]["action"] == "reconnecting"),
        "nothing is tried again"
    );

    // The folder is back: the next send runs in it.
    std::fs::create_dir_all(&folder).unwrap();
    host.send(&session, "again", "f2");
    wait_for("the answer", || {
        host.conversation(&session)
            .contains(&said("assistant", "again"))
    });
}

/// Only the agent's own chat said that a message to it never ran, and the agent that sent it
/// waited for an answer that could not come. The sender is told once, with the reason; a goal of
/// the sender's that waits for the message is woken with it instead.
#[test]
fn an_agent_whose_message_to_an_agent_without_a_folder_never_ran_is_told_so_once() {
    let place = Place::new("folder-missing-sender");
    let host = place.start_with("", &["--schedules-checked-every-ms", "100"]);
    let folder = place.root.join("helper-worktree");
    std::fs::create_dir_all(&folder).unwrap();
    let made = host.post(
        "/agents",
        json!({ "name": "Worker", "backend": "scripted", "cwd": folder }),
    );
    let worker = made["session"].as_str().unwrap().to_string();
    let sender = host.new_agent("Sender");
    let waiting = host.new_agent("Waiting");
    let plan = goal_of(&host, &place, &waiting);
    std::fs::remove_dir_all(&folder).unwrap();

    let admin = |args: &[&str]| run_admin(&host, &place, args);
    let to = |command, from, text| [command, "--to", &worker, "--from", from, "--text", text];
    let told = |session: &str| told_of(&host, session);

    admin(&to("prompt", &sender, "Please join the branch."));
    wait_for("the sender to be told", || !told(&sender).is_empty());
    let first = told(&sender).remove(0);
    for part in [
        format!("Your message to Worker ({worker}) was never run"),
        format!(
            "This agent's folder {} no longer exists. Recreate it",
            folder.display()
        ),
        "Please join the branch.".to_string(),
    ] {
        assert!(first.contains(&part), "{part:?} is not in {first}");
    }
    wait_for("the sender to have read it", || {
        host.state(&sender) == "done"
    });

    // A request without a goal is told of the same way; one a goal waits for wakes the goal.
    admin(&to("request", &sender, "Tell me when it is joined."));
    let waits = ["--goal", plan.as_str(), "--deadline", "3600"];
    let request = to("request", &waiting, "Send me the findings.");
    admin(&[&request[..], &waits[..]].concat());
    let result = || {
        let plan = goal(&host, &place.root, &["get", &plan]);
        plan["goal"]["continuation"]["dependency_result"].clone()
    };
    wait_for("the goal to be told", || result()["outcome"] == "failed");
    let evidence = result()["evidence"].as_str().unwrap().to_owned();
    assert!(evidence.contains("no longer exists"), "{evidence}");
    wait_for("the sender to be told of the request", || {
        told(&sender).len() == 2
    });
    assert!(told(&sender)[1].contains("Tell me when it is joined."));

    // What the user sends is told in the agent's own chat, as ever, and to nobody else. It is
    // the last that never ran, so whatever was to be told of the others has been told.
    host.send(&worker, "and mine", "mine");
    wait_for("the user's message to fail", || {
        let rows = host.turns(&worker);
        rows.iter().any(|row| row["id"] == "marker-u-mine")
    });
    wait_for("the sender to rest", || host.state(&sender) == "done");
    assert_eq!(told(&sender).len(), 2);
    assert!(told(&waiting).is_empty());
}

/// A goal of this agent's that is worked with wakes: its plan. A goal is bound to the
/// conversation of its agent, which begins with a turn.
fn goal_of(host: &Host, place: &Place, session: &str) -> String {
    host.send(session, &json!({ "session": session }).to_string(), "bind");
    wait_for("the agent to have a conversation", || {
        host.state(session) == "done"
    });
    let commitment = json!({
        "outcome": "Get the result", "criteria": ["It arrives"], "limits": "None", "enroll": true,
    })
    .to_string();
    let args = ["create", session, "work", "Work", "[]", &commitment];
    let plan = goal(host, &place.root, &args);
    plan["plan_id"].as_str().unwrap().to_owned()
}

/// What this agent was told of its messages that never ran.
pub(crate) fn told_of(host: &Host, session: &str) -> Vec<String> {
    host.conversation(session)
        .into_iter()
        .filter(|(role, text)| role != "assistant" && text.contains("was never run"))
        .map(|(_, text)| text)
        .collect()
}

pub(crate) fn run_admin(host: &Host, place: &Place, args: &[&str]) -> String {
    let args: Vec<&str> = ["clarp-admin"].iter().chain(args).copied().collect();
    let (code, said, error) = tool(host, &place.root, None, &args);
    assert_eq!(code, 0, "{args:?}: {said}{error}");
    said
}

/// The reason follows the reading rights, in the message and in the goal alike.
#[test]
fn the_reason_a_message_never_ran_follows_the_reading_rights() {
    let place = Place::new("folder-missing-rights");
    let host = place.start_with("", &["--schedules-checked-every-ms", "100"]);
    let name = "a-private-worktree-name";
    let folder = place.root.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let ada = crate::notification_review::bound_agent_in(&host, &place, "Ada", &folder);
    let sender = host.new_agent("Sender");
    let plan = goal_of(&host, &place, &sender);
    std::fs::remove_dir_all(&folder).unwrap();
    let kind = "its folder no longer exists";

    let prompt = |text: &str| {
        let args = ["prompt", "--to", &ada, "--from", &sender, "--text", text];
        run_admin(&host, &place, &args);
    };
    prompt("Please join the branch.");
    wait_for("the sender to be told", || {
        !told_of(&host, &sender).is_empty()
    });
    let told = told_of(&host, &sender).remove(0);
    assert!(told.contains(kind) && !told.contains(name), "{told}");

    let request = ["request", "--to", &ada, "--from", &sender, "--goal", &plan];
    let text = ["--text", "Send me the findings."];
    run_admin(&host, &place, &[&request[..], &text[..]].concat());
    let result = || {
        let plan = goal(&host, &place.root, &["get", &plan]);
        plan["goal"]["continuation"]["dependency_result"].clone()
    };
    wait_for("the goal to be told", || result()["outcome"] == "failed");
    let evidence = result()["evidence"].as_str().unwrap().to_owned();
    assert!(
        evidence.contains(kind) && !evidence.contains(name),
        "{evidence}"
    );

    // Once the owner lets the sender in, it hears the whole reason.
    let let_in = json!({ "session": ada, "add_readers": [sender] });
    host.post("/agent-provider", let_in);
    prompt("And the other branch.");
    wait_for("the sender to be told again", || {
        told_of(&host, &sender).len() == 2
    });
    let told = told_of(&host, &sender).remove(1);
    assert!(told.contains(name), "{told}");
}

/// While the user has the goal paused, the result is held for the resume, and its agent gets
/// no message that would start a turn.
#[test]
fn a_paused_goal_holds_that_its_request_never_ran() {
    let place = Place::new("folder-missing-paused");
    let host = place.start_with("", &["--schedules-checked-every-ms", "100"]);
    let folder = place.root.join("helper-worktree");
    std::fs::create_dir_all(&folder).unwrap();
    let made = host.post(
        "/agents",
        json!({ "name": "Worker", "backend": "scripted", "cwd": folder }),
    );
    let worker = made["session"].as_str().unwrap().to_string();
    let waiting = host.new_agent("Waiting");
    let plan = goal_of(&host, &place, &waiting);
    let read = || goal(&host, &place.root, &["get", &plan]);
    let control = |action: &str| {
        let revision = read()["revision"].to_string();
        let args = [action, &plan, &revision, r#"{"reason":"the user's word"}"#];
        goal(&host, &place.root, &args);
    };

    // The request waits behind a turn, which ends once its folder is gone.
    host.send(&worker, "sleep 60", "busy");
    wait_for("the worker's turn to run", || {
        host.state(&worker) == "thinking"
    });
    let request = [
        "request", "--to", &worker, "--from", &waiting, "--goal", &plan,
    ];
    let text = ["--text", "Send me the findings."];
    run_admin(&host, &place, &[&request[..], &text[..]].concat());
    assert_eq!(read()["goal"]["continuation"]["state"], "waiting");
    control("pause");
    let before = host.conversation(&waiting);
    std::fs::remove_dir_all(&folder).unwrap();

    let wake = || read()["goal"]["continuation"].clone();
    wait_for("the goal to hold the result", || {
        wake()["dependency_result"]["outcome"] == "failed"
    });
    assert_eq!(wake()["state"], "paused");
    assert_eq!(host.conversation(&waiting), before);

    control("resume");
    assert_ne!(wake()["state"], "waiting");
    let evidence = wake()["dependency_result"]["evidence"].to_string();
    assert!(evidence.contains("no longer exists"), "{evidence}");
    assert!(told_of(&host, &waiting).is_empty());
}
