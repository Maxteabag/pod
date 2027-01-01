use super::*;

/// A whole Host, a made-up Hotseat and a stand-in for the reset command: every Claude account
/// is out for one hour only, its week has room, and another model's week is full for 5 days.
#[test]
fn review_claude_asks_for_a_reset_an_hour_before_room() {
    let place = Place::new("claude-reset-review");
    let hotseat = place.root.join("hotseat");
    program(&hotseat, r#"#!/bin/sh
echo "$1" >> "$(dirname "$0")/calls"
now=$(date +%s); soon=$((now + 3600)); week=$((now + 5 * 86400))
case "$1" in
list)
  u="\"usage\":{\"used_5h\":1.0,\"reset_5h\":$soon,\"used_7d\":0.3,\"reset_7d\":$week,\"scoped\":[{\"model\":\"Fable\",\"used\":1.0,\"reset\":$week}]}"
  printf '{"accounts":[{"alias":"one","is_active":true,%s},{"alias":"two",%s}]}\n' "$u" "$u" ;;
codex) echo '{"accounts":[]}' ;;
*) exit 2 ;;
esac
"#);
    let asked = place.root.join("asked");
    let reset = place.root.join("reset");
    program(&reset, &format!("#!/bin/sh\ncat >> '{}'\necho '{{\"status\":\"not_applicable\"}}'\n", asked.display()));
    let folder = sealed::home(&place.root).join(".config/clarp-host");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("config.toml"), format!("[agents]\nclaude_reset_command = [\"{}\"]\n", reset.display())).unwrap();
    let host = place.start_in("", &[
        "--accounts", "select", "--seats-tool", hotseat.to_str().unwrap(),
        "--janitors-checked-every-ms", "100", "--config", folder.to_str().unwrap(),
    ], &[("CLARP_CLAUDE_PROGRAM", "/bin/false"), ("CLARP_CODEX_PROGRAM", "/bin/false")]);
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"].as_str().unwrap().to_string();
    let job = host.post("/janitors", json!({"session":scanner,"template_id":"account-hotseat"}));
    host.post(&format!("/janitors/{scanner}/enabled"), json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}));
    let began = Instant::now();
    while !asked.exists() && began.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    println!("REVIEW host asked the stand-in: {:?}", std::fs::read_to_string(&asked).ok());
}
