//! What an agent's row says besides what the agent's own record and view decide.
//!
//! A row is made from three things: the member's record, its view, and a [`RowAround`]. The row's
//! maker (`agent_row_from`) is handed nothing else, so a row whose record and view are the same
//! and whose `RowAround` is equal is the same row, and need not be made again ([`super::kept`]).
//! Whatever a row comes to read of the Host belongs here.

use super::super::*;
use super::{AgentRowContext, Family, default_model_for_backend};
use crate::availability::Availability;
use crate::proactive::Track;
use clarp_kernel::hidden_coordination::Visibility;
use clarp_kernel::voice_profile::Spoken;

#[derive(Clone, PartialEq)]
pub(super) struct RowAround {
    pub(super) focused: bool,
    pub(super) visibility: Visibility,
    pub(super) coordination_choice: Option<Visibility>,
    /// The agent whose message it works on, by id and by the name it has now.
    pub(super) works_with: Option<(String, String)>,
    pub(super) family: Option<Arc<Family>>,
    /// A helper works below it, at any depth.
    pub(super) works_below: bool,
    pub(super) pictures: Pictures,
    /// The making of its picture, while that is under way.
    pub(super) picture_status: Option<String>,
    pub(super) mcp_mode: &'static str,
    pub(super) model_label: Option<String>,
    /// The window Codex is configured with, for an agent on Codex.
    pub(super) codex_window: Option<u64>,
    pub(super) backend_quota: Option<Value>,
    pub(super) account_quota: Option<Arc<Value>>,
    pub(super) conversation_fork: bool,
    /// `None`: it is put away.
    pub(super) schedules: Option<crate::schedules::Shown>,
    pub(super) choices: Choices,
    pub(super) cursor: Option<Cursor>,
    pub(super) snoozed_until: Option<i64>,
    pub(super) decisions: Arc<Decisions>,
    /// Whether it can answer now. `None`: it is put away.
    pub(super) availability: Option<Availability>,
    pub(super) transit: Option<Value>,
    pub(super) call: Call,
    /// How it sounds and is heard, and how many others sound the same.
    pub(super) voice: Option<(Arc<Spoken>, usize)>,
}

/// Where its pictures are fetched.
#[derive(Clone, PartialEq)]
pub(super) struct Pictures {
    pub(super) avatar_url: Arc<str>,
    pub(super) model_avatar_url: Arc<str>,
}

impl Pictures {
    fn of(record: &AgentRecord, backend: &str, context: &AgentRowContext<'_>) -> Self {
        if let Some(digest) = record.avatar.as_deref() {
            let version = clarp_kernel::personas::version(digest);
            let own = clarp_kernel::portraits::address(
                crate::personas::OF_AGENTS,
                &record.agent_id,
                version,
            );
            return Self {
                avatar_url: own.into(),
                model_avatar_url: "".into(),
            };
        }
        let faces = context.faces;
        let default = default_model_for_backend(context.owners, backend);
        let avatar_url = if record.avatar_symbol.is_empty() {
            faces.of(&record.persona, record.robot.as_deref(), backend)
        } else {
            String::new()
        };
        Self {
            avatar_url: avatar_url.into(),
            model_avatar_url: faces
                .on_model(&record.persona, backend, &record.model, &default)
                .into(),
        }
    }

    /// A janitor is shown with the picture of its job.
    pub(super) fn of_janitor(job: &str, context: &AgentRowContext<'_>) -> Self {
        let portrait = clarp_kernel::janitors::portrait(job);
        Self {
            avatar_url: context.faces.janitor(portrait).into(),
            model_avatar_url: "".into(),
        }
    }
}

/// What the owner chose for the one agent, in the settings.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Choices {
    pub(super) chat_view: clarp_kernel::chat_view::View,
    pub(super) second_thought: &'static str,
    pub(super) lingering: &'static str,
}

impl Choices {
    fn of(directory: &Directory, agent_id: &str) -> Self {
        let word = |track| crate::proactive::choice(directory, track, agent_id).word();
        Self {
            chat_view: crate::chat_view::preference(directory, agent_id),
            second_thought: word(Track::SecondThought),
            lingering: word(Track::Lingering),
        }
    }
}

/// How far its chat was read.
#[derive(Clone, PartialEq)]
pub(super) struct Cursor {
    pub(super) at: clarp_push::ChatCursor,
    pub(super) message_id: Option<String>,
    pub(super) message_revision: Option<u64>,
}

/// The decisions of its that wait for the user, and until when they are these if its view stays
/// what it is.
pub(super) struct Decisions {
    pub(super) waiting: Vec<String>,
    pub(super) since_ms: i64,
    pub(super) until_ms: Option<i64>,
}

