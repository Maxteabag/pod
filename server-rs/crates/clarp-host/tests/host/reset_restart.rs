//! A provider can spend a grant before the Host receives the receipt.
use super::*;
use std::fs;

#[test]
fn a_kill_after_spending_allows_only_a_read_and_an_unknown_answer_stays_held() {
    for (verified, modern) in [(false, false), (true, false), (false, true), (true, true)] {
        let place = Place::new("reset-restart");
        let reader = place.root.join("reader");
        let source = super::config_named::HOTSEAT;
        let reader_text = if modern {
            r#"#!/bin/sh
case "$1" in
  list) echo '{"accounts":[]}' ;;
  codex)
    week=$(($(date +%s)+432000))
    printf '{"accounts":[{"alias":"one","is_active":true,"usage":{"worst_used":1,"windows":[{"label":"codex primary weekly","used":1,"reset":%s}]}},{"alias":"two","usage":{"worst_used":1,"windows":[{"label":"codex primary weekly","used":1,"reset":%s}]}}]}\n' "$week" "$week" ;;
  *) touch "$(dirname "$0")/unexpected"; exit 1 ;;
esac
"#
        } else {
            source
        };
        program(&reader, reader_text);
        let command = place.root.join("stand-in");
        let service = if modern {
            r#"#!/bin/sh
# pod-reset-v1
cd "$(dirname "$0")" || exit 1
exec python3 -c '
import json, os, sys, time
from pathlib import Path
request=json.load(sys.stdin)
with open("requests", "a") as out: print(json.dumps(request),file=out)
reply = dict(attempt_id=request["attempt_id"],account="one")
if request["op"]=="prepare":
    reply.update(status="eligible")
elif request["op"]=="redeem":
    with open("spends", "a") as out: print("spent",file=out)
    parent=os.getppid()
    if not Path("accepted").exists():
        Path("accepted").touch()
        while os.getppid()==parent: time.sleep(.05)
        Path("exited").touch()
    reply.update(status="redeemed",verified=True)
elif Path("verified").exists():
    reply.update(status="reconciled",verified=True)
else: reply.update(status="no_pending")
print(json.dumps(reply))
'
"#
        } else {
            r#"#!/bin/sh
owner=$PPID
cd "$(dirname "$0")" || exit 1
request=$(cat)
echo "$request" >> requests
case "$request" in
  *reconcile_only*)
    if [ -f verified ]; then
      echo '{"status":"reconciled","verified":true,"account":"one"}'
    else
      echo '{"status":"no_pending"}'
    fi ;;
  *)
    echo spent >> spends
    if mkdir accepted 2>/dev/null; then
      while kill -0 "$owner" 2>/dev/null; do sleep .05; done
      touch exited
    fi
    echo '{"status":"redeemed","verified":true,"account":"one"}' ;;
