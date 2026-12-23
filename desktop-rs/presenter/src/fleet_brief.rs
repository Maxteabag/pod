//! Front desk summary from the existing snapshot and attention feed. A
//! notification, unread mark or busy parent is never evidence of a decision.
use clarp_core::availability::State;
use clarp_core::notify_events::Incoming;
use clarp_core::protocol::{Agent, display_name};
use clarp_core::roster::Roster;
use clarp_core::tr;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// i18n-screen: chat list
pub const DECISIONS_ONLY: &str = "sidebar/decisionPopupsOnly";

pub fn decision_popup(incoming: &Incoming) -> bool {
    incoming.event == "answered"
        || incoming.event == "call"
        || (incoming.event == "needs_you" && !incoming.decision_id.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    Stalled,
    Limited,
    Near,
}

impl Watch {
    pub fn label(self) -> String {
        match self {
            // i18n: chat list, a turn has stopped responding
            Self::Stalled => tr!("Stalled"),
            // i18n: chat list, provider has no remaining quota
            Self::Limited => tr!("Quota reached"),
            // i18n: chat list, provider warns the limit is close
            Self::Near => tr!("Quota low"),
        }
    }
}

#[derive(Default)]
pub struct Brief<'a> {
    pub working: usize,
    pub helpers: usize,
    pub unread: usize,
    pub queued: usize,
    pub decisions: usize,
    pub ask: HashSet<&'a str>,
    pub watch: HashMap<&'a str, Watch>,
    pub offline: usize,
}

fn watch(agent: &Agent) -> Option<Watch> {
    let state = agent.availability.as_ref().map(|a| &a.state);
    if state == Some(&State::UsageLimit) || !agent.backend_quota.is_empty() {
        Some(Watch::Limited)
    } else if state == Some(&State::Unresponsive)
        || clarp_core::stall::stop_offered(agent).is_some()
    {
        Some(Watch::Stalled)
    } else if !agent.quota_near.is_empty() {
        Some(Watch::Near)
    } else {
        None
    }
}

impl<'a> Brief<'a> {
    pub fn read(roster: &'a Roster, items: &'a [Value]) -> Self {
        let mut brief = Self::default();
        let mut seen = HashSet::new();
        let now = chrono::Utc::now().timestamp_millis();
        for item in items {
            let session = item["session"].as_str().unwrap_or("");
            let decision = item["decision_id"].as_str().unwrap_or("");
            if session.is_empty()
                || decision.is_empty()
                || item["status"].as_str().is_some_and(|s| s != "pending")
                || !item["archived_at"].is_null()
                || item["expires_at"]
                    .as_i64()
                    .is_some_and(|expiry| expiry > 0 && expiry <= now)
                || !seen.insert((session, decision))
            {
                continue;
            }
            brief.ask.insert(session);
            brief.decisions += 1;
        }
        for agent in roster.agents() {
            if agent.janitor || agent.archived || !agent.moved_to.is_empty() {
                continue;
            }
            brief.unread += usize::from(agent.unread);
            if !roster.transport_available() || agent.latest_state == "offline" {
                brief.offline += 1;
                continue;
            }
            if agent.busy {
                brief.working += 1;
                brief.helpers += usize::from(agent.is_helper());
            }
            brief.queued += agent.queued_turn_count.max(0) as usize;
            if let Some(issue) = watch(agent) {
                brief.watch.insert(&agent.session, issue);
            }
        }
        brief
    }

    /// One line above the chats while agents work; nothing while they rest.
    pub fn status(&self) -> String {
        if self.working == 0 {
            return String::new();
        }
        // i18n: chat list, line above the chats while agents work; {n} is how many, helpers included
        tr!("{n} agent working" | "{n} agents working" % self.working as i64)
    }

    /// A user-requested copy. Leave conversation text and workspace paths out.
    pub fn copy_text(&self, roster: &Roster, timestamp: &str, stale: bool) -> String {
        // i18n: heading of a copied fleet summary with a local timestamp
        let mut lines = vec![tr!("Front desk, {}", timestamp)];
        // i18n: copied brief, the working agents (helpers included), the helpers among them and the unread chats
        lines.push(tr!(
            "Total active {0}, helpers {1}, unread {2}",
            self.working,
            self.helpers,
            self.unread
        ));
        // i18n: decisions counted by card and messages by queued item
        lines.push(tr!(
            "Decisions {0}, queued {1}, offline {2}",
            self.decisions,
            self.queued,
            self.offline
        ));
        if stale || self.offline > 0 {
            // i18n: copied brief warning
            lines.push(tr!("Some information may be out of date."));
        }
        for row in roster.agents() {
            let session = row.session.as_str();
            let asks = self.ask.contains(session);
            let issue = self.watch.get(session);
            if !asks && issue.is_none() {
                continue;
            }
            let name = display_name(row)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let mut facts = Vec::new();
            if asks {
                // i18n: agent needs an answer on a pending card
                facts.push(tr!("Decision pending"));
            }
            if let Some(issue) = issue {
                facts.push(issue.label());
            }
            lines.push(format!(
                "• {name} ({session}), {}",
                facts.join(clarp_core::text::list_comma())
            ));
        }
        lines.join("\n")
    }
}
