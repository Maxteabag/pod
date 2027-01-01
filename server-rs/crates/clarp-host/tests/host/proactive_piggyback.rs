//! What a check says goes after the answer that is on its way, never ahead of it, and the agent
//! knows of it: in its next turn, or at once where the model asks for that.

use super::*;

const FOUND: &str = "On second thought: ask for the statement first.";
const ANEW: &str = "Circling back to earlier: ask first.";
/// What a told block ends with: the prompt a woken turn has names its beginning too.
const BLOCK: &str = "</clarp-afterthoughts>";
/// What its model told the agent alone, first and when it was asked again.
const ALONE: &str = "The form is in /srv/forms.";
const ALONE_ANEW: &str = "The new form is in /srv/anew.";
/// Longer than the Host waits between two looks at what is held.
const A_LOOK: Duration = Duration::from_secs(17);

fn set(host: &Host, settings: &Value) {
    let (status, changed) = host.ask("PUT", "/proactive-settings", Some(settings));
    assert_eq!(status, 200, "{changed}");
}

fn turn_on(host: &Host) {
    let settings = json!({"second_thought_enabled": true, "audit_log": true,
                          "quiet_hours_start": 0, "quiet_hours_end": 0});
    set(host, &settings);
}

/// What the agent's tool was sent, one a turn, oldest first.
fn prompts(place: &Place) -> Vec<String> {
    let sent = std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap_or_default();
    sent.lines()
        .map(|line| {
            let sent: Value = serde_json::from_str(line).unwrap();
            let content = &sent["message"]["content"];
            content.as_str().map_or_else(
                || content[0]["text"].as_str().unwrap().to_owned(),
                str::to_owned,
            )
        })
        .collect()
}

fn kept(host: &Host, outcome: &str) -> Vec<Value> {
    let mut trail = host.get("/proactive-audit");
    let mut entries = std::mem::take(trail["entries"].as_array_mut().unwrap());
    entries.retain(|entry| entry["outcome"] == outcome);
    entries
}

fn held(place: &Place) -> Vec<Value> {
    let file = std::fs::read(place.root.join("data/proactive-held.json"));
    file.map_or_else(
        |_| Vec::new(),
        |held| serde_json::from_slice(&held).unwrap(),
    )
}

fn judged(place: &Place) -> Vec<String> {
    let prompts = checks(place).into_iter();
    let prompts = prompts.map(|check| check["prompt"].as_str().unwrap().to_owned());
    prompts
        .filter(|prompt| prompt.contains("<since>"))
        .collect()
}

