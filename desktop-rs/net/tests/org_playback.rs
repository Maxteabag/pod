//! A player or a viewer takes a file of an organization the way it takes one
//! of a Host: in the parts it asks for, and without holding the sign-in.
mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use clarp_core::org_client::OrgAbilities;
use clarp_net::org::OrgHttpClient;
use clarp_net::{MediaClient, MediaRange, MediaReadError, KeptFiles};
use common::{Org, Reply, part, recording, tag_of};
use tokio::sync::Semaphore;

const FILE: &str = "/v1/media/med_1";

/// An organization with one file.
async fn with_file(file: &[u8]) -> Org {
    let (file, tag) = (file.to_owned(), tag_of(file));
    Org::start(move |request, _| {
        assert_eq!(request.line, format!("GET {FILE} HTTP/1.1"));
        part(request, &file, &tag)
    })
    .await
}

fn abilities(parts: bool) -> OrgAbilities {
    OrgAbilities { artifact_refs: parts, ..OrgAbilities::default() }
}

/// The files of one artifact, for alice.
fn files(org: &Org, parts: bool) -> KeptFiles {
    KeptFiles::new(OrgHttpClient::new(org.base.clone(), "access-alice"), &abilities(parts), || {})
}

/// What alice's players read from.
fn alices(org: &Org, parts: bool) -> MediaClient {
    files(org, parts).into()
}

async fn read(media: &MediaClient, start: u64, long: u64, known: Option<&str>) -> Result<MediaRange, MediaReadError> {
    media.playback_range(media.media_generation(), FILE, start, long, known).await
}

fn asked(org: &Org) -> usize {
    org.seen.lock().unwrap().len()
}

fn rejected(answer: Result<MediaRange, MediaReadError>) -> bool {
    matches!(answer, Err(MediaReadError::Rejected(_)))
}

#[tokio::test]
async fn a_player_gets_the_parts_it_asks_for() {
    let file = recording(300_000);
    let org = with_file(&file).await;
    let media = alices(&org, true);
    let first = read(&media, 0, 1000, None).await.unwrap();
    assert_eq!((first.start, first.total, first.content_type.as_deref()), (0, Some(300_000), Some("audio/mpeg")));
    assert!(first.bytes == file[..1000]);
    let tag = first.validator.clone().unwrap();
    assert_eq!(tag, tag_of(&file));
    // On in the same file, elsewhere in it, and past its end.
    let mut parts = vec![first];
    for (start, long) in [(1000, 1000), (250_000, 4096), (299_999, 10), (300_000, 10)] {
        let part = read(&media, start, long, Some(&tag)).await.unwrap();
        let end = file.len().min((start + long) as usize);
        assert!(part.start == start && part.bytes == file[start as usize..end], "{start}");
        parts.push(part);
    }
    assert!(parts.iter().all(|part| !part.disk), "what somebody shared is never put away on this computer's disk");
    let ranges = ["0-999", "1000-1999", "250000-254095", "299999-300008", "300000-300009"];
    assert_eq!(org.header("range"), ranges.map(|range| Some(format!("bytes={range}"))));
    assert_eq!(org.header("if-range"), [None, Some(tag.clone()), Some(tag.clone()), Some(tag.clone()), Some(tag)]);
    assert!(org.header("authorization").iter().all(|sent| sent.as_deref() == Some("Bearer access-alice")));
}

/// Access lasts an hour, and a podcast may take longer.
#[tokio::test]
async fn a_player_goes_on_when_its_access_ran_out() {
    let file = recording(5000);
    let (sent, tag) = (file.clone(), tag_of(&file));
    let org = Org::start(move |request, before| {
        let counts = if before == 0 { "Bearer access-alice" } else { "Bearer access-new" };
        if request.headers["authorization"] != counts {
            return Reply::new(401, "application/json", "{}");
        }
        part(request, &sent, &tag)
    })
    .await;
    let client = OrgHttpClient::new(org.base.clone(), "access-alice").renewing(Arc::new(|_| Box::pin(async { Ok("access-new".to_owned()) })));
    let media: MediaClient = KeptFiles::new(client, &abilities(true), || panic!("nothing was refused for good")).into();
    let first = read(&media, 0, 1000, None).await.unwrap();
    let next = read(&media, 1000, 1000, first.validator.as_deref()).await.unwrap();
    assert!(next.bytes == file[1000..2000]);
    let sent = ["Bearer access-alice", "Bearer access-alice", "Bearer access-new"];
    assert_eq!(org.header("authorization"), sent.map(|access| Some(access.to_owned())));
}

