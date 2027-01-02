//! The composer's state (the Qt controller's drafts and composer
//! attachments): a draft and its attachments belong to the chat, not to a
//! pane, and survive a restart in settings. A teammate's draft is kept here
//! too, and never leaves this computer from here.

use std::time::Duration;

use clarp_core::chat_key::{ChatKey, Session, UserId};
use clarp_core::json::{self, Object};
use clarp_core::org_client::{self, OrgKey};
use clarp_net::by_agent;
use serde_json::{Value, json};

use crate::{Change, Engine, Message};
use clarp_core::tr;

// i18n-screen: composer

/// Drafts change on every keystroke; writing settings per key blocked typing
/// in the C++ client, so text waits in memory until the composer has been
/// idle this long (or the engine closes).
pub(crate) const DRAFT_FLUSH_DELAY: Duration = Duration::from_millis(1000);

/// Where it stands beside a draft's text that an agent wrote in it.
fn agents_key(text_key: &str) -> String {
    format!("{}/for_agent", text_key.trim_end_matches("/text"))
}

/// Whether something of `before` may still be there `now`. An edit changes
/// one place, so what it leaves stands at the beginning or at the end.
pub fn keeps_some(before: &str, now: &str) -> bool {
    !before.is_empty()
        && (now.contains(before)
            || now.chars().next() == before.chars().next()
            || now.chars().next_back() == before.chars().next_back())
}

impl Engine {
    /// A peer chat's draft is kept here, under its Host's server id and its
    /// session (never under an address, which can change). A teammate's is
    /// under who is signed in with them.
    fn draft_key(&self, chat: &ChatKey) -> String {
        let me = match chat {
            ChatKey::Teammate { org, .. } => org_client::member_in(&self.settings, org),
            ChatKey::Agent(_) => None,
        };
        let scope = match clarp_core::all_hosts::split(&chat.session()) {
            Some((server_id, local)) => {
                ChatKey::Agent(Session::new(local)).draft_scope(&format!("clarp-server:{server_id}"), None)
            }
            None => chat.draft_scope(&self.base_url, me.as_ref()),
        };
        format!("{scope}/text")
    }

    fn attachments_key(&self, session: &str) -> String {
        format!("{}/attachments", clarp_core::settings::draft_scope_key(&self.base_url, session))
    }

    pub fn draft(&self, chat: &ChatKey) -> String {
        let key = self.draft_key(chat);
        match self.pending_drafts.get(&key) {
            Some(text) => text.clone(),
            None => self.settings.string(&key, ""),
        }
    }

    /// An agent wrote in `session`'s draft, and some of that may still be there.
    fn draft_for_agent(&self, session: &Session) -> bool {
        self.settings.get(&agents_key(&self.draft_key(&ChatKey::Agent(session.clone())))).is_some()
    }

    pub fn set_draft(&mut self, chat: &ChatKey, text: &str) {
        // Whose a teammate's is can change with the next sign-in.
        let cache_hit = !chat.is_teammate() && self
            .last_draft_key
            .as_ref()
            .is_some_and(|(base, held, _)| base == &self.base_url && held == chat);
        if !cache_hit {
            let key = self.draft_key(chat);
            self.last_draft_key = Some((self.base_url.clone(), chat.clone(), key));
        }
        let key = self.last_draft_key.as_ref().map(|(_, _, k)| k.as_str()).unwrap_or_default();
        let before = self.pending_drafts.get(key).map(String::as_str)
            .or_else(|| self.settings.get(key).and_then(Value::as_str)).unwrap_or_default();
        if before == text {
            return;
        }
        let started = !text.is_empty() && before.is_empty();
        // What an agent writes here is an agent's, until nothing of it is left.
        // What a teammate gets is from whoever sends it.
        let agents_key = agents_key(key);
        let was = self.settings.get(&agents_key).is_some();
        let agents = !chat.is_teammate() && !text.is_empty() && (by_agent::acts() || was && keeps_some(before, text));
        if agents && !was {
            self.settings.set(&agents_key, true);
        } else if was && !agents {
            self.settings.remove(&agents_key);
        }
        if let Some(slot) = self.pending_drafts.get_mut(key) {
            slot.clear();
            slot.push_str(text);
        } else {
            self.pending_drafts.insert(key.to_owned(), text.to_owned());
        }
        if started && let ChatKey::Agent(session) = chat {
            self.wake_chat(session);
            self.warm_on_intent(session);
        }
        self.write_drafts_soon();
    }

