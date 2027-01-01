//! An agent's row carries the agent's schedules, as `GET /agent-schedules` has them but for the
//! length of their prompts, and every change of one is told to the open apps.

use super::bound_privacy::{agent_id, bound_agent, first_turn_token, own_home, read_as};
use super::*;

const TOKEN: &str = "scheduled-rows-owner-token";
/// A day far off: nothing here is ever due.
const FAR: &str = "0 0 1 1 *";

fn schedules_in(snapshot: &Value, session: &str) -> Value {
    let mut rows = snapshot["agents"].as_array().unwrap().iter();
    let row = rows.find(|row| row["session"] == session).unwrap();
    row["schedules"].clone()
}

/// What the agent's row says of its schedules, in each of the lists it stands in and alone.
fn shown(host: &Host, session: &str) -> Value {
    let alone = host.get(&format!("/agents/{session}"))["schedules"].clone();
    for list in ["/agents/snapshot", "/agents/snapshot?include_archived=0"] {
        assert_eq!(schedules_in(&host.get(list), session), alone, "{list}");
    }
    alone
}

fn listed(host: &Host, session: &str) -> Value {
    host.get(&format!("/agent-schedules?session={session}"))["schedules"].clone()
}

fn made(host: &Host, session: &str, name: &str, prompt: &str) -> String {
    let asked = json!({
        "session": session, "name": name, "cron_expression": FAR, "prompt": prompt,
    });
    let (status, made) = host.ask("POST", "/agent-schedules", Some(&asked));
    assert_eq!(status, 201, "{made}");
    made["schedule"]["schedule_id"].as_str().unwrap().to_owned()
}

/// How often the open apps were told that this agent's schedules are others.
fn told(heard: &Arc<Mutex<Vec<Value>>>, session: &str) -> usize {
    let heard = heard.lock().unwrap();
    let of_it = heard.iter().filter(|event| {
        event["type"] == "agent-roster"
            && event["kind"] == "schedules-changed"
            && event["session"] == session
    });
    of_it.count()
}

#[test]
fn an_agents_row_has_its_schedules_and_every_change_of_them() {
    let place = Place::new("scheduled-rows");
    let host = place.start_with_token(TOKEN);
    let [ada, ben] = ["Ada", "Ben"].map(|name| host.new_agent(name));
    let heard = host.listen_at(&format!("/events?token={TOKEN}"));
    assert_eq!(shown(&host, &ada), json!([]));

    // Made: it is in the row whole, and in nobody else's.
    let id = made(&host, &ada, "Morning", "Say good morning.");
    let row = shown(&host, &ada);
    assert_eq!(row[0]["schedule_id"], json!(id), "{row}");
    assert_eq!(row[0]["enabled"], true, "{row}");
    assert_eq!(row, listed(&host, &ada));
    assert_eq!(shown(&host, &ben), json!([]));
    wait_for("the apps to hear of the new one", || {
        told(&heard, &ada) == 1
    });

    // Turned off as the apps do it.
    let off = json!({ "schedule_id": id, "enabled": false });
    host.post("/agent-schedules/toggle", off);
    let row = shown(&host, &ada);
    assert_eq!(row[0]["enabled"], false, "{row}");
    assert_eq!(row[0]["next_run_at"], Value::Null, "{row}");
    assert_eq!(row, listed(&host, &ada));
    wait_for("the apps to hear that it is off", || {
        told(&heard, &ada) == 2
    });

    // Changed in its words, and there after the Host was killed.
    let path = format!("/schedules/{id}");
    let (status, said) = host.ask("PATCH", &path, Some(&json!({ "name": "Evening" })));
    assert_eq!(status, 200, "{said}");
    let row = shown(&host, &ada);
    assert_eq!(row[0]["name"], "Evening", "{row}");
    wait_for("the apps to hear of its name", || told(&heard, &ada) == 3);
    assert_eq!(told(&heard, &ben), 0);
    host.kill();
    let host = place.start_with_token(TOKEN);
    assert_eq!(shown(&host, &ada), row);

    // Put away, an agent's row has none; taken back, it has them again.
    let away = |archived: bool| {
        host.post(
            "/agent-archive",
            json!({ "session": ada, "archived": archived }),
        );
        schedules_in(&host.get("/agents/snapshot"), &ada)
    };
    assert_eq!(away(true), Value::Null);
    assert_eq!(away(false), row);

    // Removed, it is gone.
    let heard = host.listen_at(&format!("/events?token={TOKEN}"));
    let before = told(&heard, &ada);
    host.post("/agent-schedules/delete", json!({ "schedule_id": id }));
    assert_eq!(shown(&host, &ada), json!([]));
    wait_for("the apps to hear that it is gone", || {
        told(&heard, &ada) > before
    });
}

