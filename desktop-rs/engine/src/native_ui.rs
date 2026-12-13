//! The open native canvas belongs to one Host engine. No request is routed
//! again by artifact id after opening, even if the merged list changes.
use clarp_core::{
    all_hosts, artifact_summary,
    dashboards::{NativeArtifact, native_artifact},
    endpoint::percent_encode_segment,
    json::{self, Object},
    tr, update_feeds,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Change, Engine};

#[derive(Debug)]
pub struct NativeCanvas {
    pub id: String,
    /// The publishing chat as selected, including a peer's Host prefix.
    pub session: String,
    pub scope: String,
    pub artifact: Option<NativeArtifact>,
    pub org_connected: bool,
    can_publish: bool,
    pub saved_type: String,
    saved_digest: String,
    requested_type: String,
    pub host_name: String,
    pub message: String,
    pub error: String,
    pub read_error: String,
    read: String,
    types: String,
    write: String,
    again: bool,
    /// A Host event borrowed the canvas's detail read to update the library.
    event_pending: bool,
    reconnecting: bool,
}

fn portable_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl NativeCanvas {
    pub fn loading(&self) -> bool {
        self.reconnecting || !self.read.is_empty()
    }
    pub fn busy(&self) -> bool {
        self.reconnecting || !self.write.is_empty()
    }

    fn path(&self) -> String {
        format!("/artifacts/{}", percent_encode_segment(&self.id))
    }

    fn digest(&self) -> &str {
        if !self.saved_type.is_empty() {
            return &self.saved_digest;
        }
        self.artifact
            .as_ref()
            .map_or("", |a| a.portable_digest.as_str())
    }

    pub fn shareable_type(&self) -> &str {
        if !self.org_connected || !self.can_publish || !portable_digest(self.digest()) {
            return "";
        }
        if !self.saved_type.is_empty() {
            return &self.saved_type;
        }
        self.artifact.as_ref().map_or("", |a| a.type_id.as_str())
    }
}

pub enum NativeCommand {
    Refresh,
    Action { id: String, payload: Value },
    Promote { type_id: String, name: String },
    Share,
}

fn request(kind: &str) -> String {
    format!("native-ui:{kind}:{}", Uuid::new_v4())
}

impl Engine {
    pub fn native_scope(&self) -> String {
        artifact_summary::scope(&self.server_id, &self.base_url, &self.token)
    }

    /// Another endpoint must never inherit the old Host's bound controls,
    /// even when it issues the same artifact ID with a lower revision.
    pub(crate) fn reset_native_host(&mut self) {
        self.native_canvas = None;
        self.updates.forget_artifacts();
        self.publications = Default::default();
        self.changes.extend([Change::Updates, Change::Publications]);
    }

    /// set_endpoint invalidates every outstanding tag, even on a reconnect
    /// to the same Host. A write with a lost receipt must never be repeated.
    pub(crate) fn suspend_native(&mut self) {
        if self
            .native_canvas
            .as_ref()
            .is_some_and(|c| !c.reconnecting && c.scope != self.native_scope())
        {
            self.native_canvas = None;
            self.changes.push(Change::Updates);
            return;
        }
        if let Some(c) = &mut self.native_canvas {
            c.read.clear();
            c.again = false;
            if !c.write.is_empty() {
                // i18n: Native artifact, warning after losing the reply to a write
                c.error = tr!("Connection interrupted. Check the result before retrying.");
                c.write.clear();
                c.requested_type.clear();
            }
            c.org_connected = false;
            c.can_publish = false;
            c.types.clear();
            c.reconnecting = true;
            self.changes.push(Change::Updates);
        }
    }

    /// reset_form_events clears server_id until server-info answers. Only
    /// now can the old canvas be compared to the newly identified Host.
    pub(crate) fn reconnect_native(&mut self) {
        let Some(c) = self.native_canvas.as_ref().filter(|c| c.reconnecting) else {
            return;
        };
        if c.scope != self.native_scope() {
            self.native_canvas = None;
            self.changes.push(Change::Updates);
            return;
        }
        if let Some(c) = &mut self.native_canvas {
            c.reconnecting = false;
            c.types = request("types");
            self.api
                .get(&c.types, "/artifact-types", &[("capabilities", "1")]);
        }
        self.read_native();
    }

