//! The fleet as the chip's rules read it, kept while it stands.

use std::sync::{Arc, Weak};

use clarp_kernel::chip::{Fleet, Shown};
use serde_json::Value;

use crate::fleet::{AgentRecord, Directory, Member};

/// The fleet as the chip's rules read it, with the directory it was read from. A turn tells of
/// itself many times a second, and the fleet it runs in changes seldom: it is read again for
/// another directory, not for another status.
#[derive(Default)]
pub(super) struct Known {
    of: Weak<Directory>,
    fleet: Arc<Fleet>,
}

impl Known {
    pub(super) fn now(&mut self, directory: &Arc<Directory>) -> Arc<Fleet> {
        if !std::ptr::eq(self.of.as_ptr(), Arc::as_ptr(directory)) {
            // Most directories differ in nothing the chip shows.
            if !stands(&self.fleet, directory) {
                self.fleet = Arc::new(roster(directory));
            }
            self.of = Arc::downgrade(directory);
            debug_assert!(*self.fleet == roster(directory));
        }
        self.fleet.clone()
    }
}

/// What the Host knows of every agent, as the chip's rules read it: the janitors too, since the
/// stream of turns the chip follows tells of their turns as well, and a quiet agent's work is not
/// "agents working" (the kernel's one definition of quiet).
fn roster(directory: &Directory) -> Fleet {
    let agents = everyone(directory).map(|member| {
        let record = &member.record;
        let shown = Shown {
            session: record.session.clone(),
            persona: record.persona.clone(),
            helper_of: helper_of(record).to_owned(),
            archived: record.archived_at_ms.is_some(),
            janitor: record.is_quiet(),
            activity: Value::Null,
        };
        (record.agent_id.clone(), shown)
    });
    agents.collect()
}

fn everyone(directory: &Directory) -> impl Iterator<Item = &Arc<Member>> {
    directory.members.iter().chain(directory.janitors.iter())
}

/// The agent it helps, or nothing.
fn helper_of(record: &AgentRecord) -> &str {
    match &record.parent_agent_id {
        Some(parent) if record.is_helper() => parent,
        _ => "",
    }
}

/// Whether [`roster`] of this directory is `fleet`.
fn stands(fleet: &Fleet, directory: &Directory) -> bool {
    fleet.len() == directory.members.len() + directory.janitors.len()
        && fleet
            .iter()
            .zip(everyone(directory))
            .all(|((agent_id, shown), member)| {
                let record = &member.record;
                *agent_id == record.agent_id
                    && shown.session == record.session
                    && shown.persona == record.persona
                    && shown.helper_of == helper_of(record)
                    && shown.archived == record.archived_at_ms.is_some()
                    && shown.janitor == record.is_quiet()
            })
}
