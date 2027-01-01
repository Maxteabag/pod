//! `POST /agents/{session}/warm` (contract 347): an app says that its user began to write, and
//! the agent's lane is there when the message comes. No word of the draft is taken, no model is
//! asked, no other lane leaves, and the message runs in the process that was started for it.

use super::*;
use super::{agy_acp, claude_chat_lane as claude, codex_chat_lane as codex};
use super::{muse_chat_lane as muse, opencode_chat_lane as opencode};
use std::path::{Path, PathBuf};

fn warm(host: &Host, session: &str) -> Value {
    let (status, said) = host.ask("POST", &format!("/agents/{session}/warm"), None);
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["ok"], true, "{said}");
    said
}

/// Asks, and expects a start.
fn warms(host: &Host, session: &str) {
    assert_eq!(warm(host, session), json!({"ok": true, "warming": true}));
}

/// Asks, and expects nothing to start, for `reason`.
fn stays(host: &Host, session: &str, reason: &str) {
    assert_eq!(
        warm(host, session),
        json!({"ok": true, "warming": false, "reason": reason})
    );
}

/// The socket of the agent's lane.
fn socket(host: &Host, place: &Place, session: &str, tool: &str) -> PathBuf {
    let all = host.get("/agents/snapshot");
    let agent = all["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["session"] == session)
        .unwrap();
    let id = agent["agent_id"].as_str().unwrap();
    place.root.join("run").join(format!("{id}-{tool}.sock"))
}

/// The lane leaves, as one does whose idle time is over, and its owner lets go.
fn leaves(socket: &Path) {
    claude::lane_said(socket, "retire");
    wait_for("the lane to leave", || {
        !socket.exists()
            && std::fs::File::open(clarp_shim::lane::owner_lock(socket))
                .is_ok_and(|lock| lock.try_lock_shared().is_ok())
    });
}

fn idle(socket: &Path) -> bool {
    claude::lane_said(socket, "inspect").is_some_and(|said| said["state"]["available"] == true)
}

#[test]
fn a_lane_warmed_while_the_user_writes_takes_the_message_and_no_word_of_the_draft() {
    let kept = claude::Switched::new("warm-claude");
    let (place, host) = (&kept.place, &kept.host);
    let lane = socket(host, place, "seat", "cll");
    stays(host, "seat", "already_warm");
    leaves(&lane);
    let cold = kept.cold();

    // A draft is refused, and is nowhere afterwards.
    let draft = json!({"text": "a-secret-half-thought"});
    let (status, said) = host.ask("POST", "/agents/seat/warm", Some(&draft));
    assert_eq!((status, &said["error"]), (400, &json!("body_not_allowed")));
    assert_eq!(claude::noted(place, "launches").lines().count(), 1);

    warms(host, "seat");
    wait_for("the lane to be there", || idle(&lane));
    // The Host hears of that a moment after the lane answers.
    wait_for("the Host to know it", || {
        warm(host, "seat")["reason"] == "already_warm"
    });
    // The lane answers a moment before its Claude Code has noted its start.
    wait_for("Claude Code to resume the conversation", || {
        claude::noted(place, "launches") == "--session-id turn=absent\n--resume turn=absent\n"
    });
    assert_eq!(claude::noted(place, "turns"), "ask-one\n", "nobody asked");
    assert_eq!(host.state("seat"), "done", "no turn was opened");

    claude::asked(host, "seat", "ask-two");
    assert_eq!(claude::noted(place, "launches").lines().count(), 2);
    assert_eq!(kept.cold(), cold);
    assert!(!holds(&place.root, b"a-secret-half-thought"));
    assert!(!host.heard.lock().unwrap().contains("half-thought"));
}

/// Whether a file under `root` holds `words`.
fn holds(root: &Path, words: &[u8]) -> bool {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => holds(&path, words),
                Ok(kind) if kind.is_file() => std::fs::read(&path)
                    .is_ok_and(|held| held.windows(words.len()).any(|part| part == words)),
                _ => false,
            }
        })
}

#[test]
fn nothing_is_warmed_for_an_agent_that_works_is_new_or_has_no_lane_nor_for_an_agent() {
    let kept = claude::Switched::new("warm-refused");
    let (place, host) = (&kept.place, &kept.host);
    host.post(
        "/agents",
        json!({"name": "Fresh", "session": "fresh", "backend": "claude"}),
    );
    stays(host, "fresh", "no_session");
    let scripted = host.new_agent("Scripted");
    stays(host, &scripted, "lane_off");

    host.send("seat", "hold-two", "two");
    wait_for("the turn to run", || {
        place.root.join("holding-two").exists()
    });
    stays(host, "seat", "busy");
    std::fs::write(place.root.join("release-two"), "").unwrap();
    wait_for("the turn to end", || host.state("seat") == "done");

    leaves(&socket(host, place, "seat", "cll"));
    host.post("/lane-settings", json!({"claude_chat_lane": false}));
    stays(host, "seat", "lane_off");
    assert_eq!(claude::noted(place, "launches").lines().count(), 1);

    let (status, _) = host.ask("POST", "/agents/nobody/warm", None);
    assert_eq!(status, 404);
}

