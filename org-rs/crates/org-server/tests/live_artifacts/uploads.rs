//! Files that are sent in pieces: what has arrived stays, whatever becomes of the connection.
use super::*;
use std::time::Duration;

const UPLOADS: &str = "/v1/media/uploads";
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// A file with other bytes at every place, so that a piece in the wrong one shows.
fn film(length: u32) -> Vec<u8> {
    (0..length)
        .map(|n| (n % 251) as u8 ^ (n >> 8) as u8)
        .collect()
}

fn place(upload: &Value) -> String {
    format!("{UPLOADS}/{}", upload["upload_id"].as_str().unwrap())
}

fn wish(name: &str, length: usize) -> Value {
    json!({"content_type":"video/mp4","bytes":length,"client_upload_id":name})
}

impl Org {
    /// Asks whether a file of this length may come.
    async fn wants(&self, who: &Person, name: &str, length: usize) -> Reply {
        let head = request("POST", UPLOADS, who);
        self.ask(with_json(head, wish(name, length).to_string()))
            .await
    }

    /// Three quarters of what the disk has room for now. One such file fits, and two do not.
    async fn large(&self, who: &Person) -> usize {
        let mut most = 1 << 60;
        while self.wants(who, "probe", most).await.status == 507 {
            most = most / 8 * 7;
        }
        // Nobody gets on with this one.
        tokio::time::advance(HOUR).await;
        most / 4 * 3
    }

    pub(super) async fn begin(&self, who: &Person, name: &str, length: usize) -> Value {
        self.call("POST", UPLOADS, who, wish(name, length), 201)
            .await
    }

    /// Sends these bytes of the file, which begin at this place of it.
    pub(super) async fn piece(
        &self,
        who: &Person,
        upload: &Value,
        from: usize,
        body: impl Into<Body>,
    ) -> Reply {
        let path = format!("{}?from={from}", place(upload));
        let head = request("PUT", &path, who);
        self.ask(head.body(body.into()).unwrap()).await
    }

    async fn give_up(&self, who: &Person, upload: &Value) -> Reply {
        let head = request("DELETE", &place(upload), who);
        self.ask(head.body(Body::empty()).unwrap()).await
    }
}

/// So much of it, and then the connection is lost.
fn torn(bytes: &[u8]) -> Body {
    Body::from_stream(stream::iter([
        Ok(Bytes::copy_from_slice(bytes)),
        Err(std::io::Error::other("connection lost")),
    ]))
}

#[tokio::test]
async fn a_file_arrives_over_as_many_connections_as_it_takes() {
    let disk = Disk::new();
    let org = disk.open();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let film = film(300_000);
    let begun = org.begin(&alice, "film", film.len()).await;
    let id = &begun["upload_id"];
    assert_eq!(begun, json!({"upload_id":id,"received":0}));

    let reply = org.piece(&alice, &begun, 0, torn(&film[..100_000])).await;
    reply.refused(400, "incomplete_upload");
    // It is there, also after the server was started anew.
    let org = disk.open();
    let there = json!({"upload_id":id,"received":100_000});
    assert_eq!(org.get(&place(&begun), &alice).await, there);
    let again = wish("film", film.len());
    let again = org.call("POST", UPLOADS, &alice, again, 200).await;
    assert_eq!(again, there);

    // Nothing is left out, and nothing is taken twice.
    let gap = film[100_001..].to_vec();
    let gap = org.piece(&alice, &begun, 100_001, gap).await;
    gap.refused(409, "wrong_offset");
    assert_eq!(gap.json()["received"], 100_000);
    let some = film[60_000..200_000].to_vec();
    let some = org.piece(&alice, &begun, 60_000, some).await;
    let there = json!({"upload_id":id,"received":200_000});
    assert_eq!((some.status, some.json()), (200, there));

    let rest = film[200_000..].to_vec();
    let whole = org.piece(&alice, &begun, 200_000, rest).await;
    let answer = whole.json();
    assert_eq!(whole.status, 201, "{answer}");
    let media = answer["media_id"].as_str().unwrap();
    assert_eq!(
        answer,
        json!({"upload_id":id,"received":300_000,"media_id":media,"sha256":sha256_hex(&film),
            "size_bytes":300_000,"content_type":"video/mp4"})
    );
    let head = request("GET", &format!("{MEDIA}/{media}"), &bob);
    let down = org.ask(head.body(Body::empty()).unwrap()).await;
    assert_eq!(
        (down.status, down.header("content-type")),
        (200, "video/mp4")
    );
    assert!(down.body == film);

    // The answer may have been lost. Whoever asks again sends nothing again.
    let again = wish("film", film.len());
    let again = org.call("POST", UPLOADS, &alice, again, 200).await;
    assert_eq!(again, answer);
    assert_eq!(org.get(&place(&begun), &alice).await, answer);
    let late = org.piece(&alice, &begun, 300_000, "").await;
    assert_eq!((late.status, late.json()), (201, answer));
    assert_eq!(disk.files().len(), 1);
}

