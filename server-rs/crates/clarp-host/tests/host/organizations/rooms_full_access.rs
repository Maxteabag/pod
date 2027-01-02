//! End-to-end safety and lifecycle tests for `room_full_access`:
//! 1. When the owner writes into a running steerable full-access turn, nothing answering the owner
//!    is posted to the organization room, and the owner gets a quiet note.
//! 2. When the owner writes during a non-steerable full-access turn, the turn makes way for the
//!    owner, nothing is posted to the room, and the owner gets a quiet note.
//! 3. When the agent is busy and a teammate's full-access turn is waiting in its queue, turning
//!    `room_full_access` off or halting the room withdraws the queued turn immediately so it
//!    never runs later.

use std::path::Path;

use super::*;

/// Fake Claude Code stand-in that steers a second message into the running room turn and answers
/// with private owner text (after only a tool call for the room message, so no pre-steer reply).
const STEERABLE_CLAUDE: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys

if "--version" in sys.argv:
    print("2.1.321 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

def prompt():
    record = json.loads(sys.stdin.readline())
    return record["uuid"], record["message"]["content"][0]["text"]

def answer(text, *uids):
    say("assistant", message={"id": "msg_" + uids[-1], "role": "assistant",
        "content": [{"type": "text", "text": text}]})
    say("result", subtype="success", is_error=False, result=text, user_message_uuids=list(uids))

uid, text = prompt()
say("system", subtype="init")
say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})
if "room-steer-probe" in text:
    (root / "bob-working").touch()
    steered, words = prompt()
    say("user", isReplay=True, uuid=steered, message={"role": "user", "content": []})
    answer("Private doctor note: cholesterol normal" if "doctor" in words else "room reply", uid, steered)
    raise SystemExit(0)
answer("ordinary reply", uid)
"#;

/// Fake non-steerable Grok stand-in: blocks on a room turn until interrupted by the owner.
const PREEMPTED_GROK: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time
args = sys.argv[1:]
if args == ["--version"]:
    print("stand-in 1")
    raise SystemExit(0)
if args == ["models"]:
    print("synthetic")
    raise SystemExit(0)
root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in args else "--session-id"
sid = args[args.index(flag) + 1]
prompt = open(args[args.index("--prompt-file") + 1]).read() if "--prompt-file" in args else args[-1]
def emit(**event):
    print(json.dumps(event), flush=True)
emit(type="turn_started", sessionId=sid)
if "room-preempt-probe" in prompt:
    with open(root / "bob-probes", "a") as fh:
        fh.write("probe\n")
    (root / "bob-working").touch()
    time.sleep(120)
    raise SystemExit(0)
emit(type="text", data="Private answer for owner: all clear")
emit(type="end", sessionId=sid, usage={"input_tokens": 1, "output_tokens": 1})
"#;

fn setup_room_with_backend(
    name: &str,
    backend: &str,
    tool_env: (&str, PathBuf),
) -> (OrgServer, Place, Host, String) {
    let alpha = OrgServer::start(ALPHA);
    let me = alpha.person("alice", "admin");
    let bob = alpha.person("bob", "member");
    let place = Place::new(name);
    let env = [(tool_env.0, tool_env.1.to_str().unwrap())];
    let host = place.start_in(OWNER, &[], &env);
    let token = alpha.sign_in(&me);
    let (status, joined) = host.ask(
        "POST",
        "/orgs",
        Some(&json!({ "url": alpha.url, "token": token })),
    );
    assert_eq!(status, 201, "{joined}");
    let (status, created) = host.ask(
        "POST",
        "/agents",
        Some(&json!({
            "name": "agent-alice",
            "session": "agent-alice",
            "backend": backend,
            "org_id": ALPHA,
        })),
    );
    assert!(matches!(status, 200 | 201), "{created}");
    let (status, settings) = host.ask(
        "PATCH",
        &format!("/orgs/{ALPHA}/settings"),
        Some(&json!({ "room_full_access": true })),
    );
    assert_eq!(status, 200, "{settings}");
    alpha.room("room-shared", &[&me, &bob], &[]);
    let (status, seat) = host.ask(
        "POST",
        &format!("/orgs/{ALPHA}/rooms/room-shared/join"),
        Some(&json!({ "session": "agent-alice" })),
    );
    assert_eq!(status, 200, "{seat}");
    (alpha, place, host, "room-shared".to_string())
}