    pub(crate) fn native_failure(&mut self, tag: &str, why: &str, status: u16) -> bool {
        let Some(canvas) = self.current_native() else {
            return tag.starts_with("native-ui:");
        };
        if status == 404 && canvas.read == tag {
            let id = canvas.id.clone();
            self.patch_artifact(&id, None);
            return true;
        }
        let stale = status == 409 && canvas.write == tag && tag.starts_with("native-ui:action:");
        let handled = self.native_reply(tag, Err(why));
        if stale {
            self.read_native();
        }
        handled
    }

    pub fn close_native_canvas(&mut self) {
        self.close_local_canvas();
        for peer in &mut self.peers.list {
            peer.engine.close_local_canvas();
        }
    }

    fn close_local_canvas(&mut self) {
        if let Some(canvas) = self.native_canvas.take() {
            if canvas.event_pending && !canvas.reconnecting && canvas.scope == self.native_scope() {
                // A reply addressed to this canvas is now obsolete. Read
                // the item on its owning connection, even if another Host
                // has the same ID or the row is only in Publications.
                self.fetch_local_artifact(&canvas.id);
            } else {
                self.check_interrupted_discard(&canvas.id);
            }
        }
    }

    pub fn open_native_canvas(&mut self, row: &Value) {
        self.close_native_canvas();
        let Some(id) = row
            .get("artifact_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && *id != "." && *id != "..")
        else {
            return;
        };
        if row.get("type").and_then(Value::as_str) != Some("native_ui") {
            return;
        }
        let session = row
            .get("session")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let owner = if all_hosts::is_peer_session(session) {
            let Some(Some((peer, _))) = self.peer_mut(session) else {
                return;
            };
            peer
        } else if session.is_empty() && self.owner_ref(id).is_some() {
            let Some(Some((peer, _))) = self.owner_mut(id) else {
                return;
            };
            peer
        } else {
            self
        };
        if owner.updates.identifying {
            return;
        }
        let types = request("types");
        owner
            .api
            .get(&types, "/artifact-types", &[("capabilities", "1")]);
        owner.native_canvas = Some(NativeCanvas {
            id: id.to_owned(),
            session: session.to_owned(),
            scope: owner.native_scope(),
            // The feed can have the same revision as the detail. Mounting a
            // sample here would suppress the complete tree on that first read.
            artifact: if row["preview_only"] == true {
                None
            } else {
                native_artifact(row)
            },
            saved_type: String::new(),
            saved_digest: String::new(),
            requested_type: String::new(),
            host_name: if owner.server_name.is_empty() {
                owner.base_url.clone()
            } else {
                owner.server_name.clone()
            },
            org_connected: false,
            can_publish: false,
            message: String::new(),
            error: String::new(),
            read_error: String::new(),
            types,
            read: String::new(),
            write: String::new(),
            again: false,
            event_pending: false,
            reconnecting: false,
        });
        owner.read_native();
    }

    // A delayed list or generic item fetch must not roll the inline
    // preview back behind a canvas update, even after the pane closes.
    pub(crate) fn reconcile_native_item(&mut self, item: &mut Value) {
        use clarp_core::dashboards::native_payload;
        let Some(payload) = native_payload(item) else {
            return;
        };
        let Some(id) = item.get("artifact_id").and_then(Value::as_str) else {
            return;
        };
        let revision = payload["revision"].as_u64();
        if let Some(previous) = self
            .updates
            .artifacts()
            .iter()
            .find(|a| a["artifact_id"] == id)
            && native_payload(previous).and_then(|p| p["revision"].as_u64()) > revision
        {
            *item = previous.clone();
            return;
        }
        self.update_native_publication(id, item);
        // A chat sample can be ahead of the detail without being a usable
        // canvas. Ask for the full tree and never mount a sample as a page.
        if payload.get("preview_only") == Some(&Value::Bool(true)) {
            if self
                .current_native()
                .is_some_and(|c| c.id == id && c.artifact.as_ref().map(|a| a.revision) < revision)
            {
                self.read_native();
            }
            return;
        }
        // A full list can arrive between a detail request and its reply.
        // Advance the open view too, so the older reply cannot replace it.
        if let Some(c) = self.current_native()
            && c.id == id
            && c.artifact.as_ref().map(|a| a.revision) < revision
            && let Some(artifact) = native_artifact(item)
            && let Some(canvas) = &mut self.native_canvas
        {
            canvas.artifact = Some(artifact);
            canvas.read_error.clear();
            self.changes.push(Change::Updates);
        }
    }

    fn current_native(&self) -> Option<&NativeCanvas> {
        self.native_canvas
            .as_ref()
            .filter(|c| !c.reconnecting && c.scope == self.native_scope())
    }

    fn visible_native(&self) -> Option<&NativeCanvas> {
        self.native_canvas
            .as_ref()
            .filter(|c| c.reconnecting)
            .or_else(|| self.current_native())
    }

    pub fn native_canvas(&self) -> Option<&NativeCanvas> {
        self.visible_native().or_else(|| {
            self.peers
                .list
                .iter()
                .find_map(|p| p.engine.visible_native())
        })
    }

    /// A session in a spec is local to the publishing Host.
    pub fn native_session(&self, session: &str) -> Option<String> {
        if session.is_empty() || all_hosts::is_peer_session(session) {
            return None;
        }
        if self.current_native().is_some() {
            return Some(session.to_owned());
        }
        self.peers
            .list
            .iter()
            .find(|p| p.engine.current_native().is_some())
            .map(|p| all_hosts::qualify(&p.server_id, session))
    }

    fn read_native(&mut self) {
        let Some(canvas) = &mut self.native_canvas else {
            return;
        };
        if canvas.loading() {
            canvas.again = true;
            return;
        }
        canvas.read = request("read");
        self.api.get(&canvas.read, &canvas.path(), &[]);
        self.changes.push(Change::Updates);
    }

    // One trailing read for a burst during a read. While the canvas is
    // open this also patches the chat feed, avoiding a duplicate GET.
    pub(crate) fn native_updated(&mut self, id: &str) -> bool {
        if !self
            .current_native()
            .is_some_and(|c| id.is_empty() || c.id == id)
        {
            return false;
        }
        if let Some(c) = &mut self.native_canvas {
            c.event_pending = true;
        }
        self.read_native();
        !id.is_empty()
    }

    pub fn native_command(&mut self, command: NativeCommand) {
        if self.current_native().is_none() {
            if let Some(peer) = self
                .peers
                .list
                .iter_mut()
                .find(|p| p.engine.current_native().is_some())
            {
                peer.engine.native_command(command);
            }
            return;
        }
        let Some(c) = &mut self.native_canvas else {
            return;
        };
        if c.busy() {
            return;
        }
        let (kind, path, body) = match command {
            NativeCommand::Refresh => {
                if !c.artifact.as_ref().is_some_and(|a| a.has_command) {
                    return self.read_native();
                }
                ("refresh", format!("{}/refresh", c.path()), json!({}))
            }
            NativeCommand::Action { id, payload } => {
                if id.is_empty() || !c.artifact.as_ref().is_some_and(|a| a.has_action_command) {
                    return;
                }
                (
                    "action",
                    format!("{}/action", c.path()),
                    json!({"action":id, "payload":payload, "expected_revision":c.artifact.as_ref().map(|a|a.revision)}),
                )
            }
            NativeCommand::Promote { type_id, name } => {
                if type_id.trim().is_empty() || name.trim().is_empty() || c.artifact.is_none() {
                    return;
                }
                c.requested_type = type_id.trim().to_owned();
                (
                    "promote",
                    format!("{}/promote-type", c.path()),
                    json!({"type_id":type_id.trim(),"name":name.trim(),"expected_revision":c.artifact.as_ref().map(|a|a.revision)}),
                )
            }
            NativeCommand::Share => {
                let id = c.shareable_type();
                if matches!(id, "" | "." | "..") {
                    return;
                }
                (
                    "share",
                    format!("/artifact-types/{}/share", percent_encode_segment(id)),
                    json!({"expected_digest": c.digest()}),
                )
            }
        };
        if kind != "refresh" {
            c.message.clear();
        }
        c.error.clear();
        c.write = request(kind);
        self.api.post_json(&c.write, &path, body, None);
        self.changes.push(Change::Updates);
    }

    pub(crate) fn native_reply(&mut self, tag: &str, result: Result<&Object, &str>) -> bool {
        if !tag.starts_with("native-ui:") {
            return false;
        }
        if self.current_native().is_none() {
            return true;
        }
        let Some(c) = &mut self.native_canvas else {
            return true;
        };
        if c.types == tag {
            c.types.clear();
            let granted = |field: &str| {
                result
                    .ok()
                    .and_then(|o| o.get(field))
                    .and_then(Value::as_bool)
                    == Some(true)
            };
            c.org_connected = granted("org_connected");
            c.can_publish = granted("can_publish");
            self.changes.push(Change::Updates);
            return true;
        }
        let reading = c.read == tag;
        let mut requested_type = String::new();
        let mut reload = false;
        let mut generate = false;
        if reading {
            c.read.clear();
            reload = std::mem::take(&mut c.again);
        } else if c.write == tag {
            c.write.clear();
            requested_type = std::mem::take(&mut c.requested_type);
        } else {
            return true;
        }
        self.changes.push(Change::Updates);
        let mut patch = None;
        match result {
            Err(why) if reading => c.read_error = why.to_owned(),
            Err(why) => c.error = why.to_owned(),
            Ok(obj) if reading || tag.starts_with("native-ui:refresh:") => {
                let row = obj.get("artifact");
                match row.and_then(native_artifact).filter(|a| a.id == c.id) {
                    Some(a)
                        if c.artifact
                            .as_ref()
                            .is_some_and(|old| old.revision > a.revision) => {}
                    Some(a) => {
                        c.artifact = Some(a);
                        c.read_error.clear();
                        if reading && !reload {
                            c.event_pending = false;
                        }
                        patch = row.cloned();
                    }
                    // i18n: Native artifact, error when the response cannot be read
                    None => c.read_error = tr!("Invalid native artifact"),
                }
            }
            Ok(obj) if tag.starts_with("native-ui:promote:") => {
                let digest = json::string(obj, "portable_digest");
                if !requested_type.is_empty()
                    && obj.get("type_id").and_then(Value::as_str) == Some(requested_type.as_str())
                    && portable_digest(&digest)
                {
                    // i18n: Native artifact, success message with the saved type identifier
                    c.message = tr!("Saved type {}", requested_type);
                    c.saved_type = requested_type;
                    c.saved_digest = digest;
                } else {
                    // i18n: Native artifact, error when the saved type cannot be confirmed
                    c.error = tr!("Could not verify the saved type");
                }
            }
            Ok(obj) if tag.starts_with("native-ui:share:") => {
                if obj.get("verified").and_then(Value::as_bool) != Some(true)
                    || obj.get("type_id").and_then(Value::as_str) != Some(c.shareable_type())
                    || obj.get("portable_digest").and_then(Value::as_str) != Some(c.digest())
                {
                    // i18n: Native artifact, error sharing a type with the organization
                    c.error = tr!("Sharing failed");
                } else {
                    // i18n: Native artifact, confirmation after sharing a type with the organization
                    c.message = tr!("Shared with Org");
                }
            }
            Ok(obj) => {
                let message = obj
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                if obj.get("ok").and_then(Value::as_bool) == Some(true) {
                    c.message = message
                        .map(str::to_owned)
                        // i18n: Native artifact, default status after a successful action
                        .unwrap_or_else(|| tr!("Action completed"));
                    generate = obj.get("refresh").and_then(Value::as_bool) == Some(true)
                        && c.artifact.as_ref().is_some_and(|a| a.has_command);
                    reload = !generate && !c.loading();
                    if !generate && !reload {
                        c.again = true;
                    }
                } else {
                    c.error = message
                        .map(str::to_owned)
                        // i18n: Native artifact, default status after an unsuccessful action
                        .unwrap_or_else(|| tr!("Action failed"));
                }
            }
        }
        let id = c.id.clone();
        if let Some(mut row) = patch {
            update_feeds::flatten(&mut row);
            // Publications can open a card older than the Updates list.
            // Store only the local session in this Host's copy of the feed.
            if row.get("session").is_none() && !c.session.is_empty() {
                let session = all_hosts::split(&c.session).map_or(c.session.as_str(), |(_, s)| s);
                row["session"] = Value::from(session);
            }
            // A detail response need not repeat the chat placement fields.
            if let Some(old) = self
                .updates
                .artifacts()
                .iter()
                .find(|a| a["artifact_id"] == id)
            {
                for field in [
                    "created_at",
                    "updated_at",
                    "message_id",
                    "session",
                    "status",
                    "summary",
                ] {
                    if row.get(field).is_none()
                        && let Some(value) = old.get(field)
                    {
                        row[field] = value.clone();
                    }
                }
            }
            self.patch_artifact(&id, Some(row));
        }
        if generate {
            self.native_command(NativeCommand::Refresh);
        } else if reload {
            self.read_native();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use clarp_core::settings::Settings;
    use clarp_net::SseSignal;

    fn engine() -> Engine {
        Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap()
    }

    fn row(id: &str, revision: u64) -> Value {
        json!({"artifact_id":id,"type":"native_ui","session":"ops",
            "payload":{"schema":"pod_ui_v1","revision":revision,"has_command":true,
                "has_action_command":true,"spec":{"blocks":[{"body":"Status"}]}}})
    }

    #[test]
    fn native_ui_chat_sample_never_masks_detail_at_the_same_revision() {
        let mut e = engine();
        let mut preview = row("a", 1);
        preview["preview_only"] = json!(true);
        e.open_native_canvas(&preview);
        let canvas = e.native_canvas().unwrap();
        assert!(canvas.artifact.is_none());
        let read = canvas.read.clone();
        e.panels_json(&read, json!({"artifact": row("a",1)}).as_object().unwrap());
        assert_eq!(
            e.native_canvas()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .revision,
            1
        );
    }

    #[test]
    fn native_ui_reopen_reverse_replies_and_credential_change() {
        let mut e = engine();
        e.open_native_canvas(&row("a", 1));
        let old = e.native_canvas().unwrap().read.clone();
        let types = e.native_canvas().unwrap().types.clone();
        e.close_native_canvas();
        e.open_native_canvas(&row("a", 2));
        assert!(e.panels_json(&old, json!({"artifact":row("a",9)}).as_object().unwrap()));
        e.panels_json(&types, json!({"org_connected":true}).as_object().unwrap());
        assert!(!e.native_canvas().unwrap().org_connected);
        let read = e.native_canvas().unwrap().read.clone();
        e.native_command(NativeCommand::Refresh);
        let refresh = e.native_canvas().unwrap().write.clone();
        e.panels_json(
            &refresh,
            json!({"artifact":row("a",4)}).as_object().unwrap(),
        );
        e.panels_json(&read, json!({"artifact":row("a",3)}).as_object().unwrap());
        assert_eq!(
            e.native_canvas()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .revision,
            4
        );
        let mut late = row("a", 2);
        e.reconcile_native_item(&mut late);
        assert_eq!(late["revision"], 4);
        e.token = "repaired".into();
        assert!(e.native_canvas().is_none());
        e.native_command(NativeCommand::Share);
        assert!(!e.native_canvas.as_ref().unwrap().busy());
        e.set_base_url("http://127.0.0.1:2");
        assert!(e.native_canvas.is_none() && e.artifact_by_id("a").is_none());
        e.open_native_canvas(&row("a", 1));
        assert_eq!(
            e.native_canvas()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .revision,
            1
        );
    }

    #[test]
    fn native_ui_reconnect_retires_old_requests_and_a_404_removes_the_canvas() {
        let mut e = engine();
        e.open_native_canvas(&row("a", 2));
        e.native_command(NativeCommand::Refresh);
        let old = e.native_canvas().unwrap().write.clone();
        let read = e.native_canvas().unwrap().read.clone();
        e.suspend_native();
        assert!(e.native_canvas().unwrap().busy());
        assert!(e.native_session("ops").is_none());
        e.reconnect_native();
        let c = e.native_canvas().unwrap();
        assert!(c.loading() && c.read != read && !c.busy() && !c.error.is_empty());
        let tag = c.read.clone();
        e.panels_json(&old, json!({"artifact":row("a",7)}).as_object().unwrap());
        assert_eq!(
            e.native_canvas()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .revision,
            2
        );
        e.panels_failure(&read, "expired", 404);
        assert!(e.native_canvas().is_some());
        e.panels_failure(&tag, "gone", 404);
        assert!(e.native_canvas().is_none());
    }

    #[test]
    fn native_ui_only_local_matching_snapshots_can_be_shared() {
        let mut e = engine();
        let mut item = row("a", 1);
        item["payload"]["source"] = json!("org");
        item["payload"]["type_id"] = json!("board");
        item["payload"]["portable_digest"] = json!("a".repeat(64));
        let allowed = json!({"org_connected":true,"can_publish":true});
        e.open_native_canvas(&item);
        let t = e.native_canvas().unwrap().types.clone();
        e.panels_json(&t, allowed.as_object().unwrap());
        assert!(e.native_canvas().unwrap().shareable_type().is_empty());
        item["payload"]["source"] = json!("local");
        for flags in [
            json!({"org_connected":true}),
            json!({"org_connected":false,"can_publish":true}),
            json!({"org_connected":true,"can_publish":false}),
        ] {
            e.open_native_canvas(&item);
            let t = e.native_canvas().unwrap().types.clone();
            e.panels_json(&t, flags.as_object().unwrap());
            assert!(e.native_canvas().unwrap().shareable_type().is_empty());
        }
        e.open_native_canvas(&item);
        let t = e.native_canvas().unwrap().types.clone();
        e.panels_json(&t, allowed.as_object().unwrap());
        assert_eq!(e.native_canvas().unwrap().shareable_type(), "board");
        e.native_command(NativeCommand::Share);
        let share = e.native_canvas().unwrap().write.clone();
        let wrong = json!({"verified":true,"type_id":"board","portable_digest":"b".repeat(64)});
        e.panels_json(&share, wrong.as_object().unwrap());
        assert!(!e.native_canvas().unwrap().error.is_empty());
        assert!(e.native_canvas().unwrap().message.is_empty());
    }

    #[test]
    fn native_ui_promotion_receipt_must_match_the_requested_type() {
        let mut e = engine();
        e.open_native_canvas(&row("a", 1));
        let t = e.native_canvas().unwrap().types.clone();
        e.panels_json(
            &t,
            json!({"org_connected":true,"can_publish":true})
                .as_object()
                .unwrap(),
        );
        for mismatch in [
            json!({"type_id":"other","portable_digest":"a".repeat(64)}),
            json!({"type_id":"board","portable_digest":"short"}),
            json!({"type_id":"board"}),
        ] {
            e.native_command(NativeCommand::Promote {
                type_id: "board".into(),
                name: "Board".into(),
            });
            let save = e.native_canvas().unwrap().write.clone();
            e.panels_json(&save, mismatch.as_object().unwrap());
            let c = e.native_canvas().unwrap();
            assert!(c.shareable_type().is_empty() && c.saved_type.is_empty());
            assert!(!c.error.is_empty() && c.message.is_empty());
        }
    }

    #[test]
    fn native_ui_action_requests_one_generator_refresh_despite_pending_get() {
        let mut e = engine();
        e.open_native_canvas(&row("a", 1));
        let read = e.native_canvas().unwrap().read.clone();
        e.native_command(NativeCommand::Action {
            id: "check".into(),
            payload: json!({}),
        });
        let action = e.native_canvas().unwrap().write.clone();
        e.panels_json(
            &action,
            json!({"ok":true,"refresh":true,"message":"done"})
                .as_object()
                .unwrap(),
        );
        let refresh = e.native_canvas().unwrap().write.clone();
        assert!(refresh.starts_with("native-ui:refresh:"));
        e.panels_json(
            &refresh,
            json!({"artifact":row("a",2)}).as_object().unwrap(),
        );
        e.panels_json(&read, json!({"artifact":row("a",1)}).as_object().unwrap());
        let canvas = e.native_canvas().unwrap();
        assert!(!canvas.busy() && !canvas.loading());
        assert_eq!(canvas.artifact.as_ref().unwrap().revision, 2);
        assert_eq!(canvas.message, "done");
    }

    #[test]
    fn native_ui_list_can_overtake_detail_without_reviving_a_closed_canvas() {
        let mut e = engine();
        e.open_native_canvas(&row("a", 1));
        let initial = e.native_canvas().unwrap().read.clone();
        e.patch_artifact("a", Some(row("a", 5)));
        e.panels_json(
            &initial,
            json!({"artifact":row("a",3)}).as_object().unwrap(),
        );
        assert_eq!(
            e.native_canvas()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .revision,
            5
        );
        e.read_native();
        let next = e.native_canvas().unwrap().read.clone();
        e.patch_artifact("a", None);
        e.panels_json(&next, json!({"artifact":row("a",6)}).as_object().unwrap());
        assert!(e.native_canvas().is_none());
        assert!(e.artifact_by_id("a").is_none());
    }

    #[test]
    fn native_ui_ignores_other_ids_and_hides_disconnected_sharing() {
        let mut e = engine();
        let mut item = row("a", 3);
        item["payload"]["type_id"] = json!("already-saved");
        e.open_native_canvas(&item);
        let c = e.native_canvas().unwrap();
        let (read, types) = (c.read.clone(), c.types.clone());
        e.panels_json(&types, json!({"org_connected":false}).as_object().unwrap());
        e.panels_json(&read, json!({"artifact":row("b",7)}).as_object().unwrap());
        let c = e.native_canvas().unwrap();
        assert_eq!(c.artifact.as_ref().unwrap().id, "a");
        assert!(!c.read_error.is_empty() && c.shareable_type().is_empty());
        e.native_command(NativeCommand::Share);
        assert!(!e.native_canvas().unwrap().busy());
    }

    #[test]
    fn native_ui_newer_preview_triggers_full_read_instead_of_mounting_partial_content() {
        let mut e = engine();
        let first = row("a", 2);
        e.open_native_canvas(&first);
        let mut sample = row("a", 3);
        sample["payload"]["preview_only"] = json!(true);
        e.patch_artifact("a", Some(sample));
        let c = e.native_canvas().unwrap();
        assert_eq!(c.artifact.as_ref().unwrap().revision, 2);
        assert!(c.again);
        let read = c.read.clone();
        e.panels_json(&read, json!({"artifact":first}).as_object().unwrap());
        let fresh = e.native_canvas().unwrap().read.clone();
        assert_ne!(fresh, read);
        e.panels_json(&fresh, json!({"artifact":row("a",3)}).as_object().unwrap());
        assert_eq!(
            e.native_canvas()
                .unwrap()
                .artifact
                .as_ref()
                .unwrap()
                .revision,
            3
        );
    }

    #[test]
    fn native_ui_sse_coalesces_and_only_explicit_commands_write() {
        let mut e = engine();
        e.open_native_canvas(&row("a", 1));
        let read = e.native_canvas().unwrap().read.clone();
        for kind in ["artifact_updated", "artifact-updated"] {
            e.handle_sse(SseSignal::Event(
                json!({"type":kind,"artifact_id":"a"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ));
            assert!(e.native_canvas().unwrap().again);
        }
        e.panels_json(&read, json!({"artifact":row("a",2)}).as_object().unwrap());
        let c = e.native_canvas().unwrap();
        assert!(c.loading() && c.read != read && !c.again && !c.busy());
        let trailing = c.read.clone();
        e.panels_json(
            &trailing,
            json!({"artifact":row("a",3)}).as_object().unwrap(),
        );
        assert!(!e.native_updated("another"));
        e.native_command(NativeCommand::Promote {
            type_id: "board".into(),
            name: "Board".into(),
        });
        let save = e.native_canvas().unwrap().write.clone();
        e.panels_json(
            &save,
            json!({"type_id":"board","portable_digest":"ab".repeat(32)})
                .as_object()
                .unwrap(),
        );
        e.native_command(NativeCommand::Share);
        assert!(!e.native_canvas().unwrap().busy());
        let types = e.native_canvas().unwrap().types.clone();
        e.panels_json(
            &types,
            json!({"org_connected":true,"can_publish":true})
                .as_object()
                .unwrap(),
        );
        assert_eq!(e.native_canvas().unwrap().shareable_type(), "board");
        e.native_command(NativeCommand::Share);
        assert!(e.native_canvas().unwrap().busy());
        e.close_native_canvas();
        assert!(!e.native_updated("a"));
    }
}
