use super::*;
use std::time::Duration;
use tokio::time::timeout;

/// What an event about an artifact says, taken from the artifact as the API returns it.
fn told(artifact: &Value) -> Value {
    let mut data = json!({"artifact_id": artifact["id"]});
    for field in [
        "org_id",
        "revision",
        "restored_from",
        "updated_at",
        "updated_by",
        "updated_by_agent",
        "title",
        "artifact_kind",
        "version_label",
        "content_type",
        "media_id",
        "sha256",
        "source_room_id",
    ] {
        data[field] = artifact[field].clone();
    }
    data
}

#[tokio::test]
async fn what_is_made_and_changed_is_told_as_it_happens() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let mut events = org.listen(EVENTS, &bob, "").await;
    let made = org.publish(&alice, json!({})).await;
    let first = events.next("artifact_created").await;
    assert_eq!(first.data, told(&made));
    let changed = org.change(&alice, &made, json!({"title":"Plan B"})).await;
    let second = events.next("artifact_updated").await;
    assert_eq!(second.data, told(&changed));
    assert_eq!(second.data["revision"], 2);
    let place = |id: &str| id.parse::<i64>().unwrap();
    assert!(place(&second.id) > place(&first.id));
}

#[tokio::test]
async fn a_reader_goes_on_from_the_last_event_it_got() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let mut events = org.listen(EVENTS, &bob, "").await;
    let artifact = org.publish(&alice, json!({})).await;
    let place = events.next("artifact_created").await.id;
    drop(events);
    for content in ["two", "three"] {
        org.change(&alice, &artifact, json!({"content":content}))
            .await;
    }
    let by_query = format!("{EVENTS}?after_seq={place}");
    // A client that opens the same address again sends the header too, and that one is newer.
    let by_both = format!("{EVENTS}?after_seq=0");
    let mut readers = [
        org.listen(EVENTS, &bob, &place).await,
        org.listen(&by_query, &bob, "").await,
        org.listen(&by_both, &bob, &place).await,
    ];
    for events in &mut readers {
        for revision in [2, 3] {
            let event = events.next("artifact_updated").await;
            assert_eq!(event.data["revision"], revision);
        }
    }
    org.change(&alice, &artifact, json!({"content":"four"}))
        .await;
    for events in &mut readers {
        let event = events.next("artifact_updated").await;
        assert_eq!(event.data["revision"], 4);
    }
    let mut whole = org.listen(EVENTS, &bob, "0").await;
    assert_eq!(whole.next("artifact_created").await.id, place);
}

/// Whoever is cut off before the first event has a place to go on from all the same.
#[tokio::test]
async fn a_new_reader_is_told_where_it_begins() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    org.publish(&alice, json!({"title":"before"})).await;
    let events = org.listen(EVENTS, &bob, "").await.opened().await;
    let place = events.place.clone();
    drop(events);
    org.publish(&alice, json!({"title":"meanwhile"})).await;
    let mut events = org.listen(EVENTS, &bob, &place).await;
    let missed = events.next("artifact_created").await;
    assert_eq!(missed.data["title"], "meanwhile");
}

/// Nobody tells a client that its line is dead. It finds out because nothing comes any more, and
/// takes a stream for dead that says nothing for longer than this.
#[tokio::test(start_paused = true)]
async fn a_stream_says_that_it_is_there_while_nothing_happens() {
    let org = Org::memory();
    let bob = org.member("bob");
    let mut events = org.listen(EVENTS, &bob, "").await.opened().await;
    for _ in 0..3 {
        let quiet = timeout(Duration::from_secs(16), events.block()).await;
        let said = quiet.expect("nothing came").expect("the stream ended");
        assert!(said.starts_with(':'), "{said:?}");
    }
}

#[tokio::test]
async fn a_long_absence_is_made_up_for_in_order() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let artifact = org.publish(&alice, json!({})).await;
    let mut events = org.listen(EVENTS, &bob, "0").await;
    for n in 2..=700 {
        let change = json!({"content":n.to_string(),"expected_revision":n - 1});
        org.call("PUT", &path_of(&artifact), &alice, change, 200)
            .await;
    }
    events.next("artifact_created").await;
    for revision in 2..=700 {
        let event = events.next("artifact_updated").await;
        assert_eq!(event.data["revision"], revision);
    }
}

