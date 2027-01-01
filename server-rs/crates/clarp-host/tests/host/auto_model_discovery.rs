//! Offline integration tests for:
//! 1. Live Anthropic `GET /v1/models` and Antigravity `agy acp` `availableModels` discovery
//!    with 6-hour disk caching and login/version invalidation.
//! 2. Validated cached remote `catalogue.json` fallback with 3-tier layering.
//! 3. Managed staged CLI toolchain updater (`GET`/`POST /toolchain-update`) with immutable
//!    sibling directories, `--version` smoke testing, atomic `install.conf` updates, and gating.

use super::*;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};

const OWNER: &str = "discovery-owner";
const TOOLCHAIN_PATH: &str = "/toolchain-update";

fn spawn_http_mock<F>(handler: F) -> (String, Arc<AtomicUsize>)
where
    F: Fn(&str, &[(String, String)]) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&hits);
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            let path = request_line
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .to_string();
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                }
            }
            hits_bg.fetch_add(1, Ordering::SeqCst);
            let (status, body) = handler(&path, &headers);
            let _ = write!(
                stream,
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, hits)
}

fn find_model<'a>(options: &'a Value, provider: &str, id: &str) -> Option<&'a Value> {
    options["providers"][provider]["models"]
        .as_array()?
        .iter()
        .find(|m| m["id"] == id)
}

#[test]
fn live_anthropic_and_remote_catalogue_discovery_layer_and_cache_on_disk() {
    let place = Place::new("auto-discovery-anthropic");
    let fake_claude = place.root.join("fake-claude");
    write_program(
        &fake_claude,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo '2.1.355 (Claude Code)'; exit 0; fi\nexit 0\n",
    );

    let (api_url, api_hits) = spawn_http_mock(|path, headers| {
        assert_eq!(path, "/v1/models?limit=100");
        assert!(
            headers
                .iter()
                .any(|(k, v)| k == "x-api-key" && v == "sk-test-live-1")
                || headers
                    .iter()
                    .any(|(k, v)| k == "authorization" && v == "Bearer sk-oauth-2"),
            "unexpected headers: {headers:?}"
        );
        let body = json!({
            "data": [
                {"id": "claude-opus-5-8", "display_name": "Claude Opus 5.8"},
                {"id": "claude-sonnet-5-7", "display_name": "Live Sonnet 5.7"},
            ]
        })
        .to_string();
        (200, body)
    });

    let (remote_url, _remote_hits) = spawn_http_mock(|_path, _headers| {
        let body = json!({
            "claude": {
                "shown": {"label": "Claude"},
                "models": [
                    {"id": "claude-sonnet-5-7", "label": "Remote Sonnet 5.7", "default_effort": null, "supported_efforts": ["low", "high"]},
                    {"id": "claude-fable-5-4", "label": "Remote Fable 5.4", "default_effort": null, "supported_efforts": ["low", "medium", "high", "xhigh", "max"]}
                ]
            },
            "codex": {
                "shown": {"label": "Codex"},
                "models": [
                    {"id": "gpt-6.5-astra", "label": "GPT-6.5 Astra", "default_effort": "medium", "supported_efforts": ["low", "medium", "high"]}
                ]
            }
        })
        .to_string();
        (200, body)
    });

    let env = [
        ("CLARP_CLAUDE_PROGRAM", fake_claude.to_str().unwrap()),
        ("ANTHROPIC_API_KEY", "sk-test-live-1"),
        ("POD_ANTHROPIC_MODELS_BASE_URL", api_url.as_str()),
        ("POD_REMOTE_CATALOGUE_URL", remote_url.as_str()),
    ];
    let host = place.start_in(OWNER, &[], &env);

    // Wait for cold live probe to populate (it finishes in a few ms against loopback).
    let mut options = Value::Null;
    wait_for("live Anthropic + remote catalogue discovery", || {
        options = host.get("/agent-model-options");
        find_model(&options, "claude", "claude-opus-5-8").is_some()
            && find_model(&options, "claude", "claude-fable-5-4").is_some()
    });

    // Layer 1: Live Anthropic /v1/models wins over remote catalogue on shared IDs.
    let opus = find_model(&options, "claude", "claude-opus-5-8").unwrap();
    assert_eq!(opus["label"], "Claude Opus 5.8");
    assert_eq!(opus["source"]["kind"], "api_probe");
    assert_eq!(opus["source"]["detail"], "anthropic /v1/models");
    assert_eq!(
        opus["supported_efforts"],
        json!(["low", "medium", "high", "xhigh", "max"])
    );
    let sonnet = find_model(&options, "claude", "claude-sonnet-5-7").unwrap();
    assert_eq!(sonnet["label"], "Live Sonnet 5.7");
    assert_eq!(sonnet["source"]["kind"], "api_probe");

    // Layer 2: Validated cached remote catalogue fills claude-fable-5-4 and gpt-6.5-astra.
    let fable = find_model(&options, "claude", "claude-fable-5-4").unwrap();
    assert_eq!(fable["label"], "Remote Fable 5.4");
    assert_eq!(fable["source"]["kind"], "remote_catalogue");
    let gpt = find_model(&options, "codex", "gpt-6.5-astra").unwrap();
    assert_eq!(gpt["source"]["kind"], "remote_catalogue");

    // Layer 3: Bundled static fallback remains present.
    let bundled = find_model(&options, "claude", "claude-opus-5-6").unwrap();
    assert_eq!(bundled["source"]["kind"], "static_fallback");

    // Both disk caches were persisted atomically under data_dir.
    assert!(place.root.join("data/model-discovery-cache.json").is_file());
    assert!(
        place
            .root
            .join("data/remote-catalogue-cache.json")
            .is_file()
    );
    let hits_after_first = api_hits.load(Ordering::SeqCst);
    assert_eq!(hits_after_first, 1);

    // Restart with same API key: serves cached Anthropic probe from disk without another HTTP call.
    drop(host);
    let host2 = place.start_in(OWNER, &[], &env);
    let mut options2 = Value::Null;
    wait_for("cached Anthropic discovery after restart", || {
        options2 = host2.get("/agent-model-options");
        find_model(&options2, "claude", "claude-opus-5-8").is_some()
    });
    assert_eq!(api_hits.load(Ordering::SeqCst), hits_after_first);

    // Switch to OAuth credential file: login digest changes, invalidating the 6h cache.
    drop(host2);
    let claude_dir = sealed::home(&place.root).join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join(".credentials.json"),
        json!({"claudeAiOauth": {"accessToken": "sk-oauth-2", "expiresAt": 4_102_444_800_000_i64}})
            .to_string(),
    )
    .unwrap();
    let oauth_env = [
        ("CLARP_CLAUDE_PROGRAM", fake_claude.to_str().unwrap()),
        ("POD_ANTHROPIC_MODELS_BASE_URL", api_url.as_str()),
        ("POD_REMOTE_CATALOGUE_URL", remote_url.as_str()),
    ];
    let host3 = place.start_in(OWNER, &[], &oauth_env);
    wait_for("OAuth login invalidates discovery cache", || {
        let opts = host3.get("/agent-model-options");
        find_model(&opts, "claude", "claude-opus-5-8").is_some()
            && api_hits.load(Ordering::SeqCst) > hits_after_first
    });
    assert_eq!(api_hits.load(Ordering::SeqCst), hits_after_first + 1);
}

