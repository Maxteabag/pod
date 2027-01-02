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
assert 'web_search="cached"' in sys.argv and 'mcp_servers={}' in sys.argv
data=json.load(sys.stdin)
assert len(data["legacy"])==4
assert data["notebook"]=="Made-up note"
assert "kept out" not in str(data)
msg=next(x for x in data["messages"] if x["text"]=="Check the telescope")
answer={"notebook":"One observation","schedule":[{"key":"sky","reference":msg["reference"],"at":"2040-05-12T12:00:00Z","note":"The telescope booking opens today."+"!"*601,"requested":True}],"cancel":["old-1","unknown"]}
when=datetime.datetime.now(datetime.timezone.utc)+datetime.timedelta(seconds=3)
answer["schedule"].append({"key":"visit","reference":msg["reference"],"at":when.isoformat(),"note":"The viewing window begins now.","requested":True})
with open(sys.argv[sys.argv.index("--output-schema")+1]) as f:
    assert "read_page" in json.load(f)["required"]
address="http://127.0.0.1/fixture"
if "pages" not in data:
    answer={"notebook":"","schedule":[],"cancel":[],"read_page":address}
else:
    assert data["pages"] == {address:None}
    answer["read_page"]=None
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
    let mut legacy = json!({"since_ms":1,"cursors":{},"timers":{}});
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
    let exported = host.get(&format!("{ROOT}/export"));
    assert_eq!(exported["notebook"], "One observation");
    assert_eq!(exported["state"]["timers"].as_object().unwrap().len(), 4);
    assert!(exported["refusals"].as_array().unwrap().len() >= 2);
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

#[test]
fn the_installed_digest_controls_web_access_and_rollback_revokes_it() {
    let place = Place::new("plugins-web");
    let host = place.start_with_token(OWNER);
    let mut bare = folder("1.0.0", "Check the web if allowed.");
    let toml = include_str!("../../../../../plugins/follow-up/pod-plugin.toml");
    bare["files"]["pod-plugin.toml"] = json!(STANDARD.encode(toml.replace("web = true", "")));
    let first = host.post("/plugins/preview", bare);
    assert_eq!(first["manifest"]["access"]["web"], false);
    let installed = approve(&host, "/plugins/install", &first);
    let next = host.post(
        "/plugins/preview",
        folder("1.1.0", "Check the web if allowed."),
    );
    assert_eq!(
        next["new_access"],
        json!(["Search the web and read public pages. Queries and page addresses leave Pod."])
    );
    assert_eq!(host.get("/functions/pod.follow-up")["access"]["web"], false);
    let updated = approve(&host, &format!("{ROOT}/update"), &next);
    assert_eq!(updated["access"]["web"], true);
    let rolled = host.post(
        &format!("{ROOT}/rollback"),
        json!({"revision":updated["revision"],"digest":installed["digest"]}),
    );
    assert_eq!(rolled["access"]["web"], false);
}

