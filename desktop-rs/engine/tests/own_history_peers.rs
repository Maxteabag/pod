//! Two of one's own computers can each have an artifact, and each is asked
//! what its own was before.

mod common;

use clarp_core::settings::Settings;
use clarp_core::{all_hosts, hosts};
use clarp_engine::TranscriptImageReply;
use common::{Driver, Host};
use serde_json::json;

#[test]
fn a_second_computer_is_asked_about_its_own() {
    // SAFETY: the sole test in this binary, before any runtime starts.
    unsafe { std::env::set_var("CLARP_PEER_TOKEN", "probe-token") };
    let (host, peer) = (Host::start("history-first"), Host::start_with("history-second", &["--peer"]));
    for (one, id) in [(&host, "lakes"), (&peer, "shores")] {
        one.control("/__control/artifact-history", json!({"on": true}));
        one.control("/__control/artifacts", json!({"artifacts": [{"artifact_id": id, "type": "file", "title": id, "url": "/media/img-a",
            "mime_type": "image/png", "session": "rachel", "agent_id": "a1", "created_at": 1000, "updated_at": 1000, "status": "ready"}]}));
    }
    let mut settings = Settings::in_memory();
    hosts::remember(&mut settings, &peer.base, "Peer");
    settings.set(all_hosts::SETTING, true);
    let mut d = Driver::with_settings(&host.base, settings);
    d.connect();
    d.engine.load_updates();
    d.until("both", |engine| ["lakes", "shores"].iter().all(|id| engine.history_of(id, false).is_some()));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let source = d.engine.history_of("shores", false).unwrap();
    let page = runtime.block_on(source.versions(None)).unwrap();
    assert_eq!((page.current, page.versions[0].title.as_str()), (1, "shores"));
    let row = runtime.block_on(source.version(1, "shared:3")).unwrap();
    let asked = |host: &Host, path: &str| host.requests("GET", path).len();
    assert_eq!((asked(&host, "/artifacts/shores/revisions"), asked(&peer, "/artifacts/shores/revisions")), (0, 2));

    // And so is it for its files.
    assert!(d.engine.show_earlier("shared:3", "shores", row));
    let (pairing, _) = d.engine.artifact_preview_source("shared:3").unwrap();
    let request = d.engine.fetch_artifact_preview("shared:3", &pairing, "/media/img-a").unwrap();
    let mut file = None;
    while file.is_none() {
        d.settle(std::time::Duration::from_millis(20));
        file = match d.engine.take_artifact_preview("shared:3", &request) {
            TranscriptImageReply::Received(file) => Some(file),
            TranscriptImageReply::Pending => None,
            TranscriptImageReply::Abandoned => panic!("nobody gave it up"),
        };
    }
    assert!(file.unwrap().unwrap().starts_with(b"\x89PNG"));
    assert_eq!((asked(&host, "/media/img-a"), asked(&peer, "/media/img-a")), (0, 1));
}