/// An older organization sends a file from its start whatever is asked. It is
/// fetched once, whole, and only used when it is the one that was shared.
#[tokio::test]
async fn a_file_that_comes_only_whole_is_fetched_once() {
    let file = recording(300_000);
    let (sent, tag) = (file.clone(), tag_of(&file));
    let org = Org::start(move |request, _| {
        assert!(!request.headers.contains_key("range"));
        Reply::new(200, "audio/mpeg", sent.clone()).header("ETag", &tag)
    })
    .await;
    let media = alices(&org, false);
    // A player reads its start and its end at the same time.
    let (start, end) = tokio::join!(read(&media, 0, 1000, None), read(&media, 299_000, 5000, None));
    let (start, end) = (start.unwrap(), end.unwrap());
    assert!(start.bytes == file[..1000] && end.bytes == file[299_000..]);
    assert_eq!((start.total, start.content_type.as_deref()), (Some(300_000), Some("audio/mpeg")));
    let tag = start.validator.clone().unwrap();
    assert!(read(&media, 100_000, 10, Some(&tag)).await.unwrap().bytes == file[100_000..100_010]);
    assert!(read(&media, 300_000, 10, Some(&tag)).await.unwrap().bytes.is_empty());
    assert!(rejected(read(&media, 0, 10, Some("\"another\"")).await));
    assert!(!start.disk && !end.disk);
    assert_eq!((asked(&org), media.arriving(FILE)), (1, None));
}

