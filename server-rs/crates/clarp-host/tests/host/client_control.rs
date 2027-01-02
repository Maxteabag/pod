use super::*;

const OWNER: &str = "client-control-test-owner";

fn state(id: &str, platform: &str, theme: &str) -> Value {
    json!({"device_id":id,"name":id,"platform":platform,"settings":{"appearance":{"theme":theme},"extra":42},
        "supported_actions":["setting.set","client.extra"],"active_route":"chats","hosts":[]})
}

fn sync(host: &Host, id: &str, platform: &str, theme: &str) -> Value {
    let (status, answer) = host.ask(
        "PUT",
        &format!("/client-control/devices/{id}/state"),
        Some(&state(id, platform, theme)),
    );
    assert_eq!(status, 200, "{answer}");
    answer
}

fn stream(host: &Host, token: &str) -> BufReader<TcpStream> {
    let mut socket = TcpStream::connect(&host.address).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(socket,"GET /events HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {token}\r\nAccept: text/event-stream\r\n\r\n").unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.contains("200"), "{line}");
    reader
}

fn event(reader: &mut BufReader<TcpStream>) -> Value {
    for line in reader.lines() {
        let line = line.unwrap();
        if let Some(data) = line.strip_prefix("data: ") {
            let v: Value = serde_json::from_str(data).unwrap();
            if v["type"] == "client_control.command" {
                return v;
            }
        }
    }
    panic!("stream ended")
}

