//! Files that were sent, and that nothing shows.
use super::*;
use std::collections::BTreeMap;
use std::time::Duration;

const DAY: i64 = 24 * 3600 * 1000;

impl Org {
    /// What the server does by itself when it starts.
    async fn looks_after_its_files(&self) {
        tokio::time::pause();
        let server = org_server::media::run(self.state.clone());
        let _ = tokio::time::timeout(Duration::from_secs(60), server).await;
        tokio::time::resume();
    }

    async fn sent_to(&self, who: &Person, room: &str, bytes: &str) -> String {
        let path = format!("{MEDIA}?room_id={room}");
        let head = request("POST", &path, who).header("content-type", "image/png");
        let sent = self.ask(head.body(bytes.to_string().into()).unwrap()).await;
        assert_eq!(sent.status, 201, "{}", sent.json());
        sent.json()["media_id"].as_str().unwrap().to_string()
    }
}

#[tokio::test]
async fn what_nothing_shows_goes_after_seven_days_if_the_operator_wants_that() {
    let disk = Disk::new();
    let org = disk.open();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let room = org.room(&alice, &[&bob], &[]).await;
    let (mut files, mut of_room) = (BTreeMap::new(), BTreeMap::new());
    for name in [
        "unused", "shown", "earlier", "once", "named", "picture", "again", "young",
    ] {
        files.insert(name, org.uploaded(&alice, name).await);
    }
    for name in ["unused", "shown", "once", "named", "older", "young"] {
        of_room.insert(name, org.sent_to(&bob, &room, name).await);
    }
    let pieces = org.begin(&alice, "pieces", 6).await;
    let pieces = org.piece(&alice, &pieces, 0, "pieces").await.json();
    files.insert("pieces", pieces["media_id"].as_str().unwrap().to_string());

    let scope = format!("room:{room}");
    org.publish(&alice, json!({"media_id": files["shown"]}))
        .await;
    org.publish(&bob, json!({"media_id": of_room["shown"], "scope": scope}))
        .await;
    let text = format!("![]({MEDIA}/{})", files["earlier"]);
    let plan = org.publish(&alice, json!({"content": text})).await;
    org.change(&alice, &plan, json!({"content": "two"})).await;
    // An artifact that was deleted has shown these. What somebody else sent stayed.
    org.uploaded(&bob, "once").await;
    for (media, scope) in [(&files["once"], "org"), (&of_room["once"], scope.as_str())] {
        let gone = json!({"media_id": media, "scope": scope});
        let gone = org.publish(&alice, gone).await;
        org.call("DELETE", &path_of(&gone), &alice, Value::Null, 200)
            .await;
    }
    // The server does not read all that was ever said at once.
    for _ in 0..3 {
        org.say(&alice, &room, &"long ".repeat(200_000)).await;
    }
    for media in [&files["named"], &of_room["named"]] {
        let said = format!("as in {MEDIA}/{media}, I think");
        org.say(&alice, &room, &said).await;
    }
    org.sql(&format!(
        "UPDATE users SET avatar_media_id = '{}' WHERE id = '{}';
         UPDATE media_blobs SET created_at = created_at - {};
         UPDATE room_media SET created_at = created_at - {};
         UPDATE media_blobs SET created_at = created_at + {} WHERE id = '{}';
         UPDATE room_media SET created_at = created_at + {} WHERE id = '{}';
         UPDATE file_uploads SET touched_at = touched_at - {};
         -- From before the server wrote down which files of a room were shown.
         UPDATE room_media SET shown = NULL WHERE id = '{}';",
        files["picture"],
        bob.id,
        8 * DAY,
        8 * DAY,
        2 * DAY,
        files["young"],
        2 * DAY,
        of_room["young"],
        6 * DAY,
        of_room["older"],
    ));
    org.uploaded(&alice, "again").await;

    let all = || files.iter().chain(&of_room);
    let unused = [&files["unused"], &of_room["unused"]];
    let before = disk.files().len();
    org.looks_after_its_files().await;
    for (name, id) in all() {
        let file = org.fetch(id, &bob).await;
        assert_eq!(file.status, 200, "{name}");
    }
    let org = disk.open_with(|state| state.deletes_unshown = true);
    org.looks_after_its_files().await;
    for (name, id) in all() {
        let file = org.fetch(id, &bob).await;
        if unused.contains(&id) {
            file.refused(404, "media_not_found");
        } else {
            assert_eq!(file.status, 200, "{name}");
        }
    }
    // Both of them had the same bytes.
    assert_eq!(disk.files().len(), before - 1);
}