#[test]
fn owner_only_export_and_compatible_inspection_include_install_history() {
    let place = Place::new("plugins-owner-only");
    let host = place.start_with_token(OWNER);
    let (limited, _) = pair(&host, "Reader", "limited");
    let preview = host.post(
        "/plugins/preview",
        folder("1.0.0", "Remember reservations."),
    );
    assert!(preview["disclosures"].as_array().unwrap().iter().any(|s| s
        == "Can read your chats and open web pages, so it could send what it reads to others."));
    for copy in [
        "1.0.0 · Unverified",
        "Stays off until you turn it on.",
        "Claude or Codex reads your messages and the replies, except in private, organization and excluded chats.",
        "Every 30 minutes it looks for new messages and updates its private notes.",
        "It searches the web and opens public pages.",
        "It can write to one of your agents, and that agent can use all its tools. Web pages and other chats can influence what it writes.",
    ] {
        assert!(
            preview["disclosures"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s == copy)
        );
    }
    let installed = approve(&host, "/plugins/install", &preview);
    let session = installed["janitors"][0]["contact_session"]
        .as_str()
        .unwrap();
    let row = host.get(&format!("/janitors/{session}"));
    assert_eq!(row["janitor"]["execution"]["executor"], "reader");
    assert!(row["janitor"]["cadence"].is_array());
    assert_eq!(
        host.get(&format!("/janitors/{session}/runs"))["runs"],
        json!([])
    );
    let path = format!("{ROOT}/export");
    assert_ne!(host.ask_as(&limited, "GET", &path, None).0, 200);
    assert_ne!(
        host.ask_as(&clarp_host::tool_token(OWNER), "GET", &path, None)
            .0,
        200
    );
    assert_ne!(
        fetch(
            &host,
            OWNER,
            "GET",
            &path,
            &[("X-Clarp-Peer", "other")],
            b""
        )
        .status,
        200
    );
    let bad = json!({"revision":installed["revision"],"state":{"cursors":{},"timers":{}},"notebook":"Test note","paused":true,"allowed_only":true});
    assert_eq!(
        host.ask("POST", &format!("{ROOT}/import"), Some(&bad)).0,
        400
    );
    let next = host.post("/plugins/preview", folder("1.1.0", "Remember changes."));
    approve(&host, &format!("{ROOT}/update"), &next);
    let page = host.get("/attention/inbox");
    for verb in ["Installed", "Updated"] {
        assert!(
            page["artifacts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["title"]
                    .as_str()
                    .is_some_and(|t| t.contains(verb) && t.contains("Follow-up"))),
            "{page}"
        );
    }
    // A populated owner cache cannot give an install notice to other callers.
    let (owner, _) = pair(&host, "Owner device", "full");
    let (code, visible) = host.ask_as(&owner, "GET", "/attention/inbox", None);
    assert_eq!(code, 200);
    assert!(visible["artifacts"].to_string().contains("Follow-up"));
    for token in [limited, clarp_host::tool_token(OWNER)] {
        let (code, other) = host.ask_as(&token, "GET", "/attention/inbox", None);
        assert!(matches!(code, 200 | 401 | 403), "{code}: {other}");
        assert!(!other.to_string().contains("Follow-up"));
    }
}
#[test]
fn corrupt_package_is_local_to_its_own_row_and_removable() {
    let place = Place::new("plugins-broken");
    let host = place.start_with_token(OWNER);
    let first = host.post("/plugins/preview", folder("1.0.0", "Hello"));
    let installed = approve(&host, "/plugins/install", &first);
    let mut other = folder("1.0.0", "Second");
    other["files"]["pod-plugin.toml"] = json!(
        STANDARD.encode(
            include_str!("../../../../../plugins/follow-up/pod-plugin.toml")
                .replace("pod.follow-up", "test.second")
                .replace("Follow-up", "Second")
        )
    );
    let preview = host.post("/plugins/preview", other);
    approve(&host, "/plugins/install", &preview);
    drop(host);
    let db = rusqlite::Connection::open(place.root.join("data/plugins.db")).unwrap();
    db.execute(
        "UPDATE versions SET files='{}' WHERE plugin='pod.follow-up'",
        [],
    )
    .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/functions/pod.follow-up")["unavailable"], true);
    assert_eq!(host.get("/functions/test.second")["name"], "Second");
    assert_eq!(host.get("/functions/goals")["origin"], "builtin");
    assert!(host.get("/janitors")["janitors"].is_array());
    assert_eq!(
        host.ask(
            "DELETE",
            &format!("{ROOT}?keep_data=false&revision={}", installed["revision"]),
            None
        )
        .0,
        200
    );
}

#[test]
fn source_is_complete_and_invisible_characters_are_not_smuggled_through_toml() {
    let place = Place::new("plugins-hidden");
    let host = place.start_with_token(OWNER);
    for c in [
        '\u{e0061}',
        '\u{200b}',
        '\u{200f}',
        '\u{061c}',
        '\u{3164}',
        '\u{fe0f}',
    ] {
        let v = folder("1.0.0", &format!("hidden{c}instruction"));
        assert_eq!(host.ask("POST", "/plugins/preview", Some(&v)).0, 400);
    }
    let mut v = folder("1.0.0", "Hello");
    let toml = include_str!("../../../../../plugins/follow-up/pod-plugin.toml");
    v["files"]["pod-plugin.toml"] =
        json!(STANDARD.encode(toml.replace("Excluded chats", "Excluded\\u200B chats")));
    assert_eq!(host.ask("POST", "/plugins/preview", Some(&v)).0, 400);
}