#[test]
fn agent_dispatch_paired_sse_and_atomic_receipt() {
    let place = Place::new("control-live");
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/peers"), json!([]));
    let info = host.get("/server-info");
    assert!(
        info["capabilities"]["features"]
            .as_array()
            .unwrap()
            .contains(&json!("client_control"))
    );
    let (token, id) = pair(&host, "Phone", "full");
    let (limited, _) = pair(&host, "Watch", "limited");
    let agent = clarp_host::tool_token(OWNER);
    let path = format!("/client-control/devices/{id}/state");
    assert_eq!(host.ask_as("", "GET", &path, None).0, 401);
    assert_eq!(
        host.ask_as(&limited, "GET", "/client-control/devices", None)
            .0,
        403
    );
    assert_eq!(
        host.ask_as(&token, "PUT", &path, Some(&state(&id, "ios", "old")))
            .1["revision"],
        1
    );
    assert_eq!(host.ask_as(&agent, "GET", &path, None).1["online"], true);
    let schema = host.get("/client-control/schema");
    assert_eq!(schema["settings"]["extra"]["type"], "number");
    assert!(
        schema["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("client.extra"))
    );
    let mut reader = stream(&host, &token);
    std::thread::scope(|scope| {
        let start = Instant::now();
        let sent=scope.spawn(||host.ask_as(&agent,"POST","/client-control/commands",Some(&json!({
            "target":"ios","action":"setting.set","actor":"alice","params":{"key":"appearance.theme","value":"new"},"wait_ms":15000
        }))));
        let e = event(&mut reader);
        assert_eq!(e["device_id"], id);
        assert_eq!(e["actor"], "alice");
        assert_eq!(e["params"]["value"], "new");
        let cmd = e["command_id"].as_str().unwrap();
        assert!(cmd.starts_with("ccmd-"));
        let ack = format!("/client-control/commands/{cmd}/receipt");
        assert_eq!(
            host.ask(
                "POST",
                &ack,
                Some(&json!({"device_id":"wrong","status":"applied"}))
            )
            .0,
            400
        );
        assert_eq!(
            host.ask(
                "POST",
                &ack,
                Some(&json!({"device_id":id,"status":"applied","state":{}}))
            )
            .0,
            400
        );
        assert_eq!(
            host.get(&format!("/client-control/commands/{cmd}"))["status"],
            "pending"
        );
        let body = json!({"device_id":id,"status":"applied","result":{"changed":true},"state":state(&id,"ios","new")});
        assert_eq!(host.ask_as(&token, "POST", &ack, Some(&body)).0, 200);
        let (status, response) = sent.join().unwrap();
        assert_eq!(status, 200);
        assert_eq!(response["commands"][0]["status"], "applied");
        assert_eq!(response["commands"][0]["result"]["changed"], true);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert_eq!(host.get(&path)["settings"]["appearance"]["theme"], "new");
        host.post(&ack, body);
        assert_eq!(host.get(&path)["revision"], 2);
        assert_eq!(
            host.get(&format!("/client-control/devices/{id}/pending"))["commands"],
            json!([])
        );
    });
}

#[test]
fn targeted_queue_survives_a_crash_and_preserves_order() {
    let place = Place::new("control-queued");
    let host = place.start_with_token(OWNER);
    sync(&host, "a", "ios", "old");
    sync(&host, "b", "desktop", "old");
    for (target, expected) in [("a", 1), ("ios", 1), ("desktop", 1), ("all", 2)] {
        let response = host.post(
            "/client-control/commands",
            json!({"target":target,"action":"nav.open","params":{"route":target},"wait_ms":2}),
        );
        assert_eq!(response["commands"].as_array().unwrap().len(), expected);
        assert_eq!(response["commands"][0]["status"], "pending");
    }
    host.kill();
    let host = place.start_with_token(OWNER);
    let pending = host.get("/client-control/devices/a/pending");
    assert_eq!(
        pending["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["params"]["route"].clone())
            .collect::<Vec<_>>(),
        vec!["a", "ios", "all"]
    );
    let id = pending["commands"][1]["command_id"].as_str().unwrap();
    host.post(
        &format!("/client-control/commands/{id}/receipt"),
        json!({"device_id":"a","status":"failed","error":"offline"}),
    );
    assert_eq!(
        host.get("/client-control/devices/a/pending")["commands"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let history = host.get("/client-control/history?device_id=a&limit=2");
    assert_eq!(history["commands"].as_array().unwrap().len(), 2);
    assert_eq!(history["commands"][1]["error"], "offline");
    assert_eq!(
        host.get("/client-control/devices/b/pending")["commands"][0]["params"]["route"],
        "desktop"
    );
}

#[test]
fn android_reports_state_and_receives_only_its_own_commands() {
    let place = Place::new("control-android");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert!(
        info["capabilities"]["features"]
            .as_array()
            .unwrap()
            .contains(&json!("client_control_android"))
    );
    let (token, phone) = pair(&host, "Pixel", "full");
    let path = format!("/client-control/devices/{phone}/state");
    let reported = state(&phone, "android", "old");
    let (status, answer) = host.ask_as(&token, "PUT", &path, Some(&reported));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["revision"], 1);
    assert_eq!(host.get(&path)["platform"], "android");
    // A platform's name selects devices, so no device may be called by it.
    for (id, platform) in [("android", "android"), ("w", "web"), ("w", "Android")] {
        let (status, _) = host.ask(
            "PUT",
            &format!("/client-control/devices/{id}/state"),
            Some(&state(id, platform, "old")),
        );
        assert_eq!(status, 400, "{id} {platform}");
    }
    sync(&host, "i", "ios", "old");
    sync(&host, "d", "desktop", "old");

    let cli = pod_app_raw(&place, &host);
    let listed = cli(&["devices", "--device", "android"]);
    assert_eq!(listed["devices"].as_array().unwrap().len(), 1);
    assert_eq!(listed["devices"][0]["device_id"], phone);
    for (target, expected) in [
        ("android", vec![phone.as_str()]),
        (phone.as_str(), vec![phone.as_str()]),
        ("ios", vec!["i"]),
        ("desktop", vec!["d"]),
        ("all", vec!["d", "i", phone.as_str()]),
    ] {
        let sent = cli(&["nav", target, "--device", target]);
        let mut reached = sent["commands"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["device_id"].as_str().unwrap())
            .collect::<Vec<_>>();
        reached.sort_unstable();
        let mut expected = expected;
        expected.sort_unstable();
        assert_eq!(reached, expected, "{target}");
    }
    let queued = |id: &str| {
        host.get(&format!("/client-control/devices/{id}/pending"))["commands"]
            .as_array()
            .unwrap()
            .clone()
    };
    let routes = |id: &str| {
        queued(id)
            .iter()
            .map(|c| c["params"]["route"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(routes(&phone), ["android", phone.as_str(), "all"]);
    assert_eq!(routes("i"), ["ios", "all"]);
    assert_eq!(routes("d"), ["desktop", "all"]);

    let command = queued(&phone)[0]["command_id"].as_str().unwrap().to_owned();
    let (status, answer) = host.ask_as(
        &token,
        "POST",
        &format!("/client-control/commands/{command}/receipt"),
        Some(&json!({"device_id":phone,"status":"applied","state":state(&phone,"android","new")})),
    );
    assert_eq!(status, 200, "{answer}");
    assert_eq!(host.get(&path)["settings"]["appearance"]["theme"], "new");
    assert_eq!(routes(&phone), [phone.as_str(), "all"]);
}

#[test]
fn real_agent_tool_preset_and_rollback() {
    let place = Place::new("control-tool");
    let host = place.start_with_token(OWNER);
    sync(&host, "d", "desktop", "before");
    host.post("/client-control/devices/d/snapshot", json!({}));
    sync(&host, "d", "desktop", "after");
    let preset = json!({"settings":{"voice":{"muted":true}},"route":"chats","host_id":"studio"});
    assert_eq!(
        host.ask("PUT", "/client-control/presets/focus", Some(&preset))
            .0,
        200
    );
    host.kill();
    let host = place.start_with_token(OWNER);
    assert_eq!(
        host.get("/client-control/presets")["presets"]["focus"],
        preset
    );
    let cli = pod_app(&place, &host);
    assert_eq!(cli(&["get", "appearance.theme"]), "after");
    let sent = cli(&["preset", "apply", "focus"]);
    assert_eq!(sent["commands"][0]["actor"], "alice");
    assert_eq!(sent["commands"][0]["action"], "preset.apply");
    assert_eq!(sent["commands"][0]["params"], preset);
    let restored = host.post("/client-control/devices/d/rollback", json!({}));
    assert_eq!(
        restored["commands"][0]["params"]["settings"]["appearance"]["theme"],
        "before"
    );
    assert_eq!(
        host.get("/client-control/devices/d/state")["settings"]["appearance"]["theme"],
        "after"
    );
    assert_eq!(
        host.ask("DELETE", "/client-control/presets/focus", None).0,
        200
    );
    assert_eq!(cli(&["preset", "list"])["presets"], json!({}));
}

#[test]
fn fanout_waits_for_each_receipt_and_preserves_target_order() {
    let place = Place::new("control-fanout");
    let host = place.start_with_token(OWNER);
    sync(&host, "a", "ios", "old");
    sync(&host, "b", "desktop", "old");
    let mut reader = stream(&host, OWNER);
    std::thread::scope(|scope| {
        let sent = scope.spawn(|| {
            host.post(
                "/client-control/commands",
                json!({
                    "target":"all","action":"audio.mute","params":{},"wait_ms":15000
                }),
            )
        });
        let first = event(&mut reader);
        let second = event(&mut reader);
        assert_ne!(first["command_id"], second["command_id"]);
        for (e, status) in [(&second, "failed"), (&first, "applied")] {
            host.post(
                &format!(
                    "/client-control/commands/{}/receipt",
                    e["command_id"].as_str().unwrap()
                ),
                json!({"device_id":e["device_id"],"status":status}),
            );
        }
        let response = sent.join().unwrap();
        for (i, e, status) in [(0, first, "applied"), (1, second, "failed")] {
            assert_eq!(response["commands"][i]["command_id"], e["command_id"]);
            assert_eq!(response["commands"][i]["status"], status);
        }
    });
}

fn pod_app<'a>(place: &'a Place, host: &'a Host) -> impl Fn(&[&str]) -> Value + 'a {
    let run = pod_app_raw(place, host);
    move |args| run(&[args, &["--device", "d"]].concat())
}

/// `pod-app` as an agent runs it, with the device left to the caller.
pub(crate) fn pod_app_raw<'a>(place: &'a Place, host: &'a Host) -> impl Fn(&[&str]) -> Value + 'a {
    let agent = clarp_host::tool_token(&host.token);
    let bin = place.root.join("bin");
    let tools = place.root.join("tools");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&tools).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_clarp-host"), bin.join("clarp-host")).unwrap();
    let app = tools.join("pod-app");
    std::fs::copy(
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/pod-app"),
        &app,
    )
    .unwrap();
    move |args| {
        let out = place
            .command(&app)
            .env("POD_TOOL_TOKEN", &agent)
            .env("POD_HOST_ADDR", &host.address)
            .env("POD_SESSION", "alice")
            .args(args)
            .arg("--json")
            .ended();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }
}

fn registry() -> Value {
    let mut snapshot = state("d", "desktop", "new");
    snapshot["ui"] = json!({"route":"chats","active_sheet":"details","active_chat":"alice",
        "active_item":"item","composer_text":"draft","search_query":"filter",
        "theme_studio_open":false,"visible_tabs":["chats"],"window_focus":true});
    snapshot["commands"] = json!([{"id":"future.zoom","category":"Canvas","description":"Adjust scale",
        "params_schema":{"type":"object","properties":{"factor":{"type":"number"}}},"available":true}]);
    for id in [
        "open.artifact",
        "composer.append",
        "chat.filter",
        "theme_studio.set_token",
        "call.add_agent",
        "app.apply_update",
    ] {
        snapshot["commands"].as_array_mut().unwrap().push(json!({
            "id":id,"category":"other","description":id,"params_schema":{},"available":true
        }));
    }
    snapshot
}

#[test]
fn dynamic_registry_survives_restart_and_receipt_replaces_it() {
    let place = Place::new("control-registry");
    let host = place.start_with_token(OWNER);
    let mut snapshot = registry();
    let (token, _) = pair(&host, "Desktop", "full");
    assert_eq!(
        host.ask_as(&token, "POST", "/client-control/state", Some(&snapshot))
            .1["revision"],
        1
    );
    host.kill();
    let host = place.start_with_token(OWNER);
    let agent = clarp_host::tool_token(OWNER);
    let catalog = "/client-control/devices/d/commands";
    let ui = "/client-control/devices/d/ui";
    assert_eq!(
        host.ask_as(&agent, "GET", catalog, None).1["commands"],
        snapshot["commands"]
    );
    assert_eq!(host.ask_as(&agent, "GET", ui, None).1["ui"], snapshot["ui"]);
    assert_eq!(
        host.get("/client-control/schema")["device_commands"],
        snapshot["commands"]
    );
    sync(&host, "legacy", "ios", "old");
    assert_eq!(
        host.get("/client-control/schema?device=d")["ui"],
        snapshot["ui"]
    );
    assert_eq!(
        host.get("/client-control/schema?device_id=legacy")["device_commands"],
        json!([])
    );
    let send = "/client-control/commands";
    for (target, force) in [("all", false), ("legacy", true)] {
        assert_eq!(
            host.ask(
                "POST",
                send,
                Some(&json!({"target":target,"action":"future.zoom","force":force}))
            )
            .0,
            400
        );
    }
    assert_eq!(host.get("/client-control/history")["commands"], json!([]));
    let mut events = stream(&host, &token);
    let params = json!({"factor":1.5,"nested":[false,{"text":"æ"}]});
    let result = host.ask_as(
        &agent,
        "POST",
        send,
        Some(&json!({"target":"d","action":"future.zoom","params":params})),
    );
    assert_eq!(result.0, 200);
    let e = event(&mut events);
    assert_eq!(e["action"], "future.zoom");
    assert_eq!(e["params"], params);
    assert_eq!(e["command_id"], result.1["commands"][0]["command_id"]);
    let ack = format!("{send}/{}/receipt", e["command_id"].as_str().unwrap());
    snapshot["commands"] = json!([]);
    snapshot["ui"]["composer_text"] = json!("new draft");
    let receipt = json!({"status":"applied","device_id":"d","state":snapshot});
    assert_eq!(host.ask("POST", &ack, Some(&receipt)).0, 403);
    let (status, said) = host.ask_as(&token, "POST", &ack, Some(&receipt));
    assert_eq!(status, 200, "{said}");
    assert_eq!(host.get(ui)["ui"], snapshot["ui"]);
    assert_eq!(host.get(catalog)["commands"], json!([]));
    assert_eq!(
        host.ask(
            "POST",
            send,
            Some(&json!({"target":"d","action":"future.zoom"}))
        )
        .0,
        400
    );
}

#[test]
fn agent_cli_discovers_filters_and_dispatches_wave_two() {
    let place = Place::new("control-wave-two");
    let host = place.start_with_token(OWNER);
    let snapshot = registry();
    host.post("/client-control/state", snapshot.clone());
    let cli = pod_app(&place, &host);
    assert_eq!(cli(&["commands"])["commands"], snapshot["commands"]);
    assert_eq!(
        cli(&["commands", "--category", "canvas", "--search", "SCALE"])["commands"],
        json!([snapshot["commands"][0]])
    );
    assert_eq!(
        cli(&["commands", "--category", "other", "--search", "zoom"])["commands"],
        json!([])
    );
    assert_eq!(cli(&["ui"]), snapshot["ui"]);
    assert_eq!(cli(&["composer", "get"]), "draft");
    for (args, id, params) in [
        (
            vec!["open", "artifact", "a"],
            "open.artifact",
            json!({"id":"a"}),
        ),
        (
            vec!["composer", "append", "true"],
            "composer.append",
            json!({"text":"true"}),
        ),
        (
            vec!["chat", "search", "alpha"],
            "chat.filter",
            json!({"query":"alpha"}),
        ),
        (
            vec!["theme-studio", "set-token", "size", "2"],
            "theme_studio.set_token",
            json!({"key":"size","value":2}),
        ),
        (
            vec!["call", "add", "alice"],
            "call.add_agent",
            json!({"session":"alice"}),
        ),
        (vec!["app", "apply-update"], "app.apply_update", json!({})),
        (
            vec!["do", "future.zoom", "--params", r#"{"factor":1.25}"#],
            "future.zoom",
            json!({"factor":1.25}),
        ),
        (
            vec!["do", "future.queued", "--force"],
            "future.queued",
            json!({}),
        ),
    ] {
        let sent = cli(&args);
        assert_eq!(sent["commands"][0]["action"], id);
        assert_eq!(sent["commands"][0]["params"], params);
    }
    assert_eq!(
        host.get("/client-control/devices/d/pending")["commands"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
}

#[test]
fn playback_shortcuts_queue_in_order_and_ui_reports_audio() {
    let place = Place::new("control-audio");
    let host = place.start_with_token(OWNER);
    let mut snapshot = registry();
    let playback = json!({"state":"playing","artifact_id":"pod","title":"Episode",
        "position_sec":12.5,"duration_sec":300,"speed":1.25,"chapter_index":2});
    snapshot["ui"]["audio_playback"] = playback.clone();
    snapshot["commands"] = json!(
        [
            "play_artifact",
            "pause",
            "resume",
            "seek",
            "chapter",
            "status",
            "stop"
        ]
        .map(
            |name| json!({"id":format!("audio.{name}"),"category":"audio",
            "description":name,"params_schema":{},"available":true})
        )
    );
    host.post("/client-control/state", snapshot);
    let cli = pod_app(&place, &host);
    assert_eq!(cli(&["ui"])["audio_playback"], playback);
    assert_eq!(
        host.get("/client-control/devices/d/ui")["ui"]["audio_playback"],
        playback
    );
    let cases = [
        (vec!["call", "end"], "call.end", json!({})),
        (
            vec!["audio", "play-artifact", "pod"],
            "audio.play_artifact",
            json!({"id":"pod"}),
        ),
        (
            vec![
                "audio",
                "play-artifact",
                "pod",
                "--position",
                "12.5",
                "--chapter",
                "2",
                "--speed",
                "1.25",
            ],
            "audio.play_artifact",
            json!({"id":"pod","position_sec":12.5,"chapter_index":2,"speed":1.25}),
        ),
        (
            vec!["audio", "play-artifact", "pod", "--background"],
            "audio.play_artifact",
            json!({"id":"pod","open_player":false}),
        ),
        (vec!["audio", "pause"], "audio.pause", json!({})),
        (vec!["audio", "resume"], "audio.resume", json!({})),
        (
            vec!["audio", "seek", "30"],
            "audio.seek",
            json!({"position_sec":30}),
        ),
        (
            vec!["audio", "seek", "--delta", "-7.5"],
            "audio.seek",
            json!({"delta_sec":-7.5}),
        ),
        (
            vec!["audio", "chapter", "0"],
            "audio.chapter",
            json!({"index":0}),
        ),
        (
            vec!["audio", "chapter", "--next"],
            "audio.chapter",
            json!({"delta":1}),
        ),
        (
            vec!["audio", "chapter", "--prev"],
            "audio.chapter",
            json!({"delta":-1}),
        ),
        (vec!["audio", "status"], "audio.status", json!({})),
        (vec!["audio", "stop"], "audio.stop", json!({})),
        (
            vec!["call", "start", "alice"],
            "call.start",
            json!({"session":"alice"}),
        ),
    ];
    for (args, _, _) in &cases {
        cli(args);
    }
    let pending = host.get("/client-control/devices/d/pending");
    let commands = pending["commands"].as_array().unwrap();
    assert_eq!(commands.len(), cases.len());
    for (command, (args, id, params)) in commands.iter().zip(cases) {
        assert_eq!(command["action"], id, "{args:?}");
        assert_eq!(command["params"], params, "{args:?}");
    }
}

#[test]
fn audio_find_searches_readable_sessions_without_a_paired_device() {
    use crate::audio_artifacts::{TOKEN, publication, upload};
    use crate::bound_privacy::{CODEX, bound_agent, own_home};

    let place = Place::new("control-discovery");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let host = place.start_in(
        TOKEN,
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let first = host.new_agent("Narrator");
    let other = host.new_agent("Singer");
    let private = bound_agent(&host, "Private", &own_home(&place, "private-home"));
    for (session, id) in [
        (&first, "book-one"),
        (&other, "book-two"),
        (&private, "secret-book"),
    ] {
        let asset = upload(&host, session, "book.mp3", "audio/mpeg", b"ID3book");
        let mut book = publication(session, id, &asset);
        book["payload"]["chapters"] = json!([
            {"title":"Opening","start_ms":0}, {"title":format!("Lesson {id}"),"start_ms":1500}
        ]);
        let (status, value) = host.ask("POST", "/artifacts", Some(&book));
        assert_eq!(status, 201, "{value}");
    }
    assert_eq!(
        host.get("/artifacts")["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let cli = pod_app(&place, &host);
    let all = cli(&["audio", "list"]);
    assert_eq!(all["artifacts"].as_array().unwrap().len(), 2, "{all}");
    assert!(!all.to_string().contains("secret-book"));
    let hit = cli(&["audio", "find", "LeSSon BOOK-one", "--limit", "1"]);
    assert_eq!(hit["artifacts"][0]["session"], first);
    assert_eq!(
        hit["artifacts"][0]["chapters"][1],
        json!({
            "chapter_index":1,"title":"Lesson book-one","start_sec":1.5
        })
    );
    assert_eq!(
        cli(&["audio", "find", "--session", &other])["artifacts"][0]["artifact_id"],
        "book-two"
    );
    assert_eq!(
        cli(&["audio", "find", "--session", &private])["artifacts"],
        json!([])
    );
}

const DELTA: &str = "/client-control/state/delta";

/// `state` as an app sends it once its catalog is on the Host.
fn delta(state: &Value, catalog_revision: &Value) -> Value {
    let mut delta = state.clone();
    delta.as_object_mut().unwrap().remove("commands");
    delta["catalog_revision"] = catalog_revision.clone();
    delta
}

/// Everything a reader is told of a device, without the time of its last report.
fn told(host: &Host, id: &str) -> Vec<Value> {
    ["state", "commands", "ui"]
        .map(|view| format!("/client-control/devices/{id}/{view}"))
        .into_iter()
        .chain([format!("/client-control/schema?device_id={id}")])
        .map(|path| {
            let mut answer = host.get(&path);
            answer.as_object_mut().unwrap().remove("last_seen_ms");
            answer
        })
        .collect()
}

fn refused(host: &Host, body: &Value) {
    let (status, answer) = host.ask("POST", DELTA, Some(body));
    assert_eq!(status, 409, "{answer}");
    assert_eq!(answer["error"], "catalog_revision_mismatch");
}

#[test]
fn a_state_without_its_catalog_is_kept_as_the_full_one_would_be() {
    let place = Place::new("control-delta");
    let host = place.start_with_token(OWNER);
    assert!(
        host.get("/server-info")["capabilities"]["features"]
            .as_array()
            .unwrap()
            .contains(&json!("client_control_state_delta"))
    );
    let (token, _) = pair(&host, "Desktop", "full");
    let (limited, _) = pair(&host, "Watch", "limited");
    let mut snapshot = registry();
    snapshot["commands"][0]["params_schema"]["properties"]["factor"]["multipleOf"] =
        json!(0.30000000000000004);
    let full = host.post("/client-control/state", snapshot.clone());
    assert_eq!(full["ok"], true);
    assert_eq!(full["revision"], 1);
    let catalog = &full["catalog_revision"];
    assert!(catalog.as_str().is_some_and(|c| !c.is_empty()), "{full}");
    let path = "/client-control/devices/d/state";
    let (status, put) = host.ask("PUT", path, Some(&snapshot));
    assert_eq!((status, &put["revision"]), (200, &json!(2)));
    assert_eq!(&put["catalog_revision"], catalog);

    snapshot["ui"]["composer_text"] = json!("a longer draft");
    snapshot["settings"]["appearance"]["theme"] = json!("newer");
    // Everything but the catalog is replaced, so what the app no longer says is gone.
    snapshot.as_object_mut().unwrap().remove("hosts");
    let body = delta(&snapshot, catalog);
    assert_eq!(host.ask_as("", "POST", DELTA, Some(&body)).0, 401);
    assert_eq!(host.ask_as(&limited, "POST", DELTA, Some(&body)).0, 403);
    let (status, answer) = host.ask_as(&token, "POST", DELTA, Some(&body));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(
        answer,
        json!({"ok":true,"revision":3,"catalog_revision":catalog})
    );
    let mut after_delta = told(&host, "d");
    assert_eq!(after_delta[0]["commands"], snapshot["commands"]);
    assert_eq!(after_delta[0]["revision"], 3);
    host.post("/client-control/state", snapshot.clone());
    after_delta[0]["revision"] = json!(4);
    assert_eq!(after_delta, told(&host, "d"));

    // A command of a catalog the delta left out can still be sent.
    host.post(DELTA, body.clone());
    host.post(
        "/client-control/commands",
        json!({"target":"d","action":"future.zoom"}),
    );

    // The catalog is kept, so its revision holds over a restart.
    host.kill();
    let host = place.start_with_token(OWNER);
    assert_eq!(host.post(DELTA, body)["revision"], 6);
    assert_eq!(host.get(path)["commands"], snapshot["commands"]);
}

#[test]
fn a_delta_is_refused_unless_it_names_the_catalog_its_device_has() {
    let place = Place::new("control-delta-refused");
    let host = place.start_with_token(OWNER);
    let mut snapshot = registry();
    // No device, then a device that never said what it can do.
    refused(&host, &delta(&snapshot, &json!("unknown")));
    assert_eq!(host.get("/client-control/devices")["devices"], json!([]));
    let answer = sync(&host, "d", "desktop", "old");
    assert_eq!(answer["catalog_revision"], Value::Null);
    refused(&host, &delta(&snapshot, &answer["catalog_revision"]));

    let first = host.post("/client-control/state", snapshot.clone())["catalog_revision"].clone();
    let mut other = snapshot.clone();
    other["device_id"] = json!("other");
    let others = host.post("/client-control/state", other)["catalog_revision"].clone();
    assert_ne!(first, others, "one catalog on two devices");
    let mut unnamed = delta(&snapshot, &first);
    unnamed.as_object_mut().unwrap().remove("catalog_revision");
    refused(&host, &unnamed);
    for wrong in [Value::Null, json!(""), json!(1), others] {
        refused(&host, &delta(&snapshot, &wrong));
    }

    snapshot["commands"][0]["available"] = json!(false);
    let second = host.post("/client-control/state", snapshot.clone())["catalog_revision"].clone();
    assert_ne!(first, second);
    let before = told(&host, "d");
    refused(&host, &delta(&snapshot, &first));

    // The catalog itself belongs to a full state, and the rest is checked as there.
    let mut both = delta(&snapshot, &second);
    both["commands"] = snapshot["commands"].clone();
    let (status, answer) = host.ask("POST", DELTA, Some(&both));
    assert_eq!(status, 400);
    assert_eq!(answer["error"], "commands_not_allowed");
    both["commands"] = Value::Null;
    assert_eq!(host.ask("POST", DELTA, Some(&both)).0, 400);
    let mut invalid = delta(&snapshot, &second);
    invalid["ui"]["route"] = json!(1);
    let (status, answer) = host.ask("POST", DELTA, Some(&invalid));
    assert_eq!(status, 400);
    assert_eq!(answer["error"], "invalid_device_state");
    for body in [json!([]), json!({"catalog_revision":second})] {
        assert_eq!(host.ask("POST", DELTA, Some(&body)).0, 400);
    }
    assert_eq!(told(&host, "d"), before, "a refused delta changes nothing");

    // A receipt may replace the catalog too.
    let sent = host.post(
        "/client-control/commands",
        json!({"target":"d","action":"state.refresh"}),
    );
    let command = sent["commands"][0]["command_id"].as_str().unwrap();
    let mut emptied = snapshot.clone();
    emptied["commands"] = json!([]);
    host.post(
        &format!("/client-control/commands/{command}/receipt"),
        json!({"device_id":"d","status":"applied","state":emptied}),
    );
    refused(&host, &delta(&snapshot, &second));
    // A catalog of no commands is a catalog.
    let empty = host.post("/client-control/state", emptied.clone())["catalog_revision"].clone();
    host.post(DELTA, delta(&emptied, &empty));
    assert_eq!(
        host.get("/client-control/devices/d/commands")["commands"],
        json!([])
    );
}

#[path = "client_control/attribution.rs"]
mod attribution;
#[path = "client_control/by_agent.rs"]
pub(super) mod by_agent;
#[path = "client_control/page.rs"]
mod page;