#[test]
fn agy_acp_falls_back_from_empty_agy_models_to_live_acp_available_models_and_caches() {
    let place = Place::new("auto-discovery-agy-acp");
    let fake_agy = place.root.join("fake-agy");
    let version_file = place.root.join("agy-version.txt");
    let probe_count = place.root.join("acp-probes.log");
    fs::write(&version_file, "1.6.2\n").unwrap();
    write_program(
        &fake_agy,
        &format!(
            r#"#!/usr/bin/env python3
import json, pathlib, sys
args = sys.argv[1:]
if args == ["--version"]:
    print(pathlib.Path({ver:?}).read_text().strip())
    sys.exit(0)
if args == ["models"]:
    # The standalone probe must still run first and gets no ACP flags.
    pathlib.Path({log:?} + ".models").touch()
    sys.exit(0)
if args and args[0] == "acp":
    with open({log:?}, "a") as fh:
        fh.write(" ".join(args) + "\n")
    ver = pathlib.Path({ver:?}).read_text().strip()
    for raw in sys.stdin:
        msg = json.loads(raw)
        if msg.get("method") == "initialize":
            print(json.dumps({{"jsonrpc":"2.0","id":msg["id"],"result":{{"protocolVersion":1}}}}), flush=True)
        elif msg.get("method") == "session/new":
            model_id = "gemini-5-nova-high" if ver == "1.6.2" else "gemini-5-pulsar-high"
            print(json.dumps({{"jsonrpc":"2.0","id":msg["id"],"result":{{
                "sessionId":"s-probe",
                "models":{{"availableModels":[
                    {{"modelId":model_id,"name":"Gemini 5 Live (High)"}}
                ]}}
            }}}}), flush=True)
            sys.exit(0)
"#,
            ver = version_file.to_str().unwrap(),
            log = probe_count.to_str().unwrap(),
        ),
    );

    let env = [("CLARP_AGY_PROGRAM", fake_agy.to_str().unwrap())];
    let host = place.start_in(OWNER, &[], &env);
    let mut options = Value::Null;
    wait_for("agy-acp live ACP availableModels discovery", || {
        options = host.get("/agent-model-options");
        find_model(&options, "agy-acp", "gemini-5-nova-high").is_some()
    });
    assert_eq!(
        options["providers"]["agy-acp"]["source"]["kind"],
        "cli_probe"
    );
    assert_eq!(
        options["providers"]["agy-acp"]["source"]["detail"],
        "agy acp availableModels"
    );
    assert!(place.root.join("acp-probes.log.models").is_file());
    let launch = fs::read_to_string(&probe_count).unwrap();
    assert_eq!(launch.lines().count(), 1);
    assert!(
        launch
            .split_whitespace()
            .any(|arg| arg == "--disable-telemetry")
    );

    // Restart with same agy --version: served from 6h disk cache, no second ACP spawn.
    drop(host);
    let host2 = place.start_in(OWNER, &[], &env);
    wait_for("agy-acp served from disk cache", || {
        let opts = host2.get("/agent-model-options");
        find_model(&opts, "agy-acp", "gemini-5-nova-high").is_some()
    });
    assert_eq!(fs::read_to_string(&probe_count).unwrap().lines().count(), 1);

    // Upgrade agy --version: invalidates disk cache and discovers gemini-5-pulsar-high.
    drop(host2);
    fs::write(&version_file, "1.6.3\n").unwrap();
    let host3 = place.start_in(OWNER, &[], &env);
    wait_for("agy-acp re-probes after version change", || {
        let opts = host3.get("/agent-model-options");
        find_model(&opts, "agy-acp", "gemini-5-pulsar-high").is_some()
    });
    assert_eq!(fs::read_to_string(&probe_count).unwrap().lines().count(), 2);
}

