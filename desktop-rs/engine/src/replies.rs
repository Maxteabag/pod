//! HTTP API reply routing (`handle_reply`, `handle_not_modified`, `handle_json`, `handle_failure`).

use clarp_core::conversation::LoadKind;
use clarp_core::json::{self, Object};
use clarp_net::ApiReply;
use serde_json::Value;

use crate::{
    Change, Engine, SNAPSHOT_ACTIVE_ONLY_PATH, SNAPSHOT_PATH, SNAPSHOT_WITHOUT_ARCHIVED_FEATURE,
};

fn sent(tag: &str) -> Option<(u64, &str)> {
    let (attempt, client) = tag.strip_prefix("send:")?.split_once(':')?;
    Some((attempt.parse().ok()?, client))
}

impl Engine {
    // ---- replies -----------------------------------------------------------

    // Delivery checks the generation before enqueue. Check again here,
    // before even the lifecycle observer sees a previous Host's identity.
    fn current_connection_tag<'a>(&self, tag: &'a str) -> Option<&'a str> {
        let (kind, generation) = tag.split_once(':').unwrap_or((tag, ""));
        if matches!(kind, "server-info" | "pairing") {
            return (generation.parse::<u64>().ok() == Some(self.api.media_generation())).then_some(kind);
        }
        Some(tag)
    }

    fn note_host_metadata(&mut self, object: &Object) {
        self.control_v2 = object.get("capabilities").and_then(|v| v.get("features"))
            .and_then(Value::as_array).is_some_and(|features| features.iter().any(|v| v == "client_control_v2"));
        self.control_offered = self.control_v2 || object.get("capabilities").and_then(|v| v.get("features"))
            .and_then(Value::as_array).is_some_and(|features| features.iter().any(|v| v == "client_control"));
        self.control_by_agent = clarp_core::host_mode::has_server_info_feature(object, "client_control_by_agent");
        self.server_name = object.get("name").and_then(Value::as_str).unwrap_or("Pod").to_owned();
        self.server_version = json::string(object, "clarp_version");
        self.server_contract = object.get("contract").and_then(|c| c.get("host").unwrap_or(c).as_u64()).and_then(|n| u32::try_from(n).ok());
        self.server_info_release = json::string(object, "version");
        self.note_module_capability(object);
        self.note_pulse_lab_capability(object);
        self.note_provider_capability(object);
        self.host_modules = clarp_core::modules::HostModuleManifest::from_server_info(object);
        self.reconcile_features();
        self.changes.push(Change::ServerInfo);
    }

    fn note_snapshot_capabilities(&mut self, object: &Object, cache_identity_changed: bool) -> bool {
        let features_have = |name: &str| {
            object
                .get("capabilities")
                .and_then(|c| c.get("features"))
                .and_then(Value::as_array)
                .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(name)))
        };
        self.decision_snooze_offered = features_have("decision_snooze");
        self.janitor_decisions = features_have("janitor_decisions");
        self.chunked_uploads = clarp_core::host_mode::has_server_info_feature(object, "chunked_uploads");
        self.note_upload_image_offer(object);
        self.history.offered = features_have("contact_session_history") && features_have("guarded_session_switch");
        let without_archived = features_have(SNAPSHOT_WITHOUT_ARCHIVED_FEATURE);
        let stall_offered = clarp_core::stall::offered_by(object);
        let availability_offered = clarp_core::availability::offered_by(object);
        let snapshot_path_changed = without_archived != self.snapshot_without_archived;
        let snapshot_features_changed = (features_have("chat_read_cursor") && !self.has_chat_cursors())
            || (stall_offered && !self.stall_feature_offered)
            || (availability_offered && !self.availability_feature_offered);
        let enabled_active_only = without_archived && !self.snapshot_without_archived;
        self.snapshot_without_archived = without_archived;
        self.stall_feature_offered = stall_offered;
        self.availability_feature_offered = availability_offered;
        self.mutate_roster(|r| r.set_stall_feature(stall_offered));
        self.mutate_roster(|r| r.set_availability_feature(availability_offered));
        if enabled_active_only && !self.archived_open {
            let empty = serde_json::Map::from_iter([("agents".to_owned(), Value::Array(Vec::new()))]);
            self.archived.apply_snapshot(&empty);
            let _ = self.archived.take_changed();
            self.archived_loaded = false;
            self.archived_dirty = true;
            self.archived_next_cursor = None;
        }
        // At the same URL the API can join an outstanding conditional GET.
        // Let it drain before we ask for a body with the new capabilities.
        if !snapshot_path_changed && snapshot_features_changed && self.snapshot_in_flight {
            self.retire_snapshot_read();
        }
        if snapshot_path_changed || ((snapshot_features_changed || cache_identity_changed) && !self.retiring_snapshot()) {
            self.api.clear_conditional_etag(SNAPSHOT_PATH);
            self.api.clear_conditional_etag(SNAPSHOT_ACTIVE_ONLY_PATH);
            // An earlier snapshot cannot populate a replacement Host's
            // cache or restore archives after active-only snapshots turn on.
            self.snapshot_in_flight = false;
            self.snapshot_generation += 1;
            self.snapshot_last = None;
        }
        snapshot_path_changed || snapshot_features_changed
    }

    fn note_host_routes(&mut self, object: &Object) {
        self.live_server_info(object);
        self.coordination_server_info(object);
        self.lanes_server_info(object);
        self.warm_on_intent_server_info(object);
        self.launch_server_info(object);
        self.transit_server_info(object);
        self.chat_view_server_info(object);
        self.roster_rows_server_info(object);
        self.form_events_server_info(object);
        self.stop_server_info(object);
        self.search_server_info(object);
        self.queue_server_info(object);
        self.send_while_working_server_info(object);
        self.proactive_server_info(object);
        self.janitor_defaults_server_info(object);
        self.artifact_summary_server_info(object);
        self.note_artifact_libraries(object);
    }

    /// Apply a capability refresh only after the live stream's Host has been
    /// verified. Keep the established connection and its in-flight reads.
    pub(crate) fn live_host_server_info(&mut self, object: &Object) {
        let previous_contract = self.server_contract;
        let version_changed = self.server_info_release != json::string(object, "version")
            || self.server_version != json::string(object, "clarp_version");
        self.note_host_metadata(object);
        if version_changed || self.server_contract != previous_contract {
            if self.note_snapshot_capabilities(object, false) {
                self.force_snapshot();
            }
            self.note_host_routes(object);
            self.transcription_server_info(object);
            self.loaded_skills_server_info(object);
        }
    }

    pub(crate) fn handle_reply(&mut self, reply: ApiReply) {
        match reply {
            ApiReply::Json { tag, object } => self.handle_json(&tag, &object),
            ApiReply::NotModified { tag } => self.handle_not_modified(&tag),
            ApiReply::PortraitSocketUnavailable { tag, .. } => self.portrait_socket_unavailable(tag),
            ApiReply::Failed { tag, message, status } => self.handle_failure(&tag, &message, status),
            ApiReply::Bytes { tag, bytes, .. } if tag.starts_with("transcript-image:") => {
                self.transcript_image_bytes(&tag, bytes);
            }
            ApiReply::Bytes { tag, bytes, content_type } => self.panels_bytes(&tag, &bytes, &content_type),
        }
    }

    pub(crate) fn handle_not_modified(&mut self, tag: &str) {
        if self.retired_cache_reply(tag) || self.panels_not_modified(tag) {
            return;
        }
        if let Some(generation) = tag.strip_prefix("snapshot:") {
            if generation.parse::<u64>().ok() != Some(self.snapshot_generation) {
                return;
            }
            if !self.snapshot_applied {
                self.snapshot_in_flight = false;
                self.api.clear_conditional_etag(SNAPSHOT_PATH);
                self.api.clear_conditional_etag(SNAPSHOT_ACTIVE_ONLY_PATH);
                self.force_snapshot();
                return;
            }
            self.confirm_branches(self.snapshot_generation, false);
            self.confirm_switches(self.snapshot_generation, false);
            self.snapshot_not_modified_count += 1;
            self.complete_snapshot_request();
            self.prune_notification_routes(self.snapshot_generation);
            self.resume_notifications(Some(self.snapshot_generation));
            self.restored_from_cache = false;
            if !self.roster_loaded {
                self.roster_loaded = true;
                self.changes.push(Change::Roster);
            }
            self.open_shown_panes();
            let generation = self.snapshot_generation;
            self.catch_up_snapshot(generation);
        }
    }

    pub(crate) fn handle_json(&mut self, tag: &str, object: &Object) {
        if self.recording_reply(tag, Ok(object)) { return; }
        let Some(tag) = self.current_reply_tag(tag) else {
            return;
        };
        let Some(tag) = self.current_connection_tag(tag) else { return };
        if self.retired_cache_reply(tag) {
            return;
        }
        if self.host_update_json(tag, object) {
            return;
        }
        // An answer from a popup the Host holds: the popup offers Undo.
        self.notification_answer_json(tag, object);
        if self.history_reply(tag, Some(object)) || self.branch_reply(tag, Some(object)) || self.form_events_json(tag, object) {
            return;
        }
        if self.lifecycle_json(tag, object) || self.notifications_json(tag, object) {
            return;
        }
        if self.render_spec_json(tag, object) || self.panels_json(tag, object) {
            return;
        }
        if tag == "agent-conversations" {
            self.rooms_in_flight = false;
            if std::mem::take(&mut self.rooms_dirty) {
                self.schedule_agent_conversations();
            }
            let conversations = object.get("conversations").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            self.apply_agent_conversations(conversations);
            return;
        }
        if tag.starts_with("composer-upload:") {
            self.finish_upload(tag, Some(object));
            return;
        }
        if self.voice_json(tag, object) || self.narrator_json(tag, object) {
            return;
        }
        if self.host_status_json(tag, object) || self.loaded_skills_json(tag, object) || self.stop_json(tag, object) || self.turn_retry_json(tag, object) || self.sign_in_json(tag, object) || self.host_search_json(tag, object) || self.chat_find_json(tag, object) {
            return;
        }
        if tag.starts_with("tool-details:") {
            if let Some((session, message_id)) = self.tool_detail_requests.remove(tag) {
                self.ensure_conversation(&session);
                self.with_conversation(&session, |c| c.apply_tool_details(&message_id, object));
            }
            return;
        }
        if tag == "pairing" {
            self.handle_pairing(object);
            return;
        }
        if self.live_json(tag, object) || self.lanes_json(tag, object) || self.coordination_json(tag, object) || self.transit_json(tag, object) || self.chat_view_json(tag, object) || self.roster_rows_json(tag, object) || self.send_while_working_json(tag, object) || self.proactive_json(tag, object) || self.janitor_defaults_json(tag, object) {
            return;
        }
        if tag == "server-info" {
            if self.repair_identity.as_deref().is_some_and(|expected| !clarp_net::probe::same_host(object, expected)) {
                self.reject_peer_cache();
                self.set_connecting(false);
                self.set_connection_state("offline");
                // i18n: connection dialog, error when an edited address answers as a different paired computer
                self.set_error(&clarp_core::tr!(
                    "This address belongs to a different computer."
                ));
                return;
            }
            self.outage.server_info_attempt = 0;
            self.keep_working_token();
            self.server_info_loaded = true;
            self.note_host_metadata(object);
            // A Host that answered is kept for switching back to it.
            let before = clarp_core::hosts::list(&self.settings);
            // Forget only removes the saved entry. The retained roster and
            // its validators still belong to the Host we last verified.
            let previous_id = before
                .iter()
                .find(|host| host.url == self.base_url && !host.server_id.is_empty())
                .map(|host| host.server_id.as_str())
                .or_else(|| self.relaunch_roster_id())
                .unwrap_or_default()
                .to_owned();
            let id = json::string(object, "server_id");
            let cache_identity_changed = self.identify_transcript_cache(&previous_id, id.trim());
            // A cached click belongs to the saved Host. The same address
            // and session name may now identify a different conversation.
            if !previous_id.is_empty() && previous_id != id.trim() {
                self.cancel_pending_focus();
            }
            let label = self.settings.string(&format!("control/label/{}", self.base_url), &self.server_name);
            clarp_core::hosts::remember(&mut self.settings, &self.base_url, &label);
            clarp_core::hosts::set_identity(&mut self.settings, &self.base_url, "", &id);
            if clarp_core::hosts::list(&self.settings) != before {
                self.changes.push(Change::Hosts);
            }
            self.set_connecting(false);
            if !self.peer {
                self.await_relaunch_roster();
            }
            self.note_snapshot_capabilities(object, cache_identity_changed);
            self.force_snapshot();
            self.note_host_routes(object);
            self.notifications_server_info(object);
            self.reconnect_native();
            self.resume_updates();
            self.resume_publications();
            self.transcription_server_info(object);
            self.loaded_skills_server_info(object);
            self.live_rewatch();
            if !self.selected.is_empty() && !clarp_core::all_hosts::is_peer_session(&self.selected) {
                let selected = self.selected.clone();
                self.request_recoverable_clips(&selected);
            }
            self.sse.start();
        } else if let Some(rest) = tag.strip_prefix("archived-agents:") {
            let (generation, mode) = rest.split_once(':').unwrap_or((rest, "reset"));
            if generation.parse::<u64>().ok() != Some(self.archived_generation) {
                return;
            }
            self.archived_loading = false;
            self.archived_loaded = true;
            let scoped = self.roster_rows.scoped_snapshot(object, true);
            let object = scoped.as_ref();
            let page = object.get("agents").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
            for row in page.iter().filter_map(Value::as_object) {
                let Some(session) = row.get("session").and_then(Value::as_str) else { continue };
                if mode == "reset" || self.archived.find(session).is_none() {
                    self.roster_rows.covered(session);
                    if !self.roster_rows.updated_during_archive.contains(session) || row.get("words_withheld") == Some(&Value::Bool(true)) {
                        self.cache_visibility(row);
                    }
                } else if row.get("words_withheld").and_then(Value::as_bool) == Some(true) {
                    // Keep local changes when two pages overlap, but obey
                    // the narrower visibility of the later page.
                    self.accepts_row_event(session, row);
                }
            }
            self.archived.apply_archived_page(object, mode != "reset", &self.roster_rows.updated_during_archive);
            self.roster_rows.updated_during_archive.clear();
            self.archived_next_cursor = object
                .get("next_cursor")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_owned);
            if let Some(total) = object.get("total").and_then(Value::as_u64).map(|n| n as usize) {
                self.archived_count = Some(total);
            }
            let _ = self.archived.take_changed();
            self.changes.push(Change::Archive);
        } else if let Some(generation) = tag.strip_prefix("snapshot:") {
            if generation.parse::<u64>().ok() != Some(self.snapshot_generation) {
                self.forget_snapshot_validators();
                return;
            }
            let requested = self.snapshot_generation;
            let scoped = self.roster_rows.scoped_snapshot(object, false);
            self.complete_snapshot_request();
            self.apply_snapshot(scoped.as_ref());
            self.resume_notifications(Some(requested));
            self.confirm_branches(requested, false);
            self.confirm_switches(requested, false);
            // A fresh roster for a catch-up round (`outage.rs`).
            let generation = self.snapshot_generation;
            self.catch_up_snapshot(generation);
        } else if let Some(session) = tag.strip_prefix("log-tail:") {
            self.apply_log(session, object, LoadKind::Tail);
        } else if let Some(session) = tag.strip_prefix("log-replace:") {
            self.apply_log(session, object, LoadKind::Replace);
        } else if let Some(session) = tag.strip_prefix("log-delta:") {
            self.apply_log(session, object, LoadKind::Delta);
        } else if let Some(session) = tag.strip_prefix("log-older:") {
            self.apply_log(session, object, LoadKind::Older);
        } else if let Some((_, client_id)) = sent(tag) {
            // The 2xx is what makes this send delivered (CLIENT-SEND-500), in
            // the chat that sent it, even after its timer marked it failed.
            if let Some(owner) = self.send_owners.remove(client_id) {
                // The first receipt settles all retries of the same id.
                let session = owner.session;
                self.feedback_answer(&session, client_id, object);
                self.send_while_working_send_answer(&session, object);
                self.with_conversation(&session, |c| c.confirm_delivery(client_id));
                self.request_delta(&session);
                self.finish_send_in_flight(&session, client_id);
            }
        }
        // select: and other acknowledgements need no action.
    }

    pub(crate) fn handle_failure(&mut self, tag: &str, message: &str, status: u16) {
        if self.recording_reply(tag, Err(message)) { return; }
        let Some(tag) = self.current_reply_tag(tag) else {
            return;
        };
        let Some(tag) = self.current_connection_tag(tag) else { return };
        if tag == "server-info" {
            self.reject_peer_cache();
        }
        if self.retired_cache_reply(tag) {
            return;
        }
        if self.host_update_failure(tag, message, status) {
            return;
        }
        // A retry uses the same idempotency key. An earlier failure must
        // not end the retry's POST slot, its indicator or its delivery timer.
        // A 2xx from either POST still proves delivery of the same message.
        if let Some((attempt, client)) = sent(tag)
            && self.send_owners.get(client).is_none_or(|owner| owner.latest != attempt)
        {
            self.send_answered(client);
            return;
        }
        let detail = if tag == "pairing" {
            clarp_core::failure_text::pairing(message, status)
        } else {
            clarp_core::failure_text::plain(message, status)
        };
        eprintln!("Engine: {tag} failed ({status}): {message}");
        // Focus consumes no response data. A broken body after a successful
        // status stays in diagnostics, even if this chat has since reopened.
        // Explicit Host refusals still reach the normal error handler.
        if (200..300).contains(&status) && tag.starts_with("select:") {
            return;
        }
        self.stop_failure(tag);
        if self.history_reply(tag, None) || self.branch_reply(tag, None) || self.turn_retry_failure(tag, message, status) || self.sign_in_failure(tag, message, status) || self.form_events_failure(tag, message, status) || self.host_status_failed(tag, &detail) || self.loaded_skills_failure(tag, &detail, status) || self.narrator_failure(tag, status) || self.live_failure(tag, &detail, status) || self.lanes_failure(tag, message, status) || self.coordination_failure(tag, &detail) || self.transit_failure(tag, message, status) || self.chat_view_failure(tag) || self.send_while_working_failure(tag, &detail) || self.proactive_failure(tag, &detail, status) || self.janitor_defaults_failure(tag, &detail) || self.roster_rows_failure(tag, status) || self.host_search_failure(tag, message, status) || self.chat_find_failure(tag, message, status) {
            return;
        }
        if tag == "desktop-presence" || tag == "application-activity" || tag == "client-event" || tag == crate::lanes::warm_on_intent::TAG {
            // Older or offline Hosts ignore these optional leases and
            // diagnostics: say so once, never as a chat error.
            if self.quiet_failures.insert(tag.to_owned()) {
                eprintln!("Engine: {tag} is not accepted by this Host: {detail}");
            }
            return;
        }
        if self.lifecycle_failure(tag, message, status) || self.notifications_failure(tag, &detail, status) {
            return;
        }
        if self.render_spec_failure(tag, message, status) || self.panels_failure(tag, message, status) {
            return;
        }
        if tag.starts_with("composer-upload:") {
            self.finish_upload(tag, None);
            self.set_error(&detail);
            return;
        }
        if let Some((session, message_id)) = self.tool_detail_requests.remove(tag) {
            // Left available, so opening the row again retries.
            eprintln!("Engine: tool details for {session}/{message_id} failed ({status}): {message}");
            return;
        }
        if let Some(rest) = tag.strip_prefix("archived-agents:") {
            let (generation, _) = rest.split_once(':').unwrap_or((rest, ""));
            if generation.parse::<u64>().ok() == Some(self.archived_generation) {
                self.archived_loading = false;
                self.archived_dirty = true;
            }
            return;
        }
        if let Some(generation) = tag.strip_prefix("snapshot:") {
            // Not a banner: the explorer and the switcher say the list is
            // stale, and the engine retries on its own.
            if generation.parse::<u64>().ok() == Some(self.snapshot_generation) {
                self.confirm_branches(self.snapshot_generation, true);
                self.confirm_switches(self.snapshot_generation, true);
                self.snapshot_failed(&detail);
                self.catch_up_snapshot_failed(status);
            }
            return;
        }
        if tag == "agent-conversations" {
            self.rooms_in_flight = false;
            if std::mem::take(&mut self.rooms_dirty) {
                self.schedule_agent_conversations();
            }
            // A Host without this route simply has no pair rooms to show; it
            // is said once and not asked again until the next connection.
            if matches!(status, 403 | 404) {
                if !self.rooms_unsupported && status == 404 {
                    eprintln!("clarp-engine: this Host has no pair conversations (GET /agent-conversations: HTTP 404)");
                }
                self.rooms_unsupported |= status == 404;
                if !self.rooms.is_empty() {
                    self.rooms.clear();
                    self.changes.push(Change::Rooms);
                }
            } else {
                // A read that failed says nothing about the rooms: they stay.
                eprintln!("clarp-engine: agent conversations failed: {message} (HTTP {status})");
            }
            return;
        }
        // On the way to the Host, a read: kept quiet, tried again, caught up.
        if self.outage_read_failed(tag, &detail, status) {
            return;
        }
        self.set_error(&detail);
        self.error_source = tag.to_owned();
        // No HTTP status: the Host was unreachable. Reconnecting answers it.
        self.error_is_transport = status == 0;
        if tag == "server-info" || tag == "pairing" {
            if matches!(status, 401 | 403) {
                self.set_avatar_scope(None, false);
            }
            self.set_connecting(false);
            self.set_connection_state(if status == 401 { "unauthorized" } else { "offline" });
        } else if tag.starts_with("log-") {
            let session = tag.split_once(':').map(|(_, s)| s.to_owned()).unwrap_or_default();
            // A queued reconciliation may send another request below. Take
            // the failed request's number before that can happen.
            let answered = self.outage.log_sent.remove(&session);
            self.log_in_flight.remove(&session);
            let newer_read_required = answered.is_some_and(|(number, _)| {
                self.catching_up
                    .get(&session)
                    .is_some_and(|start| number <= *start)
                    || self.catch_up_needs_newer_log(&session, number)
            });
            if !newer_read_required {
                self.pending_log_mode.remove(&session);
            }
            let kind = match tag.split_once(':').map(|(read, _)| read) {
                Some("log-older") => LoadKind::Older,
                Some("log-delta") => LoadKind::Delta,
                Some("log-replace") => LoadKind::Replace,
                _ => LoadKind::Tail,
            };
            self.with_conversation(&session, |c| {
                c.set_loading(false);
                c.fail_read(kind, &detail);
            });
            self.continue_pending_log_request(&session);
            self.viewport_log_settled(&session);
            // The Host answered (with a refusal): a catch-up round has
            // nothing more to read for this chat.
            self.catch_up_log(&session, answered);
        } else if let Some((_, client_id)) = sent(tag) {
            // The chat that sent it, also after its timer marked it failed.
            let owner = self.send_answered(client_id);
            let timed = self.deliveries.remove(client_id).map(|(session, _)| session);
            if let Some(session) = timed.or(owner) {
                self.end_preview(&session, client_id);
                // The Host answered with a reason (e.g. 413 'too long for this
                // agent'): the bubble says it, so Resend is not pressed blindly.
                let reason = if status > 0 { detail.as_str() } else { "" };
                self.with_conversation(&session, |c| c.mark_delivery_failed_because(client_id, reason));
                self.finish_send_in_flight(&session, client_id);
            }
            if !self.has_active_sends() {
                self.set_sending(false);
            }
        }
    }
}

