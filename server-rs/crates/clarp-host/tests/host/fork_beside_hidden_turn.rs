//! The user writes to an agent that works on a turn that is not theirs (another agent's report, a
//! scheduled check) while its command runs. With `[conversation_forks] own_turns = false` a fork
//! answers them at once beside that turn, and what they write during a turn of their own still
//! goes into it. The agent is on Antigravity over ACP, whose turn takes a message only when its
//! tool gets to it: steered in, the user would wait for the command with no word.

use super::*;

const FAKE: &str = include_str!("../../../clarp-shim/tests/fake_acp/agy.py");
const OWN_TURNS_OFF: &str = "[conversation_forks]\nenabled = true\nown_turns = false\n";

struct Scene {
    place: Place,
    host: Host,
}

/// Lets the stand-in's command end however the test ends.
impl Drop for Scene {
    fn drop(&mut self) {
        for name in ["release-busy", "taken-tool", "release-tool"] {
            let _ = std::fs::write(self.place.root.join(name), "");
        }
    }
}

impl Scene {
    fn new(name: &str, config: &str) -> Self {
        let place = Place::new(name);
        let agy = place.root.join("agy");
        program(&agy, FAKE);
        std::fs::write(place.root.join("scenario"), "steer").unwrap();
        let settings = place.root.join("config");
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::write(settings.join("config.toml"), config).unwrap();
        let host = place.start_in(
            "",
            &["--config", settings.to_str().unwrap()],
            &[
                ("HOME", place.root.to_str().unwrap()),
                ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
            ],
        );
        host.post(
            "/agents",
            json!({"name": "Oak", "session": "oak", "backend": "agy-acp"}),
        );
        host.post(
            "/agent-chat-view",
            json!({"session": "oak", "chat_view": "conversation"}),
        );
        Self { place, host }
    }

    fn mark(&self, name: &str) {
        std::fs::write(self.place.root.join(name), "").unwrap();
    }

    /// A turn that began with `send` has its command running.
    fn at_work(&self, send: Value, working: &str) {
        self.host.post("/send", send);
        wait_for(working, || self.place.root.join(working).exists());
        wait_for("the command to show", || self.host.state("oak") == "tool");
    }

    /// The user's send, as the apps make it.
    fn user(&self, text: &str) -> Value {
        self.host.post(
            "/send",
            json!({"session": "oak", "text": text, "client_msg_id": text, "while_busy": "steer"}),
        )
    }

    fn answered(&self, answer: &str) {
        wait_for(answer, || {
            self.host
                .conversation("oak")
                .iter()
                .any(|(role, text)| role == "assistant" && text == answer)
        });
    }

