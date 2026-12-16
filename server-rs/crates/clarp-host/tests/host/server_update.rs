use super::*;
use std::fs;

const OLD: &str = "123456789abc0000000000000000000000000000";
const NEW: &str = "abcdef1234560000000000000000000000000000";
const OWNER: &str = "test-owner";
const UPDATE: &str = "/server-update";

fn releases(responses: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<()>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let handle = std::thread::spawn(move || {
        let mut api = false;
        for (status, body) in responses {
            let (mut stream, _) = server.accept().unwrap();
            let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
            let path = if api {
                "/repos/example/host/releases/tags/nightly"
            } else {
                "/example/host/releases/download/nightly/COMMIT"
            };
            assert_eq!(lines.next().unwrap(), format!("GET {path} HTTP/1.1"));
            assert!(lines.any(|line| line.is_empty()));
            write!(stream, "HTTP/1.1 {status} Response\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            api = status == 404;
        }
    });
    (url, handle)
}

fn installed(root: &Place) -> Place {
    let place = Place {
        root: root.root.join("clarp-host"),
    };
    for dir in [
        "data",
        "logs",
        "work",
        "bin",
        "tmp",
        "libexec",
        "config/clarp-host",
    ] {
        fs::create_dir_all(place.root.join(dir)).unwrap();
    }
    fs::create_dir_all(sealed::home(&place.root)).unwrap();
    fs::write(place.root.join("data/DEPLOYED_VERSION"), OLD).unwrap();
    fs::write(place.root.join("libexec/install-host"), "").unwrap();
    place
}

fn start(place: &Place, url: &str, extra: &[(&str, &str)]) -> Host {
    let config = place.root.join("config");
    let config_dir = config.join("clarp-host");
    let mut env = vec![
        ("CLARP_SHARE_DIR", place.root.to_str().unwrap()),
        ("CLARP_CONFIG_DIR", config_dir.to_str().unwrap()),
        ("POD_RELEASE_CHECK_BASE_URL", url),
        ("POD_RELEASE_REPO", "example/host"),
        ("CLARP_RELEASE", "nightly"),
        ("XDG_CONFIG_HOME", config.to_str().unwrap()),
    ];
    env.extend_from_slice(extra);
    place.start_in(OWNER, &[], &env)
}

fn agent_turn(host: &Host, place: &Place) -> String {
    let session = host.new_agent("Updater");
    host.send(&session, "ready", "update-turn");
    wait_for("agent turn to finish", || host.state(&session) == "done");
    let id = bound_privacy::agent_id(host, &session);
    bound_privacy::first_turn_token(place, &id)
}

fn agent_update(host: &Host, place: &Place, turn: &str) -> (i32, String, String) {
    let out = place
        .host_command()
        .args(["tool", "pod-admin", "update"])
        .env("CLARP_HOST_ADDR", &host.address)
        .env("CLARP_TOOL_TOKEN", clarp_host::tool_token(OWNER))
        .env("CLARP_PROVIDER_TURN", turn)
        .ended();
    (
        out.status.code().unwrap(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn server_update_requires_a_bearer_and_a_full_scope() {
    let place = Place::new("update-auth");
    let host = place.start_with_token(OWNER);
    let post = |token| host.ask_as(token, "POST", UPDATE, Some(&json!({})));
    let turn = agent_turn(&host, &place);
    let tools = clarp_host::tool_token(OWNER);
    assert_eq!(post(&tools).0, 409);
    let (limited, _) = pair(&host, "limited", "limited");
    let call = br#"{"tool":"pod-admin","argv":["update"]}"#;
    let turn_header = [("X-Pod-Turn", turn.as_str())];
    for token in ["", "bad-token", &limited] {
        assert_eq!(
            fetch(&host, token, "POST", UPDATE, &turn_header, b"").status,
            403
        );
    }
    assert_eq!(
        fetch(&host, &limited, "POST", "/tools/run", &[], call).status,
        403
    );
    let cookie = format!("claude_pwa_token={OWNER}");
    let headers = [
        ("Cookie", cookie.as_str()),
        ("Content-Type", "application/json"),
    ];
    assert_eq!(fetch(&host, "", "POST", UPDATE, &headers, b"").status, 403);
    assert_eq!(
        fetch(&host, "", "POST", "/tools/run", &headers, call).status,
        403
    );
    assert_eq!(post("").0, 403);
    let (_, issued) = host.ask_as(
        &tools,
        "POST",
        "/pairing/issue",
        Some(&json!({"scope":"full","device_name":"tool"})),
    );
    let (_, paired) = host.ask_as(
        "",
        "POST",
        "/pairing/exchange",
        Some(&json!({"code":issued["code"],"device_name":"tool"})),
    );
    assert_eq!(post(paired["device"]["token"].as_str().unwrap()).0, 409);
    let (status, body) = post(OWNER);
    assert_eq!(status, 409);
    assert_eq!(body["ok"], false);
    assert_eq!(body["can_update_in_app"], false);
    assert_eq!(body["update_method"], "installer");
    assert_eq!(body["message"], body["error"]);
    assert!(
        body["update_command"]
            .as_str()
            .unwrap()
            .contains("install-from-release")
    );
    for opt in [
        ("CLARP_DISABLE_IN_APP_UPDATE", "1"),
        ("POD_HOST_MODE", "managed"),
    ] {
        let root = Place::new("update-disabled");
        let native = installed(&root);
        let disabled = start(&native, "http://127.0.0.1:1", &[opt]);
        assert_eq!(disabled.ask("POST", UPDATE, None).0, 409);
        let turn = agent_turn(&disabled, &native);
        let (exit, stdout, stderr) = agent_update(&disabled, &native, &turn);
        assert_eq!(exit, 69, "{stderr}");
        assert!(stdout.is_empty(), "{stdout}");
        assert!(
            stderr.contains("In-app Host updates are not supported"),
            "{stderr}"
        );
    }
}

#[test]
fn server_update_auto_update_requires_a_full_bearer_and_persists() {
    let place = Place::new("update-setting");
    let host = place.start_with_token(OWNER);
    let (limited, _) = pair(&host, "limited", "limited");
    let on = json!({"auto_update": true});
    let initial = host.get(UPDATE);
    assert_eq!(initial["auto_update"], false);
    assert_eq!(initial["updating"], false);
    for token in ["", "wrong", limited.as_str()] {
        assert_eq!(host.ask_as(token, "PATCH", UPDATE, Some(&on)).0, 403);
    }
    assert_eq!(
        host.ask("PATCH", UPDATE, Some(&json!({"auto_update":"true"})))
            .0,
        400
    );
    let tools = clarp_host::tool_token(OWNER);
    assert_eq!(host.ask_as(&tools, "PATCH", UPDATE, Some(&on)), (200, on));
    drop(host);
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get(UPDATE)["auto_update"], true);
    assert_eq!(host.get(UPDATE)["can_update_in_app"], false);
    let off = json!({"auto_update": false});
    assert_eq!(host.ask("PATCH", UPDATE, Some(&off)), (200, off));
    drop(host);
    assert_eq!(
        place.start_with_token(OWNER).get(UPDATE)["auto_update"],
        false
    );
}

#[test]
fn server_update_cache_force_fallback_offline() {
    let root = Place::new("update-cache");
    let place = installed(&root);
    let (url, server) = releases(vec![
        (200, NEW.into()),
        (200, OLD.into()),
        (404, String::new()),
        (
            200,
            json!({"target_commitish":OLD,"body":format!("built from {NEW}, with skills")})
                .to_string(),
        ),
        (200, "💥bad".into()),
    ]);
    let host = start(&place, &url, &[]);
    let turn = agent_turn(&host, &place);
    let get = |suffix: &str| host.ask("GET", &format!("{UPDATE}{suffix}"), None).1;
    let status = get("");
    assert_eq!(status["version"], OLD);
    assert_eq!(status["checked"], true);
    assert_eq!(status["can_update_in_app"], true);
    assert_eq!(status["in_app_update_supported"], true);
    assert_eq!(status["update_method"], "release");
    assert_eq!(status["latest_version"], &NEW[..12]);
    assert_eq!(status["update_available"], true);
    assert_eq!(get("")["latest_version"], &NEW[..12]);
    assert_eq!(get("?force=1")["update_available"], false);
    assert_eq!(host.ask("POST", UPDATE, None).1["updating"], false);
    assert_eq!(
        agent_update(&host, &place, &turn),
        (0, "Your Host is up to date.\n".into(), String::new())
    );
    assert!(!place.root.join("run/self-update.json").exists());
    assert_eq!(get("?force=true")["latest_version"], &NEW[..12]);
    assert_eq!(get("?force=1")["checked"], false);
    server.join().unwrap();
    let offline = get("?force=1");
    assert_eq!(offline["checked"], false);
    assert_eq!(offline["can_update_in_app"], true);
    assert!(
        offline["status_message"]
            .as_str()
            .unwrap()
            .contains("Could not check")
    );
    assert_eq!(host.ask("POST", UPDATE, None).0, 503);
    let (exit, stdout, stderr) = agent_update(&host, &place, &turn);
    assert_eq!(exit, 1, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("Could not check for Host updates"),
        "{stderr}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn server_update_automatic_launch_requires_opt_in_and_skips_busy_installations() {
    use std::os::unix::fs::PermissionsExt;

    let root = Place::new("update-automatic");
    let place = installed(&root);
    let manager = place.root.join("bin/systemd-run");
    fs::write(&manager, "#!/bin/sh\necho launch >> \"$HOME/launches\"\n").unwrap();
    fs::set_permissions(&manager, fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", place.root.join("bin").display());
    let (url, release) = releases(vec![(200, NEW.into())]);
    let options = [("PATH", path.as_str()), ("INVOCATION_ID", "fixture")];
    let host = start(&place, &url, &options);
    let home = sealed::home(&place.root);
    assert!(!home.join("launches").exists());
    assert_eq!(
        host.ask("PATCH", UPDATE, Some(&json!({"auto_update":true})))
            .0,
        200
    );

    // Three installations start their automatic checks on the same cadence.
    // The busy and default-off ones must make no release metadata request.
    let unrequested = TcpListener::bind("127.0.0.1:0").unwrap();
    let unrequested_url = format!("http://{}", unrequested.local_addr().unwrap());
    let mut guarded = Vec::new();
    for enabled in [false, true] {
        let root = Place::new("update-guard");
        let place = installed(&root);
        let host = start(&place, &unrequested_url, &[]);
        let held = if enabled {
            let run = place.root.join("run");
            fs::create_dir_all(&run).unwrap();
            let lock = fs::File::create(run.join("self-update.lock")).unwrap();
            lock.lock().unwrap();
            assert_eq!(
                host.ask("PATCH", UPDATE, Some(&json!({"auto_update":true})))
                    .0,
                200
            );
            Some(lock)
        } else {
            None
        };
        guarded.push((host, held, place, root));
    }

    wait_within("automatic Host update", Duration::from_secs(140), || {
        home.join("launches").exists()
    });
    release.join().unwrap();
    let attempt: Value =
        serde_json::from_slice(&fs::read(place.root.join("run/self-update.json")).unwrap())
            .unwrap();
    assert_eq!(attempt["commit"], NEW);
    let (busy, _, _, _) = &guarded[1];
    wait_within(
        "automatic check to observe the install lock",
        Duration::from_secs(30),
        || {
            busy.heard.lock().unwrap().lines().any(|line| {
                line.contains("automatic Host update")
                    && line.contains("Update already in progress.")
            })
        },
    );
    unrequested.set_nonblocking(true).unwrap();
    assert_eq!(
        unrequested.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

// Exercise the real worker, bundled installer and checksum check without
// touching a user manager, network release, or the machine's installation.
#[cfg(target_os = "linux")]
#[test]
fn server_update_detached_single_flight_and_failure_survive_host_exit() {
    use std::os::unix::fs::PermissionsExt;
    let root = Place::new("update-detach");
    let place = installed(&root);
    let bin = place.root.join("bin");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let fake = |name: &str, script: &str| {
        let file = bin.join(name);
        fs::write(&file, format!("#!/bin/bash\nset -eu\n{script}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    };
    fake(
        "systemd-run",
        r#"
[[ $1 == --user && $2 == --unit=clarp-host-self-update-* && $3 == --collect ]]
echo launch >> "$HOME/launches"
shift 5
setsid "$@" </dev/null >/dev/null 2>&1 &
"#,
    );
    fake("systemctl", "exit 0");
    fake("loginctl", "echo yes");
    fake("id", r#"echo 1000"#);
    fake(
        "curl",
        r#"
[[ ${!#} == https://github.com/example/host/releases/download/nightly/* ]]
while [[ "$1" != -o ]]; do shift; done
asset=${3##*/}
if [[ -f "$HOME/assets/$asset" ]]; then
  cp "$HOME/assets/$asset" "$2"
elif [[ $asset == SHA256SUMS ]]; then
  for name in clarp-host-$(uname -m)-linux.tar.gz clarp-skills.tar.gz clarp-host-tools.tar.gz; do
    printf '%064d  %s\n' 0 "$name"
  done > "$2"
else
  echo corrupt > "$2"
fi
"#,
    );
    let (url, server) = releases(vec![(200, NEW.into()), (200, NEW.into())]);
    let options = [("PATH", path.as_str()), ("INVOCATION_ID", "mock")];
    let host = start(&place, &url, &options);
    let (phone, _) = pair(&host, "owner", "full");
    let turn = agent_turn(&host, &place);
    let tools = clarp_host::tool_token(OWNER);
    let post = || {
        let reply = fetch(&host, &tools, "POST", UPDATE, &[("X-Pod-Turn", &turn)], b"");
        (
            reply.status,
            serde_json::from_slice::<Value>(&reply.body).unwrap(),
        )
    };
    let lock = place.root.join("run/self-update.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = fs::File::create(lock).unwrap();
    held.lock().unwrap();
    assert_eq!(
        host.ask_as(&phone, "POST", UPDATE, None).1["message"],
        "Update already in progress."
    );
    drop(held);
    let (code, reply) = post();
    assert_eq!(code, 200, "{reply}");
    assert_eq!(reply["updating"], true);
    assert_eq!(reply["latest_version"], &NEW[..12]);
    assert!(
        reply["message"]
            .as_str()
            .unwrap()
            .contains("Host update started")
    );
    wait_for("signed update request attribution", || {
        host.heard.lock().unwrap().lines().any(|line| {
            line.contains("agent token (agent ") && line.contains("POST /server-update -> 200")
        })
    });
    drop(host);
    let attempt = || {
        serde_json::from_slice::<Value>(&fs::read(place.root.join("run/self-update.json")).unwrap())
            .unwrap()
    };
    wait_for("the detached installer to reject corrupt assets", || {
        attempt()["result"] == "failed"
    });
    let home = sealed::home(&place.root);
    assert_eq!(
        fs::read_to_string(home.join("launches")).unwrap(),
        "launch\n"
    );
    let log = fs::read_to_string(place.root.join("logs/self-update.log")).unwrap();
    assert!(log.contains("do not match"), "{log}");
    assert_eq!(log.matches("Updating Host to").count(), 1);
    let restarted = start(&place, &url, &options);
    assert!(
        restarted.ask("GET", UPDATE, None).1["status_message"]
            .as_str()
            .unwrap()
            .contains("failed")
    );
    server.join().unwrap();

    // Retry from the agent CLI with a complete, verified release fixture.
    // The stub install-host waits until the old process is gone before it
    // records --start. A second request must see the worker's file lock.
    let assets = sealed::home(&place.root).join("assets");
    fs::create_dir_all(&assets).unwrap();
    let built = place
        .command("/bin/bash")
        .current_dir(&assets)
        .env("COMMIT", NEW)
        .args([
            "-ec",
            r#"
mkdir -p skills server-rs/tools
echo "$COMMIT" > COMMIT
echo '{}' > skills/manifest.json
cat > server-rs/tools/install-host <<'SH'
set -eu
[[ $1 == --from && $3 == --skills-from && $5 == --start ]]
[[ $(cat "$2/COMMIT") == "$POD_EXPECTED_COMMIT" && -f "$4/manifest.json" ]]
touch "$HOME/ready"
for i in {1..300}; do
  if [[ -e "$HOME/continue" ]]; then echo started >> "$HOME/started"; exit 0; fi
  sleep .05
done
exit 1
SH
tar czf "clarp-host-$(uname -m)-linux.tar.gz" COMMIT
tar czf clarp-skills.tar.gz skills
tar czf clarp-host-tools.tar.gz server-rs
sha256sum *.tar.gz > SHA256SUMS
"#,
        ])
        .ended();
    assert!(built.status.success(), "{built:?}");
    let (code, stdout, stderr) = agent_update(&restarted, &place, &turn);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Host update started"), "{stdout}");
    wait_for("verified installer", || home.join("ready").is_file());
    assert_eq!(restarted.get(UPDATE)["updating"], true);
    assert!(
        restarted.get(UPDATE)["status_message"]
            .as_str()
            .unwrap()
            .contains("Updating Host")
    );
    assert_eq!(
        restarted.ask_as(&tools, "POST", UPDATE, None).1["message"],
        "Update already in progress."
    );
    assert_eq!(
        agent_update(&restarted, &place, &turn),
        (0, "Update already in progress.\n".into(), String::new())
    );
    assert_eq!(
        fs::read_to_string(home.join("launches")).unwrap(),
        "launch\nlaunch\n"
    );
    drop(restarted);
    fs::write(home.join("continue"), "").unwrap();
    wait_for("successful detached update", || {
        attempt()["result"] == "success"
    });
    assert_eq!(
        fs::read_to_string(home.join("started")).unwrap(),
        "started\n"
    );
}

#[test]
fn server_update_stalled_release_is_bounded_and_second_post_does_not_launch() {
    let root = Place::new("update-stall");
    let place = installed(&root);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let host = start(&place, &url, &[]);
    let turn = agent_turn(&host, &place);
    let address = host.address.clone();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| host.ask("POST", UPDATE, None));
        server.set_nonblocking(true).unwrap();
        let mut stalled = None;
        wait_for("first release check", || {
            stalled = server.accept().ok();
            stalled.is_some()
        });
        let started = Instant::now();
        let (code, stdout, stderr) = agent_update(&host, &place, &turn);
        assert_eq!(code, 0, "{stderr}");
        assert_eq!(stdout, "Update already in progress.\n");
        assert_eq!(first.join().unwrap().0, 503);
        assert!(started.elapsed() < Duration::from_secs(10), "{address}");
        assert!(!place.root.join("run/self-update.json").exists());
    });
}