/// A phone that has lost its connection begins another, and the first may live on for a while.
#[tokio::test]
async fn two_connections_at_once_make_one_file() {
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.member("alice");
    let film = film(2_000_000);
    let begun = org.begin(&alice, "film", film.len()).await;
    let slowly = |ms: u64| {
        let chunks: Vec<_> = film.chunks(50_000).map(Bytes::copy_from_slice).collect();
        Body::from_stream(stream::iter(chunks).then(move |chunk| async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            Ok::<_, Infallible>(chunk)
        }))
    };
    let (one, two) = tokio::join!(
        org.piece(&alice, &begun, 0, slowly(2)),
        org.piece(&alice, &begun, 0, slowly(3)),
    );
    let answer = one.json();
    assert_eq!((one.status, two.status, &two.json()), (201, 201, &answer));
    assert_eq!(answer["sha256"], sha256_hex(&film));
    assert_eq!((disk.files().len(), org.count("media_blobs")), (1, 1));
}

/// Otherwise several would begin that do not all fit, and none of them would get to its end.
#[tokio::test(start_paused = true)]
async fn an_upload_has_its_room_until_nothing_has_come_for_an_hour() {
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = u64::MAX);
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let length = org.large(&alice).await;
    let hers = org.begin(&alice, "film", length).await;
    for place in [0, 4, 8] {
        tokio::time::advance(HOUR / 2).await;
        org.piece(&alice, &hers, place, torn(b"some")).await;
        let his = org.wants(&bob, "film", length).await;
        his.refused(507, "disk_low");
    }
    org.uploaded(&bob, "a small one").await;

    tokio::time::advance(HOUR).await;
    org.begin(&bob, "film", length).await;
    // Hers has to fit again when it goes on. Nothing of it is lost when it does not.
    let unread = stream::once(async { panic!("it was read") });
    let unread = unread.map(|()| Ok::<Bytes, Infallible>(Bytes::new()));
    let rest = org
        .piece(&alice, &hers, 12, Body::from_stream(unread))
        .await;
    rest.refused(507, "disk_low");
    let again = org.wants(&alice, "film", length).await;
    again.refused(507, "disk_low");
    tokio::time::advance(HOUR).await;
    let again = org.wants(&alice, "film", length).await;
    assert_eq!(again.json()["received"], 12, "{}", again.json());
}