#[test]
fn a_long_prompt_is_cut_in_the_row_and_whole_where_the_schedules_are_read() {
    let place = Place::new("scheduled-rows-long");
    let host = place.start_with_token(TOKEN);
    let ada = host.new_agent("Ada");
    let size = || host.get(&format!("/agents/{ada}")).to_string().len();
    let without = size();
    let long = "å".repeat(20_000);
    for n in 0..10 {
        made(&host, &ada, &format!("Task {n}"), &long);
    }
    let row = shown(&host, &ada);
    assert_eq!(row.as_array().unwrap().len(), 10, "{row}");
    for schedule in row.as_array().unwrap() {
        assert_eq!(schedule["prompt"], format!("{}…", "å".repeat(400)));
    }
    // Ten of them, 40 kB of prompt each, are about 11 kB of the row.
    let grown = size() - without;
    assert!((10_000..13_000).contains(&grown), "{grown}");
    let whole = listed(&host, &ada);
    assert_eq!(whole.as_array().unwrap().len(), 10, "{}", whole[0]["name"]);
    for schedule in whole.as_array().unwrap() {
        assert_eq!(schedule["prompt"], long);
    }

    // A device with limited access is refused the schedules, and its rows have none.
    let (limited, _) = pair(&host, "Phone", "limited");
    assert_eq!(
        host.ask_as(&limited, "GET", "/agent-schedules", None).0,
        403
    );
    let (status, seen) = host.ask_as(&limited, "GET", "/agents/snapshot", None);
    assert_eq!(status, 200, "{seen}");
    assert_eq!(schedules_in(&seen, &ada), json!([]));
}

#[test]
fn a_private_agents_schedules_are_read_in_its_row_as_where_they_are_listed() {
    const WORDS: &str = "canary-scheduled-4471";
    let place = Place::new("scheduled-rows-private");
    let codex = place.root.join("codex");
    program(&codex, bound_privacy::CODEX);
    let host = place.start_in(
        TOKEN,
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let ada = bound_agent(&host, "Ada", &own_home(&place, "home-a"));
    let ben = host.new_agent("Ben");
    host.send(&ben, "hello", "u-1");
    wait_for("Ben's first turn", || host.state(&ben) == "done");
    made(&host, &ada, &format!("{WORDS} name"), WORDS);

    let turn = first_turn_token(&place, &agent_id(&host, &ben));
    let as_ben = [("X-Clarp-Turn", turn.as_str())];
    let read = |path: &str| {
        let (status, said) = read_as(&host, &as_ben, path);
        assert_eq!(status, 200, "{said}");
        assert!(!said.to_string().contains(WORDS), "{path}: {said}");
        said
    };
    let mut listed = read("/agent-schedules")["schedules"].clone();
    for schedule in listed.as_array_mut().unwrap() {
        let schedule = schedule.as_object_mut().unwrap();
        // In the row it is said once, of the row.
        assert_eq!(schedule.remove("words_withheld"), Some(json!(true)));
    }
    let row = read(&format!("/agents/{ada}"));
    assert_eq!(row["words_withheld"], true, "{row}");
    assert_eq!(row["schedules"], listed);
    assert_eq!(schedules_in(&read("/agents/snapshot"), &ada), listed);
    // The owner reads them.
    assert_eq!(shown(&host, &ada)[0]["prompt"], WORDS);
}