/// A row says which they are, not when that was looked at.
impl PartialEq for Decisions {
    fn eq(&self, other: &Self) -> bool {
        self.waiting == other.waiting
    }
}

impl Decisions {
    fn of(view: &crate::agent::View, now_ms: i64) -> Self {
        let artifacts = &view.books.artifacts;
        Self {
            waiting: artifacts.pending_decision_ids(now_ms),
            since_ms: now_ms,
            until_ms: artifacts.next_attention_deadline(now_ms),
        }
    }

    fn stand(&self, now_ms: i64) -> bool {
        now_ms >= self.since_ms && self.until_ms.is_none_or(|until| now_ms < until)
    }
}

/// Whether it can be called live, and how a call to it is made.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Call {
    pub(super) live_available: bool,
    pub(super) mode: &'static str,
}

impl Call {
    pub(super) const CLASSIC: Self = Self {
        live_available: false,
        mode: "classic",
    };
}

/// What was worked out for a member's row before, and which of the sources it was worked out
/// from are still what they were. Its record is the same one.
pub(super) struct Before<'a> {
    pub(super) around: &'a RowAround,
    pub(super) view_stands: bool,
    pub(super) settings_stand: bool,
    pub(super) pictures_stand: bool,
}

impl RowAround {
    pub(super) fn of(
        member: &Member,
        view: &crate::agent::View,
        context: &AgentRowContext<'_>,
        call: Call,
        before: Option<&Before<'_>>,
    ) -> Self {
        let AgentRowContext {
            directory,
            families,
            quota,
            at,
            ..
        } = *context;
        let record = &member.record;
        let id = record.agent_id.as_str();
        let active = record.archived_at_ms.is_none();
        let (visibility, choice) = crate::hidden_coordination::visibility(directory, id);
        let sender = view.working.as_ref().filter(|_| active);
        let works_with = sender.and_then(wire::WorkingWith::sender).and_then(|of| {
            let known = directory.named(of.0)?;
            Some((of.0.to_owned(), known.record.persona.clone()))
        });
        let model = if record.model.is_empty() {
            view.status.answered_by.as_deref().unwrap_or_default()
        } else {
            &record.model
        };
        let mcp_mode = crate::mcp::effective_mode(
            context.mcp_strict,
            record.claude_allow_user_mcp,
            context.governed.mcp_active(record),
            record.is_janitor,
        );
        let choices = before.filter(|before| before.settings_stand);
        let pictures = before.filter(|before| before.pictures_stand);
        let metered = active
            .then(|| quota.account_quota_ref(view.backend))
            .flatten();
        let known = before.and_then(|before| before.around.account_quota.as_ref());
        let decisions =
            before.filter(|before| before.view_stands && before.around.decisions.stand(at.now_ms));
        Self {
            focused: directory.focus.as_deref() == Some(id),
            visibility: choice.unwrap_or(visibility),
            coordination_choice: choice,
            works_with,
            family: families.made_by(id).cloned(),
            works_below: families.above.lifts(id),
            pictures: match pictures {
                Some(before) => before.around.pictures.clone(),
                None => Pictures::of(record, view.backend, context),
            },
            picture_status: None,
            mcp_mode: mcp_mode.as_str(),
            model_label: context.governed.model_label(record, view.backend, model),
            codex_window: context.codex_window.filter(|_| record.backend == "codex"),
            backend_quota: active
                .then(|| quota.of(view.backend, &record.model))
                .filter(|value| !value.is_null()),
            account_quota: metered.map(|now| match known {
                Some(known) if **known == *now => known.clone(),
                _ => Arc::new(now.clone()),
            }),
            conversation_fork: active && context.forks.allows(&record.backend, id, &record.session),
            schedules: active.then(|| context.schedules.of(id)),
            choices: match choices {
                Some(before) => before.around.choices,
                None => Choices::of(directory, id),
            },
            cursor: directory.cursors.get(id).map(|row| Cursor {
                at: row.cursor,
                message_id: row.source(),
                message_revision: row.source_revision(),
            }),
            snoozed_until: record.active_snoozed_until(at.now_ms),
            decisions: match decisions {
                Some(before) => before.around.decisions.clone(),
                None => Arc::new(Decisions::of(view, at.now_ms)),
            },
            availability: active.then(|| crate::availability::of_member_typed(member, view, at)),
            transit: active
                .then(|| crate::agent_transit::running_of(id))
                .filter(|value| !value.is_null()),
            call,
            voice: None,
        }
    }
}
