//! Package controls on a sealed, authenticated Host.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

const OWNER: &str = "test-plugin-owner";
const ROOT: &str = "/plugins/pod.follow-up";
fn folder(version: &str, prompt: &str) -> Value {
    let toml =
        include_str!("../../../../../plugins/follow-up/pod-plugin.toml").replace("1.0.0", version);
    json!({"files":{"pod-plugin.toml": STANDARD.encode(toml),"review.md":STANDARD.encode(prompt)}})
}
fn approve(host: &Host, url: &str, preview: &Value) -> Value {
    host.post(
        url,
        json!({"digest":preview["digest"],"revision":preview["revision"]}),
    )
}
#[test]
fn owner_reviews_exact_files_and_versions_leave_data_and_overrides_alone() {
    let place = Place::new("plugins-owner");
    let host = place.start_with_token(OWNER);
    let v1 = host.post("/plugins/preview", folder("1.0.0", "Stay quiet."));
    let digest = v1["digest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    let request = json!({"digest":digest,"revision":v1["revision"]});
    let agent = clarp_host::tool_token(OWNER);
    assert_eq!(
        host.ask_as(&agent, "POST", "/plugins/install", Some(&request))
            .0,
        403
    );
    assert_eq!(
        host.get(&format!("/plugins/source/{digest}"))["files"],
        folder("1.0.0", "Stay quiet.")["files"]
    );
    let on_disk = approve(&host, "/plugins/install", &v1);
    assert_eq!(on_disk["enabled"], false);
    let contact = on_disk["janitors"][0]["contact_session"].as_str().unwrap();
    let entry = host.get(&format!("/janitors/{contact}"));
    assert_eq!(entry["janitor"]["function_id"], "pod.follow-up");
    assert!(entry["janitor"].get("prompt").is_none());
    assert!(host.get(&format!("/log?session={contact}"))["turns"].is_array());
    assert_eq!(
        on_disk["janitors"][0]["options"][0]["type"],
        "chat_exclusions"
    );
    let rows = host.get("/functions");
    let rows = rows["functions"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["id"] == "goals" && r["origin"] == "builtin")
    );
    assert!(
        rows.iter()
            .any(|r| r["id"] == "pod.follow-up" && r["origin"] == "plugin")
    );
    assert_eq!(host.ask("POST", "/plugins/install", Some(&request)).0, 409);
    let patch = format!("{ROOT}/janitors/review");
    let edit =
        json!({"revision":on_disk["revision"],"prompt":"My instructions","interval_seconds":1234});
    assert_eq!(host.ask("PATCH", &patch, Some(&edit)).0, 200);
    assert_eq!(host.ask("PATCH", &patch, Some(&edit)).0, 409);
    let preview = host.post("/plugins/preview", folder("1.1.0", "New instructions"));
    assert!(
        preview["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["path"] == "review.md")
    );
    let current = approve(&host, &format!("{ROOT}/update"), &preview);
    let j = &current["janitors"][0];
    assert_eq!(j["current_config"]["prompt"], "My instructions");
    assert_eq!(j["new_default_available"], true);
    drop(host);
    let host = place.start_with_token(OWNER);
    let reset = json!({"revision":current["revision"],"prompt":null});
    let (status, restored) = host.ask("PATCH", &patch, Some(&reset));
    assert_eq!(status, 200);
    assert_eq!(
        restored["janitors"][0]["current_config"]["prompt"],
        "New instructions"
    );
    let previous = host.post(
        &format!("{ROOT}/rollback"),
        json!({"revision":restored["revision"],"digest":digest}),
    );
    assert_eq!(previous["version"], "1.0.0");
    assert_eq!(
        previous["janitors"][0]["current_config"]["interval_seconds"],
        1234
    );
    let enabled = host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":previous["revision"]}),
    );
    assert_eq!(enabled["enabled"], true);
    let off = host.post(
        &format!("{ROOT}/disable"),
        json!({"revision":enabled["revision"]}),
    );
    assert_eq!(off["enabled"], false);
    let delete = |v: &Value, keep: bool| {
        host.ask(
            "DELETE",
            &format!("{ROOT}?keep_data={keep}&revision={}", v["revision"]),
            None,
        )
        .0
    };
    assert_eq!(delete(&off, true), 200);
    assert_eq!(host.ask("GET", "/functions/pod.follow-up", None).0, 404);
    let preview = host.post("/plugins/preview", folder("1.0.0", "Stay quiet."));
    assert_eq!(preview["retained_data"], true);
    let again = host.post(
        "/plugins/install",
        json!({"revision":preview["revision"],"digest":digest,"reuse_data":true}),
    );
    assert_eq!(
        again["janitors"][0]["current_config"]["interval_seconds"],
        1234
    );
    assert_eq!(delete(&again, false), 200);
    assert_eq!(
        host.post("/plugins/preview", folder("1.0.0", "Stay quiet."))["retained_data"],
        false
    );
}