    pub(crate) fn write_drafts_soon(&mut self) {
        self.draft_flush_deadline = Some(std::time::Instant::now() + DRAFT_FLUSH_DELAY);
        if !self.draft_flush_scheduled {
            self.draft_flush_scheduled = true;
            self.draft_flush_token += 1;
            self.after(DRAFT_FLUSH_DELAY, Message::DraftsDue(self.draft_flush_token));
        }
    }

    /// What was written to people of an organization and not sent, and in its
    /// texts and not saved. The person has left it.
    pub fn forget_drafts_of(&mut self, org: &OrgKey) {
        self.forget_drafts(clarp_core::settings::drafts_of(org));
    }

    /// What was written to somebody there and not sent, or without a name to
    /// anybody. The person may not read those chats any more.
    pub fn forget_messages_to(&mut self, org: &OrgKey, user: Option<&UserId>) {
        match user {
            Some(user) => {
                let gone = self.draft_key(&ChatKey::Teammate { org: org.clone(), user: user.clone() });
                self.forget_drafts(|key| key == gone);
            }
            None => self.forget_drafts(clarp_core::settings::message_drafts_of(org)),
        }
    }

    pub(crate) fn forget_drafts(&mut self, gone: impl Fn(&str) -> bool) {
        self.pending_drafts.retain(|key, _| !gone(key));
        self.settings.forget(gone);
    }

    pub(crate) fn drafts_due(&mut self, token: u64) {
        if token != self.draft_flush_token {
            return;
        }
        self.draft_flush_scheduled = false;
        if self.pending_drafts.is_empty() {
            self.draft_flush_deadline = None;
            return;
        }
        let now = std::time::Instant::now();
        if let Some(deadline) = self.draft_flush_deadline
            && deadline > now
        {
            self.draft_flush_scheduled = true;
            self.draft_flush_token += 1;
            self.after(deadline.saturating_duration_since(now), Message::DraftsDue(self.draft_flush_token));
            return;
        }
        self.draft_flush_deadline = None;
        self.flush_drafts();
    }

    pub fn flush_drafts(&mut self) {
        self.draft_flush_deadline = None;
        for (key, text) in std::mem::take(&mut self.pending_drafts) {
            if text.is_empty() {
                self.settings.remove(&key);
            } else {
                self.settings.set(&key, text);
            }
        }
    }

    pub fn attachments(&self, session: &Session) -> Vec<Value> {
        on_peer!(self.peer_ref(session), |engine, local| engine.attachments(local));
        if session.is_empty() {
            return Vec::new();
        }
        let mut attachments = self.settings.get(&self.attachments_key(session)).and_then(Value::as_array).cloned().unwrap_or_default();
        for row in &mut attachments {
            // Only a running upload finishes. One the app closed on, or whose
            // connection was replaced, never will.
            let id = row.get("id").and_then(Value::as_str).unwrap_or_default();
            if row["status"] == "uploading" && !self.pending_uploads.contains_key(&format!("composer-upload:{id}")) {
                row["status"] = json!("failed");
            }
        }
        attachments
    }

    /// The connection carrying them was replaced: they show as failed.
    pub(crate) fn fail_pending_uploads(&mut self) {
        for tag in self.pending_uploads.keys().cloned().collect::<Vec<_>>() {
            self.finish_upload(&tag, None);
        }
    }

    fn store_attachments(&mut self, session: &Session, attachments: Vec<Value>) {
        on_peer!(self.peer_mut(session), |engine, local| engine.store_attachments(local, attachments));
        if session.is_empty() {
            return;
        }
        let key = self.attachments_key(session);
        if attachments.is_empty() {
            self.settings.remove(&key);
        } else {
            self.settings.set(&key, Value::Array(attachments));
        }
        self.changes.push(Change::Composer(session.to_string()));
    }

