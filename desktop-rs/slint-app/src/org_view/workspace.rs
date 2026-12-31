//! What was read of one member's organization and what was typed for it: its
//! rooms, their messages, the shared agents and files, the drafts. All of it
//! belongs to that account in that organization. Another account, another
//! organization or signing out leaves none of it behind, in memory or on
//! screen, and nothing that was still on its way lands later.

use clarp_core::org_client::{OrgRoomMessage, OrgRoomSummary};
use slint::ComponentHandle;

use super::{OrgState, STATE, pictures};
use crate::{AppWindow, OrgBridge};

/// Which workspace a request was made in. An answer with an older number is
/// about one that was left.
pub(super) fn mark() -> u64 {
    STATE.with_borrow(|s| s.workspace)
}

impl OrgState {
    /// Keeps the workspace while account and organization stay the same, as
    /// when the page is opened again, and clears it when either changes.
    pub(super) fn own_workspace(&mut self, w: &AppWindow) {
        let owner = (self.orgs.active.key(), self.orgs.active.user_id.clone());
        if owner == self.owner {
            return;
        }
        // An older sign-in stored neither ID. The first answers bring them.
        let (org, user) = &self.owner;
        let named = org.origin == owner.0.origin
            && (org.org_id.is_empty() || org.org_id == owner.0.org_id)
            && (user.is_empty() || *user == owner.1);
        self.owner = owner;
        if !named {
            self.clear_workspace(w);
        }
    }

    /// Ends the visit to a room: its live connection, and a history that has
    /// not answered yet. True when there was such a read.
    pub(super) fn leave_room(&mut self) -> bool {
        self.visit += 1;
        if let Some(stream) = self.room_stream.take() {
            stream.abort();
        }
        std::mem::take(&mut self.room_reading)
    }

    pub(super) fn in_room(&self) -> bool {
        self.room_reading || self.room_stream.as_ref().is_some_and(|stream| !stream.is_finished())
    }

    fn clear_workspace(&mut self, w: &AppWindow) {
        self.workspace += 1;
        self.loaded = false;
        self.leave_room();
        self.rooms.clear();
        self.selected_room_id.clear();
        self.room_messages.clear();
        self.stream_error.clear();
        self.agents.clear();
        self.selected_agent_id.clear();
        self.agent_turns.clear();
        self.artifacts.clear();
        self.artifacts_filter = None;
        self.artifacts_reading.clear();
        self.wanted_artifact.clear();
        self.selected_artifact = None;
        pictures::forget();
        self.audit.clear();
        let b = w.global::<OrgBridge>();
        b.set_server_healthy(false);
        b.set_access_denied(false);
        b.set_org_public_key("".into());
        b.set_org_version("".into());
        b.set_rooms(Default::default());
        b.set_room_picks(Default::default());
        b.set_selected_room_id("".into());
        b.set_selected_room_name("".into());
        b.set_selected_room_meta("".into());
        b.set_selected_room_stopped(false);
        b.set_room_stream_live(false);
        b.set_room_messages(Default::default());
        b.set_room_composer_text("".into());
        b.set_room_composer_agent("".into());
        b.set_peer_card_summary("".into());
        b.set_new_room_name("".into());
        b.set_new_room_kind("group".into());
        b.set_new_room_group("".into());
        b.set_new_room_max_hops("2".into());
        b.set_shared_agents(Default::default());
        b.set_selected_agent_id("".into());
        b.set_selected_agent_name("".into());
        b.set_selected_agent_summary("".into());
        b.set_selected_agent_group("".into());
        b.set_selected_agent_history("".into());
        b.set_selected_agent_skills("".into());
        b.set_selected_agent_removed("".into());
        b.set_agent_turns(Default::default());
        b.set_agent_turn_body("".into());
        b.set_agents_group_filter("".into());
        b.set_grad_name("".into());
        b.set_grad_group("".into());
        b.set_grad_mode("clean_handoff".into());
        b.set_grad_summary("".into());
        b.set_grad_skills("".into());
        b.set_grad_transcript("".into());
        b.set_dlp_report("".into());
        b.set_dlp_redacted(false);
        b.set_artifacts(Default::default());
        b.set_artifacts_query("".into());
        b.set_artifacts_scope("all".into());
        b.set_artifacts_group_scope("".into());
        b.set_show_publish_artifact(false);
        b.set_pub_art_title("".into());
        b.set_pub_art_summary("".into());
        b.set_pub_art_scope("org".into());
        b.set_pub_art_group("".into());
        b.set_pub_art_type("text/markdown".into());
        b.set_pub_art_content("".into());
        b.set_selected_artifact_id("".into());
        b.set_selected_artifact_title("".into());
        b.set_selected_artifact_meta("".into());
        b.set_selected_artifact_kind("".into());
        b.set_selected_artifact_content("".into());
        b.set_selected_artifact_blocks(Default::default());
        b.set_selected_artifact_file("".into());
        b.set_selected_artifact_image(Default::default());
        b.set_approval_note("".into());
        b.set_audit_query("".into());
        b.set_audit_filter("".into());
        b.set_runner_name("".into());
        b.set_runner_groups("".into());
        b.set_scim_token("".into());
        b.set_scim_new_email("".into());
        b.set_scim_new_name("".into());
        b.set_scim_new_role("member".into());
        // Saved over another organization these would replace its sign-in.
        b.set_oidc_loaded(false);
        b.set_oidc_enabled(false);
        b.set_oidc_issuer_url("".into());
        b.set_oidc_client_id("".into());
        b.set_oidc_jwks_uri("".into());
        b.set_oidc_auth_endpoint("".into());
        b.set_oidc_token_endpoint("".into());
        b.set_oidc_group_claim("groups".into());
        b.set_oidc_role_map("".into());
    }
}

