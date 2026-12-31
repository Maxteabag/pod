//! What an artifact of one's own was before still has its files on the
//! computer that keeps it. Viewers and players read them there the way they
//! read what somebody shared.
mod common;

use clarp_net::{ApiClient, KeptFiles, MediaClient, MediaReadError};
use common::{Org, Reply, part, recording, tag_of};
use tokio::runtime::Handle;

const FILE: &str = "/media/files/lake";
/// So much is read at a time.
const PART: u32 = 8 << 20;

/// A computer with one file.
async fn with_file(file: &[u8]) -> Org {
    let (file, tag) = (file.to_owned(), tag_of(file));
    Org::start(move |request, _| {
        if request.line != format!("GET {FILE} HTTP/1.1") {
            return Reply::new(404, "application/json", "{}");
        }
        part(request, &file, &tag)
    })
    .await
}

fn connected(host: &Org) -> ApiClient {
    let api = ApiClient::new(Handle::current(), |_| {});
    api.set_endpoint(host.base.parse().unwrap(), "probe-token");
    api
}

fn asked(host: &Org) -> usize {
    host.seen.lock().unwrap().len()
}

fn rejected<T>(answer: Result<T, MediaReadError>) -> bool {
    matches!(answer, Err(MediaReadError::Rejected(_)))
}

#[tokio::test]
async fn an_earlier_version_is_read_from_its_own_computer() {
    let file = recording(300_000);
    let host = with_file(&file).await;
    let files = KeptFiles::of_host(&connected(&host));
    assert!(files.whole(FILE).await.unwrap() == file);
    let media = MediaClient::from(files.clone());
    let first = media.playback_range(media.media_generation(), FILE, 0, 1000, None).await.unwrap();
    let next = media.playback_range(media.media_generation(), FILE, 1000, 1000, first.validator.as_deref()).await.unwrap();
    assert!(first.bytes == file[..1000] && next.bytes == file[1000..2000]);
    assert_eq!(next.total, Some(300_000));
    assert!(host.header("authorization").iter().all(|sent| sent.as_deref() == Some("Bearer probe-token")));

    // Whoever played it is done, and somebody else still looks at it.
    media.let_go();
    assert_eq!((files.generation(), files.whole(FILE).await.is_ok()), (0, true));
    assert!(rejected(files.whole("/media/files/nothing").await));
}

/// It comes in parts, and all of them are of the same file.
#[tokio::test]
async fn a_large_file_is_put_together_from_its_parts() {
    let file = recording(PART + 5000);
    let host = with_file(&file).await;
    assert!(KeptFiles::of_host(&connected(&host)).whole(FILE).await.unwrap() == file);
    let tag = tag_of(&file);
    assert_eq!(host.header("if-range"), [None, Some(tag)]);

    let exactly = recording(PART);
    let host = with_file(&exactly).await;
    assert!(KeptFiles::of_host(&connected(&host)).whole(FILE).await.unwrap() == exactly);
    assert_eq!(asked(&host), 1, "its length was told");

    let empty = with_file(b"").await;
    assert!(KeptFiles::of_host(&connected(&empty)).whole(FILE).await.unwrap().is_empty());

    let (one, tags) = (file.clone(), [tag_of(&file), "\"another\"".to_owned()]);
    let changes = Org::start(move |request, before| part(request, &one, &tags[before.min(1)])).await;
    assert!(rejected(KeptFiles::of_host(&connected(&changes)).whole(FILE).await));
}

/// Another computer, or the same one paired anew, has not got what this one
/// had. Nothing of it is asked there.
#[tokio::test]
async fn nothing_is_read_once_the_computer_is_another_one() {
    let host = with_file(b"boats").await;
    let elsewhere = with_file(b"birds").await;
    let api = connected(&host);
    let files = KeptFiles::of_host(&api);
    let media = MediaClient::from(files.clone());
    let before = media.media_generation();
    assert_eq!(files.whole(FILE).await.unwrap(), b"boats");
    api.set_endpoint(elsewhere.base.parse().unwrap(), "another-token");
    assert_ne!(media.media_generation(), before);
    assert!(rejected(files.whole(FILE).await));
    assert!(rejected(media.playback_range(before, FILE, 0, 10, None).await));
    assert!(rejected(media.playback_range(media.media_generation(), FILE, 0, 10, None).await));
    assert_eq!((asked(&host), asked(&elsewhere)), (1, 0));

    let again = KeptFiles::of_host(&api);
    assert_eq!(again.whole(FILE).await.unwrap(), b"birds");
    again.retire();
    assert!(again.generation() != 0 && rejected(again.whole(FILE).await), "nobody looks at it any more");
    assert_eq!(asked(&elsewhere), 1);
}
