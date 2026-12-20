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
fn real_agent_tool_preset_and_rollback() {
    let place = Place::new("control-tool");
    let host = place.start_with_token(OWNER);
    let agent = clarp_host::tool_token(OWNER);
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
    let cli = |args: &[&str]| -> Value {
        let out = place
            .command(&app)
            .env("POD_TOOL_TOKEN", &agent)
            .env("POD_HOST_ADDR", &host.address)
            .env("POD_SESSION", "alice")
            .args(args)
            .args(["--device", "d", "--json"])
            .ended();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };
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
