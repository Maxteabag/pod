//! Drive the real switches, merged rows and pump with a parked runtime.
//! Keyring results are supplied in the order the window observes them.

use clarp_core::hosts;
use serde_json::json;

use super::credentials::Credential;
use crate::connection::forget_order::idle_engine;
use crate::{Engine, Message, TranscriptImageReply};

const A: &str = "https://a.invalid";
const ALIAS: &str = "  https://a.invalid///  ";
const B: &str = "https://b.invalid";
const C: &str = "https://c.invalid";
const CHAT: &str = "@alpha/author";

fn desktop(other_peer: bool) -> Engine {
    let mut app = idle_engine(B);
    hosts::remember(&mut app.settings, ALIAS, "Alpha");
    hosts::set_identity(&mut app.settings, A, "", "alpha");
    if other_peer {
        hosts::remember(&mut app.settings, C, "Gamma");
        hosts::set_identity(&mut app.settings, C, "", "gamma");
    }
    app.set_all_hosts(true);
    app
}

fn lookup(app: &Engine, base: &str) -> u64 {
    let Some(Credential::PeerLookup(id)) = app.peers.credentials.get(base) else {
        panic!("missing peer lookup");
    };
    *id
}

fn peer_read(app: &Engine, base: &str, generation: u64, token: &str) {
    app.sender.send(Message::PeerCredential {
        base: base.into(), token: token.into(), generation,
    }).unwrap();
}

fn stored(app: &Engine, generation: u64, result: Result<(), String>) {
    app.sender.send(Message::CredentialStored { base: A.into(), generation, result }).unwrap();
}

fn publish(app: &mut Engine, content: &str) {
    let peer = &mut app.peers.list.iter_mut().find(|p| p.url == A).unwrap().engine;
    let info = json!({"server_id":"alpha", "capabilities":{"features":["html_form_events"]}});
    peer.form_events_server_info(info.as_object().unwrap());
    peer.artifact_summary_server_info(info.as_object().unwrap());
    peer.set_connection_state("live");
    assert!(peer.roster.upsert_created_agent(json!({"session":"author","agent_id":"writer"}).as_object().unwrap()));
    peer.updates.artifacts_mut().extend([
        json!({"artifact_id":"sheet","type":"html_form","session":"author","version":1,
            "content":content,"answer_schema":{"type":"object"},"updated_at":42}),
        json!({"artifact_id":"clip","type":"audio","session":"author","status":"completed",
            "url":"/media/clip","updated_at":42,"created_at":40,"version":1}),
    ]);
    app.rebuild_merged();
}