/// The room to open after the list was read: the chosen one again when its
/// live connection ended with the last visit, or the first when the chosen one
/// is no longer there.
pub(super) fn room_to_open(rooms: &[OrgRoomSummary], chosen: &str, live: bool) -> Option<String> {
    if rooms.iter().any(|room| room.room_id == chosen) {
        return (!live).then(|| chosen.to_owned());
    }
    rooms.first().map(|room| room.room_id.clone())
}

/// Messages arrive by two roads, the stream and the answer to sending, so each
/// goes to its place by number and stands there once.
pub(super) fn add_message(messages: &mut Vec<OrgRoomMessage>, message: OrgRoomMessage) -> bool {
    let at = messages.partition_point(|m| m.seq < message.seq);
    if messages.get(at).is_some_and(|m| m.seq == message.seq) {
        return false;
    }
    messages.insert(at, message);
    true
}

/// What failed to send goes back in its field, unless something new was
/// typed there or the field now belongs to another room or agent.
pub(super) fn put_back(field: &str, same_place: bool, unsent: &str) -> Option<String> {
    (same_place && field.trim().is_empty()).then(|| unsent.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str) -> OrgRoomSummary {
        OrgRoomSummary { room_id: id.into(), ..Default::default() }
    }

    fn message(seq: i64) -> OrgRoomMessage {
        OrgRoomMessage { seq, ..Default::default() }
    }

    #[test]
    fn a_room_that_was_left_opens_again_and_a_live_one_is_not_disturbed() {
        let rooms = [room("a"), room("b")];
        assert_eq!(room_to_open(&rooms, "", false).as_deref(), Some("a"));
        assert_eq!(room_to_open(&rooms, "b", false).as_deref(), Some("b"));
        assert_eq!(room_to_open(&rooms, "b", true), None);
        assert_eq!(room_to_open(&rooms, "gone", true).as_deref(), Some("a"));
        assert_eq!(room_to_open(&[], "gone", false), None);
    }

    #[test]
    fn messages_stand_in_order_and_once() {
        let mut messages = Vec::new();
        assert!(add_message(&mut messages, message(6)));
        assert!(add_message(&mut messages, message(5)));
        assert!(!add_message(&mut messages, message(6)));
        assert_eq!(messages.iter().map(|m| m.seq).collect::<Vec<_>>(), [5, 6]);
    }

    #[test]
    fn unsent_text_returns_only_to_its_own_empty_field() {
        assert_eq!(put_back(" ", true, "hello").as_deref(), Some("hello"));
        assert_eq!(put_back("next", true, "hello"), None);
        assert_eq!(put_back("", false, "hello"), None);
    }

    #[test]
    fn leaving_a_room_ends_its_stream_and_its_read() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut state = OrgState { room_reading: true, ..Default::default() };
        let visit = state.visit;
        let stream = runtime.spawn(std::future::pending::<()>());
        let watch = stream.abort_handle();
        state.room_stream = Some(stream);
        assert!(state.in_room());
        assert!(state.leave_room());
        assert!(!state.in_room() && state.visit != visit);
        runtime.block_on(tokio::task::yield_now());
        assert!(watch.is_finished());
    }

    #[cfg(feature = "e2e")]
    #[test]
    fn another_account_finds_nothing_of_the_last_one() {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn(|| {
                use slint::Model;
                i_slint_backend_testing::init_no_event_loop();
                let w = AppWindow::new().unwrap();
                let b = w.global::<OrgBridge>();
                let mut state = OrgState::default();
                state.orgs.active.org_id = "org-alpha".into();
                state.orgs.active.base_url = "https://team.example.test".into();
                state.orgs.active.user_id = "alice".into();
                state.own_workspace(&w);
                let fill = |state: &mut OrgState| {
                    state.rooms.push(room("a"));
                    state.selected_room_id = "a".into();
                    state.room_messages.push(message(1));
                    b.set_room_messages(slint::ModelRc::new(slint::VecModel::from(vec![Default::default()])));
                    b.set_oidc_loaded(true);
                    b.set_oidc_issuer_url("https://login.example.test".into());
                    b.set_pub_art_title("A draft".into());
                    b.set_scim_token("scim".into());
                    b.set_artifacts_scope("group:design".into());
                };
                fill(&mut state);
                let workspace = state.workspace;

                // The page opened again: the same account keeps its place.
                state.own_workspace(&w);
                assert_eq!(state.workspace, workspace);
                assert_eq!(state.room_messages.len(), 1);
                assert_eq!(b.get_pub_art_title(), "A draft");

                let empty = |state: &OrgState| {
                    assert!(state.rooms.is_empty() && state.room_messages.is_empty());
                    assert!(state.selected_room_id.is_empty() && !state.loaded);
                    assert_eq!(b.get_room_messages().row_count(), 0);
                    assert!(!b.get_oidc_loaded() && b.get_oidc_issuer_url().is_empty());
                    assert!(b.get_pub_art_title().is_empty() && b.get_scim_token().is_empty());
                    assert_eq!(b.get_artifacts_scope(), "all");
                };
                state.orgs.active.user_id = "bob".into();
                state.own_workspace(&w);
                empty(&state);
                assert_ne!(state.workspace, workspace, "a late answer is about the last account");

                // An organization is an ID at an address: each alone may be another's.
                fill(&mut state);
                state.orgs.active.org_id = "org-beta".into();
                state.own_workspace(&w);
                empty(&state);
                fill(&mut state);
                state.orgs.active.base_url = "https://other.example.test".into();
                state.own_workspace(&w);
                empty(&state);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
