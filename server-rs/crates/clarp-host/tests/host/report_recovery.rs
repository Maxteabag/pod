//! Restoring a damaged page never changes which version is current.
use super::*;
use clarp_kernel::artifacts::reports::Page;

fn page_path(place: &Place, html: &str) -> PathBuf {
    let name = Page::of(html).blob();
    place.root.join("data/media").join(&name[..2]).join(name)
}

fn upload(host: &Host, body: &Value) -> Value {
    let (status, response) = host.ask("POST", "/artifacts", Some(body));
    assert_eq!(status, 201, "{response}");
    response["artifact"].clone()
}

#[test]
fn replay_repairs_a_truncated_revision_without_undoing_a_later_publication() {
    let place = Place::new("report-replay");
    let host = place.start();
    let session = host.new_agent("Reporter");
    let first = "<p>first</p>";
    let last = "<p>second</p>";
    let report = |version: &str, text: &str| {
        json!({
            "session":session, "artifact_id":"findings", "title":"Report", "type":"html_form",
            "payload":{"read_only":true, "version":version, "content":text}
        })
    };
    let original = report("1", first);
    upload(&host, &original);
    let mut newer = report("2", last);
    newer["expected_version"] = json!("1");
    let current = upload(&host, &newer);
    host.kill();

    std::fs::write(page_path(&place, first), b"<p>").unwrap();
    let host = place.start();
    let replay = upload(&host, &original);
    assert_eq!(replay["version"], "2");
    assert_eq!(replay["updated_at"], current["updated_at"]);
    assert_eq!(replay["content"], last);
    host.kill();

    let host = place.start();
    let history = host.get("/artifacts/findings/revisions");
    assert_eq!(history["revisions"].as_array().unwrap().len(), 2);
    let revision = host.get("/artifacts/findings/revisions?version=1");
    assert_eq!(revision["revision"]["payload"]["content"], first);
    assert_eq!(host.get("/artifacts/findings")["artifact"]["content"], last);
}

#[test]
fn corrupt_html_is_never_served_and_only_the_original_content_repairs_it() {
    let place = Place::new("report-digest");
    let host = place.start();
    let session = host.new_agent("Reporter");
    let page = "<p>right</p>";
    let wrong = "<p>wrong</p>";
    let body = json!({
        "session":session, "artifact_id":"note", "title":"Note", "type":"html_form",
        "payload":{"read_only":true, "version":"1", "content":page}
    });
    let original = upload(&host, &body);
    host.kill();

    let path = page_path(&place, page);
    std::fs::write(&path, wrong).unwrap();
    let host = place.start();
    let damaged = host.get("/artifacts/note");
    assert_eq!(damaged["artifact"]["content"], "");
    let mut conflict = body.clone();
    conflict["payload"]["content"] = json!(wrong);
    assert_eq!(host.ask("POST", "/artifacts", Some(&conflict)).0, 409);
    let replay = upload(&host, &body);
    assert_eq!(replay["updated_at"], original["updated_at"]);
    assert_eq!(replay["content"], page);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), page);
    host.kill();

    std::fs::remove_file(&path).unwrap();
    let host = place.start();
    assert_eq!(upload(&host, &body)["content"], page);
    assert_eq!(std::fs::read_to_string(path).unwrap(), page);
}