    /// Every attachment has a path and finished uploading.
    pub fn can_send(&self, session: &Session) -> bool {
        clarp_core::attachments::can_send(&self.attachments(session))
    }

    pub fn uploading(&self) -> bool {
        !self.pending_uploads.is_empty()
    }

    /// The Host reads files where they are: auto-enabled for loopback Hosts
    /// (`127.0.0.1`, `localhost`, `::1`), or when `CLARP_SHARED_FILESYSTEM_HOST`
    /// or the per-Host manual override says so.
    pub fn shared_filesystem(&self) -> bool {
        let override_host = std::env::var("CLARP_SHARED_FILESYSTEM_HOST").unwrap_or_default();
        if !override_host.trim().is_empty() && clarp_core::settings::normalized_base_url(&override_host) == self.base_url {
            return true;
        }
        let default = clarp_core::settings::is_loopback_url(&self.base_url);
        self.settings.boolean(&clarp_core::settings::shared_filesystem_key(&self.base_url), default)
    }

    /// Trusts (or stops trusting) this Host with local paths.
    pub fn set_shared_filesystem(&mut self, shared: bool) {
        let key = clarp_core::settings::shared_filesystem_key(&self.base_url);
        self.settings.set(&key, shared);
        self.changes.push(Change::Preferences);
    }

    /// Reuse a primary Host upload without opening or transferring its bytes.
    pub fn attach_upload(&mut self, session: &Session, path: &str) -> Result<(), String> {
        if session.is_empty() || clarp_core::all_hosts::is_peer_session(session) {
            // i18n: Uploads and Recordings, attaching a file without a suitable chat open
            return Err(clarp_core::tr!("Select a chat on this computer first."));
        }
        let file = clarp_core::attachments::uploaded_file(path).ok_or("Invalid upload")?;
        let mut attachments = self.attachments(session);
        if !attachments.iter().any(|a| a["path"] == path) {
            attachments.push(json!({"id": uuid::Uuid::new_v4().to_string(), "name": file.filename,
                "path": path, "status": "ready", "content_type": clarp_core::attachments::content_type(file.filename, &[])}));
            self.store_attachments(session, attachments);
        }
        Ok(())
    }

    /// Attaches a local file to the chat's composer: referenced in place on
    /// a shared filesystem, else uploaded to `/upload`. Its id, or none for
    /// a file that cannot be attached.
    pub fn attach_file(&mut self, session: &Session, path: &std::path::Path) -> Option<String> {
        on_peer!(self.peer_mut(session), |engine, local| engine.attach_file(local, path));
        use std::io::{Read, Seek};
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let name = canonical.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut head = [0; 64];
        let opened = || -> std::io::Result<_> {
            let mut file = std::fs::File::open(&canonical)?;
            let size = file.metadata()?.len();
            let n = size.min(64) as usize;
            file.read_exact(&mut head[..n])?;
            file.rewind()?;
            Ok((file, size, n))
        };
        let valid = !session.is_empty() && canonical.is_file();
        let Some((file, size, n)) = valid.then(opened).and_then(Result::ok).filter(|(_, size, _)| *size > 0) else {
            // i18n: composer, error banner when attaching a file that cannot be read or is empty
            self.set_error(&tr!("Choose a readable, nonempty file"));
            return None;
        };
        let content_type = clarp_core::attachments::content_type(&name, &head[..n]);
        let id = uuid::Uuid::new_v4().to_string();
        let mut attachments = self.attachments(session);
        if self.shared_filesystem() {
            attachments.push(json!({"id": id, "path": canonical.to_string_lossy(), "name": name,
                                    "content_type": content_type, "local": true, "status": "ready"}));
            self.store_attachments(session, attachments);
            return Some(id);
        }
        let tag = format!("composer-upload:{id}");
        let pending = json!({"session": session.as_str(), "id": id, "name": name, "content_type": content_type,
                             "local_source": canonical.to_string_lossy(), "status": "uploading"});
        self.pending_uploads.insert(tag.clone(), pending.as_object().cloned().unwrap_or_default());
        attachments.push(pending);
        self.store_attachments(session, attachments);
        self.api.upload_file(&tag, clarp_net::Upload {
            file, size, name, content_type, session: session.to_string(), id: id.clone(),
            chunked: self.server_info_loaded && self.chunked_uploads,
        });
        Some(id)
    }

