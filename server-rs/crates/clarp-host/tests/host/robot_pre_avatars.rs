//! The Host's tests of the robot a new agent wears until it has a picture of its own: one file a
//! piece, declared in `host.rs`.
//!
//! The robots are files under `avatars/robots/<kind of tool>/`. One is drawn for an agent that is
//! made with no picture, symbol or face of its name, and is written down with the agent.

use super::*;

/// The backends a robot is drawn for here, each with the folder its robots are in.
const FOLDERS: [(&str, &str); 8] = [
    ("claude", "claude"),
    ("codex", "codex"),
    ("grok", "grok"),
    ("agy", "gemini"),
    ("agy-acp", "gemini"),
    ("opencode", "opencode"),
    ("deepseek", "deepseek"),
    ("muse", "muse"),
];

fn picture(root: &std::path::Path, file: &str, holds: &str) {
    let path = root.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, holds).unwrap();
}

/// The pictures of a Host that ships two robots for each of those tools, the face of one name,
/// and the picture every agent on Claude Code had before there were robots.
fn shipped(place: &Place) -> PathBuf {
    let root = place.root.join("static");
    for (_, folder) in FOLDERS {
        for n in [1, 2] {
            let file = format!("avatars/robots/{folder}/{folder}-01-{n}.jpg");
            picture(&root, &file, &format!("robot {n} of {folder}"));
        }
    }
    picture(&root, "avatars/robots/claude/README.md", "no picture");
    picture(&root, "avatars/echo.png", "a picture of Echo");
    picture(&root, "avatars/default-claude.png", "any Claude");
    picture(&root, "secret.txt", "not to be found under the robots");
    root
}

fn started(place: &Place, root: &std::path::Path) -> Host {
    place.start_with("", &["--static", root.to_str().unwrap()])
}

fn face(host: &Host, session: &str) -> String {
    let snapshot = host.get("/agents/snapshot");
    let mut rows = snapshot["agents"].as_array().unwrap().iter();
    let row = rows.find(|row| row["session"] == session).unwrap();
    let listed = row["avatar_url"].as_str().unwrap().to_string();
    let alone = host.get(&format!("/agents/{session}"));
    assert_eq!(alone["avatar_url"], listed, "one row and the list agree");
    listed
}

fn made(host: &Host, asked: Value) -> (String, String) {
    let made = host.post("/agents", asked);
    let session = made["session"].as_str().unwrap().to_string();
    let said = made["agent"]["avatar_url"].as_str().unwrap().to_string();
    assert_eq!(face(host, &session), said, "the answer and the row agree");
    (session, said)
}

#[test]
fn a_new_agent_wears_a_robot_of_its_tool_and_keeps_it_through_a_restart_and_another_tool() {
    let place = Place::new("robots");
    let root = shipped(&place);
    let host = started(&place, &root);
    let mut worn = Vec::new();
    for (backend, folder) in FOLDERS {
        let name = format!("Newcomer {backend}");
        let (session, face) = made(&host, json!({ "name": name, "backend": backend }));
        let under = format!("/static/avatars/robots/{folder}/{folder}-01-");
        assert!(face.starts_with(&under), "{backend}: {face}");
        // Anybody may fetch it, and keep it under the address of its content.
        let got = fetch(&host, "", "GET", &face, &[], b"");
        assert_eq!(
            (got.status, got.header("content-type")),
            (200, "image/jpeg"),
            "{face}"
        );
        assert!(got.text().ends_with(&format!("of {folder}")), "{face}");
        assert_eq!(
            got.header("cache-control"),
            "public, max-age=31536000, immutable"
        );
        worn.push((session, face));
    }
    // No robot is shipped for this tool: the agent is shown as it was before there were any.
    let (early, bare) = made(
        &host,
        json!({ "name": "Newcomer scripted", "backend": "scripted" }),
    );
    assert_eq!(bare, "");
    // Robots that arrive later are found with no restart, and change nobody who is here.
    picture(
        &root,
        "avatars/robots/scripted/scripted-01-1.jpg",
        "robot 1 of scripted",
    );
    let (_, later) = made(
        &host,
        json!({ "name": "Later scripted", "backend": "scripted" }),
    );
    assert!(
        later.starts_with("/static/avatars/robots/scripted/scripted-01-1.jpg?v="),
        "{later}"
    );
    assert_eq!(face(&host, &early), "");

    // The robot is the agent's, whatever tool it is moved to.
    let (session, robot) = worn[0].clone();
    host.post(
        "/agents",
        json!({ "name": "Newcomer claude", "replace_sid": session, "backend": "codex" }),
    );
    assert_eq!(face(&host, &session), robot);

    host.kill();
    let host = started(&place, &root);
    for (session, robot) in &worn {
        assert_eq!(&face(&host, session), robot, "{session}");
    }
    // A robot that is shipped no longer leaves the picture of the tool the agent runs now.
    std::fs::remove_dir_all(root.join("avatars/robots")).unwrap();
    picture(&root, "avatars/default-codex.png", "any Codex");
    host.kill();
    let host = started(&place, &root);
    assert!(face(&host, &session).starts_with("/static/avatars/default-codex.png?v="));
}