fn native_install_place(name: &str) -> (Place, Place) {
    let root = Place::new(name);
    let place = Place::at(root.root.join("clarp-host"));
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
    fs::write(
        place.root.join("data/DEPLOYED_VERSION"),
        "123456789abc0000000000000000000000000000",
    )
    .unwrap();
    fs::write(place.root.join("libexec/install-host"), "").unwrap();
    (root, place)
}

#[test]
fn toolchain_update_stages_immutable_sibling_smoke_tests_and_updates_install_conf() {
    let (_root, place) = native_install_place("toolchain-stage");
    let config_root = place.root.join("config");
    let config_dir = config_root.join("clarp-host");

    // Existing active claude 2.1.355 directory (must NEVER be mutated in place!).
    let active_dir = place.root.join("toolchains/claude-2.1.355");
    let active_bin = active_dir.join("bin/claude");
    fs::create_dir_all(active_bin.parent().unwrap()).unwrap();
    let active_script = "#!/bin/sh\necho '2.1.355 (Claude Code)'\n";
    write_program(&active_bin, active_script);

    // Seed install.conf with existing settings + active claude.
    fs::write(
        config_dir.join("install.conf"),
        format!(
            "accounts=select\nclaude={}\nrelay=on\n",
            active_bin.display()
        ),
    )
    .unwrap();

    // Fake bundled Node + npm under share_dir/toolchains/runtime/node/22.0.0/bin.
    let node_bin = place.root.join("toolchains/runtime/node/22.0.0/bin");
    fs::create_dir_all(&node_bin).unwrap();
    write_program(&node_bin.join("node"), "#!/bin/sh\nexec /bin/sh \"$@\"\n");
    write_program(
        &node_bin.join("npm"),
        r#"#!/bin/sh
set -eu
prefix=""
pkg=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --prefix) prefix="$2"; shift 2 ;;
    --registry) shift 2 ;;
    install|--no-audit|--no-fund|--omit=dev) shift ;;
    *) pkg="$1"; shift ;;
  esac
