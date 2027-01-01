//! A Host reads the owner's settings only from the folder it is named (issue 780): one file a
//! piece, declared in `host.rs`.

use super::*;

/// A Hotseat whose two Claude accounts are both spent, the soonest back in five days: the
/// owner's rule for a banked reset holds. Every call is written down beside it.
pub(super) const HOTSEAT: &str = r#"#!/bin/sh
echo "$1" >> "$(dirname "$0")/calls"
now=$(date +%s)
soon=$((now + 3600)); week=$((now + 5 * 86400))
case "$1" in
list)
  printf '{"accounts":[{"alias":"one","is_active":true,"usage":{"used_5h":1.0,"reset_5h":%s,"used_7d":1.0,"reset_7d":%s}},{"alias":"two","usage":{"used_5h":1.0,"reset_5h":%s,"used_7d":1.0,"reset_7d":%s}}]}\n' "$soon" "$week" "$soon" "$week"
  ;;
codex) printf '%s\n' '{"accounts":[]}' ;;
*) exit 2 ;;
esac
"#;

pub(super) const REFUSAL: &str = r#"#!/bin/sh
case "$1" in
  auth) echo '{"loggedIn":true}'; exit 0 ;;
  --version) echo '1.0.0'; exit 0 ;;
  exec)
    cat >/dev/null
    echo '{"type":"thread.started","thread_id":"00000000-0000-7000-8000-000000001157"}'
    echo '{"type":"turn.started"}'
    echo '{"type":"turn.failed","error":{"message":"You have hit your usage limit. Try again later."}}' ;;
  *)
    read -r message
    echo '{"type":"system","subtype":"init","session_id":"stand-in"}'
    echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","rateLimitType":"five_hour"}}'
    echo '{"type":"result","subtype":"success","is_error":true,"result":"Claude usage limit reached: out for now","session_id":"stand-in"}' ;;
esac
exit 1
"#;

pub(super) fn wait_for_quota(host: &Host, provider: &str) {
    host.post(
        "/agents",
        json!({"session":"waiting","name":"waiting","backend":provider}),
    );
    host.send("waiting", "test", "quota");
    wait_for("an actual waiting turn", || {
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["session"] == "waiting" && a["live_activity"]["state"] == "limited")
    });
}

/// A Host on a pool that is spent, in a place whose installed folder names a reset command.
/// Answers the Host and the file the command leaves when it runs.
fn spent_pool(name: &str, named: bool) -> (Place, Host, PathBuf) {
    let place = Place::new(name);
    let hotseat = place.root.join("hotseat");
    program(&hotseat, HOTSEAT);
    let ran = place.root.join("reset-ran");
    let reset = place.root.join("reset");
    program(
        &reset,
        &format!(
            "#!/bin/sh\ncat > /dev/null\n: > '{}'\nprintf '%s\\n' '{{\"status\":\"no_pending\"}}'\n",
            ran.display()
        ),
    );
    // The installed Host's folder, where its installer puts it in this place's home.
    let folder = sealed::home(&place.root).join(".config/clarp-host");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("config.toml"),
        format!(
            "codex_chat_lane = true\ncodex_lane_most = 6\n\
             [agents]\nclaude_reset_command = [\"{}\"]\n",
            reset.display()
        ),
    )
    .unwrap();
    let mut more = vec![
        "--accounts".to_string(),
        "select".to_string(),
        "--seats-tool".to_string(),
        hotseat.display().to_string(),
        "--janitors-checked-every-ms".to_string(),
        "100".to_string(),
    ];
    if named {
        more.extend(["--config".to_string(), folder.display().to_string()]);
    }
    let more: Vec<&str> = more.iter().map(String::as_str).collect();
    let backend = place.root.join("refusal");
    program(&backend, REFUSAL);
    let host = place.start_in(
        "",
        &more,
        &[
            ("CLARP_CLAUDE_PROGRAM", backend.to_str().unwrap()),
            ("ANTHROPIC_MODEL", "claude-opus"),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    wait_for_quota(&host, "claude");
    // The switcher runs as the Hotseat janitor of an agent.
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    let job = host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat"}),
    );
    let enabled = host.post(
        &format!("/janitors/{scanner}/enabled"),
        json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
    );
    assert_eq!(enabled["janitor"]["enabled"], true);
    (place, host, ran)
}

fn read_the_pool(place: &Place) {
    wait_for("the switcher to read the pool", || {
        std::fs::read_to_string(place.root.join("calls")).is_ok_and(|calls| calls.contains("list"))
    });
}

#[test]
fn a_host_started_without_config_never_runs_the_reset_command_the_installed_folder_names() {
    // Named the folder, the Host runs the command on this pool: the case is one that spends.
    let (place, _host, ran) = spent_pool("config-named", true);
    read_the_pool(&place);
    wait_for("the named folder's reset command to run", || ran.exists());

    // Named none, the same pool and the same folder spend nothing.
    let (place, host, ran) = spent_pool("config-unnamed", false);
    read_the_pool(&place);
    wait_for("the Host to say it was named no folder", || {
        host.heard
            .lock()
            .unwrap()
            .contains("started without --config")
    });
    // The read and the decision on it are one pass; what it would run starts at once.
    std::thread::sleep(Duration::from_secs(3));
    assert!(!ran.exists(), "no reset command runs without --config");

    // Nor does it read the installed folder's lane settings, or write into it.
    let installed = sealed::home(&place.root).join(".config/clarp-host/config.toml");
    let before = std::fs::read(&installed).unwrap();
    let lanes = host.get("/lane-settings");
    assert_eq!(lanes["codex_chat_lane"], false, "{lanes}");
    assert_eq!(lanes["most"], 8, "the default, not the folder's 6: {lanes}");
    let (status, refused) = host.ask("POST", "/lane-settings", Some(&json!({"memory_mb": 3000})));
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("config_unwritable"))
    );
    assert_eq!(std::fs::read(&installed).unwrap(), before);
}