#[test]
fn pairing_again_updates_peer_media_and_forms_without_forget() {
    for switch_first in [false, true] {
        let mut app = desktop(false);
        let read = lookup(&app, A);
        peer_read(&app, A, read, "old");
        app.pump();
        publish(&mut app, "before");
        let (old, scope) = app.artifact_preview_source("clip").unwrap();
        let scope = scope.unwrap().to_owned();
        let request = app.fetch_artifact_preview("clip", &old, "/media/clip").unwrap();
        let key = app.media_card_key(&app.artifact_row("clip").unwrap()).unwrap();
        let card = app.watch_media_card(CHAT, "clip", &key).unwrap();
        assert!(app.media_card_current(&card));

        app.connect_to_server(A, "old");
        app.pair_device(ALIAS, "123456");
        let exchange = format!("pairing:{}", app.api.media_generation());
        app.handle_json(&exchange, json!({"device":{"token":"replacement"}}).as_object().unwrap());
        let save = app.api.media_generation();
        if !switch_first {
            stored(&app, save, Ok(()));
            app.pump();
            assert!(app.has_stored_credential());
        }
        app.connect_to_server(B, "beta");
        app.set_error("B notice");
        let primary = app.media_pairing_for("").unwrap();
        if switch_first {
            assert!(app.endpoint_for(CHAT).is_none() && app.form_owner("sheet").is_none());
            stored(&app, save, Ok(()));
        }
        peer_read(&app, ALIAS, read, "old");
        app.pump();
        assert!(app.endpoint_for(CHAT).is_some_and(|(url, t)| url.host_str() == Some("a.invalid") && t == "replacement"));
        assert!(app.form_owner("sheet").is_none());
        publish(&mut app, "after");

        let owner = app.form_owner("sheet").unwrap();
        assert!(std::ptr::eq(owner, app.media_owner(CHAT).unwrap()));
        assert!(owner.endpoint().is_some_and(|(_, t)| t == "replacement"));
        assert_eq!(app.artifact_row("sheet").unwrap()["session"], CHAT);
        assert_eq!(app.artifact_row("sheet").unwrap()["content"], "after");
        assert_ne!(owner.verified_artifact_scope(), Some(scope.as_str()));
        assert!(!app.media_card_current(&card));
        assert!(app.watch_media_card(CHAT, "clip", &key).is_none());
        assert!(matches!(app.take_artifact_preview("clip", &request), TranscriptImageReply::Abandoned));
        assert!(app.fetch_artifact_preview("clip", &old, "/media/clip").is_none());
        let (fresh, _) = app.artifact_preview_source("clip").unwrap();
        assert!(fresh != old && fresh != primary);
        let fresh_request = app.fetch_artifact_preview("clip", &fresh, "/media/clip").unwrap();
        assert!(app.transcript_images.is_empty());
        let peer = &mut app.peers.list[0].engine;
        let tag = peer.transcript_images.keys().next().unwrap().clone();
        peer.transcript_image_bytes(&tag, vec![42]);
        assert!(matches!(app.take_artifact_preview("clip", &fresh_request), TranscriptImageReply::Received(Ok(bytes)) if bytes == [42]));
        app.submit_html_form("sheet", json!(1), json!({"answer":"yes"}));
        assert!(!app.form_owner("sheet").unwrap().artifact_status("sheet").is_empty());
        assert!(app.media_pairing_for("").as_ref() == Some(&primary));
        assert_eq!(app.error(), "B notice");
        assert!(!app.has_stored_credential());
    }
}

#[test]
fn delayed_peer_read_cannot_revive_a_forgotten_key_or_displace_a_late_save() {
    let mut app = desktop(true);
    let (old, other) = (lookup(&app, A), lookup(&app, C));
    let read = app.runtime.credential_tasks.lock().unwrap()[A].id();
    app.set_base_url(ALIAS);
    app.forget_credential();
    let removal = app.api.media_generation();
    let remove = app.runtime.credential_tasks.lock().unwrap()[A].id();
    app.connect_managed_host(ALIAS, "replacement", "Alpha", "Org");
    let save = app.api.media_generation();
    let write = app.runtime.credential_tasks.lock().unwrap()[A].id();
    assert!(read != remove && remove != write);
    app.connect_to_server(B, "beta");
    app.set_error("B notice");
    app.sender.send(Message::CredentialRemoved { base: A.into(), generation: removal, result: Err("A removal".into()) }).unwrap();
    peer_read(&app, ALIAS, old, "old");
    peer_read(&app, C, other, "gamma");
    app.pump();
    assert!(app.endpoint_for(CHAT).is_none());
    let gamma = app.media_pairing_for("@gamma/author").unwrap();
    stored(&app, save, Ok(()));
    peer_read(&app, A, old, "old");
    app.pump();
    assert!(app.endpoint_for(CHAT).is_some_and(|(_, t)| t == "replacement"));
    assert!(app.media_pairing_for("@gamma/author").as_ref() == Some(&gamma));
    assert_eq!(app.error(), "B notice");
    assert!(!app.has_stored_credential() && !app.removal_pending(A));
    app.set_all_hosts(false);
    app.set_all_hosts(true);
    assert!(app.endpoint_for(CHAT).is_some_and(|(_, t)| t == "replacement"));
}