    /// Sends `text` with one attachment of `session`'s composer. What is
    /// written there, and whatever else is attached, stays. False, and
    /// nothing sent, unless that attachment is ready.
    pub fn send_with_attachment(&mut self, session: &Session, id: &str, text: &str) -> bool {
        let (sent, kept): (Vec<_>, Vec<_>) = self.attachments(session).into_iter().partition(|a| a["id"] == id);
        let Some(outbound) = clarp_core::attachments::outbound_text(text, &sent).filter(|_| !sent.is_empty()) else {
            return false;
        };
        self.store_attachments(session, kept);
        self.send_to(session, &outbound, false);
        true
    }

    pub fn remove_attachment(&mut self, session: &Session, id: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.remove_attachment(local, id));
        self.pending_uploads.retain(|_, pending| !(json::string(pending, "session") == *session && json::string(pending, "id") == id));
        let mut attachments = self.attachments(session);
        let before = attachments.len();
        attachments.retain(|a| a.get("id").and_then(Value::as_str) != Some(id));
        if attachments.len() != before {
            self.store_attachments(session, attachments);
        }
    }

    /// Sends the composer's text with its attachments' paths; false (and
    /// nothing sent) while an attachment is not ready or there is nothing
    /// to send. `queue_if_busy` (Ctrl+Enter) waits for the running turn.
    pub fn send_composer(&mut self, session: &Session, text: &str, queue_if_busy: bool) -> bool {
        self.send_composer_to(session, session, text, queue_if_busy)
    }

    /// Sends `session`'s composer (its text and attachments) to `target`'s
    /// chat: an @-mention of another agent (`/send` to its session).
    pub fn send_composer_to(&mut self, session: &Session, target: &Session, text: &str, queue_if_busy: bool) -> bool {
        self.send_composer_with_mode(session, target, text, queue_if_busy, None)
    }

    /// Sends the composer with the choice from Send's menu for this message.
    pub fn send_composer_with_mode(&mut self, session: &Session, target: &Session, text: &str, queue_if_busy: bool, mode: Option<clarp_core::send_while_working::Mode>) -> bool {
        let Some(outbound) = clarp_core::attachments::outbound_text(text, &self.attachments(session)) else {
            // i18n: composer, error banner on Send while attachments still upload
            self.set_error(&tr!("Wait for attachments to finish uploading or remove them"));
            return false;
        };
        if session.is_empty() || target.is_empty() || outbound.is_empty() {
            return false;
        }
        let host = |session| clarp_core::all_hosts::split(session).map(|(server, _)| server);
        if host(session) != host(target) && !self.attachments(session).is_empty() {
            // The files were uploaded to this chat's Host; an agent on
            // another one would get paths to files it cannot open.
            // i18n: file library, note when the open chat's agent runs on another computer than the files
            self.set_error(&tr!("Files need an agent on this computer."));
            return false;
        }
        // An agent's words stay an agent's, whoever presses Send.
        let agents = by_agent::acts() || self.draft_for_agent(session);
        self.set_draft(&ChatKey::Agent(session.clone()), "");
        self.store_attachments(session, Vec::new());
        self.changes.push(Change::Composer(session.to_string()));
        if let Some(mode) = mode {
            self.send_next_as(target, mode);
        }
        by_agent::acting(agents, || self.send_to(target, &outbound, queue_if_busy));
        true
    }

    /// Turns queued behind the running one.
    pub fn queue_count(&self, session: &str) -> i32 {
        self.roster().find(session).map_or(0, |a| a.queued_turn_count)
    }

    /// A Stop paused `session`'s queue (the snapshot's or `queue-updated`'s
    /// `queue_paused`).
    pub fn queue_paused(&self, session: &str) -> bool {
        self.roster().find(session).is_some_and(|a| a.queue_paused)
    }

    /// Said before the send, so an exhausted provider is not discovered
    /// through a failed reply.
    pub fn quota_notice(&self, session: &str) -> String {
        self.roster().find(session).map_or_else(String::new, |agent| {
            let label = self.session_tier_label(agent);
            agent.quota_notice_for(chrono::Utc::now(), label.as_deref(), self.session_tiers(session))
        })
    }

    /// An `/upload` answered (`object`) or failed (`None`).
    pub(crate) fn finish_upload(&mut self, tag: &str, object: Option<&Object>) -> bool {
        let Some(pending) = self.pending_uploads.remove(tag) else { return tag.starts_with("composer-upload:") };
        let (session, id) = (Session::new(&json::string(&pending, "session")), json::string(&pending, "id"));
        let server_path = object.map(|o| json::string(o, "path")).unwrap_or_default();
        let mut attachments = self.attachments(&session);
        let Some(slot) = attachments.iter_mut().find(|a| a.get("id").and_then(Value::as_str) == Some(id.as_str())) else {
            self.changes.push(Change::Composer(session.to_string()));
            return true;
        };
        if server_path.is_empty() {
            slot["status"] = json!("failed");
            self.store_attachments(&session, attachments);
            if object.is_some() {
                // i18n: composer, error banner: the computer's answer to an upload lacked the file's place
                self.set_error(&tr!("Upload completed without a file path"));
            }
            return true;
        }
        slot["path"] = json!(server_path);
        slot["status"] = json!("ready");
        if let Some(name) = object.map(|o| json::string(o, "name")).filter(|n| !n.is_empty()) {
            slot["name"] = json!(name);
        }
        self.store_attachments(&session, attachments);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    use clarp_core::settings::Settings;

    fn test_engine() -> Engine {
        Engine::new(
            Config {
                base_url: "http://127.0.0.1:9".into(),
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

    #[test]
    fn one_attachment_is_sent_without_the_rest_of_the_composer() {
        let mut engine = test_engine();
        let dir = std::env::temp_dir().join(format!("clarp-composer-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let attach = |engine: &mut Engine, name: &str| {
            std::fs::write(dir.join(name), "x").unwrap();
            engine.attach_file(&Session::new("rachel"), &dir.join(name)).unwrap()
        };
        engine.set_shared_filesystem(true);
        engine.set_draft(&ChatKey::Agent(Session::new("rachel")), "half a thought");
        attach(&mut engine, "mine.txt");
        let shot = attach(&mut engine, "shot.png");
        assert!(engine.attach_file(&Session::new("rachel"), &dir.join("missing")).is_none());
        assert!(!engine.send_with_attachment(&Session::new("rachel"), "other", "look"));
        assert!(engine.send_with_attachment(&Session::new("rachel"), &shot, "look"));
        assert_eq!(engine.draft(&ChatKey::Agent(Session::new("rachel"))), "half a thought");
        let left: Vec<_> = engine.attachments(&Session::new("rachel")).iter().map(|a| a["name"].clone()).collect();
        assert_eq!(left, ["mine.txt"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn files_uploaded_to_one_host_are_not_sent_to_an_agent_on_another() {
        let mut engine = test_engine();
        let file = std::env::temp_dir().join(format!("clarp-files-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&file, "x").unwrap();
        engine.set_shared_filesystem(true);
        engine.set_draft(&ChatKey::Agent(Session::new("rachel")), "@Bella look at this");
        engine.attach_file(&Session::new("rachel"), &file).unwrap();
        assert!(!engine.send_composer_to(&Session::new("rachel"), &Session::new("@peer/bella"), "@Bella look at this", false));
        assert!(!engine.error().is_empty());
        assert_eq!(engine.draft(&ChatKey::Agent(Session::new("rachel"))), "@Bella look at this", "nothing is lost");
        assert_eq!(engine.attachments(&Session::new("rachel")).len(), 1);
        assert!(engine.send_composer_to(&Session::new("rachel"), &Session::new("bella"), "@Bella look at this", false), "on the same Host it goes");
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn rapid_draft_edits_coalesce_into_single_flush_timer() {
        let mut engine = test_engine();
        let mut text = String::new();
        for ch in "hello world from wave four".chars() {
            text.push(ch);
            engine.set_draft(&ChatKey::Agent(Session::new("rachel")), &text);
        }
        assert_eq!(engine.draft(&ChatKey::Agent(Session::new("rachel"))), text);
        assert_eq!(engine.draft_flush_token, 1, "rapid edits must reuse one active flush timer");
        assert!(engine.draft_flush_scheduled);
        // Duplicate call with identical text is a no-op.
        engine.set_draft(&ChatKey::Agent(Session::new("rachel")), &text);
        assert_eq!(engine.draft_flush_token, 1);

        engine.flush_drafts();
        assert!(engine.pending_drafts.is_empty());
        assert_eq!(engine.draft(&ChatKey::Agent(Session::new("rachel"))), text);
    }

    /// The same ID in another organization is another person.
    #[test]
    fn drafts_go_with_the_organization_whether_they_were_saved_or_not() {
        use clarp_core::{chat_key::UserId, org_client::OrgKey};
        let mut engine = test_engine();
        let (alpha, beta) = (OrgKey::new("org-alpha", "http://127.0.0.1:0"), OrgKey::new("org-beta", "http://127.0.0.1:0"));
        let to = |org: &OrgKey, user: &str| ChatKey::Teammate { org: org.clone(), user: UserId::new(user).unwrap() };
        let agent = ChatKey::Agent(Session::new("rachel"));
        engine.set_draft(&to(&alpha, "bob"), "saved");
        engine.flush_drafts();
        engine.set_draft(&to(&alpha, "carol"), "just typed");
        engine.set_draft(&to(&beta, "bob"), "stays");
        engine.set_draft(&agent, "stays too");
        engine.forget_drafts_of(&alpha);
        for chat in [to(&alpha, "bob"), to(&alpha, "carol")] {
            assert_eq!(engine.draft(&chat), "");
        }
        engine.flush_drafts();
        assert_eq!((engine.draft(&to(&beta, "bob")).as_str(), engine.draft(&agent).as_str()), ("stays", "stays too"));
        engine.set_draft(&to(&alpha, "carol"), "again");
        assert_eq!(engine.draft(&to(&alpha, "carol")), "again");
        // One chat is closed to the person, and then all of them.
        engine.set_draft(&to(&alpha, "bob"), "to bob");
        engine.forget_messages_to(&alpha, UserId::new("bob").as_ref());
        assert_eq!((engine.draft(&to(&alpha, "bob")).as_str(), engine.draft(&to(&alpha, "carol")).as_str()), ("", "again"));
        engine.forget_messages_to(&alpha, None);
        assert_eq!((engine.draft(&to(&alpha, "carol")).as_str(), engine.draft(&to(&beta, "bob")).as_str()), ("", "stays"));
    }

    /// They may use the same computer one after the other.
    #[test]
    fn a_draft_is_there_for_whoever_wrote_it() {
        use clarp_core::org_client::{OrgAuthSession, OrgConnections, OrgUserProfile};
        const ADDRESS: &str = "https://alpha.example.test";
        let mut engine = test_engine();
        let mut orgs = OrgConnections::default();
        let mut signs_in = |engine: &mut Engine, user: &str| {
            let session = OrgAuthSession {
                user: OrgUserProfile { id: user.into(), ..Default::default() },
                device_id: "dev_desktop".into(),
                access_token: "access".into(),
                refresh_token: "refresh".into(),
            };
            orgs.sign_in(ADDRESS, "org-alpha", "Alpha", &session, engine.settings_mut());
        };
        let bob = ChatKey::Teammate { org: OrgKey::new("org-alpha", ADDRESS), user: UserId::new("bob").unwrap() };
        signs_in(&mut engine, "alice");
        engine.set_draft(&bob, "from alice");
        signs_in(&mut engine, "carol");
        assert_eq!(engine.draft(&bob), "", "nobody reads what somebody else did not send");
        engine.set_draft(&bob, "from carol");
        engine.flush_drafts();
        signs_in(&mut engine, "alice");
        assert_eq!(engine.draft(&bob), "from alice");
    }
}