/// The check of an earlier turn comes back while the agent answers the next message: nothing is
/// said and its model asked nothing until that answer is in the chat. Then it is judged with the
/// answer before it, said after it, and told to the agent once, though the Host starts again.
#[test]
fn a_finding_of_an_earlier_turn_waits_for_the_answer_that_is_on_its_way() {
    let place = Place::new("piggyback-race");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    // The Host's other readers of finished turns would start the same stand-in.
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    turn_on(&host);

    std::fs::write(place.root.join("hold"), "").unwrap();
    host.send(&session, "What is here?", "race-1");
    wait_for("the check", || checks(&place).len() == 1);
    std::fs::write(place.root.join("busy"), "").unwrap();
    host.send(&session, "Never mind.", "race-2");
    wait_for("the second turn at work", || prompts(&place).len() == 2);
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("the finding to wait", || {
        kept(&host, "held: the agent is answering").len() == 1
    });
    let waits = held(&place);
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(waits[0]["message"], FOUND);
    assert_eq!(waits[0]["for_agent"], ALONE);
    std::thread::sleep(A_LOOK);
    assert!(taps(&host, &session, "second_thought").is_empty());
    assert!(judged(&place).is_empty(), "{:?}", judged(&place));
    assert_eq!(held(&place), waits);

    std::fs::remove_file(place.root.join("busy")).unwrap();
    wait_a_minute("the finding in the chat", || {
        taps(&host, &session, "second_thought").len() == 1
    });
    let rows = host.turns(&session);
    let answer = rows.iter().rposition(|row| row["text"] == "One file.");
    let tap = rows
        .iter()
        .position(|row| row["proactive"] == "second_thought");
    assert!(answer.unwrap() < tap.unwrap(), "{rows:#?}");
    assert_eq!(rows[tap.unwrap()]["text"], ANEW);
    let asked = judged(&place);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(
        asked[0].contains("held_because=\"the agent was answering a newer message"),
        "{}",
        asked[0]
    );
    assert!(asked[0].contains("User: Never mind."), "{}", asked[0]);
    assert!(asked[0].contains(ALONE), "{}", asked[0]);
    wait_for("the end of its wait", || held(&place).is_empty());

    // Nothing was started for it; the user's next turn is told, after a restart too, and the one
    // after that is not.
    set(&host, &json!({"second_thought_enabled": false}));
    assert_eq!(prompts(&place).len(), 2, "{:#?}", prompts(&place));
    host.kill();
    let host = place.start_in("", &[], &world);
    host.send(&session, "Go on.", "race-3");
    wait_for("the third turn", || prompts(&place).len() == 3);
    wait_for("its end", || host.state(&session) == "done");
    host.send(&session, "Thanks.", "race-4");
    wait_for("the fourth turn", || prompts(&place).len() == 4);
    let sent = prompts(&place);
    let told: Vec<usize> = sent.iter().map(|one| one.matches(BLOCK).count()).collect();
    assert_eq!(told, [0, 0, 1, 0], "{sent:#?}");
    assert!(
        sent[2].contains(ANEW) && sent[2].contains("Go on."),
        "{}",
        sent[2]
    );
    // What was for the agent alone is told with it, as it was worded last, and is in no row.
    assert!(sent[2].contains(ALONE_ANEW), "{}", sent[2]);
    assert!(!sent[2].contains(ALONE), "{}", sent[2]);
    let rows = host.turns(&session);
    assert!(!json!(rows).to_string().contains("/srv/"), "{rows:#?}");
    assert!(rows.iter().any(|row| row["text"] == "Go on."), "{rows:#?}");
}

/// Where the model asks for it, the agent begins a turn at once, is told there what the check said,
/// and is not told again. The chat files that turn as the Host's own, and nothing checks it.
#[test]
fn an_urgent_finding_wakes_the_agent_once_and_is_not_told_again() {
    let place = Place::new("piggyback-urgent");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    // The Host's other readers of finished turns would start the same stand-in.
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    turn_on(&host);
    std::fs::write(place.root.join("urgent"), "").unwrap();
    host.send(&session, "What is here?", "urgent-1");
    wait_for("the turn it wakes the agent for", || {
        prompts(&place).len() == 2
    });
    let woken = prompts(&place).remove(1);
    assert_eq!(woken.matches(BLOCK).count(), 1, "{woken}");
    assert!(woken.contains(FOUND), "{woken}");
    let alone = format!("the user has not seen this:)\n{ALONE}\n");
    assert!(woken.contains(&alone), "{woken}");
    assert!(woken.contains("wants you to act on now"), "{woken}");
    wait_for("the end of that turn", || {
        let rows = host.turns(&session);
        rows.iter().filter(|row| row["text"] == "One file.").count() == 2
    });
    let rows = host.turns(&session);
    let woke = rows
        .iter()
        .find(|row| row["automation_kind"] == "afterthought");
    let woke = woke.unwrap_or_else(|| panic!("{rows:#?}"));
    assert!(!json!(rows).to_string().contains("/srv/"), "{rows:#?}");
    assert_eq!(woke["text"], "Acting on an afterthought", "{woke}");
    assert_eq!(woke["automated"], true, "{woke}");
    // The woken turn may finish before the check that sent it writes its audit entry.
    wait_for("the check's audit entry", || {
        !kept(&host, "spoke").is_empty()
    });
    let spoke = kept(&host, "spoke");
    assert_eq!(spoke.len(), 1, "{spoke:?}");
    let note = spoke[0]["private_note"].as_str().unwrap();
    assert!(
        note.ends_with("(The agent was woken to act on it.)"),
        "{note}"
    );

    std::thread::sleep(Duration::from_secs(4));
    assert_eq!((checks(&place).len(), prompts(&place).len()), (1, 2));
    set(&host, &json!({"second_thought_enabled": false}));
    host.send(&session, "Thanks.", "urgent-2");
    wait_for("the user's next turn", || prompts(&place).len() == 3);
    assert!(
        !prompts(&place)[2].contains(BLOCK),
        "{}",
        prompts(&place)[2]
    );
}
