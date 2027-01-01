//! The connected Host's Accounts page. No enrollment state is carried to
//! another connection and the transport never logs a sign-in challenge.
use crate::{Change, Engine, Message};
use clarp_core::json::Object;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Default)]
pub struct AccountsPage {
    pub offered: bool,
    pub add: bool,
    pub claude: bool,
    pub auth: Value,
    pub desk: Value,
    pub challenge: Value,
    pub notice: String,
    pub provider: String,
    pub busy: bool,
    ticket: String,
    request: String,
}

impl Engine {
    pub fn accounts_page(&self) -> &AccountsPage {
        &self.accounts_page
    }

    pub(crate) fn note_accounts(&mut self, info: &Object) {
        let has = |name| clarp_core::host_mode::has_server_info_feature(info, name);
        let p = &mut self.accounts_page;
        p.add = has("hotseat_enrollment");
        p.claude = has("hotseat_claude_enrollment");
        p.offered = p.add || has("hotseat_desk");
    }

    pub fn account_action(&mut self, action: &str, provider: &str, alias: &str, value: &str) {
        let page = &mut self.accounts_page;
        if !page.offered || page.busy && action != "cancel" {
            return;
        }
        let tag = format!("accounts:{action}:{}", uuid::Uuid::new_v4());
        let timeout = Duration::from_secs(65);
        match action {
            "refresh" => {
                if !page.ticket.is_empty() {
                    return;
                }
                page.notice.clear();
                self.api.get(&tag, "/backend-auth", &[("harnesses", "all")]);
            }
            "desk" | "stored" => self.api.get_fresh_with_timeout(
                &tag,
                if action == "desk" {
                    "/hotseat/desk?refresh=1"
                } else {
                    "/hotseat/desk"
                },
                timeout,
            ),
            "enable" if page.desk["switching"]["can_enable"] == true => {
                self.api
                    .post_json(&tag, "/hotseat/switching", json!({"enabled":true}), None);
            }
            "switch" | "rename"
                if page.desk["accounts"].as_array().is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r["provider"] == provider && r["alias"] == alias && r["saved"] == true
                    })
                }) =>
            {
                if action == "switch" && page.desk["switching"]["enabled"] == true {
                    self.api.post_json(
                        &tag,
                        "/hotseat/switch",
                        json!({"provider":provider,"alias":alias}),
                        Some(timeout),
                    );
                } else if action == "rename" && page.add {
                    self.api.post_json(
                        &tag,
                        "/hotseat/accounts",
                        json!({"provider":provider,"alias":alias,"action":"rename","name":value}),
                        None,
                    );
                } else {
                    return;
                }
            }
            "start" | "poll" | "code" | "cancel" if page.add => {
                if action == "start" {
                    if !page.ticket.is_empty()
                        || !(provider == "codex" || provider == "claude" && page.claude)
                    {
                        return;
                    }
                    page.ticket = uuid::Uuid::new_v4().to_string();
                    page.provider = provider.into();
                    page.notice.clear();
                } else if page.ticket.is_empty() {
                    return;
                }
                self.api.post_json(
                    &tag,
                    "/hotseat/accounts",
                    json!({"action":action,"provider":page.provider,"id":page.ticket,"code":value}),
                    None,
                );
            }
            _ => return,
        }
        page.busy = true;
        page.request = tag;
        self.changes.push(Change::Provider);
    }

    pub(crate) fn account_poll(&mut self, ticket: String) {
        if ticket == self.accounts_page.ticket {
            self.account_action("poll", "", "", "");
        }
    }

    pub(crate) fn accounts_reply(&mut self, tag: &str, answer: Option<&Object>) -> bool {
        if !tag.starts_with("accounts:") {
            return false;
        }
        let page = &mut self.accounts_page;
        if tag != page.request {
            return true;
        }
        page.busy = false;
        page.request.clear();
        self.changes.push(Change::Provider);
        let Some(data) = answer else {
            page.notice = "Couldn’t confirm the request. Refresh Accounts to check.".into();
            page.challenge = Value::Null;
            page.ticket.clear();
            page.provider.clear();
            return true;
        };
        let body = Value::Object(data.clone());
        match tag.split(':').nth(1).unwrap_or_default() {
            "refresh" => {
                page.auth = body;
                self.account_action("desk", "", "", "");
            }
            "desk" | "stored" => page.desk = body,
            "enable" | "rename" | "switch" => {
                page.notice = if body["pending"] == true {
                    "Switch in progress. Refresh to check.".into()
                } else {
                    String::new()
                };
                self.account_action("stored", "", "", "");
            }
            _ if body["status"] == "running" || body["status"] == "saving" => {
                page.challenge = body;
                let ticket = page.ticket.clone();
                self.after(Duration::from_secs(1), Message::AccountPoll(ticket));
            }
            _ => {
                page.ticket.clear();
                page.provider.clear();
                page.challenge = Value::Null;
                page.notice = body["message"].as_str().unwrap_or_default().into();
                if body["status"] == "saved" {
                    self.account_action("desk", "", "", "");
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enrollment_does_not_follow_a_reconnection_or_start_a_switch() {
        let mut engine = crate::connection::forget_order::idle_engine("https://synthetic.invalid");
        engine.note_accounts(
            &serde_json::from_value(json!({"capabilities":{"features":["hotseat_enrollment"]}}))
                .unwrap(),
        );
        engine.account_action("start", "claude", "", "");
        assert!(!engine.accounts_page.busy);
        engine.account_action("start", "codex", "", "");
        let tag = engine.accounts_page.request.clone();
        assert!(tag.starts_with("accounts:start:"));
        let response =
            serde_json::from_value(json!({"status":"running","user_code":"TEST-12345"})).unwrap();
        assert!(engine.accounts_reply(&tag, Some(&response)));
        assert_eq!(engine.accounts_page.challenge["user_code"], "TEST-12345");
        engine.settle_unanswered();
        engine.accounts_reply(&tag, Some(&response));
        assert!(engine.accounts_page.challenge.is_null());
        assert!(engine.accounts_page.ticket.is_empty());
    }
}
