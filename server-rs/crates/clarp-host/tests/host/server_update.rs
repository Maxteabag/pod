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

#[test]
fn server_update_owner_only_and_unsupported() {
    let place = Place::new("update-auth");
    let host = place.start_with_token(OWNER);
    let post = |token| host.ask_as(token, "POST", UPDATE, Some(&json!({})));
    assert_eq!(post("").0, 401);
    let tools = clarp_host::tool_token(OWNER);
    assert_eq!(post(&tools).0, 403);
    let (limited, _) = pair(&host, "limited", "limited");
    assert_eq!(post(&limited).0, 403);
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
    assert_eq!(post(paired["device"]["token"].as_str().unwrap()).0, 403);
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
    let native = installed(&place);
    for opt in [
        ("CLARP_DISABLE_IN_APP_UPDATE", "1"),
        ("POD_HOST_MODE", "managed"),
    ] {
        let disabled = start(&native, "http://127.0.0.1:1", &[opt]);
        assert_eq!(disabled.ask("POST", UPDATE, None).0, 409);
    }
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
    let post = || host.ask_as(&phone, "POST", UPDATE, None);
    let lock = place.root.join("run/self-update.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let held = fs::File::create(lock).unwrap();
    held.lock().unwrap();
    assert_eq!(post().1["message"], "Update already in progress.");
    drop(held);
    let (code, reply) = post();
    assert_eq!(code, 200, "{reply}");
    assert_eq!(reply["updating"], true);
    assert_eq!(reply["latest_version"], &NEW[..12]);
    assert_eq!(post().1["message"], "Update already in progress.");
    drop(host);
    let attempt = || {
        serde_json::from_slice::<Value>(&fs::read(place.root.join("run/self-update.json")).unwrap())
            .unwrap()
    };
    wait_for("the detached installer to reject corrupt assets", || {
        attempt()["result"] == "failed"
    });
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

    // Retry from the owner's CLI with a complete, verified release fixture.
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
    let (code, stdout, stderr) = tool(&restarted, &place.root, None, &["pod-admin", "update"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("Host update started"), "{stdout}");
    let home = sealed::home(&place.root);
    wait_for("verified installer", || home.join("ready").is_file());
    assert!(
        restarted.get(UPDATE)["status_message"]
            .as_str()
            .unwrap()
            .contains("Updating Host")
    );
    assert_eq!(
        restarted.ask("POST", UPDATE, None).1["message"],
        "Update already in progress."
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
        let second = host.ask("POST", UPDATE, None);
        assert_eq!(second.1["message"], "Update already in progress.");
        assert_eq!(first.join().unwrap().0, 503);
        assert!(started.elapsed() < Duration::from_secs(10), "{address}");
        assert!(!place.root.join("run/self-update.json").exists());
    });
}