#[test]
fn an_agents_own_request_warms_nothing() {
    let place = Place::new("warm-by-an-agent");
    let host = place.start_in("the-owners-token", &[], &[]);
    let session = host.new_agent("Ada");
    let tools = clarp_host::tool_token("the-owners-token");
    let (status, said) = host.ask_as(&tools, "POST", &format!("/agents/{session}/warm"), None);
    assert_eq!((status, &said["error"]), (403, &json!("owner_only")));
}

#[test]
fn a_warmed_codex_lane_loads_its_thread_once_and_a_message_meanwhile_waits_for_it() {
    let (place, world) = codex::lane_place("warm-codex", "codex_lane_idle_minutes = 5\n");
    let _lanes = codex::Lanes(place.root.clone());
    let host = codex::start_lane_host(&place, &world);
    let lane = codex::lane_agent(&host, &place, "coder");
    codex::asked(&host, "coder", "ask-one");
    let threads = || codex::noted(&place, "threads").lines().count();
    let launches = || codex::noted(&place, "launches").lines().count();
    leaves(&lane);

    // The thread is loaded before there is a message, and not again with it.
    warms(&host, "coder");
    wait_for("the thread to be loaded", || threads() == 2);
    assert!(
        codex::noted(&place, "threads")
            .lines()
            .last()
            .unwrap()
            .starts_with("resume ")
    );
    assert_eq!(codex::noted(&place, "turns"), "ask-one\n");
    codex::asked(&host, "coder", "ask-two");
    assert_eq!((launches(), threads()), (2, 2));
    leaves(&lane);

    // A message sent while the lane starts waits for that lane.
    std::fs::write(place.root.join("slow-start"), "").unwrap();
    warms(&host, "coder");
    wait_for("the lane's Codex to start", || launches() == 3);
    stays(&host, "coder", "starting");
    codex::asked(&host, "coder", "ask-three");
    assert_eq!((launches(), threads()), (3, 3));
    leaves(&lane);

    // A stop takes the message back that waits, and the lane is there for the next.
    warms(&host, "coder");
    wait_for("the lane's Codex to start", || launches() == 4);
    host.send("coder", "ask-never", "never");
    wait_for("the turn to wait", || host.state("coder") == "thinking");
    host.post("/stop", json!({"session": "coder"}));
    wait_for("the stop", || host.state("coder") == "interrupted");
    codex::asked(&host, "coder", "ask-four");
    assert_eq!(launches(), 4);
    assert_eq!(
        codex::noted(&place, "turns"),
        "ask-one\nask-two\nask-three\nask-four\n"
    );
}

#[test]
fn no_other_lane_leaves_for_a_warmed_one() {
    // As `a_lane_beyond_the_cap_retires_the_one_idle_longest`: two lanes fit, a third does not.
    let (place, world) = codex::lane_place(
        "warm-codex-cap",
        "codex_lane_idle_minutes = 5\nlane_limits = \"fixed\"\nlane_memory_mb = 370\n",
    );
    std::fs::write(place.root.join("weight-mb"), "50").unwrap();
    let _lanes = codex::Lanes(place.root.clone());
    let host = codex::start_lane_host(&place, &world);
    let [a, b, c] = ["cap-a", "cap-b", "cap-c"].map(|name| {
        let lane = codex::lane_agent(&host, &place, name);
        codex::asked(&host, name, &format!("ask-{}", &name[4..]));
        lane
    });
    wait_for("a's lane to leave", || !codex::lane_lives(&a));
    assert!(warm(&host, "cap-a")["ok"] == true);
    // The ask is over when another one is taken as a new one.
    wait_for("the look for a place to end", || {
        warm(&host, "cap-a")["reason"] != "starting"
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(!codex::lane_lives(&a));
    assert!(codex::lane_lives(&b) && codex::lane_lives(&c));
    assert_eq!(codex::noted(&place, "launches").lines().count(), 3);

    // Its message makes the room, as ever.
    codex::asked(&host, "cap-a", "ask-again");
    assert!(codex::lane_lives(&a));
}

#[test]
fn a_warmed_muse_lane_takes_the_session_before_its_message() {
    let place = Place::new("warm-muse");
    let _lanes = muse::Lanes(place.root.clone());
    let program_path = place.root.join("muse");
    program(&program_path, muse::MUSE);
    let config = place.root.join("config");
    std::fs::create_dir_all(config.join("clarp-host")).unwrap();
    std::fs::write(
        config.join("clarp-host/config.toml"),
        "muse_chat_lane = true\n",
    )
    .unwrap();
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_MUSE_PROGRAM", program_path.to_str().unwrap()),
            ("XDG_CONFIG_HOME", config.to_str().unwrap()),
        ],
    );
    host.post(
        "/agents",
        json!({"name": "Muse", "session": "muser", "backend": "muse"}),
    );
    host.send("muser", "ask-one", "one");
    muse::answered(&host, "muser", "exec-ask-one");
    let resumed = || muse::noted(&place, "resumed").lines().count();
    wait_for("the lane to take the session", || resumed() == 1);
    let lane = socket(&host, &place, "muser", "mus");
    wait_for("the lane to be idle", || idle(&lane));
    leaves(&lane);

    warms(&host, "muser");
    wait_for("the lane to take the session", || resumed() == 2);
    assert_eq!(muse::noted(&place, "turns"), "");
    wait_for("the lane to be idle", || idle(&lane));
    host.send("muser", "ask-two", "two");
    muse::answered(&host, "muser", "lane-ask-two");
    assert_eq!(muse::launched(&place), [("exec", 1), ("serve", 2)]);
}

