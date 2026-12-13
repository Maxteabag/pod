use std::path::Path;
use std::sync::{Arc, mpsc};

use clarp_core::media::{png_from_rgba, portrait_cache_path, sized_portrait_path};
use clarp_core::settings::Settings;
use serde_json::{Value, json};

use super::*;
use crate::{Config, EngineRuntime, TranscriptImageReply};

const BASE: &str = "https://same.invalid";
const FACE: &str = "/media/face?version=one";

// The current-thread runtime leaves HTTP jobs pending until explicitly driven.
fn engine(root: &Path, token: &str) -> Engine {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let runtime = Arc::new(EngineRuntime { runtime, credential_tasks: Default::default() });
    let config = Config {
        base_url: BASE.into(), token: token.into(), settings: Settings::in_memory(),
        workspace_store: None, keyring: false, transcript_cache: None, form_events: None,
    };
    let mut app = Engine::build(config, runtime, Arc::new(|| {}));
    app.set_portrait_directory(root.to_owned());
    app
}

fn rows(url: &str) -> Value {
    json!({"agents":[
        {"agent_id":"1","session":"row","avatar_url":url},
        {"agent_id":"2","session":"hit","avatar_url":"/hit"},
        {"agent_id":"3","session":"miss","avatar_url":"/missing"}
    ]})
}

fn identify(app: &mut Engine, id: &str) {
    let tag = format!("server-info:{}", app.api.media_generation());
    app.handle_json(&tag, json!({"server_id":id}).as_object().unwrap());
}

fn request(app: &mut Engine, session: &str) -> String {
    assert!(app.avatar_source(session).is_none());
    let tag = &app.avatars.requests.by_url[&app.avatars.urls[session]];
    assert!(app.avatars.requests.by_tag[tag].sessions.contains(session));
    tag.clone()
}