/// Somebody who only begins files, and sends nothing, would keep out everybody else.
#[tokio::test(start_paused = true)]
async fn an_upload_of_which_nothing_has_come_has_its_room_for_some_minutes() {
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = u64::MAX);
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let length = org.large(&alice).await;
    let hers = org.begin(&alice, "film", length).await;
    let his = org.wants(&bob, "film", length).await;
    his.refused(507, "disk_low");
    // Neither to ask again nor to send nothing makes it longer.
    for _ in 0..3 {
        tokio::time::advance(2 * MINUTE).await;
        let again = org.wants(&alice, "film", length).await;
        assert_eq!(again.status, 200, "{}", again.json());
        let nothing = org.piece(&alice, &hers, 0, "").await;
        assert_eq!(nothing.status, 200, "{}", nothing.json());
    }
    // So he may take it while hers is on its way at last.
    let (there, who) = (org.clone(), bob.clone());
    let late = stream::once(async move {
        there.begin(&who, "film", length).await;
        Ok::<_, Infallible>(Bytes::from_static(b"some"))
    });
    let late = org.piece(&alice, &hers, 0, Body::from_stream(late)).await;
    late.refused(507, "disk_low");
}

#[tokio::test(start_paused = true)]
async fn a_file_that_comes_at_once_has_its_room_while_it_comes() {
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = u64::MAX);
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let length = org.large(&alice).await;
    let begun = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"half"))]);
    let hanging = Body::from_stream(begun.chain(stream::pending()));
    let head = request("POST", MEDIA, &alice).header("content-length", length);
    let mut coming = Box::pin(org.ask(head.body(hanging).unwrap()));
    let soon = tokio::time::timeout(Duration::from_secs(1), &mut coming);
    assert!(soon.await.is_err(), "it has not come to its end");
    let his = org.wants(&bob, "film", length).await;
    his.refused(507, "disk_low");
    drop(coming);
    org.begin(&bob, "film", length).await;
}

/// What has arrived of it is gone at once, and its room is for others.
#[tokio::test(start_paused = true)]
async fn whoever_began_an_upload_can_give_it_up() {
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = u64::MAX);
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let length = org.large(&alice).await;
    let before = disk.files();
    let hers = org.begin(&alice, "film", length).await;
    org.piece(&alice, &hers, 0, torn(b"half")).await;
    let not_his = org.give_up(&bob, &hers).await;
    not_his.refused(404, "upload_not_found");
    let his = org.wants(&bob, "film", length).await;
    his.refused(507, "disk_low");

    assert_eq!(org.give_up(&alice, &hers).await.status, 204);
    assert_eq!(disk.files(), before);
    org.begin(&bob, "film", length).await;
    org.refuse(&place(&hers), &alice, 404).await;
    let again = org.give_up(&alice, &hers).await;
    again.refused(404, "upload_not_found");
    // What she calls it is free for another one.
    org.begin(&alice, "film", 4).await;
}

/// A slow connection begins to send when the file has been given up, or is whole by another one.
#[tokio::test]
async fn nothing_is_left_of_what_comes_too_late() {
    for (given_up, status, files) in [(true, 404, 0), (false, 201, 1)] {
        let disk = Disk::new();
        let org = disk.open();
        let alice = org.member("alice");
        let film = org.begin(&alice, "film", 4).await;
        let (there, who, upload) = (org.clone(), alice.clone(), film.clone());
        let begun = stream::once(async move {
            if given_up {
                there.give_up(&who, &upload).await;
            } else {
                there.piece(&who, &upload, 0, "film").await;
            }
            Ok(Bytes::from_static(b"fi"))
        });
        let lost = stream::iter([Err(std::io::Error::other("connection lost"))]);
        let late = Body::from_stream(begun.chain(lost));
        let late = org.piece(&alice, &film, 0, late).await;
        assert_eq!(disk.files().len(), files);
        assert_eq!(late.status, status, "{}", late.json());
    }
}