#[test]
fn a_warmed_opencode_lane_takes_the_next_message() {
    let world = opencode::world("warm-opencode", "codex_lane_idle_minutes = 5\n");
    let _lanes = opencode::Lanes(world.place.root.clone());
    let host = world.host();
    let lane = world.agent(&host, "open", "opencode");
    opencode::asked(&host, "open", "ask-one");
    opencode::asked(&host, "open", "ask-two");
    opencode::lane_ready(&lane);
    leaves(&lane);

    warms(&host, "open");
    opencode::lane_ready(&lane);
    assert_eq!(world.servers().len(), 2, "no turn was asked");
    let launches = world.lines("starts").len();
    opencode::asked(&host, "open", "ask-three");
    assert_eq!(world.lines("starts").len(), launches);
}

#[test]
fn a_warmed_antigravity_lane_has_opened_the_conversation_without_a_prompt() {
    let place = Place::new("warm-agy");
    let agy = place.root.join("agy");
    program(&agy, agy_acp::FAKE);
    let config = place.root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "agy_acp_chat_lane_agents = [\"keep\"]\ncodex_lane_idle_minutes = 5\n",
    )
    .unwrap();
    let host = place.start_in(
        "",
        &["--config", config.to_str().unwrap()],
        &[
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
        ],
    );
    let count = |method: &str| agy_acp::asked(&place, method).len();
    for name in ["keep", "other"] {
        host.post(
            "/agents",
            json!({"name": name, "session": name, "backend": "agy-acp"}),
        );
        host.send(name, "hello", &format!("{name}-1"));
        wait_for("the answer", || host.state(name) == "done");
    }
    stays(&host, "other", "lane_off");
    let lane = socket(&host, &place, "keep", "agy");
    leaves(&lane);
    let (started, resumed) = (count("initialize"), count("session/resume"));
    // What that turn left running, a detached job for one, still shows by this whose it is.
    let shown = || {
        let name = lane.file_name().unwrap().to_str().unwrap();
        let file = lane.with_file_name(name.replace("-agy.sock", "-turn.token"));
        std::fs::read_to_string(file).unwrap()
    };
    let first = shown();
    assert!(first.starts_with("1."), "{first}");

    warms(&host, "keep");
    wait_for("the conversation to be opened", || {
        count("session/resume") == resumed + 1 && idle(&lane)
    });
    wait_for("the start to be over", || {
        warm(&host, "keep")["reason"] == "already_warm"
    });
    assert_eq!(count("session/prompt"), 2, "nothing was asked");
    assert_eq!(shown(), first, "no turn came with the start");

    host.send("keep", "hello again", "keep-2");
    wait_for("the answer", || {
        count("session/prompt") == 3 && host.state("keep") == "done"
    });
    let second = shown();
    assert!(second.starts_with("1.") && second != first, "{second}");
    assert_eq!(
        (count("initialize"), count("session/resume")),
        (started + 1, resumed + 1),
        "the message ran on the lane as it was opened"
    );
    let left = std::fs::read_dir(place.root.join("run")).unwrap().flatten();
    assert!(
        !left
            .into_iter()
            .any(|file| file.file_name().to_string_lossy().starts_with("agy-ahead-")),
        "the order of the opening is gone"
    );
}
