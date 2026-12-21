use super::*;
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn paired_device_creates_lists_reads_and_updates_text() {
    let place = Place::new("files");
    let host = place.start_with_token("files-admin");
    let work = place.root.join("work").canonicalize().unwrap();
    let session = host.post(
        "/agents",
        json!({"name":"Editor","backend":"scripted","cwd":work}),
    )["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let (full, _) = pair(&host, "Editor", "full");
    let get = |path: &str| host.ask_as(&full, "GET", path, None).1;
    let post = |path, body: Value| host.ask_as(&full, "POST", path, Some(&body));
    assert_eq!(
        get("/server-info")["contract"]["features"]["file_explorer_edit"],
        282
    );
    let folder = json!({"session":session,"path":"notes"});
    assert_eq!(
        post("/agent-files/mkdir", folder.clone()),
        (200, json!({"ok":true,"path":"notes","root_path":work}))
    );
    assert!(work.join("notes").is_dir());
    assert_eq!(post("/agent-files/mkdir", folder).0, 409);
    let mut note =
        json!({"session":session,"root":"@workspace","path":"notes/t.md","content":"été"});
    assert_eq!(post("/agent-file", note.clone()).0, 404);
    note["create"] = json!(true);
    let (status, saved) = post("/agent-file", note.clone());
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["ok"], true);
    assert_eq!(saved["root_path"], json!(work));
    assert_eq!(saved["path"], "notes/t.md");
    assert_eq!(saved["size"], 5);
    assert!(saved["modified_ms"].as_i64().unwrap() > 1_500_000_000_000);
    let entries = get(&format!("/agent-files?session={session}&path=notes"));
    assert_eq!(entries["entries"][0]["path"], "notes/t.md");
    let read = || {
        get(&format!(
            "/agent-file?session={session}&path=notes/t.md&root=@workspace"
        ))
    };
    assert_eq!(read()["content"], "été");
    note["root"] = json!(work);
    note["content"] = json!("edited");
    note["create"] = json!(false);
    assert_eq!(post("/agent-file", note).0, 200);
    assert_eq!(read()["content"], "edited");
    assert_eq!(post("/agent-file",json!({"session":session,"root":"@home","path":"home.txt","create":true,"content":"home"})).0,200);
    assert_eq!(
        fs::read_to_string(sealed::home(&place.root).join("home.txt")).unwrap(),
        "home"
    );
}

#[test]
fn files_refuse_wrong_scope_escapes_and_oversized_saves() {
    let place = Place::new("files-denied");
    let host = place.start_with_token("files-admin");
    let work = place.root.join("work");
    let session = host.post(
        "/agents",
        json!({"name":"Files","backend":"scripted","cwd":work}),
    )["session"]
        .clone();
    let (limited, _) = pair(&host, "Reader", "limited");
    let (full, _) = pair(&host, "Editor", "full");
    let outside = place.root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("secret"), "unchanged").unwrap();
    symlink(&outside, work.join("link")).unwrap();
    symlink(outside.join("secret"), work.join("leaf")).unwrap();
    fs::create_dir(work.join("folder")).unwrap();
    for route in ["/agent-file", "/agent-files/mkdir"] {
        let mut body =
            json!({"session":session,"root":work,"path":"denied","content":"text","create":true});
        let ask = |token: &str, body: &Value| host.ask_as(token, "POST", route, Some(body));
        for token in [limited.as_str(), "files-admin"] {
            let (status, error) = ask(token, &body);
            assert_eq!(status, 403, "{route} {error}");
            assert!(error["error"].is_string());
        }
        assert!(!work.join("denied").exists());
        for (path, expected) in [
            ("../escape", 403),
            ("/absolute", 403),
            ("link/new", 404),
            ("missing/new", 404),
            (".", 400),
        ] {
            body["path"] = json!(path);
            assert_eq!(ask(&full, &body).0, expected, "{route} {path}");
        }
        body["root"] = json!("@workspace/link");
        body["path"] = json!("escaped");
        assert_eq!(ask(&full, &body).0, 403);
        body["root"] = json!(work);
        if route == "/agent-file" {
            for (path, expected) in [("leaf", 403), ("folder", 400)] {
                body["path"] = json!(path);
                assert_eq!(ask(&full, &body).0, expected);
            }
            body["path"] = json!("large");
            body["content"] = json!("x".repeat(2 * 1024 * 1024 + 1));
            assert_eq!(ask(&full, &body).0, 413);
            assert!(!work.join("large").exists());
        }
    }
    assert!(!place.root.join("escape").exists());
    assert!(!outside.join("new").exists());
    assert!(work.join("leaf").is_symlink());
    assert_eq!(
        fs::read_to_string(outside.join("secret")).unwrap(),
        "unchanged"
    );
}
