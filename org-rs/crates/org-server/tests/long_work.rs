//! What takes long, or a lot of the memory, and what the others notice of it. A small machine has
//! two processors and one gigabyte for everybody. Some of it is measured of this whole process, so
//! the tests here are done one after the other.
#![cfg(target_os = "linux")]
use futures_util::future::join_all;
use people::{text, Disk, Org, Person, ME};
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
    assert!(served > 40, "{served} answers meanwhile");
}

/// How long this process has been at work.
fn worked() -> Duration {
    let time = clock_gettime(ClockId::ProcessCPUTime);
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[tokio::test]
async fn nobody_goes_on_looking_for_somebody_who_has_gone() {
    let _alone = ALONE.lock().await;
    let (org, alice, _) = library(24, MIB).await;
    for path in ["/v1/artifacts?limit=50", "/v1/dms/search?limit=50"] {
        let path = format!("{path}&q={}", pasted());
        let before = worked();
        org.get(&path, &alice).await;
        let whole = worked() - before;
        let before = worked();
        let (at, who, its) = (org.clone(), alice.clone(), path.clone());
        let search = tokio::spawn(async move { at.get(&its, &who).await });
        while worked() - before < whole / 8 {
            sleep(Duration::from_millis(1)).await;
        }
        search.abort();
        let before = worked();
        sleep(whole).await;
        let more = worked() - before;
        assert!(more < whole / 4, "{}: {more:?} of {whole:?}", &path[..30]);
    }
}

/// Bob only waits for a part of one of them.
#[tokio::test]
async fn whoever_looks_for_a_lot_at_once_keeps_nobody_else_waiting() {
    let _alone = ALONE.lock().await;
    let (org, alice, bob) = library(12, MIB).await;
    let carol = org.join(&alice, "carol", json!({})).await;
    let chat = org.post("/v1/dms", &bob, json!({"user_id":carol.id})).await;
    let chat = text(&chat.is(201)["room_id"]);
    let messages = format!("/v1/rooms/{chat}/messages");
    let hello = org.post(&messages, &bob, json!({"body":"hello"})).await;
    hello.is(201);

    let hers = format!("/v1/artifacts?limit=50&q={}", pasted());
    let before = worked();
    org.get(&hers, &alice).await;
    let one = worked() - before;
    let many = join_all((0..40).map(|_| org.get(&hers, &alice)));
    let his = async {
        let before = worked();
        let path = format!("/v1/dms/search?room_id={chat}&q=hello");
        let found = org.get(&path, &bob).await;
        assert_eq!(found["messages"][0]["body"], "hello");
        worked() - before
    };
    let meanwhile = tokio::select! {
        biased;
        _ = many => unreachable!(),
        meanwhile = his => meanwhile,
    };
    assert!(meanwhile < one, "{meanwhile:?}, and {one:?} for one");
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

/// A plan in which every fourth line is another one than at first, from each of these on. It is not
/// long, but to find out which lines were kept takes a while.
fn plan(changed: &[usize]) -> String {
    let line = |n: usize| match changed.contains(&(n % 4)) {
        true => format!("another {n}\n"),
        false => format!("{n}\n"),
    };
    (0..3_600).map(line).collect()
}

/// A plan of somebody that was changed since they read it. It ends with this. The answer is where
/// it is.
async fn changed_since(org: &Org, who: &Person, end: &str) -> String {
    let made = json!({"title":"Plan","content":plan(&[]) + end,"scope":"org"});
    let made = org.post("/v1/artifacts", who, made).await.is(201);
    let path = format!("/v1/artifacts/{}", text(&made["id"]));
    let theirs = json!({"content":plan(&[2]) + end,"expected_revision":1});
    org.ask("PUT", &path, who).json(theirs).await.is(200);
    path
}

/// Their own change of it, put together with that.
async fn put_together(org: &Org, who: &Person, path: &str, end: &str) {
    let mine = plan(&[0]) + end;
    let mine = json!({"content":mine,"expected_revision":1,"on_conflict":"merge"});
    let made = org.ask("PUT", path, who).json(mine).await.is(200);
    assert!(made["content"] == plan(&[0, 2]) + end);
}

/// What the others want to have put together waits for it, and of that only what they sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_many_changes_one_is_in_the_memory_at_a_time() {
    let _alone = ALONE.lock().await;
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.found("alice").await;
    let end = "plan ".repeat(MIB / 5);
    let mut plans = Vec::new();
    for n in 0..12 {
        let who = org.join(&alice, &format!("member{n}"), json!({})).await;
        let path = changed_since(&org, &who, &end).await;
        plans.push((who, path));
    }
    memory::most();
    let before = memory::most();
    let changes = plans.iter();
    join_all(changes.map(|(who, path)| put_together(&org, who, path, &end))).await;
    let taken = memory::most() - before;
    assert!(taken < 70 * MIB, "{} MiB for 12 of them", taken / MIB);
}

/// Bob changes what she has not come to yet, and only waits for one of hers where his own has to be
/// put together too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_changes_a_lot_at_once_keeps_nobody_else_waiting() {
    let _alone = ALONE.lock().await;
    let org = Org::memory();
    let alice = org.found("alice").await;
    let bob = org.join(&alice, "bob", json!({})).await;
    let mut hers = Vec::new();
    for _ in 0..25 {
        hers.push(changed_since(&org, &alice, "").await);
    }
    let his = changed_since(&org, &bob, "").await;
    let before = worked();
    put_together(&org, &alice, &hers.pop().unwrap(), "").await;
    let one = worked() - before;
    let many = join_all(hers.iter().map(|path| put_together(&org, &alice, path, "")));
    let bobs = async {
        let before = worked();
        for path in hers.iter().rev().take(10) {
            let title = json!({"title":"B","expected_revision":2,"on_conflict":"merge"});
            org.ask("PUT", path, &bob).json(title).await.is(200);
        }
        put_together(&org, &bob, &his, "").await;
        worked() - before
    };
    let meanwhile = tokio::select! {
        biased;
        _ = many => unreachable!(),
        meanwhile = bobs => meanwhile,
    };
    assert!(meanwhile < 8 * one, "{meanwhile:?}, and {one:?} for one");
}

/// Alice gets her change in, however often somebody else changes another part of it meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_gets_in_while_somebody_else_never_stops_changing() {
    let _alone = ALONE.lock().await;
    let org = Org::memory();
    let alice = org.found("alice").await;
    let path = changed_since(&org, &alice, "").await;
    let (at, who, its) = (org.clone(), alice.clone(), path.clone());
    let change = tokio::spawn(async move { put_together(&at, &who, &its, "").await });
    let (mut first, mut revision) = (0, json!(2));
    while !change.is_finished() {
        assert!(first < 100, "{first} other changes were first");
        let title = json!({"title":format!("Plan {first}"),"expected_revision":revision});
        let reply = org.ask("PUT", &path, &alice).json(title).await;
        let now = match reply.status {
            200 => "revision",
            _ => "current_revision",
        };
        first += usize::from(reply.status == 200);
        revision = reply.json()[now].clone();
    }
    change.await.unwrap();
}