#[test]
fn no_two_agents_wear_one_robot_while_another_is_free() {
    let place = Place::new("robots-apart");
    let root = shipped(&place);
    for n in 3..=12 {
        let file = format!("avatars/robots/claude/claude-01-{n}.jpg");
        picture(&root, &file, &format!("robot {n} of claude"));
    }
    let host = started(&place, &root);
    let worn = |n: usize| {
        made(
            &host,
            json!({ "name": format!("New {n}"), "backend": "claude" }),
        )
    };
    let first: Vec<(String, String)> = (0..12).map(worn).collect();
    let apart: std::collections::BTreeSet<&String> = first.iter().map(|(_, face)| face).collect();
    assert_eq!(apart.len(), 12, "{first:?}");
    // The robot of an agent that was put away is free again, and is the only one.
    let (session, robot) = &first[4];
    host.post(
        "/agent-archive",
        json!({ "session": session, "archived": true }),
    );
    assert_eq!(&worn(12).1, robot);
    // With all of them worn, a new agent still has one.
    assert!(worn(13).1.starts_with("/static/avatars/robots/claude/"));
}

#[test]
fn an_agent_that_was_here_before_the_robots_keeps_the_face_it_had() {
    let place = Place::new("robots-before");
    let root = shipped(&place);
    let robots = root.join("avatars/robots");
    let away = place.root.join("robots-to-come");
    std::fs::rename(&robots, &away).unwrap();
    let host = started(&place, &root);
    let (session, before) = made(&host, json!({ "name": "Oldtimer", "backend": "claude" }));
    assert!(
        before.starts_with("/static/avatars/default-claude.png?v="),
        "{before}"
    );
    host.kill();
    std::fs::rename(&away, &robots).unwrap();
    let host = started(&place, &root);
    assert_eq!(face(&host, &session), before);
    host.post(
        "/agents",
        json!({ "name": "Oldtimer", "replace_sid": session }),
    );
    assert_eq!(face(&host, &session), before, "nor when it starts again");
}

#[test]
fn a_picture_a_symbol_and_the_face_of_a_name_go_before_a_robot() {
    let place = Place::new("robots-last");
    let root = shipped(&place);
    let host = started(&place, &root);
    let own = clarp_kernel::python::b64encode(b"\xff\xd8\xff\xe0 its own picture");
    let (_, pictured) = made(
        &host,
        json!({ "name": "Pictured", "backend": "claude", "avatar_base64": own }),
    );
    assert!(pictured.starts_with("/avatars/"), "{pictured}");
    let (_, symbol) = made(
        &host,
        json!({ "name": "Marked", "backend": "claude", "avatar_symbol": "leaf" }),
    );
    assert_eq!(symbol, "");
    let (_, named) = made(&host, json!({ "name": "Echo", "backend": "claude" }));
    assert!(named.starts_with("/static/avatars/echo.png?v="), "{named}");

    // One that wears a robot is given the look of a persona: that look takes the robot's place.
    let (session, robot) = made(&host, json!({ "name": "Plain", "backend": "claude" }));
    assert!(
        robot.starts_with("/static/avatars/robots/claude/"),
        "{robot}"
    );
    for (name, look) in [
        ("Signed", json!({ "avatar_symbol": "bolt" })),
        ("Drawn", json!({ "avatar_base64": own })),
    ] {
        let mut persona = json!({ "name": name, "generate_avatar": false });
        persona
            .as_object_mut()
            .unwrap()
            .extend(look.as_object().unwrap().clone());
        let (status, answer) = host.ask("POST", "/personas", Some(&persona));
        assert_eq!(status, 201, "{answer}");
        host.post(
            "/agent-assign",
            json!({ "session": session, "mode": "choose", "name": name }),
        );
        let now = face(&host, &session);
        match name {
            "Signed" => assert_eq!(now, ""),
            _ => assert!(now.starts_with("/avatars/"), "{now}"),
        }
    }
}