#[cfg(test)]
mod history_tests {
    use super::*;
    use clarp_core::chat_key::Session;
    use serde_json::json;

    fn cached(session: &str) -> Engine {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        engine.selected = Session::new(session);
        engine.ensure_conversation(session);
        let tail = json!({"latest_revision":1, "conversation_id":"row", "turns":[
            {"role":"assistant","id":"reply","revision":1,"text":"Complete"}
        ]});
        engine.with_conversation(session, |log| {
            log.apply_log(tail.as_object().unwrap(), LoadKind::Replace)
        });
        engine
    }

    fn empty(tag: String) -> ApiReply {
        let page = json!({"latest_revision":1, "conversation_id":"row", "turns":[]});
        ApiReply::Json {
            tag,
            object: page.as_object().unwrap().clone().into(),
        }
    }

    fn failed(tag: String) -> ApiReply {
        ApiReply::Failed {
            tag,
            message: "truncated body".into(),
            status: 200,
        }
    }

    /// What applying `page` as a delta tells the views about the chat.
    fn told_by_delta(page: Value) -> Vec<crate::Change> {
        let session = "oak:two";
        let mut engine = cached(session);
        engine.pump();
        engine.with_conversation(session, |log| log.apply_log(page.as_object().unwrap(), LoadKind::Delta));
        std::mem::take(&mut engine.changes)
    }

