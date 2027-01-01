//! An agent in its own chat with its owner. To work for an organization takes nothing away from it
//! there: what it publishes, asks, leaves running, plans and looks like, and who helps it.
//!
//! Two agents on one computer go through the same list, each in a turn of its own: one that is the
//! owner's alone, and one that works for an organization. The list (`own_chat.py`) is what their
//! skills have an agent type, run with the programs an installation puts on its path.

use super::*;

/// What is on an agent's path beside Pod's commands. Nothing of systemd is, so that all it leaves
/// running is this test's.
const BESIDE: [&str; 25] = [
    "bash", "cat", "cut", "date", "dirname", "env", "grep", "head", "mkdir", "mktemp", "mv",
    "nohup", "python3", "readlink", "rm", "sed", "seq", "setsid", "sh", "sleep", "tail", "touch",
    "tr", "true", "wc",
];
const SKILLS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../skills");
const PUBLISHES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scripts/clarp-media-publish.py"
);
const LIST: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/host/organizations/own_chat.py"
);

impl Computer {
    /// The folder of the commands of its Host, as an installation makes it.
    fn path(&self) -> PathBuf {
        let tools = self.place.root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        for name in [
            "pod-admin",
            "pod-agent-artifacts",
            "pod-agent-bg",
            "pod-goal",
            "pod-story",
        ] {
            let host = self.place.host.display();
            let runs = format!("#!/bin/sh\nexec \"{host}\" tool {name} \"$@\"\n");
            program(&tools.join(name), &runs);
        }
        let helpers = format!("{SKILLS}/pod-sub-agents/scripts/sub_agent.py");
        let publishes = format!(
            "CLAUDE_PWA_BASE_URL=\"http://$CLARP_HOST_ADDR/tools\"\n\
             CLAUDE_PWA_TOKEN=\"$CLARP_TOOL_TOKEN\"\n\
             export CLAUDE_PWA_BASE_URL CLAUDE_PWA_TOKEN\n\
             exec python3 \"{PUBLISHES}\" \"$@\"\n"
        );
        let helps = format!("exec python3 \"{helpers}\" \"$@\"\n");
        for (name, runs) in [("pod-media-publish", publishes), ("pod-sub-agent", helps)] {
            program(&tools.join(name), &format!("#!/bin/sh\n{runs}"));
        }
        for name in BESIDE {
            let found = on_path(name).unwrap_or_else(|| panic!("the test needs {name}"));
            std::os::unix::fs::symlink(found, tools.join(name)).unwrap();
        }
        tools
    }

    /// Has an agent go through the whole list in one turn.
    fn goes_through_it(&self, session: &str, tools: &std::path::Path) {
        let path = format!("PATH={}", tools.display());
        let python = tools.join("python3");
        let list: &[&str] = &[&path, python.to_str().unwrap(), LIST, SKILLS];
        let order = order(&format!("list-{session}"), &[list]);
        self.host().send(session, &order, &format!("l-{session}"));
    }

    /// What each thing on the list came to: its name, and what was said where it did not work.
    fn went_through(&self, session: &str) -> Vec<(String, Option<String>)> {
        let path = self.seen.join(format!("list-{session}"));
        wait_within("the whole list", Duration::from_secs(600), || path.exists());
        let came = self.came(&format!("list-{session}")).remove(0);
        let did = came.out.as_array().cloned();
        let did = did.unwrap_or_else(|| panic!("{session}: {came:?}"));
        did.iter()
            .map(|it| {
                let said = (it[1] != true).then(|| it[2].as_str().unwrap().to_owned());
                (it[0].as_str().unwrap().to_owned(), said)
            })
            .collect()
    }
}

#[test]
fn an_agent_has_all_of_its_own_chat_wherever_it_works() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("own-chat");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    alice.agent("agent-own", None);
    alice.agent("agent-alice", Some(ALPHA));
    let tools = alice.path();

    let both = ["agent-own", "agent-alice"];
    for session in both {
        // Its tool has a conversation with it from its first turn on, and only then a goal can go
        // on by itself.
        let host = alice.host();
        host.send(session, "Hello.", &format!("first-{session}"));
        wait_for("its first answer", || host.state(session) == "done");
    }
    for session in both {
        alice.goes_through_it(session, &tools);
    }
    let [own, works] = both.map(|session| alice.went_through(session));
    let failed = |did: &[(String, Option<String>)]| -> Vec<(String, String)> {
        let failed = did
            .iter()
            .filter_map(|(what, said)| said.clone().map(|it| (what.clone(), it)));
        failed.collect()
    };
    assert_eq!(
        (failed(&own), failed(&works)),
        (Vec::new(), Vec::new()),
        "what did not work for the owner's own agent, and for the one of an organization"
    );
    assert_eq!(own, works);

    // What each wrote to itself came to it in a turn of its own.
    for session in both {
        wait_for("its own words", || {
            let turns = alice.given("turns");
            turns.iter().any(|turn| {
                let asked = turn["asked"].as_str().unwrap();
                turn["session"] == session && asked.contains("Go on with the plan.")
            })
        });
    }
}