#[tokio::test]
async fn a_reader_is_told_only_of_what_it_may_read() {
    let org = Org::memory();
    let alice = org.person("alice", Role::Member, &["team"]);
    let bob = org.member("bob");
    let guest = org.person("guest", Role::ExternalGuest, &[]);
    let mut live = org.listen(EVENTS, &bob, "").await;
    let mut outside = org.listen(EVENTS, &guest, "").await;
    for n in 0..700 {
        let scope = ["private", "group:team"][n % 2];
        org.publish(&alice, json!({"title":"hidden","scope":scope}))
            .await;
    }
    let open = org.publish(&alice, json!({"title":"open"})).await;
    let mut again = org.listen(EVENTS, &bob, "0").await;
    for events in [&mut live, &mut again] {
        assert_eq!(
            events.next("artifact_created").await.data["title"],
            json!("open")
        );
    }
    // The guest was not told of that one, and hears of it from the grant on.
    org.grant(&alice, &open, &guest).await;
    org.change(&alice, &open, json!({"content":"two"})).await;
    let first = outside.next("artifact_created").await;
    assert_eq!(first.data["artifact_id"], open["id"]);
    let granted = outside.next("artifact_access_changed").await;
    assert_eq!(granted.data["access"], "view");
    let second = outside.next("artifact_updated").await;
    assert_eq!(second.data["revision"], 2);
}

#[tokio::test]
async fn a_stream_ends_with_the_session_it_was_opened_with() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let mut idle = org.listen(EVENTS, &bob, "").await;
    let mut behind = org.listen(EVENTS, &bob, "0").await;
    let mut healthy = org.listen(EVENTS, &alice, "").await;
    org.publish(&alice, json!({"title":"one"})).await;
    org.publish(&alice, json!({"title":"two"})).await;
    behind.next("artifact_created").await;
    org.sign_out(&bob)();
    behind.ended().await;
    idle.ended().await;
    for title in ["one", "two"] {
        let event = healthy.next("artifact_created").await;
        assert_eq!(event.data["title"], title);
    }
}

#[tokio::test]
async fn a_place_from_elsewhere_does_not_silence_the_stream() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    org.publish(&alice, json!({"title":"before"})).await;
    for place in ["999999", "-5x", "nonsense"] {
        let mut events = org.listen(EVENTS, &bob, place).await;
        org.publish(&alice, json!({"title":place})).await;
        let event = events.next("artifact_created").await;
        assert_eq!(event.data["title"], place);
    }
}

/// Two servers on the same data have no memory in common. The log is what they share.
#[tokio::test]
async fn a_change_made_through_another_server_is_told_too() {
    let disk = Disk::new();
    let (one, two) = (disk.open(), disk.open());
    let (alice, bob) = (one.member("alice"), one.member("bob"));
    let mut events = two.listen(EVENTS, &bob, "").await.opened().await;
    let made = one.publish(&alice, json!({})).await;
    let event = events.next("artifact_created").await;
    assert_eq!(event.data, told(&made));
}

#[tokio::test]
async fn a_room_is_noticed_by_those_in_it() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let other = org.member("other");
    let mut inside = org.listen(EVENTS, &bob, "").await;
    let mut outside = org.listen(EVENTS, &other, "").await;
    let room = org.room(&alice, &[&bob], &[]).await;
    let path = format!("/v1/rooms/{room}");
    let seq = org.say(&alice, &room, "a secret between us").await;
    for action in ["stop", "resume"] {
        org.call("POST", &format!("{path}/{action}"), &bob, Value::Null, 200)
            .await;
    }
    org.publish(&alice, json!({"title":"after"})).await;

    for (notice, seq) in [
        ("created", Value::Null),
        ("message", json!(seq)),
        ("stopped", Value::Null),
        ("resumed", Value::Null),
    ] {
        let event = inside.next("room_notice").await;
        let ts_ms = event.data["ts_ms"].clone();
        assert!(ts_ms.as_i64().unwrap() > 0);
        assert_eq!(
            event.data,
            json!({"org_id":org.state.org_id,"room_id":room,"notice":notice,"seq":seq,"ts_ms":ts_ms})
        );
    }
    for events in [&mut inside, &mut outside] {
        let event = events.next("artifact_created").await;
        assert_eq!(event.data["title"], "after");
    }
}