#[test]
fn a_robot_is_no_portrait_and_one_the_agent_publishes_takes_its_place() {
    let place = Place::new("robots-replaced");
    let root = shipped(&place);
    let host = started(&place, &root);
    let (session, robot) = made(&host, json!({ "name": "Plain", "backend": "claude" }));
    assert!(robot.contains("/robots/"), "{robot}");
    // Nothing is worn, and there is no portrait to draw others from.
    let kept = host.get(&format!("/agent-portraits?session={session}"));
    assert_eq!(kept["portraits"], json!([]), "{kept}");
    let drawing = host.get(&format!("/agent-portrait-generation?session={session}"));
    assert_eq!(drawing["available"], false, "{drawing}");
    let own = [
        &b"\x89PNG\r\n\x1a\n"[..],
        &13u32.to_be_bytes(),
        b"IHDR",
        &8u32.to_be_bytes(),
        &8u32.to_be_bytes(),
        &[8, 6, 0, 0, 0],
    ]
    .concat();
    let posted = fetch(
        &host,
        "",
        "POST",
        "/media",
        &[
            ("X-Session", session.as_str()),
            ("X-File-Name", "portrait.png"),
            ("Content-Type", "image/png"),
        ],
        &own,
    );
    assert_eq!(posted.status, 200, "{}", posted.text());
    let asset = serde_json::from_slice::<Value>(&posted.body).unwrap()["asset_id"].clone();
    let added = host.post(
        "/agent-portraits",
        json!({ "action": "add_media_asset", "session": session, "asset_id": asset }),
    );
    assert_eq!(face(&host, &session), robot, "kept beside, not worn yet");
    let portrait = added["portraits"][0]["portrait_id"].clone();
    host.post(
        "/agent-portraits",
        json!({ "action": "select_primary", "session": session, "portrait_id": portrait }),
    );
    let worn = face(&host, &session);
    assert!(worn.starts_with("/avatars/"), "{worn}");
    assert_eq!(fetch(&host, "", "GET", &worn, &[], b"").body, own);
}

#[test]
fn a_picture_drawn_for_a_contact_takes_the_place_of_its_agents_robot() {
    let drawn = b"\xff\xd8\xff\xe0 a made-up picture of nobody";
    let encoded = clarp_kernel::python::b64encode(drawn);
    let answer = json!({ "data": [{ "b64_json": encoded }] }).to_string();
    let (provider, _) = answers(vec![("/images/generations", "200 OK", answer)]);
    let endpoint = format!("{provider}/images");
    let place = Place::new("robots-drawn");
    let root = shipped(&place);
    let host = place.start_in(
        "",
        &["--static", root.to_str().unwrap(), "--contact-pictures"],
        &[
            ("CLARP_PICTURE_ENDPOINT", endpoint.as_str()),
            ("OPENAI_API_KEY", "a-key-of-the-test"),
        ],
    );
    // The contact is asked its picture although its agent wears a robot meanwhile.
    let made = host.post(
        "/agents",
        json!({ "backend": "claude", "mint_contact": true }),
    );
    let first = made["agent"]["avatar_url"].as_str().unwrap();
    assert!(
        first.starts_with("/static/avatars/robots/claude/"),
        "{first}"
    );
    let session = made["session"].as_str().unwrap();
    wait_for("the drawn picture", || {
        let worn = host.get(&format!("/agents/{session}"))["avatar_url"].clone();
        worn.as_str().unwrap().starts_with("/avatars/")
    });
    let worn = face(&host, session);
    assert_eq!(fetch(&host, "", "GET", &worn, &[], b"").body, drawn);
}

#[test]
fn an_agent_that_moves_to_another_host_brings_its_robot() {
    let place = Place::new("robots-moved");
    let root = shipped(&place);
    let host = started(&place, &root);
    for (n, (said, expected)) in [
        (
            "/static/avatars/robots/claude/claude-01-2.jpg?v=0123456789abcdef",
            "/static/avatars/robots/claude/claude-01-2.jpg?v=",
        ),
        // One this Host does not have, and what is no robot at all.
        (
            "/static/avatars/robots/claude/claude-99-9.jpg?v=0123456789abcdef",
            "/static/avatars/default-claude.png?v=",
        ),
        (
            "/static/avatars/robots/../../secret.txt",
            "/static/avatars/default-claude.png?v=",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let session = format!("moved-{n}");
        let agent = json!({
            "agent_id": format!("agent-{n}"), "session": session, "persona": format!("Moved {n}"),
            "backend": "claude", "cwd": place.root.join("work"), "avatar_url": said,
        });
        host.post(
            "/agents/import",
            json!({ "agent": agent, "from": "fixture", "turns": [], "plans": [] }),
        );
        let worn = face(&host, &session);
        assert!(worn.starts_with(expected), "{said}: {worn}");
    }
}

#[test]
fn no_path_leads_out_of_the_robots() {
    let place = Place::new("robots-paths");
    let root = shipped(&place);
    let host = started(&place, &root);
    for (path, status) in [
        ("/static/avatars/robots/claude/nobody.jpg", 404),
        ("/static/avatars/robots/claude", 404),
        ("/static/avatars/robots/../../secret.txt", 403),
        ("/static/avatars/robots/claude/../../../secret.txt", 403),
        (
            "/static/avatars/robots/%2e%2e/%2e%2e/%2e%2e/state/token",
            403,
        ),
        ("/static/avatars/robots//claude/claude-01-1.jpg", 403),
    ] {
        assert_eq!(
            fetch(&host, "", "GET", path, &[], b"").status,
            status,
            "{path}"
        );
    }
}