    /// The prompts Antigravity was sent, over every process of the agent, in order.
    fn prompts(&self) -> Vec<String> {
        std::fs::read_to_string(self.place.root.join("acp.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|message| message["method"] == "session/prompt")
            .map(|message| message["params"]["prompt"].to_string())
            .collect()
    }
}

#[test]
fn the_user_is_answered_at_once_beside_a_turn_they_cannot_see() {
    for (name, send) in [
        (
            "fork-beside-report",
            json!({"session": "oak", "text": "case-busy", "client_msg_id": "work",
                   "sender": "remote-helper", "origin": "user"}),
        ),
        (
            "fork-beside-schedule",
            json!({"session": "oak", "text": "case-busy", "client_msg_id": "work",
                   "origin": "automation"}),
        ),
    ] {
        let scene = Scene::new(name, OWN_TURNS_OFF);
        scene.at_work(send, "working-busy");

        // Each message is answered while the command goes on: nothing lets it end yet.
        for ask in ["ask-one", "ask-two"] {
            let sent = scene.user(ask);
            assert!(sent.get("fallback").is_none(), "{name}: {sent:#}");
            scene.answered(&format!("fork-{ask}"));
        }
        assert!(!scene.place.root.join("release-busy").exists());
        let rows = scene.host.conversation("oak");
        assert!(
            rows.iter().all(|(_, text)| text != "after-busy"),
            "{name}: {rows:?}"
        );
        // The hidden turn was neither cut nor given the words: it had its own prompt alone.
        let prompts = scene.prompts();
        assert_eq!(prompts.len(), 3, "{name}: {prompts:#?}");
        assert!(
            prompts[1..]
                .iter()
                .all(|prompt| prompt.contains("You are a short-lived fork")),
            "{name}: {prompts:#?}"
        );

        // The agent's next turn is told what its fork was asked and answered.
        scene.mark("release-busy");
        wait_for("the agent to finish", || scene.host.state("oak") == "done");
        scene.user("add-next");
        scene.answered("separate-add-next");
        let prompts = scene.prompts();
        let next = prompts.last().unwrap();
        for told in ["ask-one", "fork-ask-one", "ask-two", "fork-ask-two"] {
            assert!(next.contains(told), "{name}: {told} in {next}");
        }
    }
}

/// What `enabled = false` means for the same send, and why `own_turns` is a setting of its own:
/// no fork answers beside the hidden turn either. The words are given to that turn, and nothing
/// is said to the user until its command has ended.
#[test]
fn with_forks_off_the_same_message_waits_for_the_hidden_turns_command() {
    let scene = Scene::new("forks-off-waits", "[conversation_forks]\nenabled = false\n");
    scene.at_work(
        json!({"session": "oak", "text": "case-busy", "client_msg_id": "work",
               "origin": "automation"}),
        "working-busy",
    );
    let sent = scene.user("add-hello");
    assert_eq!(sent["while_busy"], "steer", "{sent:#}");
    wait_for("the words given to the hidden turn", || {
        scene.host.get("/turn-queue?session=oak")["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "add-hello" && item["status"] == "started")
    });
    assert_eq!(scene.host.state("oak"), "tool");
    let said = |scene: &Scene| {
        let rows = scene.host.conversation("oak");
        // A tool's row is the assistant's too, with no words.
        rows.iter()
            .any(|(role, text)| role == "assistant" && !text.is_empty())
    };
    assert!(!said(&scene), "{:?}", scene.host.conversation("oak"));
    scene.mark("release-busy");
    // The one reply of the turn holds both answers.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let rows = scene.host.conversation("oak");
        if rows
            .iter()
            .any(|(_, text)| text.contains("separate-add-hello"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "never answered: {rows:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A fork is read-only: a correction of the work under way has to reach the turn that does it.
#[test]
fn what_the_user_writes_during_their_own_turn_goes_into_it() {
    let scene = Scene::new("own-turn-steers", OWN_TURNS_OFF);
    scene.at_work(
        json!({"session": "oak", "text": "case-tool", "client_msg_id": "work"}),
        "working-tool",
    );
    let sent = scene.user("add-correction");
    assert_eq!(sent["while_busy"], "steer", "{sent:#}");
    wait_for("the words in the running turn", || {
        scene.place.root.join("received-add-correction").exists()
    });
    scene.mark("taken-tool");
    scene.mark("release-tool");
    scene.answered("after-tool");
    wait_for("the agent to finish", || scene.host.state("oak") == "done");
    let prompts = scene.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:#?}");
    assert!(!prompts[1].contains("short-lived fork"), "{prompts:#?}");
}

#[test]
fn the_host_says_that_it_reads_the_setting_and_the_agent_still_forks() {
    let scene = Scene::new("own-turns-told", OWN_TURNS_OFF);
    let info = scene.host.get("/server-info");
    assert_eq!(
        info["contract"]["features"]["conversation_fork_own_turns"],
        322
    );
    let agents = scene.host.get("/agents/snapshot");
    let agents = agents["agents"].as_array().unwrap();
    let oak = agents.iter().find(|row| row["session"] == "oak").unwrap();
    assert_eq!(oak["conversation_fork"], true, "{oak:#}");
}