#[test]
fn hostile_archives_never_extract_or_install() {
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};
    let place = Place::new("hostile-zip");
    let host = place.start_with_token(OWNER);
    let content = folder("1.0.0", "Keep notes");
    let zip = |path: &str, bytes: &[u8], link: bool| {
        let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
        let opt = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in content["files"].as_object().unwrap() {
            archive.start_file(name.as_str(), opt).unwrap();
            archive
                .write_all(&STANDARD.decode(data.as_str().unwrap()).unwrap())
                .unwrap();
        }
        if link {
            archive.add_symlink(path, "../review.md", opt).unwrap();
        } else {
            archive.start_file(path, opt).unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap().into_inner()
    };
    let refused = |data: Vec<u8>| {
        assert_eq!(
            host.ask(
                "POST",
                "/plugins/preview",
                Some(&json!({"archive":STANDARD.encode(data)}))
            )
            .0,
            400
        )
    };
    for name in [
        "../outside",
        "/absolute",
        "a\\b",
        "secret.sh",
        "assets/false.png",
    ] {
        refused(zip(name, b"plain", false));
    }
    refused(zip("assets/link.png", b"", true));
    // Two distinct directory entries pointing at one local record.
    let mut overlap = zip("assets/demo.png", b"plain", false);
    let offsets = overlap
        .windows(4)
        .enumerate()
        .filter_map(|(i, w)| (w == b"PK\x01\x02").then_some(i))
        .collect::<Vec<_>>();
    let at = offsets[1] + 42;
    overlap[at..at + 4].fill(0);
    refused(overlap);
    let mut duplicate = zip("reviex.md", b"plain", false);
    while let Some(i) = duplicate.windows(9).position(|w| w == b"reviex.md") {
        duplicate[i + 5] = b'w'
    }
    refused(duplicate);
    assert!(!place.root.join("outside").exists());
}

#[test]
fn withdrawal_is_scoped_to_one_chat_and_readmission_starts_at_its_head() {
    let place = Place::new("plugins-scoped");
    let host = place.start_with_token(OWNER);
    let preview = host.post("/plugins/preview", folder("1.0.0", "Review."));
    let installed = approve(&host, "/plugins/install", &preview);
    let a = host.new_agent("Lake");
    let b = host.new_agent("Tower");
    host.send(&b, "A test conversation before the reset", "before-reset");
    wait_for("the reply before reset", || {
        host.turns(&b).len() >= 2 && host.state(&b) == "done"
    });
    let agents = host.get("/agents/snapshot");
    let id = |session: &str| {
        agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["session"] == session)
            .unwrap()["agent_id"]
            .clone()
    };
    let a_id = id(&a);
    let b_id = id(&b);
    let mut state = json!({"since_ms":1,"cursors":{},"timers":{}});
    state["cursors"][&a] = json!(0);
    state["cursors"][&b] = json!(0);
    let imported=host.post(&format!("{ROOT}/import"),json!({"revision":installed["revision"],"state":state,"notebook":"Lake and tower","paused":true,"allowed_only":true}));
    let edit = |row: &Value, excluded: Value| {
        let (status, value) = host.ask(
            "PATCH",
            &format!("{ROOT}/settings"),
            Some(&json!({"revision":row["revision"],"options":{"excluded_chats":excluded}})),
        );
        assert_eq!(status, 200, "{value}");
        value
    };
    let held = edit(&imported, json!([a_id]));
    let export = host.get(&format!("{ROOT}/export"));
    assert_eq!(export["withheld_notebooks"][0], "Lake and tower");
    host.send(&a, "Do not include this", "hidden");
    wait_for("excluded answer", || {
        host.turns(&a).len() >= 2 && host.state(&a) == "done"
    });
    let resumed = edit(&held, json!([]));
    let exported = host.get(&format!("{ROOT}/export"));
    assert!(exported["state"]["cursors"][&a].as_u64().unwrap() > 0);
    let approved = host.post(
        &format!("{ROOT}/release-notes"),
        json!({"revision":resumed["revision"],"index":0,"approved":"Tower"}),
    );
    assert_eq!(host.get(&format!("{ROOT}/export"))["notebook"], "Tower");
    host.post(
        &format!("/agents/{b}/sessions/new"),
        json!({"mode":"fresh"}),
    );
    let _row = edit(&approved, json!([a_id]));
    assert_eq!(host.get(&format!("{ROOT}/export"))["notebook"], "Tower");
    assert_ne!(a_id, b_id);
}