    #[test]
    fn only_a_delta_that_changes_the_chat_presents_it_again() {
        let session = || "oak:two".to_owned();
        let nothing = json!({"latest_revision":1, "conversation_id":"row", "turns":[]});
        assert_eq!(told_by_delta(nothing), [crate::Change::HistoryRead(session())]);
        let row = json!({"latest_revision":2, "conversation_id":"row", "turns":[
            {"role":"assistant","id":"next","revision":2,"text":"More"}
        ]});
        assert_eq!(told_by_delta(row), [crate::Change::Conversation(session())]);
        // The rows stay, the line saying what was left out does not.
        let left_out = json!({"latest_revision":1, "conversation_id":"row", "turns":[],
            "coordination":{"hidden":true}, "hidden_after":{"count":2}});
        assert_eq!(told_by_delta(left_out), [crate::Change::Conversation(session())]);
    }

    #[test]
    fn a_queued_reply_from_before_reconnect_cannot_settle_a_new_visit() {
        let session = "oak:two";
        let mut engine = cached(session);
        assert!(engine.begin_log_request(session, "delta"));
        let queued = engine.log_request_sent(session, LoadKind::Delta);
        // Reset both halves of the connection after the network client
        // has queued a reply, but before the engine drains its channel.
        engine.reset_transient_state();
        engine.outage_reconnecting();
        engine
            .catching_up
            .insert(session.into(), engine.outage.log_seq);
        assert!(engine.begin_log_request(session, "delta"));
        let fresh = engine.log_request_sent(session, LoadKind::Delta);
        let expected = engine.outage.log_sent[session];
        engine.handle_reply(empty(queued.clone()));
        engine.handle_reply(failed(queued));
        assert_eq!(engine.outage.log_sent.get(session), Some(&expected));
        assert!(engine.catching_up.contains_key(session) && engine.log_in_flight.contains(session));
        engine.handle_reply(empty(fresh));
        assert!(
            !engine.catching_up.contains_key(session) && !engine.log_in_flight.contains(session)
        );
    }

