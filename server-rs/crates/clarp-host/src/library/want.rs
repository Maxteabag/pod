//! What is asked of one agent's artifacts, and what came of it.

use std::borrow::Cow;

use clarp_actor::Outputs;
use clarp_kernel::artifacts::browser_handoffs;
use clarp_kernel::artifacts::decisions::Ask;
use clarp_kernel::artifacts::forms::{Sent, Submission};
use clarp_kernel::artifacts::history::Author;
use clarp_kernel::artifacts::render_spec::{J, Publish};
use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::shared::{Linked, Side};
use clarp_kernel::artifacts::{Artifact, New, Refused};
use clarp_kernel::goals::GoalBook;
use serde_json::Value;

use super::{DecisionGuard, StoryGuard};
use crate::fleet::AgentRecord;
use crate::render_spec;

/// Who makes a change, and what is known of it: beside what the change says, never in it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Edit {
    pub by: Author,
    /// The revision its maker read. The change is refused where the artifact has another now.
    pub expected: Option<u64>,
    /// It is a version its maker publishes, and not a state that moves on: the live data of a
    /// native layout counts too.
    pub published: bool,
}

impl Edit {
    pub fn by(by: Author) -> Self {
        Self {
            by,
            ..Self::default()
        }
    }
}

/// What is asked of one agent's artifacts.
#[derive(Debug, Clone, PartialEq)]
pub enum Want {
    Story(New, StoryGuard, Author),
    Create {
        new: New,
        by: Author,
        /// Another agent has an artifact with the id this one is to get.
        taken_elsewhere: bool,
        /// And has not thrown it away.
        live_elsewhere: bool,
    },
    /// The live browser an agent handed to its user is over ([`crate::browser_handoff`]).
    EndHandoff {
        artifact_id: String,
        handoff_id: String,
        end: browser_handoffs::End,
        /// The agent that cancelled it (`agent:<session>`); `None` where the user did.
        cancelled_by: Option<String>,
        title: String,
        /// The card's agent is the one whose browser it is, and is told.
        tells: bool,
    },
    Place {
        artifact_id: String,
        change: clarp_kernel::artifacts::memberships::Placement,
        expected: Option<u64>,
    },
    Update {
        artifact_id: String,
        data: Value,
        edit: Edit,
    },
    /// An earlier revision brought back, as a new one.
    Restore {
        artifact_id: String,
        revision: u64,
        edit: Edit,
    },
    /// Fence a local action against the data its user saw. The program runs
    /// outside the actor after this acceptance, with that exact snapshot.
    CheckNativeAction {
        artifact_id: String,
        revision: u64,
    },
    /// A request to the user.
    Request(Box<Ask>, Option<DecisionGuard>),
    GoalQuestion(Box<Ask>),
    /// Internal only. The actor rejects a concurrent answer or replacement.
    ReviseQuestion {
        decision_id: String,
        expected_revision: i64,
        ask: Box<Ask>,
    },
    Resolve {
        through_app: bool,
        decision_id: String,
        expected_revision: i64,
        choice: Option<Value>,
        answer: Option<Value>,
        on_behalf_session: Option<String>,
        chat_reply: Option<super::decision_routes::Quotation>,
        /// The sessions the owner lets answer in his place.
        designated: Vec<String>,
        /// The session of the turn that asks, where it is one; empty otherwise.
        verified: String,
        /// An agent has the session that answers in the user's place.
        known: bool,
        /// The app asks for the agent's reply to the answer to be spoken.
        synthesize_audio: bool,
        /// How long the answer is held from the agent, for its user to take it back.
        hold_ms: i64,
    },
    /// The user takes their answer back while the agent does not have it yet.
    Undo {
        decision_id: String,
        expected_revision: i64,
    },
    /// The user takes answers they sent to a form back while its agent has not started on
    /// them.
    TakeBack {
        artifact_id: String,
        submission_id: String,
    },
    Dismiss {
        decision_id: String,
        expected_revision: i64,
    },
    Snooze {
        decision_id: String,
        until: Option<i64>,
        expected_revision: Option<i64>,
    },
    Withdraw {
        decision_id: String,
        session: String,
    },
    Archive {
        artifact_id: String,
        archived: bool,
        expected_updated_at: i64,
    },
    Discard {
        artifact_id: String,
        expected_updated_at: i64,
    },
    /// The links that lead to it are these now ([`crate::share_links`]).
    Links {
        artifact_id: String,
        links: Option<clarp_kernel::artifacts::OpenLinks>,
    },
    Pin {
        artifact_id: String,
        pinned: bool,
    },
    /// What became of an artifact in the organization it is shared with ([`crate::org`]), with
    /// the pages that came along.
    Linked {
        artifact_id: String,
        linked: Box<Linked>,
        texts: Vec<(Page, String)>,
    },
    /// A user's answers to a form. `by_a_tool`: an agent's tool sent them.
    Submit {
        artifact_id: String,
        sent: Box<Sent>,
        by_a_tool: bool,
    },
    /// A render spec published, or published again as its next revision.
    SpecPublish(Box<Publish>, Author),
    /// A user's answers to a render spec, read as the Python Host reads them. `elsewhere`
    /// is a submission under the same id in another agent's book, with its artifact's id.
    SpecSubmit {
        artifact_id: String,
        data: Box<J>,
        elsewhere: Option<Box<(String, Submission)>>,
        capable: render_spec::Access,
        /// How long the answers are held from the agent, for their user to take them back.
        hold_ms: i64,
        /// An agent's tool sent them, and not the form's user.
        by_a_tool: bool,
    },
}

/// What was done: the artifact, whether anything changed, and whether how a request ended still
/// waits to be told to its agent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Done {
    /// The artifact as it is kept.
    pub artifact: Value,
    /// As its owner is shown it, where others in an organization had a part in it.
    pub shown: Option<Value>,
    /// As agents read it, where it asks its owner something in the Host's own words.
    pub told: Option<Value>,
    pub changed: bool,
    pub delivery_pending: bool,
    /// What the one who sent answers to a form is answered.
    pub receipt: Option<Value>,
}

impl Done {
    /// How an artifact was left, and nothing that was done yet.
    pub(super) fn of(
        artifact: &Artifact,
        record: &AgentRecord,
        goals: &GoalBook,
        now: i64,
    ) -> Self {
        let row = |artifact: &Artifact| artifact.public(&record.persona, goals, now);
        let read = |side: Side| match artifact.for_side(side) {
            Cow::Owned(read) => Some(row(&read)),
            Cow::Borrowed(_) => None,
        };
        Self {
            artifact: row(artifact),
            shown: read(Side::Owner),
            told: read(Side::Agent),
            ..Self::default()
        }
    }

    /// The artifact as this one may read it.
    pub(crate) fn row(self, side: Side) -> Value {
        let read = match side {
            Side::Owner => self.shown,
            Side::Agent | Side::Narrator => self.told,
        };
        read.unwrap_or(self.artifact)
    }
}

/// What carrying something out comes to, for the agent's thread: the answer, and what the
/// actor decided beside it.
pub struct Carried {
    pub said: Result<Done, Refused>,
    pub outs: Vec<Outputs>,
    /// The message an undo took out of the agent's queue, for those who watch the queue.
    pub taken_back: Option<clarp_actor::Waiting>,
}