#[test]
fn paused_then_restarted_wakes_obey_each_source_and_ownership_of_quiet_hours() {
    let place = Place::new("plugins-quiet");
    let host = place.start_with_token(OWNER);
    let preview = host.post("/plugins/preview", folder("1.0.0", "Review."));
    let installed = approve(&host, "/plugins/install", &preview);
    let a = host.new_agent("Sun");
    let b = host.new_agent("Moon");
    host.send(&b, "A test conversation before the reset", "before-reset");
    wait_for("the reply before reset", || {
        host.turns(&b).len() >= 2 && host.state(&b) == "done"
    });
    let roster = host.get("/agents/snapshot");
    let id = |session: &str| {
        roster["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["session"] == session)
            .unwrap()["agent_id"]
            .clone()
    };
    // The hour where the Host is, which need not be this machine's.
    let there = jiff::tz::TimeZone::get(clarp_sealed::TZ).unwrap();
    let now = jiff::Timestamp::now().to_zoned(there).hour();
    assert_eq!(
        host.ask(
            "PUT",
            "/proactive-settings",
            Some(&json!({"quiet_hours_start":now,"quiet_hours_end":(now+2)%24}))
        )
        .0,
        200
    );
    host.post("/agent-archive", json!({"session":a,"archived":true}));
    host.post(
        &format!("/agents/{b}/sessions/new"),
        json!({"mode":"fresh"}),
    );
    drop(host);
    // Reopen a persisted pending delivery, as after a crash, with one archived
    // chat and one replacement conversation of the same personal agent.
    let db = rusqlite::Connection::open(place.root.join("data/plugins.db")).unwrap();
    let raw: String = db
        .query_row("SELECT state FROM installs", [], |row| row.get(0))
        .unwrap();
    let mut state: Value = serde_json::from_str(&raw).unwrap();
    for (key, session, requested) in [("sun", &a, true), ("moon", &b, true), ("quiet", &b, false)] {
        state["memory"]["wakes"][key] = json!({"id":format!("plugin-{key}"),"reference":key,"due_ms":1000,"requested":requested,"note":format!("Notice {key}"),"source":{"agent":id(session),"conversation":"prior","message":key,"human":true}});
    }
    let before = state.to_string();
    db.execute("UPDATE installs SET state=?", [&before])
        .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    let mentions = |host: &Host| {
        host.turns(&b)
            .into_iter()
            .filter(|r| r["role"] == "user" && r["origin"] == "automation")
            .collect::<Vec<_>>()
    };
    assert!(mentions(&host).is_empty());
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":installed["revision"]}),
    );
    wait_for("explicit request through quiet hours", || {
        mentions(&host).len() == 1
    });
    assert!(
        mentions(&host)[0]["text"]
            .as_str()
            .unwrap()
            .contains("Notice moon")
    );
    wait_for("only autonomous and archived remain", || {
        host.get(&format!("{ROOT}/scheduled"))["scheduled_messages"]
            .as_array()
            .unwrap()
            .len()
            == 2
    });
    drop(host);
    // Simulate a lost settlement after mailbox admission. The original ID must
    // not create a second message when the wake is replayed.
    let db = rusqlite::Connection::open(place.root.join("data/plugins.db")).unwrap();
    state["enabled"] = json!(true);
    state["next_ms"] = json!(2200000000000i64);
    db.execute("UPDATE installs SET state=?", [state.to_string()])
        .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    wait_for("replay accounted for", || {
        host.get(&format!("{ROOT}/scheduled"))["scheduled_messages"]
            .as_array()
            .unwrap()
            .len()
            == 2
    });
    assert_eq!(mentions(&host).len(), 1);
    let row = host.get("/functions/pod.follow-up");
    let (code, removed) = host.ask(
        "DELETE",
        &format!("{ROOT}?keep_data=true&revision={}", row["revision"]),
        None,
    );
    assert_eq!(code, 200);
    assert_eq!(removed["cancelled"], 2);
}

