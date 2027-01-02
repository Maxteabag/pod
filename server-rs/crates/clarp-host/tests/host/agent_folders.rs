use super::*;

fn cli(place: &Place, host: &Host, args: &[&str]) -> Value {
    let output = place
        .host_command()
        .args(["tool", "pod-admin", "agent-folder"])
        .args(args)
        .env("CLARP_HOST_ADDR", &host.address)
        .env("CLARP_TOOL_TOKEN", clarp_host::tool_token(OWNER))
        .env_remove("CLARP_HOST_TOKEN")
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
    let result = std::process::Command::new("sh")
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
    let host = place.start_with_token(OWNER);
    let file = place.root.join("trail.podagent");
    std::fs::write(
        &file,
        STANDARD
            .decode(include_str!("../fixtures/trail.podagent.b64").trim())
            .unwrap(),
    )
    .unwrap();
    let path = file.to_str().unwrap();
    let seen = cli(&place, &host, &["preview", path]);
    assert_eq!(seen["manifest"]["requirements"]["programs"], json!(["sh"]));
    assert_eq!(seen["manifest"]["tags"], json!(["walking"]));
    let digest = seen["digest"].as_str().unwrap();
    assert_eq!(cli(&place, &host, &["check", path])["digest"], digest);
    let add = cli(
        &place,
        &host,
        &[
            "add",
            path,
            digest,
            seen["request_id"].as_str().unwrap(),
            "scripted",
        ],
    );
    let session = add["session"].as_str().unwrap();
    let own = cli(&place, &host, &["make", session]);
    let dir = std::path::Path::new(own["path"].as_str().unwrap());
    let output = std::process::Command::new("sh")
        .current_dir(dir)
        .arg("files/trail.sh")
        .output()
        .unwrap();
    assert_eq!(output.stdout, b"Green trail, 4 km\n");
    let again = cli(&place, &host, &["preview", path]);
    let copy = cli(
        &place,
        &host,
        &[
            "add",
            path,
            digest,
            again["request_id"].as_str().unwrap(),
            "scripted",
            "Another Guide",
        ],
    );
    assert_ne!(copy["agent_id"], add["agent_id"]);
    assert_ne!(
        cli(&place, &host, &["make", copy["session"].as_str().unwrap()])["path"],
        own["path"]
    );
}