#[test]
fn replacement_server_retires_shared_reads_failures_and_a_delayed_crop() {
    for avatar_first in [true, false] {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut app = engine(&root, "first-credential");
        let (cropper, rounds) = mpsc::channel();
        app.avatars.rounder = Some(cropper);
        let mut files = PortraitFiles::default();
        let old_pixels = png_from_rgba(1, 1, vec![1, 2, 3, 255]).unwrap();
        let new_pixels = png_from_rgba(1, 1, vec![4, 5, 6, 255]).unwrap();
        app.reconnect();
        identify(&mut app, "first-server");
        app.roster.apply_snapshot(rows(FACE).as_object().unwrap());
        let first = request(&mut app, "row");
        app.avatar_bytes(&first, &old_pixels, "image/png");
        let paused = rounds.try_recv().unwrap();
        let hit = request(&mut app, "hit");
        app.avatar_bytes(&hit, &old_pixels, "image/png");
        app.portrait_cached(rounds.try_recv().unwrap().cache(&mut files));
        assert!(app.avatar_source("hit").is_some());

        // A fresh snapshot arrives before identification. Neither the hit
        // nor a new download may cross from the saved roster to this one.
        app.reconnect();
        app.apply_snapshot(rows(FACE).as_object().unwrap());
        assert!(!app.avatars.downloads_enabled);
        assert!(app.avatar_source("hit").is_none());
        assert!(app.avatar_source("row").is_none());
        assert!(app.avatars.requests.by_tag.is_empty());
        identify(&mut app, "first-server");
        assert!(app.avatar_source("hit").is_some());
        let miss = request(&mut app, "miss");
        app.avatar_failure(&miss, "missing");
        assert!(app.avatars.failures.contains_key("miss"));
        if avatar_first {
            request(&mut app, "row");
        }
        let inline = app.fetch_inline_picture("row", BASE, FACE).unwrap();
        let pending = request(&mut app, "row");
        let pairing = app.media_pairing_for("").unwrap();
        let generation = app.api.media_generation();
        let next = app.avatars.next;
        let revision = app.avatar_revision();
        app.changes.clear();

        // No endpoint reinstall here. Identity discard alone must retire
        // both sides of the shared GET and invalidate the visible source.
        identify(&mut app, "second-server");
        assert!(app.avatars.downloads_enabled);
        assert_eq!(app.api.media_generation(), generation);
        assert!(app.media_pairing_for("").as_ref() != Some(&pairing));
        assert!(matches!(app.take_transcript_image(&inline), TranscriptImageReply::Abandoned));
        assert!(app.avatars.requests.by_url.is_empty() && app.avatars.requests.by_tag.is_empty());
        assert!(app.avatars.sources.is_empty() && app.avatars.failures.is_empty() && app.avatars.urls.is_empty());
        assert_eq!(app.avatar_revision(), revision + 1);
        assert_eq!(app.changes.iter().filter(|c| **c == Change::Avatars).count(), 1);

        let fresh = request(&mut app, "row");
        assert_eq!(app.avatars.next, next + 1);
        assert_ne!(fresh, pending);
        identify(&mut app, "second-server");
        app.avatar_failure(&pending, "retired");
        app.portrait_socket_unavailable(pending.clone());
        app.retry_portrait(&pending);
        app.avatar_bytes(&pending, &old_pixels, "image/png");
        assert!(rounds.try_recv().is_err());
        let stale = paused.cache(&mut files);
        let old_path = stale.path.clone();
        assert_eq!(std::fs::read(&old_path).unwrap(), old_pixels);
        app.portrait_cached(stale);
        assert_eq!(request(&mut app, "row"), fresh);
        assert_eq!(app.avatars.next, next + 1);
        assert!(app.avatars.failures.is_empty());

        app.avatar_bytes(&fresh, &new_pixels, "image/png");
        let cached = rounds.try_recv().unwrap().cache(&mut files);
        let path = cached.path.clone();
        assert_ne!(sized_portrait_path(&[&old_path], 44), sized_portrait_path(&[&path], 44));
        app.portrait_cached(cached);
        let source = app.avatar_source("row").unwrap();
        assert_eq!(url::Url::parse(&source).unwrap().to_file_path().unwrap(), path);
        assert_eq!(std::fs::read(path).unwrap(), new_pixels);
        app.avatars.sources.clear();
        assert_eq!(app.avatar_source("row"), Some(source));
        assert_eq!(app.avatars.next, next + 1);
        request(&mut app, "miss");
        request(&mut app, "hit");
        // A token rotation can also arrive directly, without Forget.
        app.connect_to_server(BASE, "rotated-credential");
        assert!(app.avatar_source("row").is_none());
        assert!(app.avatars.requests.by_tag.is_empty());
        identify(&mut app, "second-server");
        assert_ne!(request(&mut app, "row"), fresh);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_crop_finished_after_forget_cannot_supply_a_new_credential_on_the_same_server() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let mut app = engine(&root, "first-credential");
    let (cropper, rounds) = mpsc::channel();
    app.avatars.rounder = Some(cropper);
    app.reconnect();
    identify(&mut app, "same-server");
    app.roster.apply_snapshot(rows(FACE).as_object().unwrap());
    let tag = request(&mut app, "row");
    let pixels = png_from_rgba(1, 1, vec![1, 2, 3, 255]).unwrap();
    app.avatar_bytes(&tag, &pixels, "image/png");
    let paused = rounds.try_recv().unwrap();
    app.forget_credential();
    let old = paused.cache(&mut PortraitFiles::default());
    let path = old.path.clone();
    assert!(path.is_file());
    assert!(path.file_stem().unwrap().to_str().unwrap().bytes().all(|b| b.is_ascii_hexdigit()));
    app.portrait_cached(old);
    assert!(app.avatar_source("row").is_none());
    assert!(app.avatars.requests.by_url.is_empty());
    app.connect_to_server(BASE, "new-credential");
    assert!(app.avatar_source("row").is_none());
    assert!(app.avatars.requests.by_url.is_empty());
    identify(&mut app, "same-server");
    assert_ne!(request(&mut app, "row"), tag);
    assert_ne!(app.portrait_path(FACE).unwrap(), path);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn offline_portraits_require_the_saved_server_address_and_current_credential() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let scope = clarp_core::artifact_summary::scope("first-server", BASE, "first-credential");
    let path = portrait_cache_path(&root, &format!("{scope}\0{FACE}"));
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"paired").unwrap();
    std::fs::write(portrait_cache_path(&root, &format!("{BASE}{FACE}")), b"legacy").unwrap();
    for (address, id, token, hit) in [
        (BASE, "first-server", "first-credential", true),
        (BASE, "first-server", "other-credential", false),
        (BASE, "other-server", "first-credential", false),
        ("https://other.invalid", "first-server", "first-credential", false),
        (BASE, "", "first-credential", false),
        (BASE, "first-server", "", false),
    ] {
        let mut app = engine(&root, token);
        clarp_core::hosts::remember(&mut app.settings, address, "Saved");
        clarp_core::hosts::set_identity(&mut app.settings, address, "", id);
        app.roster.apply_snapshot(rows(FACE).as_object().unwrap());
        if !token.is_empty() {
            app.reconnect();
        }
        let expected = hit.then(|| url::Url::from_file_path(&path).unwrap().to_string());
        assert_eq!(app.avatar_source("row"), expected);
        assert!(app.avatar_source("miss").is_none());
        assert!(app.avatars.requests.by_url.is_empty());
        app.changes.clear();
        if token.is_empty() {
            app.credential_looked_up(BASE, "first-credential".into());
            assert!(app.changes.contains(&Change::Avatars));
            assert_eq!(app.avatar_source("row"), Some(url::Url::from_file_path(&path).unwrap().to_string()));
            assert!(app.avatars.requests.by_url.is_empty());
        }
        if hit {
            let tag = format!("server-info:{}", app.api.media_generation());
            app.handle_failure(&tag, "refused", 401);
            assert!(app.avatar_source("row").is_none());
            assert!(app.changes.contains(&Change::Avatars));
        }
        app.forget_credential();
        assert!(app.avatar_source("row").is_none());
        assert!(app.avatars.requests.by_tag.is_empty());
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn changing_the_portrait_url_releases_its_share_of_a_blocked_inline_read() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let mut app = engine(&root, "fixture");
    let runtime = app.runtime.clone();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", server.local_addr().unwrap());
            app.base_url = base.clone();
            app.api.set_endpoint(base.parse().unwrap(), &app.token);
            app.artifact_summary_server_info(json!({"server_id":"same"}).as_object().unwrap());
            app.roster.apply_snapshot(rows(FACE).as_object().unwrap());
            let avatar = request(&mut app, "row");
            let inline = app.fetch_inline_picture("row", &base, FACE).unwrap();
            let (mut stream, _) = server.accept().await.unwrap();
            let mut request_bytes = Vec::new();
            while !request_bytes.ends_with(b"\r\n\r\n") {
                request_bytes.push(stream.read_u8().await.unwrap());
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\npartial").await.unwrap();
            app.roster.apply_snapshot(rows("/replacement").as_object().unwrap());
            let replacement = request(&mut app, "row");
            assert_ne!(avatar, replacement);
            assert!(matches!(app.take_transcript_image(&inline), TranscriptImageReply::Pending));
            app.abandon_transcript_image(&inline);
            // A stale network waiter would leave this hanging until timeout.
            assert!(matches!(stream.read(&mut [0u8; 1]).await, Ok(0) | Err(_)));
            app.avatar_failure(&avatar, "retired");
            assert_eq!(request(&mut app, "row"), replacement);
            app.roster.apply_snapshot(rows("").as_object().unwrap());
            assert!(app.avatar_source("row").is_none());
            assert!(app.avatars.requests.by_tag.is_empty());
        }).await.expect("no obsolete avatar kept the old transfer alive");
    });
}

#[test]
fn explicit_refusal_retires_the_current_portrait_scope() {
    for via_stream in [false, true] {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let mut app = engine(&root, "fixture");
        app.reconnect();
        identify(&mut app, "first-server");
        app.roster.apply_snapshot(rows(FACE).as_object().unwrap());
        let _ = request(&mut app, "row");
        let revision = app.avatar_revision();
        if via_stream {
            app.handle_sse(clarp_net::SseSignal::Rejected { status: 401, message: "expired".into() });
        } else {
            let tag = format!("server-info:{}", app.api.media_generation());
            app.handle_failure(&tag, "not permitted", 403);
        }
        assert!(app.avatars.scope.is_none());
        assert!(app.avatars.requests.by_url.is_empty());
        assert!(app.avatar_revision() > revision);
        assert!(app.avatar_source("row").is_none());
        if root.is_dir() { std::fs::remove_dir_all(root).unwrap(); }
    }
}