#[test]
fn independent_reviewers_overlap_and_an_empty_interval_never_calls_the_model() {
    let place = Place::new("plugin-overlap");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys,pathlib,time
data=json.load(sys.stdin)
name=data["notebook"]
root=pathlib.Path(__file__).parent
assert name in ("first","second")
with (root/(name+".calls")).open("a") as log:
 log.write("call\n")
for _ in range(100):
 if all((root/(n+".calls")).exists() for n in ("first","second")):break
 time.sleep(.1)
else:sys.exit(1)
answer={"notebook":name+" completed","schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(answer)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[("CLARP_CODEX_PROGRAM", model.to_str().unwrap())],
    );
    for name in ["first", "second"] {
        let mut v = folder("1.0.0", "Read quietly");
        let manifest = include_str!("../../../../../plugins/follow-up/pod-plugin.toml")
            .replace("pod.follow-up", &format!("test.{name}"))
            .replace("Follow-up", name)
            .replace("1800", "1");
        v["files"]["pod-plugin.toml"] = json!(STANDARD.encode(manifest));
        let base = format!("/plugins/test.{name}");
        let preview = host.post("/plugins/preview", v);
        let installed = approve(&host, "/plugins/install", &preview);
        let (code, config) = host.ask(
            "PATCH",
            &format!("{base}/settings"),
            Some(&json!({"backend":"codex","revision":installed["revision"]})),
        );
        assert_eq!(code, 200);
        let seeded=host.post(&format!("{base}/import"),json!({"revision":config["revision"],"notebook":name,"state":{"cursors":{},"since_ms":1,"timers":{}},"paused":true,"allowed_only":true}));
        host.post(
            &format!("{base}/enable"),
            json!({"revision":seeded["revision"]}),
        );
    }
    for name in ["first", "second"] {
        let url = format!("/plugins/test.{name}/export");
        wait_for("the other review started before this one finished", || {
            host.get(&url)["notebook"] == format!("{name} completed")
        });
        let rev = host.get(&url)["revision"].as_u64().unwrap();
        wait_for("an idle interval ended", || {
            host.get(&url)["revision"].as_u64().unwrap() > rev
        });
        assert_eq!(
            std::fs::read_to_string(place.root.join(format!("{name}.calls"))).unwrap(),
            "call\n"
        );
    }
}

