use super::*;

impl Worker {
    /// Takes the library an agent brings from the Host it was on: every artifact as it
    /// was shown there with everything it was before, the pages and the earlier contents kept
    /// first, all of it in one write.
    pub(super) fn handle_library(
        &mut self,
        artifacts: &[(Value, Vec<Value>)],
        answer: Answer<Result<usize, String>>,
    ) -> Result<(), ActorError> {
        let now = self.now_ms();
        let Some(actor) = self.actor.as_mut() else {
            return Ok(());
        };
        let record = &self.setup.record;
        let maker = Maker {
            agent_id: &record.agent_id,
            session: &record.session,
            persona: &record.persona,
        };
        let mut arrived: Vec<Artifact> = Vec::new();
        let mut histories = Vec::new();
        for (shown, revisions) in artifacts {
            let here = |id: &str| {
                actor.artifacts().any(id).is_some()
                    || arrived.iter().any(|artifact| artifact.artifact_id == id)
            };
            let came =
                match actor
                    .artifacts()
                    .taken_over(maker, shown, revisions, &here, actor.media())
                {
                    Ok(came) => came,
                    Err(refused) => {
                        let _ = answer.send(Ok(Err(refused.message)));
                        return Ok(());
                    }
                };
            for content in &came.pages {
                let name = reports::Page::of(content).blob();
                if let Err(error) = self.setup.blobs.put(&name, content.as_bytes()) {
                    let error = ActorError::Io(format!("a report's page was not kept: {error}"));
                    let _ = answer.send(Err(unavailable(&error)));
                    return Err(error);
                }
            }
            match library::kept_revisions(came.revisions, self.setup.blobs.as_ref()) {
                Ok(rows) => histories.extend(rows),
                Err(error) => {
                    let _ = answer.send(Err(unavailable(&error)));
                    return Err(error);
                }
            }
            arrived.push(came.artifact);
        }
        let kept = Kept {
            artifacts: &arrived,
            revisions: &histories,
            ..Kept::default()
        };
        match actor.keep(&kept, now) {
            Ok(out) => {
                self.after(out);
                let _ = answer.send(Ok(Ok(arrived.len())));
                Ok(())
            }
            Err(error) => {
                let _ = answer.send(Err(unavailable(&error)));
                Err(error)
            }
        }
    }

    /// Takes the plans an agent brings from the Host it was on: each is written as it
    /// stood there, with the artifact it is shown as, and published before the answer.
    pub(super) fn handle_plans(
        &mut self,
        source: &str,
        plans: &[crate::edge::MovedPlan],
        answer: Answer<Result<usize, String>>,
    ) -> Result<(), ActorError> {
        let now = self.now_ms();
        let Some(actor) = self.actor.as_mut() else {
            return Ok(());
        };
        let owner = Owner {
            agent_id: &self.setup.record.agent_id,
            session: &self.setup.record.session,
        };
        let mut outs = Vec::new();
        let mut taken = Ok(0);
        let imports: Vec<_> = plans
            .iter()
            .map(|p| {
                (
                    p.plan["plan_id"].as_str().unwrap_or("").to_owned(),
                    p.events.as_deref().unwrap_or_default(),
                )
            })
            .collect();
        if let Err(why) = actor.validate_goal_import(&imports) {
            let _ = answer.send(Ok(Err(why.to_string())));
            return Ok(());
        }
        let import_high = imports
            .iter()
            .filter_map(|(_, rows)| rows.last().map(|e| e.event_id))
            .max()
            .unwrap_or(0);
        let entering_existing = actor.next_goal_event_id()? > 1;
        for moved in plans {
            let change = match actor
                .goals()
                .taken_over(owner, &moved.plan, &moved.documents)
            {
                Ok(change) => change,
                Err(why) => {
                    taken = Err(why.0);
                    break;
                }
            };
            let shown = if actor.artifacts().of_plan(&change.plan.plan_id).is_none() {
                plan_shown(
                    actor,
                    &self.setup.record,
                    &change,
                    Some(&change.plan.title),
                    now,
                )
            } else {
                None
            };
            let kept = Kept {
                goal: Some(&change),
                imported_events: moved.events.as_deref(),
                author: clarp_kernel::goals::ledger::Author::Legacy,
                entry_source: entering_existing.then_some(source),
                import_high,
                artifacts: shown.as_slice(),
                ..Kept::default()
            };
            let written = actor.keep(&kept, now);
            match written {
                Ok(out) => outs.push(out),
                Err(error) => {
                    let _ = answer.send(Err(unavailable(&error)));
                    return Err(error);
                }
            }
            taken = taken.map(|count| count + 1);
        }
        for out in outs {
            self.after(out);
        }
        let _ = answer.send(Ok(taken));
        Ok(())
    }
}
