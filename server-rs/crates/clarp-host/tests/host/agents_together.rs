//! The messages of several agents that wait for a busy agent start it once: one prompt under
//! their senders' names, one answer, every message over, and nothing told again by a restart.
//! An agent whose words have readers of its own shares no prompt with the others.

use super::bound_privacy::{agent_id, bound_agent, own_home};
use super::*;

const HELD: &str = "hold";

fn start(place: &Place, grok: &std::path::Path) -> Host {
    place.start_in("", &[], &[("CLARP_GROK_PROGRAM", grok.to_str().unwrap())])
}

/// A Host whose agent works on the user's first message until it is let go.
fn a_busy_lead(place: &Place) -> (Host, PathBuf, String) {
    let grok = place.root.join("grok");
    program(&grok, include_str!("../fixtures/grok-queued.py"));
    let host = start(place, &grok);
    let made = host.post("/agents", json!({"name": "Lead", "backend": "grok"}));
    let lead = made["session"].as_str().unwrap().to_string();
    host.send(&lead, HELD, "m1");
    wait_for("the first turn to run", || {
        place.root.join("holding").exists()
    });
    (host, grok, lead)
}

fn reports(host: &Host, lead: &str, from: &str, id: &str, text: &str) {
    let sent = host.post(
        "/send",
        json!({"session": lead, "text": text, "client_msg_id": id, "origin": "agent",
               "sender": agent_id(host, from)}),
    );
    assert_eq!(sent["queued"], true, "{sent}");
}

fn prompts(place: &Place) -> Vec<String> {
    std::fs::read_to_string(place.root.join("prompts"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn rests(host: &Host, lead: &str) -> bool {
    host.state(lead) == "done"
        && host.get(&format!("/turn-queue?session={lead}"))["items"] == json!([])
}

fn let_go(place: &Place, host: &Host, lead: &str, prompted: usize) {
    std::fs::write(place.root.join("release"), "").unwrap();
    wait_for("every message to be answered", || {
        prompts(place).len() >= prompted && rests(host, lead)
    });
}

#[test]
fn three_helpers_reports_start_a_busy_agent_once_and_a_restart_tells_none_again() {
    let place = Place::new("agents-together");
    let (host, grok, lead) = a_busy_lead(&place);
    let heard = host.listen();
    let helpers = ["Ivy", "Oak", "Moss"].map(|name| (name, host.new_agent(name)));
    for (at, (name, session)) in helpers.iter().enumerate() {
        reports(
            &host,
            &lead,
            session,
            &format!("r{at}"),
            &format!("{name} reports"),
        );
    }
    let_go(&place, &host, &lead, 2);

    let all = prompts(&place);
    assert_eq!(all.len(), 2, "one launch for the three: {all:?}");
    let from: Vec<(String, String)> = helpers
        .iter()
        .map(|(name, session)| (format!("{name} ({session})"), format!("{name} reports")))
        .collect();
    let told: Vec<(String, &str)> = from
        .iter()
        .map(|(from, text)| (from.clone(), text.as_str()))
        .collect();
    let told = clarp_kernel::told::together_from_agents(&told);
    assert!(all[1].contains(&told), "{all:?}");
    wait_for("the queue to tell each started", || {
        ["r0", "r1", "r2"].iter().all(|id| {
            heard.lock().unwrap().iter().any(|event| {
                event["type"] == "queue-updated"
                    && event["client_msg_id"] == *id
                    && event["queue_started"] == true
            })
        })
    });

    // Each is a row for the agents, of its own sender, and names the turn that answers it.
    let log = host.get(&format!("/log?session={lead}&limit=100&coordination=show"));
    let rows = log["turns"].as_array().unwrap().clone();
    let row = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap().clone();
    for (at, (_, session)) in helpers.iter().enumerate() {
        let row = row(&format!("u-r{at}"));
        assert_eq!(row["sender_agent_id"], agent_id(&host, session), "{row}");
        assert_eq!(row["audience"], "agents", "{row}");
        if at > 0 {
            assert_eq!(row["read_into"]["at"], "start", "{row}");
        }
    }

    // The one answer stands in the conversation of each pair.
    let lead_id = agent_id(&host, &lead);
    for (name, session) in &helpers {
        let id = agent_id(&host, session);
        let (low, high) = if id < lead_id {
            (&id, &lead_id)
        } else {
            (&lead_id, &id)
        };
        let pair = host.get(&format!("/log?session=pair:{low}:{high}&limit=100"));
        let said: Vec<(&str, &str)> = pair["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["role"].as_str().unwrap(), row["text"].as_str().unwrap()))
            .collect();
        let report = format!("{name} reports");
        assert_eq!(
            said,
            [("user", report.as_str()), ("assistant", "grok answer 2")],
            "{pair}"
        );
        assert_eq!(pair["turns"][1]["reply_to_agent_id"], id, "{pair}");
    }

    // A Host that starts again has nothing left to deliver: the next prompt is the next message.
    host.kill();
    let host = start(&place, &grok);
    host.send(&lead, "after the restart", "m2");
    wait_for("the next message to be answered", || {
        prompts(&place).len() >= 3 && rests(&host, &lead)
    });
    let all = prompts(&place);
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all[2].contains("after the restart"), "{all:?}");
    assert!(!all[2].contains("reports"), "{all:?}");
}

#[test]
fn the_users_words_and_an_agent_with_readers_of_its_own_share_no_prompt() {
    let place = Place::new("agents-apart");
    let (host, _, lead) = a_busy_lead(&place);
    let (ivy, oak, moss) = (
        host.new_agent("Ivy"),
        host.new_agent("Oak"),
        host.new_agent("Moss"),
    );
    let ada = bound_agent(&host, "Ada", &own_home(&place, "bound-home"));
    reports(&host, &lead, &ivy, "r1", "ivy reports");
    reports(&host, &lead, &ada, "r2", "ada reports");
    reports(&host, &lead, &oak, "r3", "oak reports");
    host.send(&lead, "the owner asks", "m2");
    reports(&host, &lead, &moss, "r4", "moss reports");
    let_go(&place, &host, &lead, 5);

    // The owner's first; then Ivy, the bound Ada, and the two behind her together.
    let all = prompts(&place);
    assert_eq!(all.len(), 5, "{all:?}");
    let batched = |prompt: &String| prompt.contains("<clarp-queued-messages>");
    assert_eq!(
        all.iter().map(batched).collect::<Vec<_>>(),
        [false, false, false, false, true],
        "{all:?}"
    );
    assert!(all[1].contains("the owner asks"), "{all:?}");
    assert!(all[2].ends_with("ivy reports"), "{all:?}");
    assert!(
        all[3].contains("Ada") || all[3].contains("ada reports"),
        "{all:?}"
    );
    assert!(
        all[4].contains("oak reports") && all[4].contains("moss reports"),
        "{all:?}"
    );
    assert!(
        !all[4].contains("Ada") && !all[4].contains("ada reports"),
        "{all:?}"
    );
}