    #[test]
    fn a_truncated_response_does_not_consume_the_reconciliation_it_starts() {
        for viewport in [true, false] {
            let session = "reed";
            let mut engine = cached(session);
            assert!(engine.begin_log_request(session, "delta"));
            let old = engine.log_request_sent(session, LoadKind::Delta);
            let before = engine.outage.log_seq;
            if viewport {
                engine.reconcile_log(session, crate::viewport::Read::Delta);
            } else {
                engine.open_log(&Session::new(session));
            }
            engine.handle_reply(failed(old));
            let (next, asked) = engine.outage.log_sent[session];
            assert!(next > before && asked == LoadKind::Delta && engine.catching_up.contains_key(session));
            engine.handle_reply(empty(format!("history:{next}:log-delta:{session}")));
            assert!(
                !engine.catching_up.contains_key(session)
                    && !engine.log_in_flight.contains(session)
            );
        }
    }

    #[test]
    fn a_failed_page_from_before_the_stream_reopened_keeps_the_required_delta() {
        for (mode, kind) in [("older", LoadKind::Older), ("delta", LoadKind::Delta)] {
            let session = "reed";
            let mut engine = cached(session);
            assert!(!engine.viewport_streaming());
            // Select the chat beside an empty pane. The empty pane must
            // not upgrade this chat's queued delta to a full tail.
            engine.panes.tree.split_active("vertical", &Session::new(session));
            let visible = engine.panes.tree.visible_sessions();
            assert_eq!(visible, [session], "the empty pane shows no chat");
            assert!(engine.panes.tree.pane_layout().iter().any(|p| p.content.chat().is_none()));
            assert!(!engine.live_kept_sessions().contains(""));
            assert!(engine.begin_log_request(session, mode));
            let page = engine.log_request_sent(session, kind);
            let before = engine.outage.log_seq;

            // Only the stream drops. The old HTTP request is still in flight
            // when the newly connected stream asks for the missed replies.
            engine.outage_stream_dropped();
            engine.connected = true;
            engine.outage_stream_connected();
            engine.catch_up_snapshot(engine.snapshot_generation);
            assert!(engine.outage_catching_up());
            assert!(!engine.catching_up.contains_key(session));
            assert_eq!(engine.pending_log_mode[session], "delta");

            engine.handle_reply(failed(page));
            assert!(engine.outage_catching_up());
            let &(next, asked) = engine
                .outage
                .log_sent
                .get(session)
                .expect("the new stream still needs its own delta");
            assert!(next > before && asked == LoadKind::Delta);
            assert!(!engine.pending_log_mode.contains_key(session));
            engine.handle_reply(empty(format!("history:{next}:log-delta:{session}")));
            assert!(!engine.outage_active());
            assert_eq!(engine.connection_state(), "live");
        }
    }

    #[test]
    fn a_refused_current_delta_does_not_repeat_for_an_ordinary_update() {
        let session = "reed";
        let mut engine = cached(session);
        engine.panes.tree.set_active_chat(&Session::new(session));
        engine.outage_stream_dropped();
        engine.connected = true;
        engine.outage_stream_connected();
        engine.catch_up_snapshot(engine.snapshot_generation);
        let (current, asked) = engine.outage.log_sent[session];
        assert_eq!(asked, LoadKind::Delta);
        engine.request_delta(session);
        assert_eq!(engine.pending_log_mode[session], "delta");
        engine.handle_reply(failed(format!("history:{current}:log-delta:{session}")));
        assert!(!engine.outage_active());
        assert!(!engine.log_waiting(session));
        assert_eq!(engine.outage.log_seq, current);
    }
}