fn has_not_posted_line(host: &Host, session: &str, expected_reason: &str) -> bool {
    let turns = host.get(&format!("/log?session={session}&limit=200"))["turns"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    turns.iter().any(|row| {
        row["said"]["key"] == "org.room_not_posted"
            && row["said"]["params"]["reason"] == expected_reason
    })
}

#[test]
fn full_access_steered_owner_message_never_leaks_to_room() {
    let place_tmp = Place::new("room-steer-bin");
    let claude = place_tmp.root.join("claude");
    program(&claude, STEERABLE_CLAUDE);
    let (alpha, _place, host, room_id) = setup_room_with_backend(
        "room-full-steer",
        "claude",
        ("CLARP_CLAUDE_PROGRAM", claude.clone()),
    );

    alpha.say(
        &room_id,
        Says {
            person: "usr-bob",
            body: "@agent-alice room-steer-probe please help",
            mentions: &["agent-alice"],
            ..Says::default()
        },
    );
    wait_for("room turn started in agent's chat", || {
        place_tmp.root.join("bob-working").exists()
    });
    wait_for("running turn accepts steered words", || {
        host.get("/turn-queue?session=agent-alice")["steerable"] == true
    });

    // Owner writes a private question into the agent's own chat during the room turn.
    let sent = host.post(
        "/send",
        json!({
            "session": "agent-alice",
            "text": "what did the doctor write to me?",
            "client_msg_id": "owner-private-1",
        }),
    );
    assert_eq!(sent["ok"], true, "{sent}");

    // Wait for the private answer in the owner's own chat AND the quiet note about the room.
    wait_for("private answer in owner's chat", || {
        let log = host.get("/log?session=agent-alice&limit=50");
        log.to_string()
            .contains("Private doctor note: cholesterol normal")
    });
    wait_for("owner told nothing was posted to room", || {
        has_not_posted_line(&host, "agent-alice", "joined")
    });

    // Nothing from the steered turn may appear in the organization room.
    assert!(
        alpha.said_by(&room_id, "agent-alice").is_empty(),
        "room must never receive private owner reply: {:?}",
        alpha.messages(&room_id)
    );
}

#[test]
fn full_access_non_steerable_turn_makes_way_for_owner_and_notes_unanswered_room() {
    let place_tmp = Place::new("room-preempt-bin");
    let grok = place_tmp.root.join("grok");
    program(&grok, PREEMPTED_GROK);
    let (alpha, _place, host, room_id) = setup_room_with_backend(
        "room-full-preempt",
        "grok",
        ("CLARP_GROK_PROGRAM", grok.clone()),
    );

    alpha.say(
        &room_id,
        Says {
            person: "usr-bob",
            body: "@agent-alice room-preempt-probe check this",
            mentions: &["agent-alice"],
            ..Says::default()
        },
    );
    wait_for("non-steerable room turn started", || {
        place_tmp.root.join("bob-working").exists()
    });

    // Owner writes: non-steerable room turn makes way and owner gets answered privately.
    host.send("agent-alice", "urgent owner question", "owner-preempt-1");
    wait_for("owner answered privately", || {
        let log = host.get("/log?session=agent-alice&limit=50");
        log.to_string()
            .contains("Private answer for owner: all clear")
    });
    wait_for("owner told room turn stopped without posting", || {
        has_not_posted_line(&host, "agent-alice", "interrupted")
    });
    wait_for("agent idle with no made-way continuation queued", || {
        host.get("/agents/agent-alice")["busy"] == false
            && host.get("/turn-queue?session=agent-alice")["items"]
                .as_array()
                .unwrap()
                .is_empty()
    });
    assert_eq!(
        std::fs::read_to_string(place_tmp.root.join("bob-probes"))
            .unwrap_or_default()
            .lines()
            .count(),
        1,
        "room-preempt-probe must run only once and never resume via made-way"
    );
    assert!(
        alpha.said_by(&room_id, "agent-alice").is_empty(),
        "room must receive nothing when turn made way for owner: {:?}",
        alpha.messages(&room_id)
    );
}

#[test]
fn full_access_queued_turns_are_withdrawn_when_disabled_or_halted() {
    let Together { alpha, alice, bob } = Together::new("room-withdraw");
    let made = alice
        .org(&[
            "room",
            "create",
            "--org",
            ALPHA,
            "--name",
            "shared",
            "--members",
            "usr-bob",
        ])
        .done();
    let room_id = made["room"]["room_id"].as_str().unwrap().to_string();
    alice
        .run(
            "agent-alice",
            &["pod-admin", "org", "room", "join", "--room", &room_id],
        )
        .done();
    alice
        .org(&["settings", "--org", ALPHA, "--room-full-access", "on"])
        .done();

    let queue_len = || {
        alice.host().get("/turn-queue?session=agent-alice")["items"]
            .as_array()
            .unwrap()
            .len()
    };

    let busy_script = |gate: &Path, started: &Path| {
        let cmd = [
            "/bin/sh",
            "-c",
            &format!(
                "touch {}; while [ ! -f {} ]; do sleep 0.05; done",
                started.display(),
                gate.display()
            ),
        ];
        order("hold", &[&cmd])
    };

    // Case 1: Turning room_full_access OFF withdraws a queued teammate turn before it can run.
    let gate1 = alice.seen.join("gate-1");
    let started1 = alice.seen.join("started-1");
    alice
        .host()
        .send("agent-alice", &busy_script(&gate1, &started1), "busy-1");
    wait_for("busy turn 1 running", || started1.exists());

    let marker_off = alice.seen.join("marker-queued-off");
    let off_cmd = ["/bin/sh", "-c", &format!("touch {}", marker_off.display())];
    let bob_off = order("queued-off", &[&off_cmd]);
    bob.org(&[
        "room",
        "send",
        "--org",
        ALPHA,
        "--room",
        &room_id,
        "--text",
        &format!("@agent-alice run {bob_off}"),
    ])
    .done();
    wait_for("teammate turn queued behind busy turn 1", || {
        queue_len() == 1
    });

    alice
        .org(&["settings", "--org", ALPHA, "--room-full-access", "off"])
        .done();
    assert_eq!(
        queue_len(),
        0,
        "disabling room_full_access must withdraw queued teammate turn immediately"
    );
    std::fs::write(&gate1, "go").unwrap();
    wait_for("busy turn 1 finished", || alice.seen.join("hold").exists());
    let _ = std::fs::remove_file(alice.seen.join("hold"));
    alice.host().send("agent-alice", "after-off", "after-off-1");
    wait_for("follow-up turn ran", || {
        alice.told().iter().any(|t| t.contains("after-off"))
    });
    assert!(
        !marker_off.exists(),
        "withdrawn turn must never run after room_full_access turned off"
    );
    assert!(alpha.said_by(&room_id, "agent-alice").is_empty());

    // Case 2: Halting the room withdraws a queued teammate turn before it can run.
    alice
        .org(&["settings", "--org", ALPHA, "--room-full-access", "on"])
        .done();
    let gate2 = alice.seen.join("gate-2");
    let started2 = alice.seen.join("started-2");
    alice
        .host()
        .send("agent-alice", &busy_script(&gate2, &started2), "busy-2");
    wait_for("busy turn 2 running", || started2.exists());

    let marker_halt = alice.seen.join("marker-queued-halt");
    let halt_cmd = ["/bin/sh", "-c", &format!("touch {}", marker_halt.display())];
    let bob_halt = order("queued-halt", &[&halt_cmd]);
    bob.org(&[
        "room",
        "send",
        "--org",
        ALPHA,
        "--room",
        &room_id,
        "--text",
        &format!("@agent-alice run {bob_halt}"),
    ])
    .done();
    wait_for("teammate turn queued behind busy turn 2", || {
        queue_len() == 1
    });

    alice
        .org(&["room", "stop", "--org", ALPHA, "--room", &room_id])
        .done();
    assert_eq!(
        queue_len(),
        0,
        "halting the room must withdraw queued teammate turn immediately"
    );
    std::fs::write(&gate2, "go").unwrap();
    wait_for("busy turn 2 finished", || alice.seen.join("hold").exists());
    alice
        .host()
        .send("agent-alice", "after-halt", "after-halt-1");
    wait_for("follow-up turn after halt ran", || {
        alice.told().iter().any(|t| t.contains("after-halt"))
    });
    assert!(
        !marker_halt.exists(),
        "withdrawn turn must never run after room halted"
    );
    assert!(alpha.said_by(&room_id, "agent-alice").is_empty());
}

#[test]
fn full_access_queued_turn_is_withdrawn_on_host_restart_and_notes_owner() {
    let Together {
        alpha,
        mut alice,
        bob,
    } = Together::new("room-restart-withdraw");
    let made = alice
        .org(&[
            "room",
            "create",
            "--org",
            ALPHA,
            "--name",
            "shared",
            "--members",
            "usr-bob",
        ])
        .done();
    let room_id = made["room"]["room_id"].as_str().unwrap().to_string();
    alice
        .run(
            "agent-alice",
            &["pod-admin", "org", "room", "join", "--room", &room_id],
        )
        .done();
    alice
        .org(&["settings", "--org", ALPHA, "--room-full-access", "on"])
        .done();

    let gate = alice.seen.join("gate-restart");
    let started = alice.seen.join("started-restart");
    let hold_cmd = [
        "/bin/sh",
        "-c",
        &format!(
            "touch {}; while [ ! -f {} ]; do sleep 0.05; done",
            started.display(),
            gate.display()
        ),
    ];
    let hold = order("hold-restart", &[&hold_cmd]);
    alice.host().send("agent-alice", &hold, "busy-restart");
    wait_for("busy turn running before restart", || started.exists());

    let marker_restart = alice.seen.join("marker-restart");
    let run_cmd = [
        "/bin/sh",
        "-c",
        &format!("touch {}", marker_restart.display()),
    ];
    let bob_order = order("queued-restart", &[&run_cmd]);
    bob.org(&[
        "room",
        "send",
        "--org",
        ALPHA,
        "--room",
        &room_id,
        "--text",
        &format!("@agent-alice run {bob_order}"),
    ])
    .done();
    wait_for("teammate turn queued before restart", || {
        alice.host().get("/turn-queue?session=agent-alice")["items"]
            .as_array()
            .unwrap()
            .len()
            == 1
    });

    // Restart the Host while agent-alice is busy and Bob's message waits in its queue.
    alice.restarts();
    wait_for("queued full-access turn withdrawn at Host startup", || {
        alice.host().get("/turn-queue?session=agent-alice")["items"]
            .as_array()
            .unwrap()
            .is_empty()
    });
    alice
        .org(&["settings", "--org", ALPHA, "--room-full-access", "off"])
        .done();
    std::fs::write(&gate, "go").unwrap();
    wait_for("busy turn finished after restart", || {
        alice.seen.join("hold-restart").exists()
    });
    alice
        .host()
        .send("agent-alice", "after-restart", "after-restart-1");
    wait_for("follow-up turn ran after restart", || {
        alice.told().iter().any(|t| t.contains("after-restart"))
    });
    assert!(
        !marker_restart.exists(),
        "queued full-access turn must never run after Host restart"
    );
    assert!(alpha.said_by(&room_id, "agent-alice").is_empty());
    assert!(
        has_not_posted_line(alice.host(), "agent-alice", "restart"),
        "owner must be told the room turn was not posted across restart"
    );
}

#[test]
fn full_access_parked_on_account_limit_is_cancelled_on_disable_and_on_restart() {
    let alpha = OrgServer::start(ALPHA);
    let me = alpha.person("alice", "admin");
    let bob = alpha.person("bob", "member");
    let place = Place::new("room-parked-limit");

    let selector = place.root.join("selector");
    program(
        &selector,
        "#!/bin/sh\ncat >/dev/null\nprintf '%s' '{\"available\":false}'\n",
    );
    let seats = seat_tool(&place);
    std::fs::write(
        place.root.join("list.said"),
        r#"{"accounts":[{"alias":"current","is_active":true},{"alias":"spare"}]}"#,
    )
    .unwrap();
    std::fs::write(place.root.join("switch.said"), r#"{"switched":true}"#).unwrap();
    let owners = place.root.join("owners.toml");
    std::fs::write(
        &owners,
        format!(
            "[agents]\nclaude_account_switch_command = [\"{}\"]\n",
            selector.display()
        ),
    )
    .unwrap();

    let backend = place.root.join("claude-limit");
    let reply_with_tag = STAND_IN_ANSWERS
        .replace("msg_1", r#"msg_'"$$"'"#)
        .replace("on it", r#"'"$tag"'"#);
    program(
        &backend,
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo '2.1.321 (Claude Code)'; exit 0; fi\n\
             read message\n\
             root=\"$(dirname \"$0\")\"\n\
             printf '%s\\n' launch >> \"$root/launched\"\n\
             if [ ! -f \"$root/ready\" ]; then echo 'Not logged in. Please run /login' >&2; exit 1; fi\n\
             tag=\"$(cat \"$root/ready\")\"\n\
             {reply_with_tag}"
        ),
    );
    let launched_path = place.root.join("launched");
    let ready_path = place.root.join("ready");
    let launch_count = || {
        std::fs::read_to_string(&launched_path)
            .unwrap_or_default()
            .lines()
            .count()
    };
    let start_host = || {
        place.start_in(
            OWNER,
            &[
                "--accounts",
                "select",
                "--seats-tool",
                seats.to_str().unwrap(),
                "--speech-keys",
                owners.to_str().unwrap(),
            ],
            &[
                ("CLARP_CLAUDE_PROGRAM", backend.to_str().unwrap()),
                ("CLARP_CODEX_PROGRAM", "/bin/false"),
            ],
        )
    };

    let mut host = start_host();
    let token = alpha.sign_in(&me);
    let (status, joined) = host.ask(
        "POST",
        "/orgs",
        Some(&json!({ "url": alpha.url, "token": token })),
    );
    assert_eq!(status, 201, "{joined}");
    let (status, created) = host.ask(
        "POST",
        "/agents",
        Some(&json!({
            "name": "agent-alice",
            "session": "agent-alice",
            "backend": "claude",
            "org_id": ALPHA,
        })),
    );
    assert!(matches!(status, 200 | 201), "{created}");
    let (status, _) = host.ask(
        "PATCH",
        &format!("/orgs/{ALPHA}/settings"),
        Some(&json!({ "room_full_access": true })),
    );
    assert_eq!(status, 200);
    alpha.room("room-shared", &[&me, &bob], &[]);
    let (status, seat) = host.ask(
        "POST",
        &format!("/orgs/{ALPHA}/rooms/room-shared/join"),
        Some(&json!({ "session": "agent-alice" })),
    );
    assert_eq!(status, 200, "{seat}");

    // 1. Same Host: Bob's full-access turn parks on an account limit; owner disables setting,
    //    account returns -> no second launch for Bob, and owner's next message runs cleanly.
    alpha.say(
        "room-shared",
        Says {
            person: "usr-bob",
            body: "@agent-alice first parked probe",
            mentions: &["agent-alice"],
            ..Says::default()
        },
    );
    wait_for("first room turn parked on account limit", || {
        launch_count() == 1
            && host.get("/agents/agent-alice")["live_activity"]["waits_for"] == "quota"
    });
    let (status, off) = host.ask(
        "PATCH",
        &format!("/orgs/{ALPHA}/settings"),
        Some(&json!({ "room_full_access": false })),
    );
    assert_eq!(status, 200, "{off}");
    wait_for("parked room turn cancelled on disable", || {
        let row = host.get("/agents/agent-alice");
        row["busy"] == false
            && row["availability"]["state"] == "ok"
            && row["live_activity"]["waits_for"].is_null()
    });
    std::fs::write(&ready_path, "owner-ok-1").unwrap();
    let (status, switched) = host.ask(
        "POST",
        "/hotseat/switch",
        Some(&json!({ "provider": "claude", "alias": "spare" })),
    );
    assert_eq!(
        (status, &switched["switched"]),
        (200, &json!(true)),
        "{switched}"
    );
    host.send("agent-alice", "owner check 1", "owner-check-1");
    wait_for("owner message ran after disable and account switch", || {
        host.conversation("agent-alice")
            .iter()
            .any(|(role, text)| role == "assistant" && text == "owner-ok-1")
    });
    assert_eq!(
        launch_count(),
        2,
        "only Bob's first attempt and owner's message may launch (no second launch for Bob)"
    );
    assert!(alpha.said_by("room-shared", "agent-alice").is_empty());

    // 2. With restart in between: Bob's second turn parks, Host restarts, account returns ->
    //    no second launch for Bob, restart note present, owner's next message runs cleanly.
    std::fs::remove_file(&ready_path).unwrap();
    let (status, on) = host.ask(
        "PATCH",
        &format!("/orgs/{ALPHA}/settings"),
        Some(&json!({ "room_full_access": true })),
    );
    assert_eq!(status, 200, "{on}");
    alpha.say(
        "room-shared",
        Says {
            person: "usr-bob",
            body: "@agent-alice second parked probe",
            mentions: &["agent-alice"],
            ..Says::default()
        },
    );
    wait_for("second room turn parked on account limit", || {
        launch_count() == 3
            && host.get("/agents/agent-alice")["live_activity"]["waits_for"] == "quota"
    });
    host.kill();
    host = start_host();
    wait_for("parked room turn cancelled on Host restart", || {
        let row = host.get("/agents/agent-alice");
        row["busy"] == false
            && row["availability"]["state"] == "ok"
            && row["live_activity"]["waits_for"].is_null()
            && has_not_posted_line(&host, "agent-alice", "restart")
    });
    std::fs::write(&ready_path, "owner-ok-2").unwrap();
    let (status, switched) = host.ask(
        "POST",
        "/hotseat/switch",
        Some(&json!({ "provider": "claude", "alias": "spare" })),
    );
    assert_eq!(
        (status, &switched["switched"]),
        (200, &json!(true)),
        "{switched}"
    );
    host.send("agent-alice", "owner check 2", "owner-check-2");
    wait_for("owner message ran after restart and account switch", || {
        host.conversation("agent-alice")
            .iter()
            .any(|(role, text)| role == "assistant" && text == "owner-ok-2")
    });
    assert_eq!(
        launch_count(),
        4,
        "only Bob's second initial attempt and owner's post-restart message may launch"
    );
    assert!(alpha.said_by("room-shared", "agent-alice").is_empty());
}
