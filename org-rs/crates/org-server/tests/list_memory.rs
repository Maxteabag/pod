//! What a long list takes of the memory. A small machine has one gigabyte of it for everything, and
//! may have more than that on its disk. It is measured of this whole process, so there is one test
//! here.
#![cfg(target_os = "linux")]
use axum::body::Body;
use futures_util::StreamExt;
use people::{Org, Person};
use serde_json::json;
use std::time::Duration;

#[path = "people/memory.rs"]
mod memory;
#[path = "people/org.rs"]
mod people;

const MIB: usize = 1024 * 1024;

/// Reads an answer as it comes, and keeps nothing of it. The answer is how long it was.
async fn length(org: &Org, path: &str, who: &Person) -> usize {
    let asked = org.ask("GET", path, who);
    let mut answer = asked.open(Body::empty()).await.into_data_stream();
    let mut length = 0;
    while let Some(piece) = answer.next().await {
        length += piece.unwrap().len();
    }
    length
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn however_long_a_list_is_it_takes_little_memory() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let bob = org.join(&alice, "bob", json!({})).await;
    let made = json!({"title":"Plan","scope":"org","payload":{"text":"x".repeat(MIB / 2)}});
    org.post("/v1/artifacts", &alice, made).await.is(201);
    org.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 150)
         INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                owner_user_id, created_at, payload_json)
         SELECT 'art_' || i, title, summary, content_type, content, sha256, scope, owner_user_id,
                created_at, payload_json FROM artifacts, n",
    );
    for path in ["/v1/artifacts", "/v1/pull?include_rooms=1"] {
        memory::most();
        let before = memory::most();
        let all = (
            length(&org, path, &alice),
            length(&org, path, &bob),
            length(&org, path, &bob),
        );
        let (one, other, third) = tokio::join!(all.0, all.1, all.2);
        let taken = memory::most() - before;
        for length in [one, other, third] {
            assert!(length > 75 * MIB, "{path}: {length} bytes");
        }
        assert!(taken < 40 * MIB, "{path}: {} MiB", taken / MIB);
    }

    // Somebody asks for it again and again, and reads none of it.
    memory::most();
    let before = memory::most();
    let mut standing = Vec::new();
    for _ in 0..60 {
        let asked = org.ask("GET", "/v1/artifacts", &bob);
        let mut answer = asked.open(Body::empty()).await.into_data_stream();
        answer.next().await.unwrap().unwrap();
        standing.push(answer);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let taken = memory::most() - before;
    assert!(taken < 30 * MIB, "{} MiB for 60 of them", taken / MIB);
}