esac
"#
        };
        // Keep the protocol marker immediately after the shebang.
        write_program(&command, service);
        if verified {
            fs::write(place.root.join("verified"), "").unwrap();
        }
        let config = place.root.join("synthetic");
        fs::create_dir(&config).unwrap();
        fs::write(
            config.join("config.toml"),
            format!(
                "[agents]\n{}_reset_command = [\"{}\"]\n",
                if modern { "codex" } else { "claude" },
                command.display()
            ),
        )
        .unwrap();
        let backend = place.root.join("refusal");
        program(&backend, super::config_named::REFUSAL);
        let start = || {
            place.start_in(
                "",
                &[
                    "--accounts",
                    "select",
                    "--config",
                    config.to_str().unwrap(),
                    "--seats-tool",
                    reader.to_str().unwrap(),
                    "--janitors-checked-every-ms",
                    "100",
                ],
                &[
                    ("CLARP_CLAUDE_PROGRAM", backend.to_str().unwrap()),
                    ("ANTHROPIC_MODEL", "claude-opus"),
                    ("CLARP_CODEX_PROGRAM", backend.to_str().unwrap()),
                ],
            )
        };
        let mut host = start();
        super::config_named::wait_for_quota(&host, if modern { "codex" } else { "claude" });
        host.post(
            "/agents",
            json!({"session":"scan","name":"scan","backend":"codex"}),
        );
        host.post(
            "/janitors",
            json!({"session":"scan","template_id":"account-hotseat"}),
        );
        let enable = |host: &Host, enabled| {
            let job = host.get("/janitors/scan");
            host.post(
                "/janitors/scan/enabled",
                json!({"enabled":enabled,"expected_revision":job["janitor"]["revision"]}),
            );
        };
        enable(&host, true);
        wait_for(
            "the stand-in to spend and the scheduled reads to finish",
            || {
                place.root.join("accepted").exists()
                    && host.get("/janitors/scan/runs")["runs"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|r| r["status"] == "completed")
                        .count()
                        >= 2
            },
        );
        host.process.kill().unwrap();
        host.process.wait().unwrap();
        drop(host);
        wait_for("the original service to exit", || {
            place.root.join("exited").exists()
        });
        let host = start();
        let notice = if verified {
            "confirmed the interrupted"
        } else {
            "could not find out whether"
        };
        wait_for("a provider check before the next scheduled reading", || {
            host.heard.lock().unwrap().contains(notice)
        });
        drop(host);
        let host = start();
        enable(&host, false);
        let old = host.get("/janitors/scan/runs")["runs"][0]["run_id"].clone();
        enable(&host, true);
        wait_for("a fresh exhausted reading after another restart", || {
            let runs = host.get("/janitors/scan/runs");
            let latest = &runs["runs"][0];
            latest["run_id"] != old
                && latest["status"] == "completed"
                && (verified
                    || runs["runs"].as_array().unwrap().iter().any(|run| {
                        run["activity_summary"]
                            .as_str()
                            .is_some_and(|s| s.contains(notice))
                    }))
        });
        let calls = fs::read_to_string(place.root.join("requests")).unwrap();
        let calls: Vec<Value> = calls
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        if modern {
            assert_eq!(calls.len(), 3, "{calls:?}");
            assert_eq!(calls[0]["op"], "prepare");
            assert_eq!(calls[1]["op"], "redeem");
            assert_eq!(calls[2]["op"], "reconcile");
            assert_eq!(calls[2]["account"], "one");
            assert!(
                calls
                    .iter()
                    .all(|r| r["attempt_id"] == calls[0]["attempt_id"])
            );
            assert!(!place.root.join("unexpected").exists());
        } else {
            assert_eq!(calls.len(), 2, "{calls:?}");
            assert!(calls[0]["reconcile_only"].is_null());
            assert_eq!(
                calls[1],
                json!({"models":calls[0]["models"],"reconcile_only":true})
            );
        }
        assert_eq!(
            fs::read_to_string(place.root.join("spends")).unwrap(),
            "spent\n"
        );
    }
}

#[test]
fn a_damaged_reset_ledger_is_set_aside_while_switches_still_work() {
    use clarp_ports::kv::KeyValueEngine as _;
    let place = Place::new("damaged-reset-ledger");
    let reader = place.root.join("reader");
    program(
        &reader,
        r#"#!/bin/sh
case "$1" in
list) echo '{"accounts":[{"alias":"first","is_active":true},{"alias":"second"}]}' ;;
switch) echo '{"switched":true}' ;;
*) echo '{"accounts":[]}' ;;
esac
"#,
    );
    let start = || {
        place.start_with(
            "",
            &[
                "--accounts",
                "select",
                "--seats-tool",
                reader.to_str().unwrap(),
            ],
        )
    };
    drop(start());
    let db = || {
        clarp_store_sqlite::SqliteKeyValue
            .open(&place.root.join("data/fleet.db"))
            .unwrap()
    };
    db().put("kept.seats", "desk", b"damaged").unwrap();
    let host = start();
    let result = host.post(
        "/hotseat/switch",
        json!({"provider":"claude","alias":"second"}),
    );
    assert_eq!(result["switched"], true, "{result}");
    let store = db();
    assert_eq!(
        store.get("kept.seats", "desk.unreadable").unwrap(),
        Some(b"damaged".to_vec())
    );
    let written = store.get("kept.seats", "desk").unwrap().unwrap();
    let new: Value = serde_json::from_slice(&written).unwrap();
    assert_eq!(new["reset_ledger_unreadable"], true);
}

#[test]
fn held_resets_never_prevent_an_ordinary_switch_or_the_end_of_its_check() {
    use clarp_ports::kv::KeyValueEngine as _;
    for count in [3, 13] {
        let place = Place::new("reset-summary");
        let reader = place.root.join("reader");
        program(
            &reader,
            r#"#!/bin/sh
case "$1" in
    list) echo '{"accounts":[]}' ;;
    codex) echo '{"accounts":[{"alias":"first","is_active":true,"usage":{"worst_used":1}},{"alias":"second","usage":{"worst_used":0.1}}]}' ;;
    codex-account)
        [ "$2" = switch ] && [ "$3" = second ] || exit 1
        echo moved >> "$(dirname "$0")/moves" ;;
    *) exit 1 ;;
