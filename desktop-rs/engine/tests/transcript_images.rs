//! A changed credential at one URL must retire the entire previous read.

mod common;

use std::time::Duration;

use clarp_engine::TranscriptImageReply;
use common::{Driver, Host};

#[test]
fn same_url_repair_abandons_the_old_picture_and_forgetting_revokes_new_reads() {
    let host = Host::start("transcript-image-pairing");
    let mut d = Driver::new(&host.base);
    d.connect();
    let path = "/media/img-slow";
    let first = d.engine.transcript_image_pairing("rachel").unwrap();
    let old = d.engine.fetch_transcript_image("rachel", &host.base, path).unwrap();
    d.until("old request started", |_| !host.requests("GET", path).is_empty());
    d.engine.connect_to_server(&host.base, "cld_probe_paired_device");
    assert!(d.engine.transcript_image_pairing("rachel").unwrap() != first);
    assert!(matches!(d.engine.take_transcript_image(&old), TranscriptImageReply::Abandoned));
    let current = d.engine.fetch_transcript_image("rachel", &host.base, path).unwrap();
    let mut received = false;
    for _ in 0..100 {
        d.settle(Duration::from_millis(50));
        match d.engine.take_transcript_image(&current) {
            TranscriptImageReply::Pending => continue,
            TranscriptImageReply::Received(Ok(bytes)) => {
                received = bytes.starts_with(b"\x89PNG");
                break;
            }
            _ => panic!("the replacement's own image was lost"),
        }
    }
    assert!(received);
    assert!(matches!(d.engine.take_transcript_image(&old), TranscriptImageReply::Abandoned));
    let reads = host.requests("GET", path);
    assert_eq!(reads.len(), 2);
    assert_eq!(reads[0]["authorization"], "Bearer probe-token");
    assert_eq!(reads[1]["authorization"], "Bearer cld_probe_paired_device");
    d.engine.forget_credential();
    assert!(d.engine.transcript_image_pairing("rachel").is_none());
    assert!(d.engine.fetch_transcript_image("rachel", &host.base, path).is_none());
}