#[test]
fn primary_keyring_result_follows_its_address_after_another_switch() {
    for token in ["refreshed", ""] {
        let mut app = desktop(false);
        let old = lookup(&app, A);
        app.connect_to_server(ALIAS, "");
        let generation = app.api.media_generation();
        app.connect_to_server(B, "beta");
        app.set_error("B notice");
        peer_read(&app, A, old, "old");
        app.pump();
        assert!(app.endpoint_for(CHAT).is_none());
        app.sender.send(Message::Credential { base: A.into(), token: token.into(), generation }).unwrap();
        app.pump();
        let endpoint = app.endpoint_for(CHAT);
        if token.is_empty() {
            assert!(endpoint.is_none());
        } else {
            assert!(endpoint.is_some_and(|(_, t)| t == token));
        }
        assert!(app.endpoint().is_some_and(|(_, t)| t == "beta"));
        assert_eq!(app.error(), "B notice");
    }
}

#[test]
fn only_a_confirmed_current_save_can_enable_a_peer() {
    for (reconnect, results) in [
        (false, [false, false]), (false, [false, true]), (false, [true, false]),
        (true, [false, true]), (true, [true, false]),
    ] {
        let mut app = desktop(false);
        let read = lookup(&app, A);
        app.connect_managed_host(A, "superseded", "Alpha", "Org");
        let prior = app.api.media_generation();
        app.connect_managed_host(ALIAS, "replacement", "Alpha", "Org");
        let current = app.api.media_generation();
        if reconnect {
            app.connect_managed_host(A, "replacement", "Alpha", "Org");
        } else {
            // As when a second save is requested by server-info.
            app.begin_peer_store(A, current, "replacement");
        }
        let saves = [current, app.api.media_generation()];
        app.connect_to_server(B, "beta");
        app.set_error("B notice");
        stored(&app, prior, Ok(()));
        peer_read(&app, A, read, "old");
        app.pump();
        assert!(app.endpoint_for(CHAT).is_none());
        let mut confirmed = false;
        for (generation, ok) in saves.into_iter().zip(results) {
            stored(&app, generation, ok.then_some(()).ok_or_else(|| "A save".into()));
            app.pump();
            confirmed |= ok;
            assert_eq!(app.endpoint_for(CHAT).is_some(), confirmed);
            if confirmed {
                assert!(app.endpoint_for(CHAT).is_some_and(|(_, t)| t == "replacement"));
            }
            assert_eq!(app.error(), "B notice");
        }
    }
}

#[test]
fn refreshing_one_running_peer_retires_only_its_rows_and_pairing() {
    let mut app = desktop(true);
    peer_read(&app, A, lookup(&app, A), "old");
    peer_read(&app, C, lookup(&app, C), "gamma");
    app.pump();
    let gamma = &mut app.peers.list.iter_mut().find(|p| p.url == C).unwrap().engine;
    gamma.artifact_summary_server_info(json!({"server_id":"gamma"}).as_object().unwrap());
    gamma.updates.artifacts_mut().push(json!({"artifact_id":"other","session":"author"}));
    publish(&mut app, "old");
    assert_eq!(app.form_owner("other").unwrap().base_url(), C);
    let old = app.media_pairing_for(CHAT).unwrap();
    let other = app.media_pairing_for("@gamma/author").unwrap();
    app.set_peer_credential(A, "old");
    assert!(app.media_pairing_for(CHAT).as_ref() == Some(&old));
    app.set_peer_credential(A, "replacement");
    assert!(app.form_owner("sheet").is_none() && app.media_owner(CHAT).is_none());
    assert!(!app.has_transcript_image_pairing(&old));
    assert!(app.media_pairing_for("@gamma/author").as_ref() == Some(&other));
    assert_eq!(app.form_owner("other").unwrap().base_url(), C);
    publish(&mut app, "new");
    assert_eq!(app.artifact_row("sheet").unwrap()["content"], "new");
    assert!(app.form_owner("sheet").unwrap().endpoint().is_some_and(|(_, t)| t == "replacement"));
}