#[tokio::test]
async fn how_much_of_a_whole_file_is_here_is_told() {
    let file = recording(1000);
    let tag = tag_of(&file);
    let org = Org::start(move |_, _| {
        let half = Reply::new(200, "audio/mpeg", &file[..500]).header("ETag", &tag).header("Content-Length", "1000");
        Reply { falls_silent: true, ..half }
    })
    .await;
    let media = alices(&org, false);
    assert_eq!(media.arriving(FILE), None);
    let player = tokio::spawn({
        let media = media.clone();
        async move { read(&media, 0, 10, None).await }
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        while media.arriving(FILE) != Some(0.5) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("half of it is here");
    // Whoever waited for it has gone.
    player.abort();
    let _ = player.await;
    assert_eq!(media.arriving(FILE), None);
}

/// Without the checksum nobody can say that it is the file that was shared.
#[tokio::test]
async fn a_file_that_cannot_be_checked_is_not_played() {
    let file = recording(1000);
    for tag in [None, Some("\"revision:7\"".to_owned()), Some(format!("\"{}\"", "0".repeat(64)))] {
        let (sent, given) = (file.clone(), tag.clone());
        let org = Org::start(move |request, _| {
            let reply = part(request, &sent, given.as_deref().unwrap_or("\"\""));
            Reply { headers: reply.headers.into_iter().filter(|(name, _)| given.is_some() || name != "ETag").collect(), ..reply }
        })
        .await;
        assert!(read(&alices(&org, false), 0, 10, None).await.is_err(), "whole, {tag:?}");
        // A part says what file it is of. Whether it is, only the whole shows.
        let says = tag.as_ref().is_some_and(|tag| tag.len() == 66);
        assert_eq!(read(&alices(&org, true), 0, 10, None).await.is_ok(), says, "a part, {tag:?}");
    }
}

#[tokio::test]
async fn another_file_is_never_put_into_the_middle_of_this_one() {
    let (one, other) = (recording(5000), vec![7; 5000]);
    let (tag, tags) = (tag_of(&one), [tag_of(&one), tag_of(&other)]);
    let org = Org::start(move |request, before| part(request, [&one, &other][before.min(1)], &tags[before.min(1)])).await;
    let media = alices(&org, true);
    read(&media, 0, 1000, None).await.unwrap();
    assert!(rejected(read(&media, 1000, 1000, Some(&tag)).await));
}

#[tokio::test]
async fn only_the_organizations_own_files_are_asked_for() {
    let org = Org::start(|request, _| panic!("{}", request.line)).await;
    let elsewhere = Org::start(|request, _| panic!("{}", request.line)).await;
    let here = org.base.clone();
    let addresses = [
        "/media/med_1".to_owned(),
        "/v1/media/".to_owned(),
        "/v1/media/../artifacts/art_1".to_owned(),
        "/v1/media/med_1?download=1".to_owned(),
        "/v1/media/med%2F1".to_owned(),
        "/v1/artifacts/art_1".to_owned(),
        format!("{here}/v1/media/med_1"),
        format!("{}/v1/media/med_1", elsewhere.base),
        format!("//{}/v1/media/med_1", elsewhere.base.trim_start_matches("http://")),
    ];
    for parts in [true, false] {
        let media = alices(&org, parts);
        for address in &addresses {
            let answer = media.playback_range(media.media_generation(), address, 0, 10, None).await;
            assert!(rejected(answer), "{address}");
        }
    }
    assert_eq!((asked(&org), asked(&elsewhere)), (0, 0));
}

/// Somebody took it back while it was playing.
#[tokio::test]
async fn nothing_is_read_after_it_was_taken_back() {
    for parts in [true, false] {
        let file = recording(5000);
        let (sent, tag, gate) = (file.clone(), tag_of(&file), Arc::new(Semaphore::new(0)));
        let held = gate.clone();
        let org = Org::start(move |request, before| {
            let waits = before > 0 || !parts;
            Reply { held_by: waits.then(|| held.clone()), ..part(request, &sent, &tag) }
        })
        .await;
        let files = files(&org, parts);
        let media = MediaClient::from(files.clone());
        let (number, owner) = (media.media_generation(), media.media_owner());
        if parts {
            read(&media, 0, 1000, None).await.unwrap();
        }
        let before = asked(&org);
        let under_way = tokio::spawn({
            let media = media.clone();
            async move { media.playback_range(number, FILE, 1000, 1000, None).await }
        });
        while asked(&org) == before {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        files.retire();
        gate.add_permits(1);
        assert!(rejected(under_way.await.unwrap()), "what was on its way is dropped");
        assert_ne!(media.media_generation(), number);
        assert!(rejected(media.playback_range(number, FILE, 0, 10, None).await));
        assert!(rejected(read(&media, 0, 10, None).await), "it is over for good");
        assert_eq!(asked(&org), before + 1);
        drop((media, files));
        assert!(owner.upgrade().is_none(), "nothing holds on to it");
    }
}

/// The app then reads the artifact again, which says what happened to it.
#[tokio::test]
async fn a_file_this_person_may_not_read_is_told() {
    for (status, told) in [(403, 1), (404, 1), (500, 0), (503, 0)] {
        for parts in [true, false] {
            let org = Org::start(move |_, _| Reply::new(status, "application/json", r#"{"error":"forbidden"}"#)).await;
            let count = Arc::new(AtomicUsize::new(0));
            let counted = count.clone();
            let client = OrgHttpClient::new(org.base.clone(), "access-alice");
            let files = KeptFiles::new(client, &abilities(parts), move || {
                counted.fetch_add(1, Ordering::SeqCst);
            });
            let answer = read(&files.clone().into(), 0, 10, None).await;
            // What passes by itself may be asked for once more.
            assert_eq!(matches!(answer, Err(MediaReadError::Interrupted(_))), status == 503, "{status} {parts}");
            assert_eq!((rejected(answer), count.load(Ordering::SeqCst)), (status != 503, told), "{status} {parts}");
            // A viewer hears the same.
            let answer = files.whole(FILE).await;
            assert_eq!(matches!(answer, Err(MediaReadError::Interrupted(_))), status == 503, "{status} {parts}");
            assert_eq!(count.load(Ordering::SeqCst), 2 * told, "{status} {parts}");
        }
    }
}

/// A server that is gone is not a refusal: the player may try once more.
#[tokio::test]
async fn an_organization_that_is_away_can_be_asked_again() {
    let org = with_file(b"").await;
    let away = Org { base: "http://127.0.0.1:1".into(), seen: org.seen.clone() };
    for parts in [true, false] {
        assert!(matches!(read(&alices(&away, parts), 0, 10, None).await, Err(MediaReadError::Interrupted(_))));
    }
}

/// What it says of its size counts, and so does what the organization allows.
#[tokio::test]
async fn a_whole_file_may_be_as_large_as_the_organization_allows() {
    let file = recording(3000);
    let (sent, tag) = (file.clone(), tag_of(&file));
    let org = Org::start(move |_, _| Reply::new(200, "audio/mpeg", sent.clone()).header("ETag", &tag)).await;
    for (most, taken) in [(2999, false), (3000, true)] {
        let allowed = OrgAbilities { media_bytes: Some(most), ..abilities(false) };
        let files = KeptFiles::new(OrgHttpClient::new(org.base.clone(), "access-alice"), &allowed, || {});
        assert_eq!(files.whole(FILE).await.is_ok(), taken, "{most}");
        assert_eq!(read(&files.into(), 0, 10, None).await.is_ok(), taken, "{most}");
    }
}

/// A picture or a PDF is of use only when all of it is here.
#[tokio::test]
async fn a_viewer_gets_the_whole_file_once_it_is_checked() {
    let file = recording(300_000);
    let org = with_file(&file).await;
    for parts in [true, false] {
        let files = files(&org, parts);
        assert!(files.whole(FILE).await.unwrap() == file, "{parts}");
        for address in ["/media/med_1", "https://elsewhere.example.test/v1/media/med_1", "/v1/media/med_1#page=2"] {
            assert!(matches!(files.whole(address).await, Err(MediaReadError::Rejected(_))), "{address}");
        }
        files.retire();
        assert!(matches!(files.whole(FILE).await, Err(MediaReadError::Rejected(_))), "not once it was taken back");
    }
    assert_eq!(asked(&org), 2);

    // Another file than the one that was shared, and one of which nobody can say.
    for (tag, passes) in [(format!("\"{}\"", "0".repeat(64)), true), ("\"revision:7\"".to_owned(), false)] {
        let sent = file.clone();
        let org = Org::start(move |request, _| part(request, &sent, &tag)).await;
        let answer = self::files(&org, true).whole(FILE).await;
        assert_eq!(matches!(answer, Err(MediaReadError::Interrupted(_))), passes);
        assert!(answer.is_err());
    }
}

/// It may be larger than what this computer can hold at once.
#[tokio::test]
async fn a_file_for_another_program_goes_to_the_disk_as_it_comes() {
    let file = recording(300_000);
    let org = with_file(&file).await;
    let folder = std::env::temp_dir().join(format!("pod-file-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let place = folder.join("recording.mp3");
    let save = async |files: &KeptFiles, address: &str| {
        let (place, told) = (place.clone(), Arc::new(std::sync::Mutex::new(Vec::new())));
        let hears = told.clone();
        let open = move |sum: &str| Ok((std::fs::File::create(place).map_err(|error| error.to_string())?, sum.to_owned()));
        let sum = files.save(address, open, move |here, size| hears.lock().unwrap().push((here, size))).await;
        let told = told.lock().unwrap().clone();
        (sum, told)
    };
    for parts in [true, false] {
        let files = files(&org, parts);
        let (sum, told) = save(&files, FILE).await;
        assert_eq!(format!("\"{}\"", sum.unwrap()), tag_of(&file));
        assert!(std::fs::read(&place).unwrap() == file);
        assert!(told.is_sorted() && told.last() == Some(&(300_000, Some(300_000))), "{told:?}");
        assert!(matches!(save(&files, "/media/med_1").await.0, Err(MediaReadError::Rejected(_))));
        let full = files.save(FILE, |_| Err::<(std::fs::File, ()), _>("No space left".to_owned()), |_, _| {}).await;
        assert_eq!(full.unwrap_err().message(), "No space left");
        files.retire();
        assert!(matches!(save(&files, FILE).await.0, Err(MediaReadError::Rejected(_))), "not once it was taken back");
    }
    // Another file than the one that was shared.
    let tag = format!("\"{}\"", "0".repeat(64));
    let org = Org::start(move |request, _| part(request, &file, &tag)).await;
    assert!(matches!(save(&files(&org, true), FILE).await.0, Err(MediaReadError::Interrupted(_))));
    std::fs::remove_dir_all(folder).unwrap();
}

/// Files that only come whole are large. A podcast has one for each chapter,
/// and none of them stays when its player is closed.
#[tokio::test]
async fn a_player_holds_few_whole_files() {
    let org = Org::start(|_, _| Reply::new(200, "audio/mpeg", recording(3000)).header("ETag", &tag_of(&recording(3000)))).await;
    let files = files(&org, false);
    let player = MediaClient::from(files.clone());
    let chapter = async |player: &MediaClient, n: usize| {
        player.playback_range(player.media_generation(), &format!("/v1/media/med_{n}"), 0, 10, None).await.unwrap();
        asked(&org)
    };
    assert_eq!([chapter(&player, 1).await, chapter(&player, 2).await, chapter(&player, 1).await], [1, 2, 2]);
    assert_eq!(chapter(&player, 3).await, 3);
    assert_eq!([chapter(&player, 1).await, chapter(&player, 2).await], [3, 4], "the one that was used longest ago had to go");
    drop(player);
    assert_eq!(chapter(&files.into(), 2).await, 5);
}

/// A text that was too long for a request lies in a file. Once it was read
/// from there, nobody takes that for another file beside it.
#[tokio::test]
async fn a_text_that_was_read_from_its_file_has_no_file_beside_it() {
    let words = "# Plan\n\nLong";
    let org = Org::start(move |request, _| {
        let content = if request.line.contains("art_short") { "# Plan" } else { "" };
        let artifact = serde_json::json!({
            "artifact_id": "art_1", "title": "Plan", "content_type": "text/markdown", "artifact_kind": "document", "media_id": "med_1",
            "content": content, "revision": 1,
        });
        match request.line.split(' ').nth(1).unwrap() {
            FILE if request.headers["authorization"] == "Bearer access-alice" => part(request, words.as_bytes(), &tag_of(words.as_bytes())),
            FILE => Reply::new(404, "application/json", r#"{"error": "media_not_found"}"#),
            _ => Reply::new(200, "application/json", artifact.to_string()),
        }
    })
    .await;
    let read = |member: &'static str, id: &'static str| {
        let client = OrgHttpClient::new(org.base.clone(), member);
        async move { client.artifact_to_read(id).await.unwrap() }
    };
    let (long, text) = read("access-alice", "art_1").await;
    assert!(text.is_ok() && long.content == words);
    assert_eq!((long.summary.media_id.as_deref(), long.summary.text_file.as_deref()), (None, Some("med_1")));
    // It stays where it is to be read once more, or lies beside another text.
    let (unread, text) = read("access-bob", "art_1").await;
    assert!(unread.content.is_empty() && unread.summary.media_id.as_deref() == Some("med_1") && text.is_err());
    let (short, text) = read("access-alice", "art_short").await;
    assert!(text.is_ok() && short.content == "# Plan" && short.summary.media_id.as_deref() == Some("med_1"));
    assert!(unread.summary.text_file.is_none() && short.summary.text_file.is_none());
}