#[test]
fn temporary_lockdown_waits_and_releases_the_same_pending_wake() {
    let place = Place::new("plugins-lockdown");
    let host = place.start_with_token(OWNER);
    let m = host.post("/agents", json!({"name":"Bridge","backend":"scripted"}));
    let session = m["session"].as_str().unwrap();
    let id = &m["agent"]["agent_id"];
    let preview = host.post("/plugins/preview", folder("1.0.0", "Remember the bridge."));
    approve(&host, "/plugins/install", &preview);
    host.post("/lockdown/start", json!({"duration_seconds":1800}));
    drop(host);
    let db = rusqlite::Connection::open(place.root.join("data/plugins.db")).unwrap();
    let raw: String = db
        .query_row("SELECT state FROM installs", [], |row| row.get(0))
        .unwrap();
    let mut state: Value = serde_json::from_str(&raw).unwrap();
    state["enabled"] = json!(true);
    state["next_ms"] = json!(2200000000000i64);
    state["memory"]["wakes"]["bridge"] = json!({"id":"plugin-bridge","reference":"ref","due_ms":1000,"requested":true,"note":"Bridge reminder","source":{"agent":id,"conversation":"prior","message":"ref","human":true}});
    db.execute("UPDATE installs SET state=?", [state.to_string()])
        .unwrap();
    drop(db);
    let host = place.start_with_token(OWNER);
    assert_eq!(host.get("/lockdown")["active"], true);
    drop(host);
    let clock = place.root.join("clock-offset");
    std::fs::write(&clock, "3600000").unwrap();
    let host = place.start_in(
        OWNER,
        &[],
        &[("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap())],
    );
    wait_for("wake released after Lockdown", || {
        host.turns(session).iter().any(|r| {
            r["role"] == "user" && r["text"].as_str().unwrap_or("").contains("Bridge reminder")
        })
    });
    assert_eq!(
        host.turns(session)
            .iter()
            .filter(|r| r["origin"] == "automation" && r["role"] == "user")
            .count(),
        1
    );
}

#[test]
fn new_session_first_message_is_read_and_private_period_stays_out() {
    let place = Place::new("plugins-sessions");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
result={"notebook":json.dumps(data["messages"]),"schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(result)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[("CLARP_CODEX_PROGRAM", model.to_str().unwrap())],
    );
    let session = host.new_agent("Sky");
    let say = |text: &str, id: &str| {
        host.send(&session, text, id);
        wait_for("reply", || {
            host.state(&session) == "done" && host.turns(&session).iter().any(|r| r["text"] == text)
        });
    };
    say("old session", "old");
    let preview = host.post("/plugins/preview", folder("1.0.0", "Check messages."));
    let installed = approve(&host, "/plugins/install", &preview);
    say("after install but before first enable", "installed");
    let (code, edited) = host.ask(
        "PATCH",
        &format!("{ROOT}/settings"),
        Some(&json!({"backend":"codex","interval_seconds":4,"revision":installed["revision"]})),
    );
    assert_eq!(code, 200);
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":edited["revision"]}),
    );
    say("first public request", "first-public");
    let export = || host.get(&format!("{ROOT}/export"));
    wait_for("initial review after enabling", || {
        export()["notebook"]
            .as_str()
            .is_some_and(|text| text.contains("first public request"))
    });
    let first = export();
    assert!(
        !first["notebook"]
            .as_str()
            .unwrap()
            .contains("before first enable"),
        "{first}"
    );
    assert!(!first["notebook"].as_str().unwrap().contains("old session"));
    let off = host.post(
        &format!("{ROOT}/disable"),
        json!({"revision":first["revision"]}),
    );
    say("during pause", "paused");
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":off["revision"]}),
    );
    say("after pause", "back");
    wait_for("review after pause", || {
        export()["notebook"]
            .as_str()
            .is_some_and(|text| text.contains("after pause"))
    });
    assert!(
        !export()["notebook"]
            .as_str()
            .unwrap()
            .contains("during pause")
    );
    host.post(
        &format!("/agents/{session}/sessions/new"),
        json!({"mode":"fresh"}),
    );
    say("my first message", "new");
    let note = || {
        host.get(&format!("{ROOT}/export"))["notebook"]
            .as_str()
            .unwrap()
            .to_string()
    };
    wait_for("first message of fresh session", || {
        note().contains("my first message")
    });
    host.post(
        "/agent-provider",
        json!({"session":session,"cloud_speech":false}),
    );
    say("kept private", "private");
    host.post(
        "/agent-provider",
        json!({"session":session,"cloud_speech":true}),
    );
    say("public again", "public");
    wait_for("readmitted chat", || note().contains("public again"));
    assert!(!note().contains("kept private"));
    host.post("/agent-archive", json!({"session":session,"archived":true}));
    let before = host.get(&format!("{ROOT}/export"))["revision"]
        .as_u64()
        .unwrap();
    wait_for("review after archiving", || {
        host.get(&format!("{ROOT}/export"))["revision"]
            .as_u64()
            .unwrap()
            > before
    });
    assert!(note().contains("public again"));
}

#[path = "plugins_review.rs"]
mod review;

#[path = "owner_briefing.rs"]
mod briefing;
#[path = "owner_dashboard.rs"]
mod dashboard;
