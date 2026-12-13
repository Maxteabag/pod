//! A managed voice can inherit a personal operator's work for other agents.
//! Preserve the owner's local book. Authorize only the copy going upstream.
use super::{App, Directory, Input, Lease};
use crate::oracle::{delegations, memory::with_memory};
use clarp_kernel::oracle::gemini::Gemini;
use clarp_kernel::oracle::threads::{Excerpt, Opened};
use serde_json::Value;
use std::collections::BTreeSet;

pub(in crate::oracle) fn permits_result(directory: &Directory, agent_id: &str) -> bool {
    !agent_id.is_empty()
        && directory
            .by_id(agent_id)
            .is_some_and(|member| member.record.speaks_to_cloud())
}

/// A withheld background quote must release only this connection's claim.
pub(super) struct CallThread {
    id: String,
    owner: String,
    connection: String,
}

impl Input {
    pub(in crate::oracle) async fn prepare_setup(
        &mut self,
        app: &App,
        lease: &Lease,
        machine: &mut Gemini,
        mut event: Value,
        now: f64,
    ) -> Option<Value> {
        let saved = Excerpt::saved_history(&event["session"]["input"])?;
        let id = saved["thread_id"].as_str()?;
        let (thread, contact, work, background) = {
            let held = app.oracle.threads.lock().await;
            let memory = held.as_ref()?;
            let row = memory.threads().iter().find(|row| row.thread_id == id)?;
            let thread = CallThread {
                id: row.thread_id.clone(),
                owner: row.owner_principal.clone(),
                connection: row.active_connection.clone(),
            };
            let work = memory
                .linked()
                .iter()
                .filter(|link| link.thread_id == id)
                .map(|link| link.operation_id.clone())
                .collect::<BTreeSet<_>>();
            // A decision or ordinary chat answer can have no linked work.
            // Keep the unknown author on legacy receipts as a veto too.
            let background = memory
                .told()
                .iter()
                .filter(|receipt| receipt.thread_id == id)
                .map(|receipt| receipt.agent_id.clone())
                .collect::<BTreeSet<_>>();
            (thread, row.contact.clone(), work, background)
        };
        let authors = delegations::result_authors(app, &thread.owner, &work).await;
        // Read the directory after both desks and the lease check, with
        // no additional await between the projection and the setup write.
        if !lease.current(app) {
            return None;
        }
        let directory = app.fleet.directory();
        // The wait for the book can also outlast the call's contact check.
        if directory
            .by_session(&contact)
            .is_some_and(|member| !member.record.speaks_to_cloud())
        {
            return None;
        }
        let allowed: BTreeSet<_> = authors
            .into_iter()
            .filter(|(_, agent)| permits_result(&directory, agent))
            .map(|(id, _)| id)
            .collect();
        let all_permitted =
            allowed == work && background.iter().all(|id| permits_result(&directory, id));
        event["session"]["input"] = Excerpt::permitted_history(saved, &allowed, all_permitted)?;
        self.thread = Some(thread);
        Self::setup(&machine.send(&event, now)).ok()
    }

    pub(in crate::oracle) async fn permit_completion(
        &self,
        app: &App,
        event: &Value,
    ) -> Result<bool, ()> {
        let (kind, source) = match (event.get("oracle_decision"), event.get("oracle_completion")) {
            (Some(source), None) => ("decision", source),
            (None, Some(source)) => ("completion", source),
            (None, None) => return Ok(true),
            (Some(_), Some(_)) => return Err(()),
        };
        if source["agent_id"]
            .as_str()
            .is_some_and(|id| permits_result(&app.fleet.directory(), id))
        {
            return Ok(true);
        }
        // The tick reserved this item before queuing it. Keep
        // it quiet here without marking it delivered on a later call.
        let thread = self.thread.as_ref().ok_or(())?;
        let opened = Opened {
            thread_id: &thread.id,
            owner: &thread.owner,
            connection: &thread.connection,
        };
        let id = source["id"].as_str().ok_or(())?;
        with_memory(app, |memory| memory.release(opened, (kind, id)))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        Ok(false)
    }
}