esac
"#,
        );
        let start = || {
            place.start_with(
                "",
                &[
                    "--accounts",
                    "select",
                    "--seats-tool",
                    reader.to_str().unwrap(),
                    "--janitors-checked-every-ms",
                    "100",
                ],
            )
        };
        drop(start());
        let mut holds = json!({});
        for index in 0..count {
            let name = format!("slot-{index}-{}", "ø".repeat(310));
            holds[name] = json!({"id":format!("attempt-{index}"),"until":now_ms()+86400000,"unknown":true,"since":now_ms(),"model":null});
        }
        let record = json!({"resets":{"codex":{"holds":holds}}});
        clarp_store_sqlite::SqliteKeyValue
            .open(&place.root.join("data/fleet.db"))
            .unwrap()
            .put("kept.seats", "desk", record.to_string().as_bytes())
            .unwrap();
        let host = start();
        host.post(
            "/agents",
            json!({"session":"scan","name":"scan","backend":"codex"}),
        );
        let job = host.post(
            "/janitors",
            json!({"session":"scan","template_id":"account-hotseat"}),
        );
        host.post(
            "/janitors/scan/enabled",
            json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
        );
        wait_for(
            "a successful switch and a finished check despite reset holds",
            || {
                let runs = host.get("/janitors/scan/runs");
                runs["runs"].as_array().unwrap().iter().any(|r| {
                    let summary = r["activity_summary"].as_str().unwrap_or("");
                    r["status"] == "completed"
                        && r["demand_result"]["status"] == "switch"
                        && summary.contains(&format!("and {} more", count - 1))
                        && summary.chars().count() <= clarp_kernel::janitors::adaptive::SUMMARY_MOST
                })
            },
        );
        assert_eq!(
            fs::read_to_string(place.root.join("moves")).unwrap(),
            "moved\n"
        );
    }
}

/// A banked reset can leave the account and its advertised deadline unchanged.
/// Only a matching receipt followed by a fresh quota read can wake this chat.
#[test]
fn codex_refill_of_the_active_login_finishes_the_parked_turn_without_a_switch() {
    let place = Place::new("codex-refill");
    let command = place.root.join("refill");
    let reader = place.root.join("reader");
    let backend = place.root.join("backend");
    let config = place.root.join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        format!(
            "[agents]\ncodex_reset_command = [\"{}\"]\n",
            command.display()
        ),
    )
    .unwrap();
    fs::write(
        place.root.join("end"),
        (now_ms() / 1000 + 5 * 86400).to_string(),
    )
    .unwrap();
    program(
        &reader,
        r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$1" in
  list) echo '{"accounts":[]}' ;;
  codex)
    used=1
    if [ -f spent ]; then
        used=0.1
        if [ "$2" = --json ]; then touch fresh; else touch checked-login; fi
    fi
    printf '{"accounts":[{"alias":"current","is_active":true,"usage":{"worst_used":%s,"windows":[{"label":"codex primary weekly","used":%s,"reset":%s}]}}]}\n' "$used" "$used" "$(cat end)" ;;
  *) touch unexpected; exit 1 ;;
esac
"#,
    );
    program(
        &command,
        r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
cat >/dev/null
echo redeemed >> spent
echo '{"status":"redeemed","verified":true,"account":"current"}'
"#,
    );
    program(
        &backend,
        r#"#!/bin/sh
[ "$1" = exec ] || exit 0
cd "$(dirname "$0")" || exit 1
cat >/dev/null
echo attempt >> turns
echo '{"type":"thread.started","thread_id":"00000000-0000-7000-8000-000000001157"}'
echo '{"type":"turn.started"}'
if [ ! -f fresh ]; then
    echo '{"type":"turn.failed","error":{"message":"You have hit your usage limit. Try again later."}}'
    exit 1
fi
echo '{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"done"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":2}}'
"#,
    );
    let host = place.start_in(
        "",
        &[
            "--accounts",
            "select",
            "--config",
            config.to_str().unwrap(),
            "--seats-tool",
            reader.to_str().unwrap(),
            "--janitors-checked-every-ms",
            "100",
        ],
        &[
            ("CLARP_CLAUDE_PROGRAM", "/bin/false"),
            ("CLARP_CODEX_PROGRAM", backend.to_str().unwrap()),
        ],
    );
    super::config_named::wait_for_quota(&host, "codex");
    host.post(
        "/agents",
        json!({"session":"scan","name":"scan","backend":"codex"}),
    );
    let job = host.post(
        "/janitors",
        json!({"session":"scan","template_id":"account-hotseat"}),
    );
    host.post(
        "/janitors/scan/enabled",
        json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
    );
    wait_for("the refilled login to finish the original chat", || {
        host.state("waiting") == "done" && place.root.join("checked-login").exists()
    });
    assert!(!place.root.join("unexpected").exists());
    assert_eq!(
        fs::read_to_string(place.root.join("spent")).unwrap(),
        "redeemed\n"
    );
    assert_eq!(
        fs::read_to_string(place.root.join("turns")).unwrap(),
        "attempt\nattempt\n"
    );
}
