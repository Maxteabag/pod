//! What the user writes with conversation forks off, to an agent that works on a turn that is not
//! theirs, while its command runs. The agent is on Antigravity over ACP, whose turn takes a message
//! only when its tool gets to it.

use super::*;

const FAKE: &str = include_str!("../../../clarp-shim/tests/fake_acp/agy.py");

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
}

/// The words are given to that turn, and nothing is said to the user until its command has ended.
#[test]
fn with_forks_off_a_message_waits_for_the_hidden_turns_command() {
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
