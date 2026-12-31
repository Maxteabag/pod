//! What a turn is about, as its subscription remembers it, and that the agent was shown it.

use clarp_org::follow::{By, Wakes};

use super::{Following, KIND, Subscription, change};
use crate::agent::Unavailable;
use crate::edge::App;

/// What a turn is about, as its subscription remembers it.
pub(super) enum What {
    Artifact {
        id: String,
        revision: u64,
        /// Who made which revision since the agent was shown it.
        made: Vec<(u64, By)>,
    },
    Call {
        id: String,
        artifact_id: String,
        revision: u64,
    },
}

impl What {
    pub(super) fn wakes(&self, memory: &mut Following, max_hops: u64) -> Wakes {
        match self {
            Self::Artifact { id, made, .. } => memory.counts(id, made, max_hops),
            Self::Call { .. } => Wakes::Yes,
        }
    }

    /// It is not looked at any more, and the agent was not shown it.
    pub(super) fn is_past(&self, memory: &mut Following, max_hops: u64) {
        self.wakes(memory, max_hops);
        match self {
            Self::Artifact { id, revision, .. } => memory.is_past(id, *revision),
            Self::Call { id, .. } => memory.is_past_call(id),
        }
    }

    /// The agent was shown it. What people said to each other is a person's doing.
    fn is_shown(&self, memory: &mut Following, max_hops: u64) {
        self.wakes(memory, max_hops);
        match self {
            Self::Artifact { id, revision, .. } => memory.saw(id, *revision),
            Self::Call {
                id,
                artifact_id,
                revision,
            } => {
                memory.a_person_acted();
                memory.is_past_call(id);
                memory.saw(artifact_id, *revision);
            }
        }
    }
}

/// What an agent is shown, and whether that is written down: once, and before anything goes out
/// for it, so that a Host that ends in between does not do it again.
pub(in crate::org) struct Shown<'a> {
    app: &'a App,
    /// The subscription that it is shown for.
    of: &'a str,
    /// How often agents may have it woken in turns.
    max_hops: u64,
    what: What,
    kept: Option<Kept>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// With so many changes in a row by agents, this one among them.
    Shown(u64),
    /// The turn came to nothing.
    Past,
    /// It is not followed any more.
    Gone,
}

impl<'a> Shown<'a> {
    pub(super) fn new(app: &'a App, of: &'a str, max_hops: u64, what: What) -> Self {
        Self {
            app,
            of,
            max_hops,
            what,
            kept: None,
        }
    }

    /// Writes it down where it was not. `None`: the agent does not follow it any more.
    pub(super) async fn keeps(&mut self) -> Result<Option<u64>, Unavailable> {
        let kept = match self.kept {
            Some(kept) => kept,
            None => {
                let (what, max_hops) = (&self.what, self.max_hops);
                let shown = |of: &mut Subscription| {
                    what.is_shown(&mut of.memory, max_hops);
                    of.memory.hops()
                };
                let hops = change(self.app, self.of, shown).await?;
                hops.map_or(Kept::Gone, Kept::Shown)
            }
        };
        self.kept = Some(kept);
        Ok(match kept {
            Kept::Shown(hops) => Some(hops),
            Kept::Past => Some(0),
            Kept::Gone => None,
        })
    }

    /// Whether what goes out for it may go out.
    pub(in crate::org) async fn is_kept(&mut self) -> bool {
        match self.keeps().await {
            Ok(kept) => kept.is_some(),
            Err(why) => {
                self.app.fleet.unkept(KIND, &why.0);
                false
            }
        }
    }

    /// The turn failed. What it did before that it did for what it was shown.
    pub(super) async fn is_past(&mut self) -> Result<(), Unavailable> {
        if self.kept.is_some() {
            return Ok(());
        }
        let (what, max_hops) = (&self.what, self.max_hops);
        change(self.app, self.of, |of| {
            what.is_past(&mut of.memory, max_hops)
        })
        .await?;
        self.kept = Some(Kept::Past);
        Ok(())
    }

    pub(super) fn failed(&self) -> bool {
        self.kept == Some(Kept::Past)
    }
}
