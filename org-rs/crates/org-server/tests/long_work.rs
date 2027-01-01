//! What takes long, or a lot of the memory, and what the others notice of it. A small machine has
//! two processors and one gigabyte for everybody. Some of it is measured of this whole process, so
//! the tests here are done one after the other.
#![cfg(target_os = "linux")]
use futures_util::future::join_all;
use people::{text, Org, Person, ME};
use rustix::time::{clock_gettime, ClockId};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::task::yield_now;
use tokio::time::sleep;

#[path = "people/memory.rs"]
mod memory;
#[path = "people/org.rs"]
mod people;

const MIB: usize = 1024 * 1024;
static ALONE: Mutex<()> = Mutex::const_new(());

/// What somebody looks for who pasted a page of text. Only the last word is nowhere to be found.
fn pasted() -> String {
    let words: Vec<_> = (0..300).map(|n| format!("w{n}w")).collect();
    format!("{}+nowhere", words.join("+"))
}

/// Alice has so many artifacts, and as many messages to bob. Each of them is as long as this, and
/// ends with what she looks for.
async fn library(count: usize, length: usize) -> (Org, Person, Person) {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let bob = org.join(&alice, "bob", json!({})).await;
    let words = pasted().replace('+', " ").replace("nowhere", "");
    let long = format!("{}{words}", "plan ".repeat(length / 5));
    let plan = json!({"title":"Plan","content":long,"scope":"org"});
    org.post("/v1/artifacts", &alice, plan).await.is(201);
    let chat = org.post("/v1/dms", &alice, json!({"user_id":bob.id})).await;
    let messages = format!("/v1/rooms/{}/messages", text(&chat.is(201)["room_id"]));
    let said = org.post(&messages, &alice, json!({ "body": long })).await;
    said.is(201);
    let others = format!(
        "WITH RECURSIVE n(i) AS (SELECT 2 UNION ALL SELECT i + 1 FROM n WHERE i < {count})"
    );
    org.sql(&format!(
        "{others}
         INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                owner_user_id, created_at)
         SELECT 'art_' || i, title, summary, content_type, content, sha256, scope, owner_user_id,
                created_at FROM artifacts, n;
         {others}
         INSERT INTO room_messages (id, room_id, from_user_id, from_display_name, trust_tier, body,
                                    ts_ms, org_signature)
         SELECT 'msg_' || i, room_id, from_user_id, from_display_name, trust_tier, body, ts_ms,
                org_signature FROM room_messages, n;"
    ));
    (org, alice, bob)
}

/// One thread serves everybody here, and there is one database.
#[tokio::test]
async fn others_are_served_while_somebody_looks_for_a_whole_page_of_words() {
    let _alone = ALONE.lock().await;
    let (org, alice, bob) = library(12, MIB).await;
    for (path, list) in [
        ("/v1/artifacts?limit=50", "artifacts"),
        ("/v1/artifacts?payload=none", "artifacts"),
        ("/v1/dms/search?limit=50", "messages"),
    ] {
        let path = format!("{path}&q={}", pasted());
        let mut served = 0;
        let others = async {
            loop {
                org.get(ME, &bob).await;
                served += 1;
                yield_now().await;
            }
        };
        let found = tokio::select! {
            found = org.get(&path, &alice) => found,
            () = others => unreachable!(),
        };
        assert_eq!(found[list], json!([]));
        assert!(served > 20, "{served} answers during {}", &path[..30]);
    }
}

/// Two go through everything that is there, and find nothing of this kind. That alone would keep both
/// threads busy, and the database.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn others_are_served_while_some_go_through_a_long_list() {
    let _alone = ALONE.lock().await;
    let (org, alice, bob) = library(20_000, 0).await;
    let served = Arc::new(AtomicUsize::new(0));
    let (at, answers) = (org.clone(), served.clone());
    let others = tokio::spawn(async move {
        loop {
            at.get(ME, &bob).await;
            answers.fetch_add(1, Ordering::Relaxed);
            yield_now().await;
        }
    });
    let lists = (0..2).map(|_| {
        let (org, alice) = (org.clone(), alice.clone());
        tokio::spawn(async move { org.get("/v1/artifacts?kind=nothing", &alice).await })
    });
    for list in join_all(lists).await {
        assert_eq!(list.unwrap()["artifacts"], json!([]));
    }
    others.abort();
    let served = served.load(Ordering::Relaxed);
    assert!(served > 20, "{served} answers meanwhile");
}

/// How long this process has been at work.
fn worked() -> Duration {
    let time = clock_gettime(ClockId::ProcessCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[tokio::test]
async fn nobody_goes_on_looking_for_somebody_who_has_gone() {
    let _alone = ALONE.lock().await;
    let (org, alice, _) = library(48, MIB).await;
    for path in ["/v1/artifacts?limit=50", "/v1/dms/search?limit=50"] {
        let (at, who) = (org.clone(), alice.clone());
        let search = format!("{path}&q={}", pasted());
        let search = tokio::spawn(async move { at.get(&search, &who).await });
        sleep(Duration::from_millis(100)).await;
        assert!(!search.is_finished(), "{path} was over before she went");
        search.abort();
        let before = worked();
        sleep(Duration::from_secs(1)).await;
        let more = worked() - before;
        assert!(more < Duration::from_millis(400), "{path}: {more:?} more");
    }
}

/// However many look for something at once, one of them has a text in the memory at a time.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_searches_take_as_little_memory_as_one() {
    let _alone = ALONE.lock().await;
    let org = Org::memory();
    let alice = org.found("alice").await;
    let plan = json!({"title":"Plan","content":"plan ".repeat(7 * MIB / 10),"scope":"org"});
    org.post("/v1/artifacts", &alice, plan).await.is(201);
    let path = format!("/v1/artifacts?limit=50&q={}", pasted());
    memory::most();
    let before = memory::most();
    join_all((0..12).map(|_| org.get(&path, &alice))).await;
    let taken = memory::most() - before;
    assert!(taken < 30 * MIB, "{} MiB for 12 of them", taken / MIB);
}
