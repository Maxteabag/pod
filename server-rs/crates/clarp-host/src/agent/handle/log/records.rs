//! What is asked of an agent's records beside its pages: its label, its jobs, the events of its
//! goals, one row, and the delivery of what was sent to it.

use super::*;

impl AgentHandle {
    /// Sets the agent's own label for what it is busy with beyond its turns.
    pub async fn label(&self, text: String) -> Result<(), Unavailable> {
        self.ask(|answer| Ask::Label { text, answer }).await
    }

    /// Takes back the agent's label that outlived its time, if it is still the one set at
    /// `set_at_ms`. Answers whether it was taken back.
    pub async fn retire_label(&self, set_at_ms: i64) -> Result<bool, Unavailable> {
        self.ask(|answer| Ask::RetireLabel { set_at_ms, answer })
            .await
    }

    /// Asks something of one of the agent's background jobs.
    pub async fn job(
        &self,
        command: JobCommand,
    ) -> Result<Result<JobChange, JobRefusal>, Unavailable> {
        self.job_with_origin(command, None).await
    }

    pub async fn job_with_origin(
        &self,
        command: JobCommand,
        origin: Option<clarp_kernel::provider_tasks::RegistrationOrigin>,
    ) -> Result<Result<JobChange, JobRefusal>, Unavailable> {
        self.ask(|answer| Ask::Job {
            command,
            origin,
            answer,
        })
        .await
    }

    pub async fn job_record(&self, id: String) -> Result<Option<Job>, Unavailable> {
        let dormant_hit = {
            let view = self.view.borrow().clone();
            if view.broken.is_none() && !view.glanced && self.is_dormant() {
                view.jobs.iter().find(|job| job.id == id).cloned()
            } else {
                None
            }
        };
        if let Some(job) = dormant_hit {
            return Ok(Some(job));
        }
        self.ask(|answer| Ask::JobRecord { id, answer }).await
    }

    pub async fn job_timeline(
        &self,
        id: String,
        limit: usize,
    ) -> Result<Vec<JobRecord>, Unavailable> {
        self.ask(|answer| Ask::JobTimeline { id, limit, answer })
            .await
    }

    /// What was written to a goal's ledger after an event, oldest first, and whether there is more.
    pub async fn goal_events(
        &self,
        plan: String,
        after: i64,
        limit: usize,
    ) -> Result<(Vec<clarp_kernel::goals::ledger::Event>, bool), Unavailable> {
        self.ask(|answer| Ask::GoalEvents {
            plan,
            after,
            limit,
            answer,
        })
        .await
    }

    /// The keeper's first page and bounded starting cursor come from one actor ask.
    pub async fn keeper_events(
        &self,
        plan: String,
        after: i64,
    ) -> Result<(i64, Vec<clarp_kernel::goals::ledger::Event>, bool), Unavailable> {
        self.ask(|answer| Ask::KeeperEvents {
            plan,
            after,
            answer,
        })
        .await
    }

    /// One thing of the agent's conversation, by its id. `None`: there is no such thing.
    pub async fn row(&self, id: String) -> Result<Option<Versioned>, Unavailable> {
        let asked = id.clone();
        if let Some(read) = self.read_glance(move |actor, _| actor.row(&asked)).await {
            return read;
        }
        self.ask(|answer| Ask::Row { id, answer }).await
    }

    /// [`Self::row`], answered by the agent once it is open: by then the fleet has been told what
    /// its opening found.
    pub(crate) async fn row_once_open(&self, id: String) -> Result<Option<Versioned>, Unavailable> {
        self.ask(|answer| Ask::Row { id, answer }).await
    }

    /// The delivery of the user sends of a page (send_delivery_state): the page's rows with
    /// theirs, and the fields of the answer, as the query asks.
    pub async fn delivery(
        &self,
        mut turns: Vec<Value>,
        query: clarp_kernel::delivery::Query,
        scope: clarp_kernel::delivery::Scope,
    ) -> Result<(Vec<Value>, serde_json::Map<String, Value>), Unavailable> {
        if self.view.borrow().broken.as_deref() == Some(OPENING) {
            let (glanced, asked, scoped) = (turns.clone(), query.clone(), scope.clone());
            if let Some(read) = self
                .read_glance(move |actor, _| {
                    let mut turns = glanced;
                    let top = actor.delivery(&mut turns, &asked, &scoped);
                    Ok((turns, top))
                })
                .await
            {
                return read;
            }
        }
        let dormant_delivery = {
            let view = self.view.borrow().clone();
            if view.broken.is_none()
                && !view.glanced
                && view.status.live.is_none()
                && view.status.waiting.is_empty()
            {
                let slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
                match &*slot {
                    ChannelState::Dormant(dormant) => Some((
                        dormant.setup.record.agent_id.clone(),
                        view.status.stop_generation,
                    )),
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some((agent_id, stop_generation)) = dormant_delivery {
            let top = clarp_actor::dormant_delivery(
                &agent_id,
                stop_generation,
                &mut turns,
                &query,
                &scope,
            );
            return Ok((turns, top));
        }
        if self.accepting_work().is_ok() {
            let view = self.view.borrow().clone();
            if view.broken.is_none()
                && !view.glanced
                && let (_, Some(snapshot)) = self.committed_log.load()
                && snapshot.delivery.complete
                && (query.since.is_none()
                    || query.since == Some(0)
                    || query.bootstrap
                    || snapshot.delivery.head == 0)
            {
                let feed = SnapshotFeed {
                    snapshot: &snapshot.delivery,
                };
                let top =
                    clarp_kernel::delivery::answer(&feed, &scope, &mut turns, &query, |trace| {
                        snapshot.delivery.by_trace.get(trace).cloned()
                    });
                return Ok((turns, top));
            }
        }
        self.ask(|answer| Ask::Delivery {
            turns,
            query,
            scope,
            answer,
        })
        .await
    }

    /// The revision the agent's conversation had at a time: what is newer than it
    /// ([`Self::after`]) is what was written after that time.
    pub async fn revision_at(&self, ts_ms: i64) -> Result<u64, Unavailable> {
        self.ask(|answer| Ask::RevisionAt { ts_ms, answer }).await
    }
}
