//! Real cache load and select, with the fixture recording any Host effects.
mod common;

use clarp_core::transcript_cache::TranscriptCache;
use common::{Driver, Host};
use serde_json::json;
use std::time::Instant;

fn prepare(name: &str) -> (Host, Driver) {
    let host = Host::start(name);
    let root = host.dir.join("cache");
    let mut d = Driver::with_transcript_cache(&host.base, &root);
    d.connect();
    d.until("initial chat", |e| {
        e.conversation("rachel").is_some_and(|c| !c.loading())
    });
    let turns: Vec<_> = (1..=800)
        .map(|i| {
            json!({
                "id": format!("m-{i}"), "revision": i, "role": "assistant",
                "text": "One cached paragraph with some text. ".repeat(18),
            })
        })
        .collect();
    let saved = json!({"conversation_id":"c-mike","turns":turns,"latest_revision":800});
    TranscriptCache::new(root)
        .save(&host.base, "mike", saved.as_object().unwrap())
        .unwrap();
    (host, d)
}

#[test]
#[ignore = "manual cache timing lab"]
fn switch_from_disk() {
    for i in 0..20 {
        let (_host, mut d) = prepare(&format!("cold-switch-{i}"));
        let start = Instant::now();
        d.engine.select("mike");
        let took = start.elapsed();
        assert_eq!(d.engine.conversation("mike").unwrap().rows().len(), 800);
        println!("COLD_US {}", took.as_micros());
    }
}

#[test]
fn warming_is_local_and_does_not_clear_unread_or_follow_a_chat() {
    let (host, mut d) = prepare("local-only");
    d.settle(std::time::Duration::from_millis(200));
    let requests = || {
        ["/log", "/live", "/select", "/events", "/chat-read"]
            .map(|p| host.requests("GET", p).len() + host.requests("POST", p).len())
    };
    let before = requests();
    let unread = d.engine.roster().find("mike").unwrap().unread;
    d.engine.prefetch_chat("mike");
    d.engine.prefetch_chat("mike");
    d.settle(std::time::Duration::from_millis(300));
    assert_eq!(d.engine.selected_session(), "rachel");
    assert_eq!(d.engine.roster().find("mike").unwrap().unread, unread);
    assert!(d.engine.conversation("mike").is_none());
    assert_eq!(before, requests());
    // A disk miss now proves selection consumed the prefetched copy.
    TranscriptCache::new(host.dir.join("cache")).remove(&host.base, "mike");
    d.engine.select("mike");
    assert_eq!(d.engine.conversation("mike").unwrap().rows().len(), 800);
}

#[test]
#[ignore = "manual cache timing lab"]
fn switch_from_prefetch() {
    for i in 0..20 {
        let (_host, mut d) = prepare(&format!("warm-switch-{i}"));
        d.engine.prefetch_chat("mike");
        d.settle(std::time::Duration::from_millis(150));
        let start = Instant::now();
        d.engine.select("mike");
        let took = start.elapsed();
        assert_eq!(d.engine.conversation("mike").unwrap().rows().len(), 800);
        println!("WARM_US {}", took.as_micros());
    }
}