#[tokio::test]
async fn what_arrives_is_the_file_that_was_announced() {
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = 1000);
    let alice = org.member("alice");
    let guest = org.person("guest", Role::ExternalGuest, &[]);
    for (who, field, value, status, code) in [
        (&alice, "bytes", json!(0), 400, "empty_media"),
        (&alice, "bytes", json!(1001), 413, "media_too_large"),
        (
            &alice,
            "content_type",
            json!("film"),
            400,
            "invalid_content_type",
        ),
        (
            &alice,
            "content_type",
            json!("multipart/form-data"),
            415,
            "raw_bytes_required",
        ),
        (
            &alice,
            "client_upload_id",
            json!(""),
            400,
            "invalid_client_upload_id",
        ),
        (&guest, "bytes", json!(10), 403, "guest_forbidden"),
    ] {
        let mut wish = wish("film", 10);
        wish[field] = value;
        let head = request("POST", UPLOADS, who);
        let reply = org.ask(with_json(head, wish.to_string())).await;
        reply.refused(status, code);
    }
    assert_eq!(org.count("file_uploads"), 0);

    let begun = org.begin(&alice, "film", 10).await;
    // One name for two files is a mistake, and it is not the same upload.
    for (field, value) in [
        ("bytes", json!(11)),
        ("content_type", json!("image/png")),
        ("room_id", json!(org.room(&alice, &[], &[]).await)),
    ] {
        let mut other = wish("film", 10);
        other[field] = value;
        let other = org.call("POST", UPLOADS, &alice, other, 409).await;
        assert_eq!(other["error"], "client_upload_id_used");
    }
    let form = format!("{}?from=0", place(&begun));
    let form = request("PUT", &form, &alice).header("content-type", "multipart/form-data");
    let form = org.ask(form.body("ten chars.".into()).unwrap()).await;
    form.refused(415, "raw_bytes_required");
    let more = org.piece(&alice, &begun, 0, "eleven chars").await;
    more.refused(400, "too_many_bytes");
    let more = stream::iter(["ten ch", "ars, and more"].map(Ok::<_, Infallible>));
    let more = org.piece(&alice, &begun, 0, Body::from_stream(more)).await;
    more.refused(400, "too_many_bytes");
    let rest = org.piece(&alice, &begun, 6, "ars.").await;
    assert_eq!(
        (rest.status, &rest.json()["sha256"]),
        (201, &json!(sha256_hex(b"ten chars.")))
    );
}

/// Neither another member nor a machine gets on with it, or hears that it is there.
#[tokio::test]
async fn an_upload_is_of_whoever_began_it() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let owner = org.person("carol", Role::OrgOwner, &[]);
    let runner = org.runner(&owner, "builder", &[]).await;
    let begun = org.begin(&alice, "film", 4).await;
    for who in [&bob, &runner] {
        org.refuse(&place(&begun), who, 404).await;
        let reply = org.piece(who, &begun, 0, "film").await;
        reply.refused(404, "upload_not_found");
        // The same name from somebody else is another upload.
        let other = org.begin(who, "film", 4).await;
        assert_ne!(other["upload_id"], begun["upload_id"]);
    }
    let late = after(org.sign_out(&alice), "film");
    let late = org.piece(&alice, &begun, 0, late).await;
    assert_eq!(late.status, 401);
    assert_eq!(org.count("media_blobs"), 0);
}

#[tokio::test]
async fn what_nobody_gets_on_with_goes_after_seven_days() {
    const DAY: i64 = 24 * 3600 * 1000;
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.member("alice");
    let mut half = Vec::new();
    for (name, days) in [("old", 7), ("young", 6)] {
        let begun = org.begin(&alice, name, 8).await;
        org.piece(&alice, &begun, 0, torn(b"half")).await;
        let id = begun["upload_id"].as_str().unwrap();
        org.sql(&format!(
            "UPDATE file_uploads SET touched_at = touched_at - {} WHERE id = '{id}'",
            days * DAY + 1000
        ));
        half.push(begun);
    }
    assert_eq!(disk.files().len(), 2);
    // The server looks when it starts, and then again and again.
    let server = org_server::media::run(org.state.clone());
    let _ = tokio::time::timeout(Duration::from_millis(50), server).await;
    org.refuse(&place(&half[0]), &alice, 404).await;
    assert_eq!(org.get(&place(&half[1]), &alice).await["received"], 4);
    assert_eq!(disk.files().len(), 1);
}