#[test]
fn invalid_packages_do_not_reach_install() {
    let place = Place::new("plugins-invalid");
    let host = place.start_with_token(OWNER);
    let mut package = folder("1.0.0", "Quiet");
    for name in [
        "../review.md",
        "worker.sh",
        "other.py",
        "/etc/file",
        "asset.png",
    ] {
        package["files"][name] = json!(STANDARD.encode([0, 1, 2]));
        assert_eq!(host.ask("POST", "/plugins/preview", Some(&package)).0, 400);
        package["files"].as_object_mut().unwrap().remove(name);
    }
    let text = String::from_utf8(
        STANDARD
            .decode(package["files"]["pod-plugin.toml"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    for change in [
        text.replace("source_agent", "any_agent"),
        text.replace("pod.follow-up", "goals"),
        text.replace("review.md", "../outside"),
        format!("{}\nrun = 'echo unsafe'", text),
    ] {
        package["files"]["pod-plugin.toml"] = json!(STANDARD.encode(change));
        assert_eq!(host.ask("POST", "/plugins/preview", Some(&package)).0, 400);
    }
}

#[test]
fn first_imported_sweep_sees_only_allowed_messages_and_never_rearms_old_timers() {
    let place = Place::new("plugin-import");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import datetime,json,sys
assert '--ignore-user-config' in sys.argv and 'read-only' in sys.argv
data=json.load(sys.stdin)
assert len(data["legacy"])==4
assert data["notebook"]=="Made-up note"
assert "kept out" not in str(data)
msg=next(x for x in data["messages"] if x["text"]=="Check the telescope")
answer={"notebook":"One observation","schedule":[{"key":"sky","reference":msg["reference"],"at":"2040-05-12T12:00:00Z","note":"The telescope booking opens today."}],"cancel":[]}
when=datetime.datetime.now(datetime.timezone.utc)+datetime.timedelta(seconds=3)
answer["schedule"].append({"key":"visit","reference":msg["reference"],"at":when.isoformat(),"note":"The viewing window begins now."})
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[("CLARP_CODEX_PROGRAM", model.to_str().unwrap())],
    );
    let allowed = host.new_agent("Sky");
    let other = host.new_agent("River");
    host.send(&allowed, "Check the telescope", "sky-1");
    host.send(&other, "kept out", "river-1");
    wait_for("both replies", || {
        host.turns(&allowed).len() >= 2 && host.turns(&other).len() >= 2
    });
    let roster = host.get("/agents/snapshot");
    let excluded = &roster["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["session"] == other)
        .unwrap()["agent_id"];
    assert_eq!(
        host.ask(
            "PUT",
            "/proactive-settings",
            Some(&json!({"quiet_hours_start":0,"quiet_hours_end":0}))
        )
        .0,
        200
    );
    let preview = host.post("/plugins/preview", folder("1.0.0", "Stay quiet."));
    let installed = approve(&host, "/plugins/install", &preview);
    let patch = json!({"revision":installed["revision"],"backend":"codex","options":{"excluded_chats":[excluded]}});
    let (code, edited) = host.ask("PATCH", &format!("{ROOT}/settings"), Some(&patch));
    assert_eq!(code, 200);
    let mut legacy = json!({"cursors":{},"timers":{}});
    legacy["cursors"][&allowed] = json!(0);
    for i in 0..4 {
        legacy["timers"][format!("old-{i}")] =
            json!({"to":allowed,"at":"2039-05-12 12:00","text":"already scheduled"})
    }
    let imported=host.post(&format!("{ROOT}/import"),json!({"revision":edited["revision"],"state":legacy,"notebook":"Made-up note","paused":true,"allowed_only":true}));
    assert_eq!(imported["scheduled_messages"], json!([]));
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":imported["revision"]}),
    );
    let scheduled = format!("{ROOT}/scheduled");
    let mentions = |h: &Host, chat: &str| {
        h.turns(chat)
            .into_iter()
            .filter(|t| {
                t["origin"] == "automation"
                    && t["role"] == "user"
                    && t["text"].as_str().is_some_and(|text| {
                        text.contains("sky-1")
                            && text.contains("not an order")
                            && text.contains("The viewing window begins now.")
                    })
            })
            .count()
    };
    wait_for(
        "quoted note admitted to its source chat and retired",
        || {
            let pending = host.get(&scheduled);
            mentions(&host, &allowed) == 1
                && pending["scheduled_messages"].as_array().unwrap().len() == 1
        },
    );
    assert_eq!(mentions(&host, &other), 0);
    let listed = host.get(&scheduled);
    assert_eq!(listed["scheduled_messages"].as_array().unwrap().len(), 1);
    let url = format!("{scheduled}/sky?revision={}", listed["revision"]);
    assert_eq!(host.ask("DELETE", &url, None).0, 200);
    assert_eq!(host.ask("DELETE", &url, None).0, 409);
    drop(host);
    let again = place.start_with_token(OWNER);
    assert_eq!(again.get(&scheduled)["scheduled_messages"], json!([]));
    assert_eq!(mentions(&again, &allowed), 1);
}

#[test]
fn plugin_archive_cli_and_http_review_the_same_source() {
    let place = Place::new("plugins-zip");
    let out = place.root.join("example.podplugin");
    let folder =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/follow-up");
    let packed = place
        .host_command()
        .args(["tool", "pod-admin", "plugin", "pack"])
        .arg(folder)
        .arg(&out)
        .output()
        .unwrap();
    assert!(packed.status.success(), "{packed:?}");
    let digest = serde_json::from_slice::<Value>(&packed.stdout).unwrap()["digest"].clone();
    let host = place.start_with_token(OWNER);
    let preview = host.post(
        "/plugins/preview",
        json!({"archive":STANDARD.encode(std::fs::read(out).unwrap())}),
    );
    assert_eq!(preview["digest"], digest);
    assert_eq!(
        preview["text"]["review.md"],
        include_str!("../../../../../plugins/follow-up/review.md")
    );
    let cli = place
        .host_command()
        .env("CLARP_HOST_TOKEN", OWNER)
        .env("CLARP_HOST_ADDR", &host.address)
        .args([
            "tool",
            "pod-admin",
            "plugin",
            "install",
            digest.as_str().unwrap(),
            "0",
        ])
        .output()
        .unwrap();
    assert!(cli.status.success(), "{cli:?}");
    assert_eq!(host.get("/functions/pod.follow-up")["enabled"], false);
}

#[test]
fn recording_controls_read_and_write_the_existing_janitor() {
    let place = Place::new("plugin-shared-form");
    let host = place.start_with_token(OWNER);
    let form = || {
        host.get("/functions/recordings")["janitors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "recording-review")
            .unwrap()
            .clone()
    };
    let row = form();
    assert_eq!(row["options"].as_array().unwrap().len(), 1);
    assert_eq!(row["options"][0]["key"], "handoff");
    assert_eq!(row["options"][0]["type"], "choice");
    let path = row["settings_route"].as_str().unwrap();
    host.post(path,json!({"expected_revision":row["revision"],"options":{"handoff":"always_ask","instructions":"Keep repetitions."}}));
    let edited = form();
    assert_eq!(edited["current_config"]["prompt"], "Keep repetitions.");
    assert_eq!(edited["options"][0]["display_value"], "Always ask");
    host.post(path,json!({"expected_revision":edited["revision"],"options":{"instructions":row["default_config"]["prompt"]}}));
    let restored = form();
    assert_eq!(restored["instructions_customized"], false);
    assert_eq!(restored["options"][0]["value"], "always_ask");
}
