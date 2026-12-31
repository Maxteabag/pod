//! Drive the real switches, merged rows and pump with a parked runtime.
//! Keyring results are supplied in the order the window observes them.

use clarp_core::chat_key::Session;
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
    let Some(Credential::PeerLookup(id, _)) = app.peers.credentials.get(base) else {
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

fn task(app: &Engine, base: &str) -> tokio::task::Id {
    app.runtime.credential_tasks.lock().unwrap()[base].id()
}

fn pair(app: &mut Engine, token: &str) {
    app.pair_device(ALIAS, "123456");
    let exchange = format!("pairing:{}", app.api.media_generation());
    app.handle_json(&exchange, json!({"device":{"token":token}}).as_object().unwrap());
}

fn server_info(app: &mut Engine) {
    let tag = format!("server-info:{}", app.api.media_generation());
    app.handle_json(&tag, json!({"server_id":"alpha"}).as_object().unwrap());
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
        pair(&mut app, "replacement");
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
fn keyring_off_forget_and_pairing_retire_only_the_old_environment_peer() {
    for action in ["ordinary", "forget", "pair", "managed"] {
        let mut app = idle_engine(B);
        app.keyring = false;
        for (base, id) in [(A, "alpha"), (C, "gamma")] {
            hosts::remember(&mut app.settings, base, id);
            hosts::set_identity(&mut app.settings, base, "", id);
        }
        // Supply CLARP_PEER_TOKEN without mutating the process environment.
        app.look_up_pairings_with(|| "cld_env".into());
        app.set_all_hosts(true);
        assert!(app.endpoint_for(CHAT).is_some_and(|(_, t)| t == "cld_env"));
        app.connect_to_server(ALIAS, "cld_env");
        match action {
            "forget" => app.forget_credential(),
            "pair" => pair(&mut app, "cld_new"),
            "managed" => app.connect_managed_host(A, "managed", "Alpha", "Org"),
            _ => {
                server_info(&mut app);
                app.connect_to_server(ALIAS, "");
                assert!(app.endpoint().is_none(), "a peer override is not a primary fallback");
            }
        }
        assert!(!app.has_stored_credential());
        assert!(app.peers.credentials.contains_key(A));
        app.connect_to_server(B, "beta");
        app.set_all_hosts(false);
        app.set_all_hosts(true);
        assert_eq!(app.endpoint_for(CHAT).map(|(_, t)| t).as_deref(), (action == "ordinary").then_some("cld_env"));
        assert!(app.endpoint_for("@gamma/author").is_some_and(|(_, t)| t == "cld_env"));
        assert!(app.runtime.credential_tasks.lock().unwrap().is_empty());
    }
}

#[test]
fn exchange_and_server_info_share_one_write_unless_it_failed() {
    for first in [None, Some(true), Some(false)] {
        let mut app = desktop(false);
        let read = task(&app, A);
        pair(&mut app, "cld_device");
        let save = app.api.media_generation();
        let write = task(&app, A);
        assert_ne!(write, read);
        if let Some(ok) = first {
            stored(&app, save, ok.then_some(()).ok_or_else(|| "save failed".into()));
            app.pump();
            assert_eq!(app.error().is_empty(), ok);
        }
        server_info(&mut app);
        assert_eq!(task(&app, A) == write, first != Some(false));
        if first.is_none() {
            app.reconnect();
            server_info(&mut app);
            assert_eq!(task(&app, A), write);
        }
        if first != Some(true) {
            assert!(!app.has_stored_credential());
            stored(&app, save, Ok(()));
            app.pump();
        }
        assert!(app.has_stored_credential() && app.error().is_empty());
        app.set_error("current notice");
        stored(&app, save, Err("duplicate".into()));
        app.pump();
        assert_eq!(app.error(), "current notice");
        app.forget_credential();
        let removal = task(&app, A);
        pair(&mut app, "cld_device");
        assert_ne!(task(&app, A), removal, "Forget invalidates even a matching saved token");
    }
}

#[test]
fn a_memory_only_key_and_a_different_store_do_not_confirm_a_write() {
    let mut app = idle_engine(A);
    app.set_has_stored_credential(false);
    app.set_peer_credential(A, "old");
    let file = |name: &str| clarp_net::credentials::Backend::File { path: Some(name.into()) };
    let generation = app.api.media_generation();
    app.store_for_backend("old".into(), file("one.invalid"));
    let first = task(&app, A);
    app.store_for_backend("old".into(), file("two.invalid"));
    stored(&app, generation, Ok(()));
    app.pump();
    assert!(!app.has_stored_credential());
    assert_ne!(task(&app, A), first);
    stored(&app, generation, Ok(()));
    app.pump();
    assert!(app.has_stored_credential());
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
        let first = task(&app, A);
        app.connect_managed_host(ALIAS, "cld_replacement", "Alpha", "Org");
        let current = app.api.media_generation();
        let write = task(&app, A);
        assert_ne!(first, write);
        if reconnect {
            app.connect_managed_host(A, "cld_replacement", "Alpha", "Org");
        } else {
            server_info(&mut app);
        }
        assert_eq!(task(&app, A), write);
        let saves = [current, app.api.media_generation()];
        app.connect_managed_host(B, "cld_replacement", "Beta", "Org");
        let other = task(&app, B);
        app.set_error("B notice");
        stored(&app, prior, Ok(()));
        peer_read(&app, A, read, "old");
        app.pump();
        assert!(app.endpoint_for(CHAT).is_none());
        let mut confirmed = false;
        for (generation, ok) in saves.into_iter().zip(results) {
            stored(&app, generation, ok.then_some(()).ok_or_else(|| "A save".into()));
            app.pump();
            assert_eq!(task(&app, A) == write, results[0], "only a failed write should retry");
            assert_eq!(task(&app, B), other);
            confirmed |= ok;
            assert_eq!(app.endpoint_for(CHAT).is_some(), confirmed);
            if confirmed {
                assert!(app.endpoint_for(CHAT).is_some_and(|(_, t)| t == "cld_replacement"));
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

#[test]
fn removing_a_saved_computer_ends_its_reading_and_its_chats() {
    let mut app = desktop(true);
    for (base, token) in [(A, "alpha-token"), (C, "gamma-token")] {
        let read = lookup(&app, base);
        peer_read(&app, base, read, token);
    }
    app.pump();
    publish(&mut app, "sheet");
    app.open_session(&Session::new(CHAT), false);
    app.load_turn_queue(CHAT);
    assert!(app.roster().find(CHAT).is_some());
    let kept = app.peers.list.iter().find(|p| p.url == C).unwrap().engine.api.media_generation();

    app.forget_saved_host(ALIAS);
    app.pump();
    assert!(app.peers.list.iter().all(|p| p.url != A), "no stream is left behind");
    assert!(app.roster().find(CHAT).is_none());
    assert!(app.artifact_row("sheet").is_none());
    assert_ne!(app.selected_session(), CHAT);
    assert_ne!(app.turn_queue_session(), CHAT);
    // The other computer keeps its connection.
    let other = app.peers.list.iter().find(|p| p.url == C).unwrap();
    assert_eq!(other.engine.api.media_generation(), kept);
}

#[test]
fn a_profile_and_its_voices_are_the_chat_s_own_computer_s() {
    let mut app = desktop(false);
    let read = lookup(&app, A);
    peer_read(&app, A, read, "alpha-token");
    app.pump();
    publish(&mut app, "sheet");
    let object = |value: serde_json::Value| value.as_object().cloned().unwrap();
    app.load_agent_profile("rachel");
    app.profile_json("profile:1:rachel", &object(json!({"plan":{"title":"Rachel's plan"}})));
    assert_eq!(app.profile_task_plan()["title"], "Rachel's plan");
    app.load_voices("rachel");

    app.load_agent_profile(CHAT);
    assert!(app.profile_task_plan().is_empty(), "never another agent's plan");
    app.load_voices(CHAT);
    // Rachel's late answer is not the author's.
    app.profile_json("voices:rachel", &object(json!({"bio":"Rachel","voices":[]})));
    assert_eq!(app.voice_bio(), "");
    let peer = &mut app.peers.list[0].engine;
    peer.profile_json("profile:1:author", &object(json!({"plan":{"title":"The author's plan"}})));
    peer.profile_json("voices:author", &object(json!({"bio":"Author","voices":[]})));
    let changes = app.pump();
    assert!(changes.contains(&crate::Change::Profile) && changes.contains(&crate::Change::Voices));
    assert_eq!(app.profile_task_plan()["title"], "The author's plan");
    assert_eq!(app.voice_bio(), "Author");
}