done
ver="${pkg##*@}"
mkdir -p "$prefix/node_modules/.bin"
cat > "$prefix/node_modules/.bin/claude" <<EOF
#!/bin/sh
echo "$ver (Claude Code)"
EOF
chmod +x "$prefix/node_modules/.bin/claude"
"#,
    );

    let (reg_url, _hits) = spawn_http_mock(|path, _headers| match path {
        "/@anthropic-ai/claude-code/latest" => (200, json!({"version": "2.1.356"}).to_string()),
        "/@openai/codex/latest" => (200, json!({"version": "0.177.1"}).to_string()),
        _ => (404, "{}".to_string()),
    });

    let env = [
        ("CLARP_SHARE_DIR", place.root.to_str().unwrap()),
        ("CLARP_CONFIG_DIR", config_dir.to_str().unwrap()),
        ("XDG_CONFIG_HOME", config_root.to_str().unwrap()),
        ("CLARP_CLAUDE_PROGRAM", active_bin.to_str().unwrap()),
        ("POD_NPM_REGISTRY_BASE_URL", reg_url.as_str()),
    ];
    let host = place.start_in(OWNER, &[], &env);

    // Auth & limited-scope checks on POST /toolchain-update.
    let (limited, _) = pair(&host, "limited", "limited");
    assert_eq!(
        host.ask_as("", "POST", TOOLCHAIN_PATH, Some(&json!({}))).0,
        403
    );
    assert_eq!(
        host.ask_as(&limited, "POST", TOOLCHAIN_PATH, Some(&json!({})))
            .0,
        403
    );

    // GET /toolchain-update reports available claude upgrade.
    let status = host.get(TOOLCHAIN_PATH);
    assert_eq!(status["can_update"], true, "{status}");
    assert_eq!(status["checked"], true, "{status}");
    assert_eq!(status["tools"]["claude"]["current_version"], "2.1.355");
    assert_eq!(status["tools"]["claude"]["latest_version"], "2.1.356");
    assert_eq!(status["tools"]["claude"]["update_available"], true);

    // POST /toolchain-update stages immutable sibling directory & updates install.conf.
    let (code, body) = host.ask("POST", TOOLCHAIN_PATH, Some(&json!({"tools": ["claude"]})));
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["ok"], true, "{body}");
    assert_eq!(body["restart_required"], true, "{body}");
    assert_eq!(body["updated_tools"], json!(["claude"]));
    assert_eq!(body["tools"]["claude"]["status"], "staged");
    assert_eq!(body["tools"]["claude"]["staged_version"], "2.1.356");

    let expected_staged = place.root.join("toolchains/claude-2.1.356/bin/claude");
    assert!(expected_staged.is_file());
    assert_eq!(
        body["tools"]["claude"]["staged_path"],
        expected_staged.display().to_string()
    );

    // Active toolchain directory was NEVER mutated in place.
    assert_eq!(fs::read_to_string(&active_bin).unwrap(), active_script);

    // install.conf was atomically updated while preserving unrelated lines.
    let conf = fs::read_to_string(config_dir.join("install.conf")).unwrap();
    assert!(conf.contains("accounts=select\n"), "{conf}");
    assert!(conf.contains("relay=on\n"), "{conf}");
    assert!(
        conf.contains(&format!("claude={}\n", expected_staged.display())),
        "{conf}"
    );

    // Follow-up GET sees staged_version 2.1.356 and update_available == false.
    let after = host.get(TOOLCHAIN_PATH);
    assert_eq!(after["tools"]["claude"]["staged_version"], "2.1.356");
    assert_eq!(after["tools"]["claude"]["update_available"], false);
}

#[test]
fn toolchain_update_is_gated_off_when_disabled_or_managed() {
    for opt in [
        ("CLARP_DISABLE_IN_APP_UPDATE", "1"),
        ("POD_HOST_MODE", "managed"),
    ] {
        let (_root, place) = native_install_place("toolchain-gated");
        let config_root = place.root.join("config");
        let config_dir = config_root.join("clarp-host");
        let env = [
            ("CLARP_SHARE_DIR", place.root.to_str().unwrap()),
            ("CLARP_CONFIG_DIR", config_dir.to_str().unwrap()),
            ("XDG_CONFIG_HOME", config_root.to_str().unwrap()),
            opt,
        ];
        let host = place.start_in(OWNER, &[], &env);
        let status = host.get(TOOLCHAIN_PATH);
        assert_eq!(status["can_update"], false, "{opt:?}: {status}");
        let (code, body) = host.ask("POST", TOOLCHAIN_PATH, Some(&json!({})));
        assert_eq!(code, 409, "{opt:?}: {body}");
        assert_eq!(body["can_update"], false);
    }
}
