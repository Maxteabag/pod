use super::*;

fn cli(place: &Place, host: &Host, args: &[&str]) -> Value {
    let output = place
        .host_command()
        .args(["tool", "pod-admin", "agent-folder"])
        .args(args)
        .env("CLARP_HOST_ADDR", &host.address)
        .env("CLARP_HOST_TOKEN", OWNER)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn local_definition_moves_only_the_reviewed_files_and_starts_once() {
    let sender = Place::new("folder-send");
    let host = sender.start_with_token(OWNER);
    let session = host.new_agent("Trail Guide");
    host.send(&session, "private conversation", "old");
    wait_for("source finished", || host.state(&session) == "done");
    let made = cli(&sender, &host, &["make", &session]);
    let path = std::path::Path::new(made["path"].as_str().unwrap());
    assert!(path.join("agent.toml").is_file());
    let write = |file: &str, s: &str| std::fs::write(path.join(file), s).unwrap();
    write("first.md", "Plan a walk");
    write("instructions.md", "Keep hikes short.");
    write("files/check.sh", "#!/bin/sh\nprintf 'Trail open\\n'\n");
    std::fs::create_dir_all(path.join("skills/trail")).unwrap();
    write(
        "skills/trail/SKILL.md",
        "---\nname: trail\ndescription: Find a trail\n---\nUse files/check.sh",
    );
    let mut manifest = std::fs::read_to_string(path.join("agent.toml")).unwrap();
    manifest
        .push_str("\n[schedule]\nname='Weekly walk'\ncron='0 9 * * 5'\nprompt='Weekend walk'\n");
    write("agent.toml", &manifest);
    let review = cli(&sender, &host, &["show", &session]);
    assert!(!review.to_string().contains("private conversation"));
    assert_eq!(review["text"]["instructions.md"], "Keep hikes short.");
    let zip = sender.root.join("guide.podagent");
    let name = zip.to_str().unwrap();
    let digest = review["digest"].as_str().unwrap();
    cli(&sender, &host, &["export", &session, digest, name]);
    write("instructions.md", "Changed after review");
    assert_eq!(
        host.ask(
            "POST",
            &format!("/agent-folders/{session}/export"),
            Some(&json!({"digest":digest}))
        )
        .0,
        409
    );
    let recipient = Place::new("folder-add");
    let other = recipient.start_with_token(OWNER);
    let before = other.get("/agents/snapshot");
    let preview = cli(&recipient, &other, &["preview", name]);
    assert_eq!(preview["digest"], digest);
    assert_eq!(other.get("/agents/snapshot")["agents"], before["agents"]);
    let request = preview["request_id"].as_str().unwrap();
    let args = ["add", name, digest, request, "scripted"];
    let added = cli(&recipient, &other, &args);
    let target = added["session"].as_str().unwrap();
    wait_for("first prompt", || other.state(target) == "done");
    let dir = cli(&recipient, &other, &["make", target]);
    let folder = std::path::Path::new(dir["path"].as_str().unwrap());
    let result = sealed_command(&recipient.root, "sh")
        .arg(folder.join("files/check.sh"))
        .output()
        .unwrap();
    assert_eq!(result.stdout, b"Trail open\n");
    assert!(folder.join("skills/trail/SKILL.md").exists());
    drop(other);
    let other = recipient.start_with_token(OWNER);
    assert_eq!(
        cli(&recipient, &other, &args)["agent_id"],
        added["agent_id"]
    );
    let rows = other.turns(target);
    assert_eq!(
        rows.iter()
            .filter(|r| r["role"] == "user" && r["text"] == "Plan a walk")
            .count(),
        1
    );
    let jobs = other.get(&format!("/agents/{target}"));
    assert_eq!(jobs["schedules"][0]["enabled"], true, "{jobs}");
    assert_eq!(jobs["schedules"][0]["local_time"], true);
    assert_eq!(jobs["schedules"].as_array().unwrap().len(), 1);
}

#[test]
fn bad_agent_folder_is_refused_before_a_turn_can_start() {
    let place = Place::new("bad-folder");
    let host = place.start_with_token(OWNER);
    let mut files = json!({"agent.toml":STANDARD.encode("name='Trail Guide'\nversion='1'\n")});
    let route = "/agent-folders/preview";
    let (limited, _) = pair(&host, "Guest", "limited");
    assert_eq!(
        host.ask_as(&limited, "POST", route, Some(&json!({"files":files})))
            .0,
        403
    );
    let preview = host.post(route, json!({"files":files}));
    let add = json!({"files":files,"backend":"scripted","digest":"other","request_id":preview["request_id"]});
    assert_eq!(host.ask("POST", "/agent-folders/add", Some(&add)).0, 409);
    for path in [
        "../escape",
        "skills/../../escape",
        "memory.db",
        "files/.env",
        "/outside",
    ] {
        files[path] = json!(STANDARD.encode("secret"));
        assert_eq!(
            host.ask("POST", route, Some(&json!({"files":files}))).0,
            400
        );
        files.as_object_mut().unwrap().remove(path);
    }
}

#[test]
fn portable_script_from_another_computer_runs_only_in_its_new_copy() {
    let place = Place::new("local-trail-import");
    let at = super::super::agent_capabilities::scene(&place);
    let run = |args: &[&str]| {
        let mut words = vec!["pod-admin", "agent-folder"];
        words.extend_from_slice(args);
        at.said(&place, &words)
    };
    let file = place.root.join("trail.podagent");
    std::fs::write(
        &file,
        STANDARD
            .decode(include_str!("../fixtures/trail.podagent.b64").trim())
            .unwrap(),
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let seen = run(&["preview", path]);
    assert_eq!(seen["manifest"]["requirements"]["programs"], json!(["sh"]));
    assert_eq!(seen["manifest"]["tags"], json!(["walking"]));
    let digest = seen["digest"].as_str().unwrap();
    assert_eq!(run(&["check", path])["digest"], digest);
    let add = run(&[
        "add",
        path,
        digest,
        seen["request_id"].as_str().unwrap(),
        "scripted",
    ]);
    let session = add["session"].as_str().unwrap();
    let own = run(&["make", session]);
    let dir = std::path::Path::new(own["path"].as_str().unwrap());
    let output = sealed_command(&place.root, "sh")
        .current_dir(dir)
        .arg("files/trail.sh")
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"Green trail, 4 km\n");
    let again = run(&["preview", path]);
    let copy = run(&[
        "add",
        path,
        digest,
        again["request_id"].as_str().unwrap(),
        "scripted",
        "Another Guide",
    ]);
    assert_ne!(copy["agent_id"], add["agent_id"]);
    assert_ne!(
        run(&["make", copy["session"].as_str().unwrap()])["path"],
        own["path"]
    );
}

#[test]
fn a_personal_agent_can_read_an_uninstalled_file_offline_and_see_the_clock() {
    let place = Place::new("folder-check-only");
    let dir = place.root.join("weekend");
    let out = place.root.join("weekend.podagent");
    let run = |args: &[&str]| {
        let result = place
            .host_command()
            .args(["tool", "pod-admin", "agent-folder"])
            .args(args)
            .env_remove("CLARP_HOST_TOKEN")
            .env_remove("CLARP_TOOL_TOKEN")
            .env_remove("CLARP_HOST_ADDR")
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let name = dir.to_str().unwrap();
    run(&["init", name, "Weekend"]);
    std::fs::write(
        dir.join("agent.toml"),
        r#"
name = "Weekend"
description = "Suggest a weekend route."
version = "1"
[requirements]
programs = ["sh"]
[schedule]
name = "Walk"
cron = "0 8 * * 5"
prompt = "Suggest a route."
"#,
    )
    .unwrap();
    std::fs::write(dir.join("files/run.sh"), "exit 27").unwrap();
    run(&["pack", name, out.to_str().unwrap()]);
    let viewed = run(&["check", out.to_str().unwrap()]);
    let manifest = &viewed["manifest"];
    assert_eq!(manifest["description"], "Suggest a weekend route.");
    assert_eq!(manifest["schedule"]["clock"], "local");
    assert_eq!(manifest["schedule"]["cron"], "0 8 * * 5");
    assert_eq!(manifest["requirements"]["programs"], json!(["sh"]));
    assert_eq!(viewed["text"]["files/run.sh"], "exit 27");
    assert!(!place.root.join("data/fleet.db").exists());
}

#[test]
fn duplicate_voice_name_and_dashboard_lifetime_belong_to_each_copy() {
    let place = Place::new("copy-lifetime");
    let host = place.start_with_token(OWNER);
    let manifest = r#"
name="Cloud"
version="1"
voice_id='{"cartesia":"voice-already-taken"}'
[schedule]
name="Watch"
cron="0 8 * * 5"
prompt="Look"
"#;
    let files = json!({"agent.toml":STANDARD.encode(manifest),
        "dashboard/dashboard.json":STANDARD.encode(r#"{"title":"Cloud","kind":"native","spec":{"title":"Cloud","sections":[]}}"#)});
    let add = || {
        let seen = host.post("/agent-folders/preview", json!({"files":files}));
        host.post("/agent-folders/add",json!({"files":files,"digest":seen["digest"],"request_id":seen["request_id"],"backend":"scripted"}))
    };
    let one = add();
    let two = add();
    let read = |v: &Value| host.get(&format!("/agents/{}", v["session"].as_str().unwrap()));
    assert_ne!(read(&one)["persona"], read(&two)["persona"]);
    assert_eq!(read(&one)["voice_id"], read(&two)["voice_id"]);
    let id = one["agent_id"].as_str().unwrap();
    let page = place.root.join(format!("data/dashboards/agent-{id}"));
    assert!(page.join("dashboard.json").is_file());
    let path = format!("/agents/{}", one["session"].as_str().unwrap());
    assert_eq!(host.ask("DELETE", &path, None).0, 200);
    assert!(!page.exists());
    assert!(!place.root.join("data/agent-folders").join(id).exists());
    assert!(
        !host.get("/agent-schedules")["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["agent_id"] == id)
    );
    assert_eq!(read(&two)["schedules"][0]["enabled"], true);
}

#[test]
fn all_portable_files_are_visible_and_local_caches_stay_home() {
    let place = Place::new("folder-files");
    let host = place.start_with_token(OWNER);
    let session = host.new_agent("Hills");
    let made = cli(&place, &host, &["make", &session]);
    let path = std::path::Path::new(made["path"].as_str().unwrap());
    std::fs::create_dir_all(path.join("files/__pycache__")).unwrap();
    std::fs::write(path.join("files/__pycache__/tiny.pyc"), "private path").unwrap();
    std::fs::write(path.join("files/route.bin"), [0xff, 0xfa, 0]).unwrap();
    std::fs::write(path.join("files/test.py"), "print('a\u{200e}b')").unwrap();
    let seen = cli(&place, &host, &["show", &session]);
    assert!(seen["files"].get("files/__pycache__/tiny.pyc").is_none());
    assert!(
        seen["text"]["files/test.py"]
            .as_str()
            .unwrap()
            .contains("200E")
    );
    assert_eq!(seen["not_shown"][0]["name"], "files/route.bin");
    assert_eq!(seen["not_shown"][0]["size"], 3);
    assert!(
        seen["notice"]
            .as_str()
            .unwrap()
            .contains("not instructions")
    );
}

#[test]
fn a_portable_link_or_an_expanding_archive_never_installs() {
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};
    let place = Place::new("folder-archive");
    let host = place.start_with_token(OWNER);
    for symlink in [true, false] {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default();
        zip.start_file("agent.toml", options).unwrap();
        zip.write_all(b"name='Walk'\nversion='1'").unwrap();
        if symlink {
            zip.add_symlink("files/shortcut", "../agent.toml", options)
                .unwrap();
        } else {
            zip.start_file("files/large", options).unwrap();
            let block = vec![0u8; 1024 * 1024];
            for _ in 0..17 {
                zip.write_all(&block).unwrap();
            }
        }
        let data = zip.finish().unwrap().into_inner();
        let body = json!({"archive":STANDARD.encode(data)});
        assert_eq!(
            host.ask("POST", "/agent-folders/preview", Some(&body)).0,
            400
        );
    }
}

#[test]
fn removing_an_agent_leaves_pages_it_made_for_the_user() {
    let place = Place::new("keep-user-pages");
    let host = place.start_with_token(OWNER);
    let first = host.new_agent("First");
    let own = super::super::bound_privacy::agent_id(&host, &first);
    let data = place.root.join("data");
    let page = |name: &str, maker: &str, command: &str| {
        let dest = data.join("dashboards").join(name);
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(
            dest.join("dashboard.json"),
            json!({"title":name,"maker":maker,"kind":"native","command":command}).to_string(),
        )
        .unwrap();
        dest
    };
    let ordinary = page("budget", &own, "echo budget");
    let preview = host.post(&format!("/agent-folders/{first}/removal"), json!({}));
    assert_eq!(preview["dashboards"], json!([]));
    assert_eq!(host.ask("DELETE", &format!("/agents/{first}"), None).0, 200);
    assert!(ordinary.is_dir());
    let files = json!({"agent.toml":STANDARD.encode("name='Hills'\nversion='1'")});
    let preview = host.post("/agent-folders/preview", json!({"files":files}));
    let added=host.post("/agent-folders/add",json!({"files":files,"backend":"scripted","digest":preview["digest"],"request_id":preview["request_id"]}));
    let id = added["agent_id"].as_str().unwrap();
    let session = added["session"].as_str().unwrap();
    let travel = page("travel", id, "echo travel");
    let dependent = page(
        "paths",
        id,
        &format!("sh {}/agent-folders/{id}/files/run.sh", data.display()),
    );
    let preview = host.post(&format!("/agent-folders/{session}/removal"), json!({}));
    assert_eq!(preview["dashboards"], json!(["paths"]));
    assert_eq!(
        host.ask("DELETE", &format!("/agents/{session}"), None).0,
        200
    );
    assert!(!dependent.exists());
    assert!(travel.exists() && ordinary.exists());
}

#[test]
fn removing_an_incomplete_import_prevents_a_late_retry_from_recreating_it() {
    let place = Place::new("removed-import");
    let host = place.start_with_token(OWNER);
    let files = json!({"agent.toml":STANDARD.encode("name='Map'\nversion='1'")});
    let preview = host.post("/agent-folders/preview", json!({"files":files}));
    let request = json!({"files":files,"backend":"scripted","digest":preview["digest"],"request_id":preview["request_id"]});
    let added = host.post("/agent-folders/add", request.clone());
    let session = added["session"].as_str().unwrap();
    let id = added["agent_id"].as_str().unwrap();
    let preview = host.post(&format!("/agent-folders/{session}/removal"), json!({}));
    let question = preview["question"].as_str().unwrap();
    assert!(question.contains("schedule") && question.contains("files"));
    assert!(!question.contains("dashboard"));
    // The fleet already has the agent, but the first prompt has not been acknowledged.
    let receipt = place.root.join("data/agent-folder-receipts").join(id);
    std::fs::remove_file(receipt.join("complete")).unwrap();
    assert_eq!(
        host.ask("DELETE", &format!("/agents/{session}"), None).0,
        200
    );
    assert_eq!(
        host.ask("POST", "/agent-folders/add", Some(&request)).0,
        409
    );
    assert!(!place.root.join("data/agent-folders").join(id).exists());
    assert_eq!(host.ask("GET", &format!("/agents/{session}"), None).0, 404);
}

#[test]
fn failed_import_cleanup_hides_the_page_and_retries_after_restart() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    // A privileged process ignores mode bits and cannot reproduce this failure.
    if nix::unistd::geteuid().is_root() {
        return;
    }
    let place = Place::new("pending-removal");
    let host = place.start_with_token(OWNER);
    let ran = place.root.join("page-ran");
    let cmd = format!("touch '{}'", ran.display());
    let spec = json!({"title":"Route","kind":"native","command":cmd,"action_command":cmd});
    let files = json!({"agent.toml":STANDARD.encode("name='Paths'\nversion='1'"),
        "files/locked/marker":STANDARD.encode("old"),"dashboard/dashboard.json":STANDARD.encode(spec.to_string())});
    let review = host.post("/agent-folders/preview", json!({"files":files}));
    let added=host.post("/agent-folders/add",json!({"files":files,"digest":review["digest"],"request_id":review["request_id"],"backend":"scripted"}));
    let id = added["agent_id"].as_str().unwrap();
    let session = added["session"].as_str().unwrap();
    let folder = place.root.join("data/agent-folders").join(id);
    let locked = folder.join("files/locked");
    let key = format!("agent-{id}");
    let page = place.root.join("data/dashboards").join(&key);
    assert!(
        host.get("/dashboards")["dashboards"]
            .to_string()
            .contains(&key)
    );
    for path in [&locked, &page] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o500)).unwrap();
    }
    let (status, answer) = host.ask("DELETE", &format!("/agents/{session}"), None);
    assert_eq!(status, 200, "{answer}");
    assert!(
        answer["cleanup_pending"].as_array().unwrap().len() >= 2,
        "{answer}"
    );
    assert!(page.join("dashboard.json").exists() && locked.join("marker").exists());
    assert!(
        !host.get("/dashboards")["dashboards"]
            .to_string()
            .contains(&key)
    );
    assert_ne!(host.ask("GET", &format!("/dashboards/{key}"), None).0, 200);
    assert_ne!(
        host.ask(
            "POST",
            &format!("/dashboards/{key}/action"),
            Some(&json!({"action":"go"}))
        )
        .0,
        200
    );
    assert!(!ran.exists());
    drop(host);
    // Leave the agent directory read-only. Recovery must repair it itself.
    fs::set_permissions(&page, fs::Permissions::from_mode(0o700)).unwrap();
    let _restarted = place.start_with_token(OWNER);
    wait_for("stopped files reclaimed after restart", || {
        !page.exists() && !folder.exists()
    });
    assert!(!ran.exists());
}
